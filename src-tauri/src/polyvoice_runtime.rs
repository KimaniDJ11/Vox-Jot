//! Polyvoice's pinned native pipeline, with one owned warm CPU resource.
//!
//! No subprocess, Python environment, temporary WAV or network is involved.
//! VAD/embedding calls check cancellation at their existing frame boundaries.
//! An in-flight native call (including AHC) drains under its lease; cancelled
//! output is never published and the next request cannot overlap that drain.

use crate::cancellation::Cancellation;
use crate::inference_admission::{InferenceAdmission, InferenceLease, Priority};
use crate::speech_analysis::{SpeakerTurn, POLYVOICE_DIARIZATION_ID};
use polyvoice::{
    DiarizationConfig, EmbeddingError, EmbeddingExtractor, FbankOnnxExtractor, SileroVad,
    VadConfig, VadError, VoiceActivityDetector,
};
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

mod diagnostic;
mod pipeline;
pub use diagnostic::main as diagnostic_main;

pub(crate) const ADAPTER_VERSION: &str = "2026.10.14.1";
const MAX_PCM_SAMPLES: usize = 16_000 * 60 * 60 * 2;
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

fn normalized_pcm<'a>(audio: &'a [f32], check: &Check<'_>) -> Result<Cow<'a, [f32]>, String> {
    if audio.is_empty() || audio.len() > MAX_PCM_SAMPLES {
        return Err("Polyvoice requires non-empty 16 kHz mono PCM up to two hours.".into());
    }
    let mut clipping = false;
    for chunk in audio.chunks(16_384) {
        check.check()?;
        for sample in chunk {
            if !sample.is_finite() {
                return Err("Polyvoice PCM contains a non-finite sample.".into());
            }
            clipping |= !(-1.0..=1.0).contains(sample);
        }
    }
    if !clipping {
        return Ok(Cow::Borrowed(audio));
    }
    // Preserve the former output-WAV amplitude clipping for float/resampled
    // files. Normal PCM stays borrowed; no WAV or PCM16 precision loss remains.
    let mut normalized = Vec::with_capacity(audio.len());
    for chunk in audio.chunks(16_384) {
        check.check()?;
        normalized.extend(chunk.iter().map(|sample| sample.clamp(-1.0, 1.0)));
    }
    Ok(Cow::Owned(normalized))
}

pub(crate) fn model_files_present(source: &Path) -> bool {
    crate::polyvoice_models::ASSETS.iter().all(|asset| {
        source
            .join(asset.name)
            .metadata()
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() == asset.bytes)
    })
}

struct Cached<M> {
    source: PathBuf,
    model: M,
}

struct State<M> {
    cached: Option<Cached<M>>,
    expires: Option<Instant>,
    active: bool,
    closed: bool,
}

struct Shared<M> {
    state: Mutex<State<M>>,
    changed: Condvar,
    gate: Arc<InferenceAdmission>,
}

/// A single cache owner; its reaper never destroys models on the request/UI
/// thread or while inference owns the resource. The generic model permits
/// behavioral lifecycle tests without substituting a mock product path.
struct WarmOwner<M: Send + 'static> {
    shared: Arc<Shared<M>>,
    reaper: Mutex<Option<JoinHandle<()>>>,
    idle_timeout: Duration,
}

