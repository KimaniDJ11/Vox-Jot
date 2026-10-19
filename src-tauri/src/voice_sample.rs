//! One scoped recorder for Voice Cloning and Voice Changer. CPAL stays on its
//! owning thread; cancelled/failed starts keep their slot until native drain.
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Condvar, Mutex,
};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

// One watermark per native window, never one tombstone per recording. Origin
// comes from the web document's shared monotonic Performance time origin.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
struct Stamp {
    origin: f64,
    sequence: u64,
}
impl Stamp {
    fn parse(id: &str) -> Result<Self, String> {
        let (origin, sequence) = id
            .split_once(':')
            .ok_or("Invalid microphone recording identity.")?;
        let origin: f64 = origin
            .parse()
            .map_err(|_| "Invalid recording document identity.")?;
        let sequence: u64 = sequence
            .parse()
            .map_err(|_| "Invalid recording sequence.")?;
        if !origin.is_finite() || origin <= 0.0 || sequence == 0 || sequence > 9_007_199_254_740_991
        {
            return Err("Invalid microphone recording identity.".into());
        }
        Ok(Self { origin, sequence })
    }
}
struct WindowStamp {
    latest: Stamp,
    closed: bool,
}
#[derive(Default)]
struct State {
    active: Option<Arc<Recording>>,
    windows: HashMap<String, WindowStamp>,
    closed: bool,
}
#[derive(Default)]
struct Owner {
    state: Mutex<State>,
    drained: Condvar,
}
#[derive(Default)]
pub(crate) struct VoiceSampleRecorder {
    owner: Arc<Owner>,
}
struct Recording {
    id: String,
    window: String,
    cancelled: AtomicBool,
    commands: Mutex<Option<std::sync::mpsc::Sender<Command>>>,
}
enum Command {
    Finish(oneshot::Sender<Result<Vec<u8>, String>>),
    Cancel,
}
impl Recording {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(tx) = self
            .commands
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = tx.send(Command::Cancel);
        }
    }
}
fn release(owner: &Owner, recording: &Arc<Recording>) {
    let mut state = owner.state.lock().unwrap_or_else(|e| e.into_inner());
    if state
        .active
        .as_ref()
        .is_some_and(|r| Arc::ptr_eq(r, recording))
    {
        state.active = None;
        owner.drained.notify_all();
    }
}
struct NativeLease {
    owner: Arc<Owner>,
    recording: Arc<Recording>,
}
impl Drop for NativeLease {
    fn drop(&mut self) {
        release(&self.owner, &self.recording);
    }
}
struct Waiter {
    recording: Arc<Recording>,
    armed: bool,
}
impl Drop for Waiter {
    fn drop(&mut self) {
        if self.armed {
            self.recording.cancel();
        }
    }
}
trait InputCapture {
    fn finish(self) -> Result<(Vec<f32>, u32), String>;
}
impl VoiceSampleRecorder {
    pub(crate) async fn start(&self, window: String, id: String) -> Result<(), String> {
        self.start_with(window, id, open_input).await
    }
    async fn start_with<B, F>(&self, window: String, id: String, open: F) -> Result<(), String>
    where
        B: InputCapture + 'static,
        F: FnOnce() -> Result<B, String> + Send + 'static,
    {
        let stamp = Stamp::parse(&id)?;
        let (tx, rx) = std::sync::mpsc::channel();
        let recording = Arc::new(Recording {
            id,
            window: window.clone(),
            cancelled: AtomicBool::new(false),
            commands: Mutex::new(Some(tx)),
        });
        {
            let mut state = self.owner.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed {
                return Err("Microphone recording is shutting down.".into());
            }
            if state.windows.get(&window).is_some_and(|last| {
                stamp <= last.latest || (last.closed && stamp.origin <= last.latest.origin)
            }) {
                return Err("Microphone recording was cancelled or replaced.".into());
            }
            state.windows.insert(
                window,
                WindowStamp {
                    latest: stamp,
                    closed: false,
                },
            );
            if state.active.is_some() {
                return Err(
                    "Another microphone recording is active or finishing. Stop it and retry."
                        .into(),
                );
            }
            state.active = Some(recording.clone());
        }
        let mut waiter = Waiter {
            recording: recording.clone(),
            armed: true,
        };
        let owner = self.owner.clone();
        let worker_recording = recording.clone();
        let (ready_tx, ready_rx) = oneshot::channel();
        let spawned = std::thread::Builder::new()
            .name("voice-sample".into())
            .spawn(move || {
                let lease = NativeLease {
                    owner,
                    recording: worker_recording.clone(),
                };
                let capture = match open() {
                    Ok(capture) => capture,
                    Err(error) => {
                        drop(lease);
                        let _ = ready_tx.send(Err(error));
                        return;
                    }
                };
                if worker_recording.cancelled.load(Ordering::Acquire) {
                    drop(capture);
                    drop(lease);
                    let _ = ready_tx.send(Err("Microphone recording was cancelled.".into()));
                    return;
                }
                if ready_tx.send(Ok(())).is_err() {
                    drop(capture);
                    return;
                }
                match rx.recv() {
                    Ok(Command::Finish(reply)) => {
                        let result = capture.finish().and_then(|(samples, rate)| {
                            if worker_recording.cancelled.load(Ordering::Acquire) {
                                return Err("Microphone recording was cancelled.".into());
                            }
                            if samples.is_empty() {
                                return Err("No audio captured.".into());
                            }
                            let samples = if rate != 16000 {
                                resample_to_16k(&samples, rate)
                            } else {
                                samples
                            };
                            let bytes = encode_wav_in_memory(&samples)?;
                            if worker_recording.cancelled.load(Ordering::Acquire) {
                                Err("Microphone recording was cancelled.".into())
                            } else {
                                Ok(bytes)
                            }
                        });
                        drop(lease);
                        let _ = reply.send(result);
                    }
                    _ => {
                        drop(capture);
                        drop(lease);
                    }
                }
            });
        if let Err(error) = spawned {
            release(&self.owner, &recording);
            return Err(format!("Could not start microphone worker: {error}"));
        }
        ready_rx
            .await
            .map_err(|_| "Microphone worker ended during startup.")??;
        if recording.cancelled.load(Ordering::Acquire) {
            return Err("Microphone recording was cancelled.".into());
        }
        waiter.armed = false;
        Ok(())
    }
    pub(crate) async fn stop(&self, window: &str, id: &str) -> Result<Vec<u8>, String> {
        self.stop_with_timeout(window, id, Duration::from_secs(5))
            .await
    }
    async fn stop_with_timeout(
        &self,
        window: &str,
        id: &str,
        timeout: Duration,
    ) -> Result<Vec<u8>, String> {
        let recording = {
            let state = self.owner.state.lock().unwrap_or_else(|e| e.into_inner());
            state
                .active
                .as_ref()
                .filter(|r| r.id == id && r.window == window)
                .cloned()
                .ok_or("This microphone recording is no longer active.")?
        };
        let sender = recording
            .commands
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .ok_or("Microphone recording is already finishing.")?;
        let mut waiter = Waiter {
            recording: recording.clone(),
            armed: true,
        };
        let (tx, rx) = oneshot::channel();
        sender
            .send(Command::Finish(tx))
            .map_err(|_| "Microphone worker ended before returning audio.")?;
        let result = tokio::time::timeout(timeout, rx)
            .await
            .map_err(|_| "Microphone recording is still finishing. Please retry after it stops.")?
            .map_err(|_| "Microphone worker ended before returning audio.")?;
        waiter.armed = false;
        result
    }
    pub(crate) fn cancel(&self, window: &str, id: &str) {
        let Ok(stamp) = Stamp::parse(id) else {
            return;
        };
        let active = {
            let mut state = self.owner.state.lock().unwrap_or_else(|e| e.into_inner());
            if state
                .windows
                .get(window)
                .is_none_or(|last| stamp > last.latest)
            {
                let closed = state
                    .windows
                    .get(window)
                    .is_some_and(|last| last.closed && stamp.origin <= last.latest.origin);
                state.windows.insert(
                    window.to_string(),
                    WindowStamp {
                        latest: stamp,
                        closed,
                    },
                );
            }
            state
                .active
                .as_ref()
                .filter(|r| r.id == id && r.window == window)
                .cloned()
        };
        if let Some(recording) = active {
            recording.cancel();
        }
    }
    pub(crate) fn end_window(&self, window: &str) {
        let active = {
            let mut state = self.owner.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(stamp) = state.windows.get_mut(window) {
                stamp.closed = true;
            }
            state
                .active
                .as_ref()
                .filter(|r| r.window == window)
                .cloned()
        };
        if let Some(recording) = active {
            recording.cancel();
        }
    }
    pub(crate) fn close(&self) {
        let active = {
            let mut state = self.owner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.closed = true;
            state.active.clone()
        };
        if let Some(recording) = active {
            recording.cancel();
        }
    }
    pub(crate) fn shutdown_and_drain(&self, timeout: Duration) -> Result<(), String> {
        self.close();
        let start = Instant::now();
        let mut state = self.owner.state.lock().unwrap_or_else(|e| e.into_inner());
        while state.active.is_some() {
            let remaining = timeout.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return Err(
                    "The microphone worker has not stopped. Retry Quit after it finishes.".into(),
                );
            }
            state = self
                .owner
                .drained
                .wait_timeout(state, remaining)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        Ok(())
    }
}
impl Drop for VoiceSampleRecorder {
    fn drop(&mut self) {
        let active = self
            .owner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active
            .clone();
        if let Some(recording) = active {
            recording.cancel();
        }
    }
}
struct LiveCapture {
    stream: cpal::Stream,
    buffer: Arc<Mutex<Vec<f32>>>,
    sample_rate: u32,
    error: Arc<Mutex<Option<String>>>,
}
impl InputCapture for LiveCapture {
    fn finish(self) -> Result<(Vec<f32>, u32), String> {
        drop(self.stream);
        if let Some(error) = self.error.lock().unwrap_or_else(|e| e.into_inner()).take() {
            return Err(format!(
                "Microphone recording failed: {error}. Please retry."
            ));
        }
        let samples = std::mem::take(&mut *self.buffer.lock().unwrap_or_else(|e| e.into_inner()));
        Ok((samples, self.sample_rate))
    }
}