impl<M: Send + 'static> WarmOwner<M> {
    fn new(idle_timeout: Duration) -> Self {
        Self {
            shared: Arc::new(Shared {
                state: Mutex::new(State {
                    cached: None,
                    expires: None,
                    active: false,
                    closed: false,
                }),
                changed: Condvar::new(),
                gate: Arc::new(InferenceAdmission::default()),
            }),
            reaper: Mutex::new(None),
            idle_timeout,
        }
    }

    fn start_reaper(&self) -> Result<(), String> {
        let mut reaper = self.reaper.lock().unwrap_or_else(|e| e.into_inner());
        if reaper.is_none() {
            let shared = self.shared.clone();
            *reaper = Some(
                std::thread::Builder::new()
                    .name("polyvoice-idle".into())
                    .spawn(move || reap(shared))
                    .map_err(|error| format!("Could not supervise the Polyvoice cache: {error}"))?,
            );
        }
        Ok(())
    }

    fn with_model<T>(
        &self,
        source: &Path,
        cancellation: &Cancellation,
        load: impl FnOnce(&Path, &Check<'_>) -> Result<M, String>,
        execute: impl FnOnce(&mut M, &Check<'_>) -> Result<T, String>,
    ) -> Result<T, String> {
        let admission = self
            .shared
            .gate
            .acquire(Priority::Background, cancellation)
            .map_err(|error| error.to_string())?;
        self.start_reaper()?;
        let check = Check {
            cancellation,
            gate: &self.shared.gate,
        };
        check.check()?;
        // No native/model/file operations run under this short cache lock.
        let cached = {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed {
                return Err("Polyvoice is shutting down.".into());
            }
            state.active = true;
            state.expires = None;
            state.cached.take()
        };
        let mut active = Active {
            shared: self.shared.clone(),
            admission: Some(admission),
            cached,
            retain: false,
            idle_timeout: self.idle_timeout,
        };
        if active
            .cached
            .as_ref()
            .is_some_and(|entry| entry.source != source)
        {
            drop(active.cached.take());
        }
        if active.cached.is_none() {
            let model = load(source, &check)?;
            active.cached = Some(Cached {
                source: source.to_path_buf(),
                model,
            });
        }
        check.check()?;
        let result = execute(
            &mut active.cached.as_mut().expect("loaded model").model,
            &check,
        )?;
        check.check()?;
        active.retain = true;
        Ok(result)
    }

    fn stop(&self) {
        self.shared.gate.close();
        {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state.closed = true;
            self.shared.changed.notify_all();
        }
        if let Some(reaper) = self.reaper.lock().unwrap_or_else(|e| e.into_inner()).take() {
            // The quit worker waits for active native work and model destruction;
            // it cannot report ready while a detached native call still owns it.
            let _ = reaper.join();
        }
    }
}

impl<M: Send + 'static> Drop for WarmOwner<M> {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Active<M> {
    shared: Arc<Shared<M>>,
    admission: Option<InferenceLease>,
    cached: Option<Cached<M>>,
    retain: bool,
    idle_timeout: Duration,
}

impl<M> Drop for Active<M> {
    fn drop(&mut self) {
        let retain = self.retain && !self.shared.gate.is_closed();
        // On error/panic/cancellation destroy model state before ending active
        // drain or releasing admission. A retry starts with clean VAD state.
        if !retain {
            drop(self.cached.take());
        }
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if retain && !state.closed {
            state.cached = self.cached.take();
            state.expires = Some(Instant::now() + self.idle_timeout);
        }
        drop(state);
        // A close racing cache return must also finish dropping local weights.
        drop(self.cached.take());
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        state.active = false;
        drop(self.admission.take());
        self.shared.changed.notify_all();
    }
}

fn reap<M>(shared: Arc<Shared<M>>) {
    let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if state.closed && !state.active {
            let cached = state.cached.take();
            drop(state);
            drop(cached);
            return;
        }
        if !state.active
            && state
                .expires
                .is_some_and(|deadline| deadline <= Instant::now())
        {
            if let Some(admission) = shared.gate.try_background() {
                let cached = state.cached.take();
                state.expires = None;
                drop(state);
                drop(cached);
                drop(admission);
                state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                continue;
            }
        }
        let delay = if state.closed || state.active {
            None
        } else {
            state.expires.map(|deadline| {
                deadline
                    .saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(10))
            })
        };
        state = if let Some(delay) = delay {
            shared
                .changed
                .wait_timeout(state, delay)
                .unwrap_or_else(|e| e.into_inner())
                .0
        } else {
            shared
                .changed
                .wait(state)
                .unwrap_or_else(|e| e.into_inner())
        };
    }
}

struct Check<'a> {
    cancellation: &'a Cancellation,
    gate: &'a InferenceAdmission,
}

impl Check<'_> {
    fn check(&self) -> Result<(), String> {
        self.gate
            .check(self.cancellation)
            .map_err(|error| error.to_string())
    }
}

struct CheckedVad<'a, V> {
    inner: &'a mut V,
    check: &'a Check<'a>,
}
impl<V: VoiceActivityDetector> VoiceActivityDetector for CheckedVad<'_, V> {
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }
    fn process(&mut self, samples: &[f32]) -> Result<Vec<f32>, VadError> {
        self.check.check().map_err(VadError::Model)?;
        let result = self.inner.process(samples)?;
        self.check.check().map_err(VadError::Model)?;
        Ok(result)
    }
}
struct CheckedExtractor<'a, E> {
    inner: &'a E,
    check: &'a Check<'a>,
}
impl<E: EmbeddingExtractor> EmbeddingExtractor for CheckedExtractor<'_, E> {
    fn embedding_dim(&self) -> usize {
        self.inner.embedding_dim()
    }
    fn extract(
        &self,
        samples: &[f32],
        config: &DiarizationConfig,
    ) -> Result<Vec<f32>, EmbeddingError> {
        self.check
            .check()
            .map_err(EmbeddingError::InferenceFailed)?;
        let result = self.inner.extract(samples, config)?;
        self.check
            .check()
            .map_err(EmbeddingError::InferenceFailed)?;
        Ok(result)
    }
}

struct NativeModel {
    vad: SileroVad,
    extractor: FbankOnnxExtractor,
}

impl NativeModel {
    fn load(source: &Path, check: &Check<'_>) -> Result<Self, String> {
        check.check()?;
        if !model_files_present(source) {
            return Err(
                "The bundled Polyvoice Silero/WeSpeaker models are missing or empty.".into(),
            );
        }
        // The same 256-dimensional extractor/VAD as the former 0.5.2 CLI.
        // Admission permits one request, so one session replaces its four
        // identical unused pool copies without changing signal/model math.
        let extractor = FbankOnnxExtractor::new(
            &source.join(crate::polyvoice_models::EMBEDDING.name),
            256,
            1,
        )
        .map_err(|error| format!("Could not prepare Polyvoice embeddings: {error}"))?;
        check.check()?;
        let vad = SileroVad::new(&source.join(crate::polyvoice_models::VAD.name), 512)
            .map_err(|error| format!("Could not prepare Polyvoice VAD: {error}"))?;
        check.check()?;
        Ok(Self { vad, extractor })
    }

    fn diarize(&mut self, audio: &[f32], check: &Check<'_>) -> Result<Vec<SpeakerTurn>, String> {
        let config = DiarizationConfig {
            threshold: 0.5,
            max_speakers: 20,
            ..Default::default()
        };
        let mut vad = CheckedVad {
            inner: &mut self.vad,
            check,
        };
        let extractor = CheckedExtractor {
            inner: &self.extractor,
            check,
        };
        let result = pipeline::run(
            audio,
            &extractor,
            &mut vad,
            &config,
            VadConfig::default(),
            check,
        )
        .map_err(|error| format!("Polyvoice diarization failed: {error}"))?;
        check.check()?;
        let duration_ms = audio.len() as u64 * 1_000 / 16_000;
        result
            .turns
            .into_iter()
            .map(|turn| {
                if !turn.time.start.is_finite()
                    || !turn.time.end.is_finite()
                    || turn.time.start < 0.0
                    || turn.time.end > audio.len() as f64 / 16_000.0
                {
                    return Err("Polyvoice returned an invalid speaker interval.".into());
                }
                // Preserve the old CLI's 10 ms rounding rather than silently
                // presenting extra timestamp precision as an algorithm improvement.
                let start_ms = (turn.time.start * 100.0).round() as u64 * 10;
                let end_ms = ((turn.time.end * 100.0).round() as u64 * 10).min(duration_ms);
                if end_ms <= start_ms || start_ms > duration_ms {
                    return Err("Polyvoice returned an invalid speaker interval.".into());
                }
                Ok(SpeakerTurn {
                    speaker_id: turn.speaker.to_string(),
                    start_ms,
                    end_ms,
                    confidence: None,
                    source_model_id: POLYVOICE_DIARIZATION_ID.into(),
                })
            })
            .collect()
    }
}

pub(crate) struct PolyvoiceRuntime {
    owner: WarmOwner<NativeModel>,
    source: OnceLock<PathBuf>,
}

impl Default for PolyvoiceRuntime {
    fn default() -> Self {
        Self {
            owner: WarmOwner::new(IDLE_TIMEOUT),
            source: OnceLock::new(),
        }
    }
}

impl PolyvoiceRuntime {
    pub(crate) fn diarize(
        &self,
        audio: &[f32],
        cancellation: &Cancellation,
        resolve_source: impl FnOnce() -> Result<PathBuf, String>,
    ) -> Result<Vec<SpeakerTurn>, String> {
        let audio = normalized_pcm(
            audio,
            &Check {
                cancellation,
                gate: &self.owner.shared.gate,
            },
        )?;
        let source = if let Some(source) = self.source.get() {
            source
        } else {
            let source = resolve_source()?;
            self.source.get_or_init(|| source)
        };
        self.owner
            .with_model(source, cancellation, NativeModel::load, |model, check| {
                model.diarize(&audio, check)
            })
    }

    pub(crate) fn stop(&self) {
        self.owner.stop();
    }
}

#[cfg(test)]
mod tests;