fn open_input() -> Result<LiveCapture, String> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let host = crate::audio_toolkit::get_cpal_host();
    let device = host
        .default_input_device()
        .ok_or("No input device available")?;

    let config = device
        .default_input_config()
        .map_err(|e| format!("Failed to get input config: {}", e))?;

    let sample_rate = config.sample_rate().0;
    let channels = config.channels() as usize;
    let sample_format = config.sample_format();
    let stream_config: cpal::StreamConfig = config.clone().into();

    let buffer = std::sync::Arc::new(Mutex::new(Vec::<f32>::new()));
    let buffer_clone = buffer.clone();
    let capture_error = Arc::new(Mutex::new(None));
    let error = capture_error.clone();
    let on_error = move |err| {
        error!("Voice sample capture error: {}", err);
        *error.lock().unwrap_or_else(|e| e.into_inner()) = Some(format!("{err}"));
    };

    let stream = match sample_format {
        cpal::SampleFormat::F32 => {
            let buffer = buffer_clone.clone();
            device.build_input_stream(
                &stream_config,
                move |data: &[f32], _: &cpal::InputCallbackInfo| {
                    push_mono_samples(data, channels, &buffer, |value| value);
                },
                on_error,
                None,
            )
        }
        cpal::SampleFormat::I16 => {
            let buffer = buffer_clone.clone();
            device.build_input_stream(
                &stream_config,
                move |data: &[i16], _: &cpal::InputCallbackInfo| {
                    push_mono_samples(data, channels, &buffer, |value| {
                        value as f32 / i16::MAX as f32
                    });
                },
                on_error,
                None,
            )
        }
        cpal::SampleFormat::U16 => {
            let buffer = buffer_clone.clone();
            device.build_input_stream(
                &stream_config,
                move |data: &[u16], _: &cpal::InputCallbackInfo| {
                    push_mono_samples(data, channels, &buffer, |value| {
                        (value as f32 / u16::MAX as f32) * 2.0 - 1.0
                    });
                },
                on_error,
                None,
            )
        }
        other => {
            return Err(format!("Unsupported input sample format: {:?}", other));
        }
    }
    .map_err(|e| format!("Failed to build input stream: {}", e))?;

    stream
        .play()
        .map_err(|e| format!("Failed to start capture: {}", e))?;

    debug!(
        "Voice sample capture started ({}Hz, {} ch)",
        sample_rate, channels
    );
    Ok(LiveCapture {
        stream,
        buffer,
        sample_rate,
        error: capture_error,
    })
}

use hound::{WavSpec, WavWriter};
use log::{debug, error};
use std::io::Cursor;
/// Simple linear interpolation resampler from any rate to 16kHz.
fn resample_to_16k(samples: &[f32], source_rate: u32) -> Vec<f32> {
    let ratio = 16000.0 / source_rate as f64;
    let output_len = (samples.len() as f64 * ratio) as usize;
    let mut output = Vec::with_capacity(output_len);

    for i in 0..output_len {
        let src_idx = i as f64 / ratio;
        let idx_floor = src_idx.floor() as usize;
        let idx_ceil = (idx_floor + 1).min(samples.len() - 1);
        let frac = (src_idx - idx_floor as f64) as f32;
        let sample = samples[idx_floor] * (1.0 - frac) + samples[idx_ceil] * frac;
        output.push(sample);
    }

    output
}

/// Encode f32 mono 16kHz samples as a WAV byte buffer in memory.
fn encode_wav_in_memory(samples: &[f32]) -> Result<Vec<u8>, String> {
    let spec = WavSpec {
        channels: 1,
        sample_rate: 16000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer =
            WavWriter::new(&mut cursor, spec).map_err(|e| format!("WAV writer error: {}", e))?;
        for &s in samples {
            let sample_i16 = (s * i16::MAX as f32).clamp(i16::MIN as f32, i16::MAX as f32) as i16;
            writer
                .write_sample(sample_i16)
                .map_err(|e| format!("WAV write error: {}", e))?;
        }
        writer
            .finalize()
            .map_err(|e| format!("WAV finalize error: {}", e))?;
    }

    Ok(cursor.into_inner())
}

fn push_mono_samples<T, F>(
    data: &[T],
    channels: usize,
    buffer: &std::sync::Arc<Mutex<Vec<f32>>>,
    convert: F,
) where
    T: Copy,
    F: Fn(T) -> f32,
{
    let mono: Vec<f32> = if channels > 1 {
        data.chunks(channels)
            .map(|frame| frame.iter().copied().map(&convert).sum::<f32>() / channels as f32)
            .collect()
    } else {
        data.iter().copied().map(convert).collect()
    };

    if let Ok(mut buf) = buffer.lock() {
        buf.extend_from_slice(&mono);
    }
}

#[cfg(test)]
mod tests;
