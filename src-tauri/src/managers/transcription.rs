use crate::audio_toolkit::{apply_custom_words, filter_transcription_output};
use crate::cancellation::Cancellation;
use crate::gemma_runtime::GemmaSttEngine as GemmaAudioSttEngine;
use crate::helpers::subtitles::TimedSegment;
use crate::higgs_runtime::HiggsSttEngine as HiggsAudioSttEngine;
use crate::inference_admission::{
    DictationReservation, InferenceAdmission, InferenceLease, Priority,
};
use crate::managers::apple_speech::{AppleSpeechEngine, AppleSpeechMode};
use crate::managers::audio::AudioRecordingManager;
use crate::managers::continuous_cloning::ContinuousCloningManager;
use crate::managers::model::{model_is_available, EngineType, ModelInfo, ModelManager};
use crate::managers::TranscriptionTextPolicy;
use crate::mlx_runtime::MlxSttEngine as MlxAudioSttEngine;
use crate::model_preparation::{EngineSlot, ModelPreloads, TakenEngine};
use crate::model_readiness::{EngineReadiness, Preparation};
use crate::settings::{get_settings, AppSettings, ModelUnloadTimeout};
use crate::transcription_resources::{ExecutionOwner, Lane, ResourceKey, TranscriptionResources};
use anyhow::Result;
use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use log::{debug, error, info, warn};
use serde::Serialize;
use serde_json::Value;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak};
use std::thread;
use std::time::{Duration, SystemTime};
use tauri::{AppHandle, Emitter, Manager};
use transcribe_rs::{
    onnx::{
        gigaam::GigaAMModel,
        moonshine::{MoonshineModel, MoonshineStreamingParams, MoonshineVariant, StreamingModel},
        parakeet::{ParakeetModel, ParakeetParams, TimestampGranularity},
        sense_voice::{SenseVoiceModel, SenseVoiceParams},
        Quantization,
    },
    whisper_cpp::{WhisperEngine, WhisperInferenceParams, WhisperLoadParams},
    SpeechModel, TranscribeOptions, WhisperAccelerator,
};

/// Current Unix time in milliseconds, saturating to 0 if the system clock is
/// set before the epoch. Avoids panicking on clock regressions (NTP glitch,
/// dead RTC battery, VM snapshot rollback) on the transcription hot path.
fn current_unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Clone, Debug, Serialize)]
pub struct ModelStateEvent {
    pub event_type: String,
    pub model_id: Option<String>,
    pub model_name: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct TranscriptionTiming {
    pub model_id: String,
    pub audio_duration_ms: u64,
    pub model_ready_at_entry: bool,
    pub model_ready_wait_ms: u64,
    pub inference_ms: u64,
    pub total_ms: u64,
}

#[derive(Clone, Debug)]
pub struct TimedTranscription {
    pub text: String,
    pub segments: Vec<TimedSegment>,
    pub asr_prompt_biasing_used: bool,
    pub timing: TranscriptionTiming,
}

#[derive(Clone, Copy)]
enum SegmentCollection {
    None,
    SpokenRetraction,
    All,
}

impl SegmentCollection {
    fn needs_segments(self, text: &str) -> bool {
        match self {
            Self::None => false,
            Self::SpokenRetraction => crate::spoken_edits::has_retraction_command(text),
            Self::All => true,
        }
    }
}

struct InferenceControl<'a> {
    cancellation: Option<&'a Cancellation>,
    priority: Priority,
    text_policy: TranscriptionTextPolicy,
    partial: bool,
}

enum LoadedEngine {
    Whisper(WhisperEngine),
    Parakeet(ParakeetModel),
    Moonshine(MoonshineModel),
    MoonshineStreaming(StreamingModel),
    SenseVoice(SenseVoiceModel),
    GigaAM(GigaAMModel),
    MlxAudioStt(MlxAudioSttEngine),
    GemmaAudioStt(GemmaAudioSttEngine),
    HiggsAudioStt(HiggsAudioSttEngine),
    AppleSpeech(AppleSpeechEngine),
    AppleSpeechStreaming(AppleSpeechEngine),
}

#[derive(Clone, Debug)]
struct PartialProviderConfig {
    interval: Duration,
    min_samples: usize,
    min_growth: usize,
    max_samples: Option<usize>,
}

#[derive(Debug)]
struct PartialProviderSession {
    resource: ResourceKey,
    session_id: u64,
    model_id: String,
    generation: u64,
    binding_id: String,
    cancel: Arc<Cancellation>,
    realtime: Option<RealtimePartialHandle>,
}

#[derive(Debug)]
struct RealtimePartialHandle {
    command_tx: mpsc::Sender<RealtimeCommand>,
}

#[derive(Debug)]
enum RealtimeCommand {
    Finalize {
        audio: Arc<Vec<f32>>,
        response_tx: mpsc::Sender<Result<String, String>>,
    },
    Cancel,
}

enum PartialTranscriptionOutcome {
    Success(String),
    Error(anyhow::Error),
    Panicked(String),
}

struct EngineTeardownGuard {
    state: Arc<(Mutex<usize>, Condvar)>,
}

impl Drop for EngineTeardownGuard {
    fn drop(&mut self) {
        let (pending_lock, pending_condvar) = self.state.as_ref();
        let mut pending = pending_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *pending = pending.saturating_sub(1);
        pending_condvar.notify_all();
    }
}

fn mlx_audio_stt_model_dir_is_runnable(model_id: &str, path: &std::path::Path) -> bool {
    if !path.is_dir() {
        return false;
    }
    let required_files: &[&str] = match model_id {
        "mlx-fireredasr2-aed" => &[
            "cmvn.json",
            "config.json",
            "dict.txt",
            "model.safetensors",
            "train_bpe1000.model",
        ],
        _ => &["config.json"],
    };
    if !required_files.iter().all(|file| path.join(file).is_file()) {
        return false;
    }
    path.join("model.safetensors").is_file()
        || path
            .read_dir()
            .ok()
            .into_iter()
            .flat_map(|entries| entries.filter_map(Result::ok))
            .any(|entry| {
                entry
                    .path()
                    .extension()
                    .is_some_and(|extension| extension == "safetensors")
            })
}

fn partial_provider_config_for_model(model_id: &str) -> PartialProviderConfig {
    let lower = model_id.to_ascii_lowercase();

    if lower.contains("moonshine") && lower.contains("stream") {
        return PartialProviderConfig {
            interval: Duration::from_millis(450),
            min_samples: 8_000,
            min_growth: 2_400,
            max_samples: Some(192_000),
        };
    }
    if lower.contains("moonshine") {
        return PartialProviderConfig {
            interval: Duration::from_millis(650),
            min_samples: 12_000,
            min_growth: 3_200,
            max_samples: Some(96_000),
        };
    }
    if lower.contains("whisper") {
        return PartialProviderConfig {
            interval: Duration::from_millis(1_200),
            min_samples: 20_000,
            min_growth: 6_400,
            max_samples: Some(128_000),
        };
    }
    if lower.contains("parakeet") {
        return PartialProviderConfig {
            interval: Duration::from_millis(900),
            min_samples: 16_000,
            min_growth: 4_800,
            max_samples: Some(112_000),
        };
    }

    PartialProviderConfig {
        interval: Duration::from_millis(900),
        min_samples: 16_000,
        min_growth: 4_800,
        max_samples: Some(96_000),
    }
}

fn supports_live_partial_provider(model_info: &ModelInfo) -> bool {
    !matches!(
        model_info.engine_type,
        EngineType::MlxAudioStt | EngineType::GemmaAudioStt | EngineType::HiggsAudioStt
    )
}

fn supports_persistent_mlx_streaming(model_id: &str) -> bool {
    matches!(model_id, "mlx-voxtral-mini-4b-realtime")
}

type MlxRealtimeSocket =
    tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>;

fn set_mlx_realtime_read_timeout(socket: &mut MlxRealtimeSocket, timeout: Duration) -> Result<()> {
    match socket.get_mut() {
        tungstenite::stream::MaybeTlsStream::Plain(stream) => stream
            .set_read_timeout(Some(timeout))
            .map_err(|err| anyhow::anyhow!("Failed to configure realtime STT socket: {err}")),
        _ => Err(anyhow::anyhow!(
            "Unexpected TLS stream for localhost realtime STT socket"
        )),
    }
}

fn send_mlx_realtime_json(socket: &mut MlxRealtimeSocket, payload: Value) -> Result<()> {
    socket
        .send(tungstenite::Message::Text(payload.to_string().into()))
        .map_err(|err| anyhow::anyhow!("Failed to send realtime STT message: {err}"))
}

fn send_mlx_realtime_audio(
    socket: &mut MlxRealtimeSocket,
    samples: &[f32],
    cancellation: &Cancellation,
) -> Result<()> {
    // Ordinary four-second snapshots retain one message. Long catch-up and
    // final tails stay below the adapter's 1 MiB message bound without holes.
    for frame in samples.chunks(64_000) {
        anyhow::ensure!(
            !cancellation.is_cancelled(),
            "Realtime STT audio upload was cancelled."
        );
        let mut pcm16 = Vec::with_capacity(frame.len() * std::mem::size_of::<i16>());
        for sample in frame {
            let value = (sample.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
            pcm16.extend_from_slice(&value.to_le_bytes());
        }
        send_mlx_realtime_json(
            socket,
            serde_json::json!({
                "type": "input_audio_buffer.append",
                "audio": BASE64_STANDARD.encode(pcm16),
            }),
        )?;
    }
    Ok(())
}

fn process_mlx_realtime_message(
    message: tungstenite::Message,
    accumulated: &mut String,
    cancellation: &Cancellation,
    lease_id: &str,
    publish_partial: impl FnOnce(&str),
) -> Result<Option<String>> {
    let tungstenite::Message::Text(text) = message else {
        return Ok(None);
    };
    let payload: Value = serde_json::from_str(text.as_str())
        .map_err(|err| anyhow::anyhow!("Invalid realtime STT response: {err}"))?;
    match payload.get("type").and_then(Value::as_str) {
        Some("conversation.item.input_audio_transcription.delta") => {
            if let Some(delta) = payload.get("delta").and_then(Value::as_str) {
                accumulated.push_str(delta);
                let trimmed = accumulated.trim();
                if !trimmed.is_empty() && !cancellation.is_cancelled() {
                    publish_partial(trimmed);
                }
            }
            Ok(None)
        }
        Some("conversation.item.input_audio_transcription.completed") => {
            anyhow::ensure!(
                payload.get("lease_id").and_then(Value::as_str) == Some(lease_id),
                "Realtime STT completion did not match its model lease."
            );
            Ok(Some(
                payload
                    .get("transcript")
                    .and_then(Value::as_str)
                    .unwrap_or(accumulated)
                    .to_string(),
            ))
        }
        Some("error") => Err(anyhow::anyhow!(
            "Realtime STT server error: {}",
            payload
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("unknown error")
        )),
        _ => Ok(None),
    }
}

fn drain_mlx_realtime_messages(
    app_handle: &AppHandle,
    socket: &mut MlxRealtimeSocket,
    accumulated: &mut String,
    cancellation: &Cancellation,
    lease_id: &str,
) -> Result<Option<String>> {
    loop {
        match socket.read() {
            Ok(message) => {
                if let Some(final_text) = process_mlx_realtime_message(
                    message,
                    accumulated,
                    cancellation,
                    lease_id,
                    |text| crate::overlay::emit_partial_transcription(app_handle, text),
                )? {
                    return Ok(Some(final_text));
                }
            }
            Err(tungstenite::Error::Io(err))
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return Ok(None)
            }
            Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                return Err(anyhow::anyhow!(
                    "Realtime STT connection closed before completion"
                ))
            }
            Err(err) => {
                return Err(anyhow::anyhow!(
                    "Failed to read realtime STT response: {err}"
                ))
            }
        }
    }
}

fn whisper_gpu_available() -> bool {
    WhisperAccelerator::available()
        .into_iter()
        .any(|accelerator| accelerator == WhisperAccelerator::Gpu)
}

#[cfg(target_os = "macos")]
fn is_metal_backend_load_failure(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    [
        "metal",
        "ggml_metal",
        "backend_metal",
        "mtl",
        "gpu device",
        "shader",
    ]
    .iter()
    .any(|token| lower.contains(token))
}

#[cfg(not(target_os = "macos"))]
fn is_metal_backend_load_failure(_error: &str) -> bool {
    false
}

#[derive(Default)]
struct LivePartials {
    session: Mutex<Option<PartialProviderSession>>,
    generation: AtomicU64,
}

impl LivePartials {
    fn next_generation(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn generation_is_current(&self, generation: u64) -> bool {
        self.generation.load(Ordering::Relaxed) == generation
    }

    fn take_for(
        &self,
        resource: ResourceKey,
        session_id: u64,
        binding: &str,
        model: &str,
    ) -> Option<PartialProviderSession> {
        let mut active = self.session.lock().unwrap_or_else(|e| e.into_inner());
        let current = active.as_ref()?;
        if current.resource != resource
            || current.session_id != session_id
            || current.binding_id != binding
            || current.model_id != model
        {
            return None;
        }
        active.take()
    }

    fn stop(&self, resource: Option<ResourceKey>) {
        let stopped = {
            let mut current = self.session.lock().unwrap_or_else(|e| e.into_inner());
            if resource.is_some_and(|key| {
                current
                    .as_ref()
                    .is_none_or(|session| session.resource != key)
            }) {
                return;
            }
            let stopped = current.take();
            self.generation.fetch_add(1, Ordering::Relaxed);
            stopped
        };
        Self::cancel(stopped);
    }

    fn prepare(&self, parent: &crate::actions::session::DictationSession) -> bool {
        let stopped = {
            let mut current = self.session.lock().unwrap_or_else(|e| e.into_inner());
            if !parent.is_recording() {
                return false;
            }
            let stopped = current.take();
            self.generation.fetch_add(1, Ordering::Relaxed);
            stopped
        };
        Self::cancel(stopped);
        true
    }

    fn cancel(stopped: Option<PartialProviderSession>) {
        if let Some(session) = stopped {
            debug!(
                "Stopping partial transcription session {} for {}",
                session.generation, session.binding_id
            );
            if let Some(realtime) = session.realtime {
                let _ = realtime.command_tx.send(RealtimeCommand::Cancel);
            }
            session.cancel.cancel();
        }
    }
}

/// Views share a bounded physical-owner table. The background view selects an
/// independent native engine; singleton runtime handles, cache, admission and
/// teardown remain the same owner for both views.
pub struct TranscriptionManager {
    resources: Arc<TranscriptionResources<TranscriptionResource>>,
    partials: Arc<LivePartials>,
    watcher: Arc<Mutex<Option<thread::JoinHandle<()>>>>,
    watcher_stop: Arc<AtomicBool>,
    lane: Lane,
    shutdown_on_drop: bool,
}

impl TranscriptionManager {
    pub(crate) fn resource_admission(&self, key: ResourceKey) -> Arc<InferenceAdmission> {
        self.resources.owner(key).admission.clone()
    }

    pub fn new(app: &AppHandle, models: Arc<ModelManager>) -> Result<Self> {
        let foreground = Arc::new(AtomicUsize::new(ResourceKey::NativeForeground as usize));
        let partials = Arc::new(LivePartials::default());
        let resources = Arc::new(TranscriptionResources::new(
            models.cached_engine_types(),
            foreground.clone(),
            |key, admission| {
                TranscriptionResource::new(
                    app,
                    models.clone(),
                    key,
                    foreground.clone(),
                    partials.clone(),
                    admission,
                )
            },
        )?);
        for resource in resources.all() {
            resource
                .peers
                .set(Arc::downgrade(&resources))
                .map_err(|_| anyhow::anyhow!("Transcription owner already initialized"))?;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let weak = Arc::downgrade(&resources);
        let app = app.clone();
        let stopped = stop.clone();
        let watcher = thread::Builder::new()
            .name("stt-idle".into())
            .spawn(move || {
                let mut ticks = 0;
                while !stopped.load(Ordering::SeqCst) {
                    thread::sleep(Duration::from_millis(100));
                    if stopped.load(Ordering::SeqCst) {
                        break;
                    }
                    let Some(resources) = weak.upgrade() else {
                        break;
                    };
                    for resource in resources.all() {
                        resource.retire_if_idle(false);
                        if let Some(_idle) = resource.admission.try_idle_maintenance() {
                            resource.unload_immediately_under_lease("idle completion");
                        }
                    }
                    ticks += 1;
                    if ticks < 100 {
                        continue;
                    }
                    ticks = 0;
                    let settings = get_settings(&app);
                    let now = current_unix_millis();
                    for resource in resources.all() {
                        // File caches have a bounded idle lifetime independent
                        // of the foreground model's user-selected retention.
                        let seconds = if resource.key == ResourceKey::MlxFile {
                            Some(30)
                        } else if settings.model_unload_timeout == ModelUnloadTimeout::Immediately {
                            None
                        } else {
                            settings.model_unload_timeout.to_seconds()
                        };
                        let Some(seconds) = seconds else {
                            continue;
                        };
                        if now.saturating_sub(resource.last_activity_ms()) <= seconds * 1000
                            || !resource.is_model_loaded()
                        {
                            continue;
                        }
                        if let Some(_lease) = resource.admission.try_background() {
                            if let Err(error) = resource.unload_model_under_lease() {
                                warn!("Idle eviction failed: {error}");
                            }
                        }
                    }
                }
            })?;
        Ok(Self {
            resources,
            partials,
            watcher: Arc::new(Mutex::new(Some(watcher))),
            watcher_stop: stop,
            lane: Lane::Foreground,
            shutdown_on_drop: true,
        })
    }

    pub fn background(&self) -> Self {
        Self {
            resources: self.resources.clone(),
            partials: self.partials.clone(),
            watcher: self.watcher.clone(),
            watcher_stop: self.watcher_stop.clone(),
            lane: Lane::Background,
            shutdown_on_drop: true,
        }
    }

    fn select_foreground(&self, model: &str) -> &Arc<TranscriptionResource> {
        let (key, old) = self.resources.select_foreground(model);
        if old != key {
            self.resources
                .owner(old)
                .retired
                .store(true, Ordering::SeqCst);
        }
        self.resources.owner(key)
    }

    fn current(&self) -> &Arc<TranscriptionResource> {
        if self.lane == Lane::Foreground {
            self.resources.foreground_owner()
        } else {
            self.resources.owner(ResourceKey::NativeBackground)
        }
    }

    pub fn is_model_loaded(&self) -> bool {
        self.current().is_model_loaded()
    }
    pub fn get_current_model(&self) -> Option<String> {
        self.current().get_current_model()
    }
    pub(crate) fn model_snapshot(&self) -> (bool, Option<String>) {
        self.current().model_snapshot()
    }
    pub(crate) fn catalog_readiness(
        &self,
        model: &str,
        installed: bool,
    ) -> crate::model_platform::ModelReadiness {
        let owner = self.resources.for_model(model, self.lane);
        let mut readiness = owner.readiness.for_model(model, installed);
        readiness.active = readiness.state == crate::model_platform::ModelReadinessState::Ready
            && Arc::ptr_eq(owner, self.current());
        readiness
    }
    pub fn last_activity_ms(&self) -> u64 {
        self.current().last_activity_ms()
    }
    pub fn supports_asr_context_hints(&self, model: &str) -> bool {
        self.resources
            .for_model(model, self.lane)
            .supports_asr_context_hints(model)
    }

    pub(crate) fn reserve_dictation(&self, model: &str) -> DictationReservation {
        self.select_foreground(model);
        self.resources.reserve(model)
    }

    pub(crate) fn retarget_dictation(
        &self,
        reservation: &DictationReservation,
        model: &str,
    ) -> bool {
        if !self.resources.retarget(reservation, model) {
            return false;
        }
        self.select_foreground(model);
        true
    }

    pub(crate) fn preload_model(&self, model: &str, parent: Option<&Cancellation>) {
        if parent.is_some_and(Cancellation::is_cancelled) {
            return;
        }
        if parent.is_none()
            && self
                .current()
                .app_handle
                .try_state::<crate::actions::session::DictationSessions>()
                .is_some_and(|sessions| sessions.has_started())
        {
            return;
        }
        let owner = if self.lane == Lane::Foreground && parent.is_none() {
            self.select_foreground(model)
        } else {
            self.resources.for_model(model, self.lane)
        };
        owner.preload_model(model, parent);
    }

    pub(crate) fn load_model(&self, model: &str, cancellation: &Cancellation) -> Result<()> {
        if cancellation.is_cancelled() {
            return Err(anyhow::anyhow!("Model selection cancelled."));
        }
        let owner = if self.lane == Lane::Foreground {
            self.select_foreground(model)
        } else {
            self.resources.for_model(model, self.lane)
        };
        owner.load_model(model, cancellation)
    }

    pub(crate) fn unload_model(&self, cancellation: &Cancellation) -> Result<()> {
        let owners: Vec<_> = self
            .resources
            .all()
            .iter()
            .filter(|owner| {
                if self.lane == Lane::Foreground {
                    !owner.key.is_background_owner()
                } else {
                    owner.key.is_background_owner()
                }
            })
            .collect();
        let failures = thread::scope(|scope| {
            let workers: Vec<_> = owners
                .into_iter()
                .map(|owner| scope.spawn(move || owner.unload_model(cancellation)))
                .collect();
            workers
                .into_iter()
                .filter_map(|worker| match worker.join() {
                    Ok(Ok(())) => None,
                    Ok(Err(error)) => Some(error.to_string()),
                    Err(_) => Some("Model eviction worker panicked".into()),
                })
                .collect::<Vec<_>>()
        });
        if failures.is_empty() {
            Ok(())
        } else {
            Err(anyhow::anyhow!(failures.join("; ")))
        }
    }

    pub(crate) fn start_partial_provider(
        &self,
        binding: &str,
        settings: Arc<AppSettings>,
        session: Arc<crate::actions::session::DictationSession>,
        recording: Arc<AudioRecordingManager>,
    ) {
        if !self.partials.prepare(&session) {
            return;
        }
        self.resources
            .for_model(&settings.selected_model, Lane::Foreground)
            .start_partial_provider(binding, settings, session, recording);
    }

    pub fn stop_partial_provider(&self) {
        self.partials.stop(None);
    }
    pub fn finish_partial_provider(
        &self,
        session_id: u64,
        binding: &str,
        model: &str,
        audio: Arc<Vec<f32>>,
    ) -> Option<(String, u64)> {
        self.resources
            .for_model(model, Lane::Foreground)
            .finish_partial_provider(session_id, binding, model, audio)
    }

    pub(crate) fn transcribe_with_settings_timed(
        &self,
        audio: Arc<Vec<f32>>,
        settings: AppSettings,
        hints: Option<&crate::context_hints::AsrContextHints>,
        cancellation: &Cancellation,
    ) -> Result<TimedTranscription> {
        let started = std::time::Instant::now();
        if cancellation.is_cancelled() {
            return Err(anyhow::anyhow!("Transcription cancelled."));
        }
        self.resources
            .for_model(&settings.selected_model, Lane::Foreground)
            .transcribe_with_settings_timed(audio, settings, hints, cancellation, started)
    }

    pub(crate) fn transcribe_with_segments_and_settings(
        &self,
        audio: Arc<Vec<f32>>,
        settings: AppSettings,
        text_policy: TranscriptionTextPolicy,
        cancellation: &Cancellation,
    ) -> Result<(String, Vec<TimedSegment>)> {
        self.resources
            .for_model(&settings.selected_model, self.lane)
            .transcribe_with_segments_and_settings(audio, settings, text_policy, cancellation)
    }

    pub fn finalize_streamed_transcription(
        &self,
        audio: Arc<Vec<f32>>,
        settings: AppSettings,
        raw: String,
        milliseconds: u64,
    ) -> TimedTranscription {
        self.resources
            .for_model(&settings.selected_model, Lane::Foreground)
            .finalize_streamed_transcription(audio, settings, raw, milliseconds)
    }

    pub(crate) fn close(&self) {
        if self.lane == Lane::Foreground {
            if let Some(sessions) = self
                .current()
                .app_handle
                .try_state::<crate::actions::session::DictationSessions>()
            {
                sessions.cancel_current();
            }
            self.partials.stop(None);
            for owner in self.resources.all() {
                owner.close();
            }
            self.watcher_stop.store(true, Ordering::SeqCst);
        } else {
            self.resources.owner(ResourceKey::NativeBackground).close();
        }
    }

    pub fn shutdown(&self) {
        self.close();
        if self.lane == Lane::Foreground {
            thread::scope(|scope| {
                let workers: Vec<_> = self
                    .resources
                    .all()
                    .iter()
                    .map(|owner| scope.spawn(move || owner.shutdown()))
                    .collect();
                for worker in workers {
                    worker
                        .join()
                        .unwrap_or_else(|error| std::panic::resume_unwind(error));
                }
            });
            if let Some(worker) = self
                .watcher
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                if worker.thread().id() != thread::current().id() {
                    let _ = worker.join();
                }
            }
        } else {
            self.resources
                .owner(ResourceKey::NativeBackground)
                .shutdown();
        }
    }
}

impl Clone for TranscriptionManager {
    fn clone(&self) -> Self {
        Self {
            resources: self.resources.clone(),
            partials: self.partials.clone(),
            watcher: self.watcher.clone(),
            watcher_stop: self.watcher_stop.clone(),
            lane: self.lane,
            shutdown_on_drop: false,
        }
    }
}
impl Drop for TranscriptionManager {
    fn drop(&mut self) {
        if self.shutdown_on_drop {
            self.shutdown();
        }
    }
}
impl ExecutionOwner for TranscriptionResource {
    fn admission(&self) -> &Arc<InferenceAdmission> {
        &self.admission
    }
}

struct TranscriptionResource {
    engine: Arc<Mutex<EngineSlot<LoadedEngine>>>,
    readiness: Arc<EngineReadiness>,
    admission: Arc<InferenceAdmission>,
    /// Immediate/idle unload moves expensive engine destruction to a worker.
    /// A subsequent cold load waits for these workers so large allocations do
    /// not overlap merely because the user switches models quickly.
    pending_engine_teardowns: Arc<(Mutex<usize>, Condvar)>,
    model_manager: Arc<ModelManager>,
    app_handle: AppHandle,
    last_activity: Arc<AtomicU64>,
    preloads: Arc<ModelPreloads>,
    partials: Arc<LivePartials>,
    key: ResourceKey,
    foreground: Arc<AtomicUsize>,
    retired: Arc<AtomicBool>,
    peers: Arc<OnceLock<Weak<TranscriptionResources<TranscriptionResource>>>>,
    shutdown_on_drop: bool,
}

struct InferenceOperation<'a> {
    manager: &'a TranscriptionResource,
    _execution: InferenceLease,
}

impl Drop for InferenceOperation<'_> {
    fn drop(&mut self) {
        self.manager
            .unload_immediately_under_lease("inference completion");
    }
}

impl Clone for TranscriptionResource {
    fn clone(&self) -> Self {
        Self {
            engine: Arc::clone(&self.engine),
            readiness: self.readiness.clone(),
            admission: Arc::clone(&self.admission),
            pending_engine_teardowns: Arc::clone(&self.pending_engine_teardowns),
            model_manager: Arc::clone(&self.model_manager),
            app_handle: self.app_handle.clone(),
            last_activity: Arc::clone(&self.last_activity),
            preloads: self.preloads.clone(),
            partials: self.partials.clone(),
            key: self.key,
            foreground: self.foreground.clone(),
            retired: self.retired.clone(),
            peers: self.peers.clone(),
            shutdown_on_drop: false,
        }
    }
}

impl TranscriptionResource {
    fn new(
        app_handle: &AppHandle,
        model_manager: Arc<ModelManager>,
        key: ResourceKey,
        foreground: Arc<AtomicUsize>,
        partials: Arc<LivePartials>,
        admission: Arc<InferenceAdmission>,
    ) -> Result<Self> {
        let readiness = Arc::new(EngineReadiness::default());
        Ok(Self {
            engine: Arc::new(Mutex::new(EngineSlot::with_readiness(readiness.clone()))),
            admission,
            pending_engine_teardowns: Arc::new((Mutex::new(0), Condvar::new())),
            model_manager,
            app_handle: app_handle.clone(),
            last_activity: Arc::new(AtomicU64::new(current_unix_millis())),
            preloads: Arc::new(ModelPreloads::with_readiness(readiness.clone())),
            readiness,
            partials,
            key,
            foreground,
            retired: Arc::new(AtomicBool::new(false)),
            peers: Arc::new(OnceLock::new()),
            shutdown_on_drop: true,
        })
    }

    /// Model status is a projection of foreground intent. Work on another
    /// resource, including native file transcription, cannot replace it.
    fn emit_model_state(&self, event: ModelStateEvent) {
        if self.foreground.load(Ordering::SeqCst) == self.key as usize {
            let _ = self.app_handle.emit("model-state-changed", event);
        }
    }

    /// Lock the engine mutex, recovering from poison if a previous transcription panicked.
    fn lock_engine(&self) -> MutexGuard<'_, EngineSlot<LoadedEngine>> {
        self.engine.lock().unwrap_or_else(|poisoned| {
            warn!("Engine mutex was poisoned by a previous panic, recovering");
            poisoned.into_inner()
        })
    }

    fn begin_inference(
        &self,
        priority: Priority,
        cancellation: &Cancellation,
    ) -> Result<InferenceOperation<'_>> {
        Ok(InferenceOperation {
            manager: self,
            _execution: self.admission.acquire_for_inference(
                priority,
                cancellation,
                Duration::from_secs(120),
            )?,
        })
    }

    fn wait_for_pending_engine_teardowns(&self) {
        let (pending_lock, pending_condvar) = self.pending_engine_teardowns.as_ref();
        let mut pending = pending_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while *pending > 0 {
            pending = pending_condvar
                .wait(pending)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    fn schedule_engine_teardown(&self, engine: LoadedEngine) {
        let teardown_state = Arc::clone(&self.pending_engine_teardowns);
        {
            let (pending_lock, _) = teardown_state.as_ref();
            let mut pending = pending_lock
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *pending += 1;
        }

        // Establish cleanup before spawning so an OS thread-creation failure
        // cannot leave shutdown waiting on a count that will never drain.
        let teardown_guard = EngineTeardownGuard {
            state: teardown_state,
        };
        let spawn = thread::Builder::new()
            .name("stt-teardown".into())
            .spawn(move || {
                let _teardown_guard = teardown_guard;
                let mut engine = engine;
                if let LoadedEngine::MlxAudioStt(mlx_engine) = &mut engine {
                    if let Err(error) = mlx_engine.release_and_unload_before_replacement() {
                        warn!("Failed to release unloaded mlx-audio model: {}", error);
                    }
                }
                drop(engine);
            });
        if let Err(error) = spawn {
            error!("Could not start engine teardown worker: {error}");
        }
    }

    /// Release long-lived transcription resources before native runtime
    /// finalizers run during application quit.
    pub(crate) fn close(&self) {
        self.admission.close();
        self.preloads.cancel_all();
        self.stop_partial_session_internal();
    }

    pub fn shutdown(&self) {
        self.close();
        self.admission.drain();
        self.wait_for_pending_engine_teardowns();

        let engine = self.lock_engine().remove();
        drop(engine);
    }

    fn stop_partial_session_internal(&self) {
        self.partials.stop(Some(self.key));
    }

    fn restore_engine(&self, engine: TakenEngine<LoadedEngine>) {
        let owned_session_ended = match &engine.engine {
            LoadedEngine::GemmaAudioStt(engine) => !engine.is_ready(),
            LoadedEngine::HiggsAudioStt(engine) => !engine.is_ready(),
            LoadedEngine::MlxAudioStt(engine) => !engine.is_ready(),
            _ => false,
        };
        if self.admission.is_closed() || owned_session_ended {
            let retired = self.lock_engine().remove();
            drop(retired);
            drop(engine);
            if owned_session_ended && !self.admission.is_closed() {
                self.emit_model_state(ModelStateEvent {
                    event_type: "unloaded".into(),
                    model_id: None,
                    model_name: None,
                    error: Some("The owned speech worker ended. Prepare the model again.".into()),
                });
            }
            return;
        }
        // A stale native handle is dropped after the slot lock is released.
        let result = self.lock_engine().restore(engine);
        if let Err(engine) = result {
            debug!("Discarding an engine from an obsolete preparation generation");
            drop(engine);
        }
    }

    fn create_loaded_engine(
        &self,
        model_id: &str,
        model_info: &ModelInfo,
        cancellation: &Cancellation,
    ) -> Result<LoadedEngine> {
        let load_error = |message: String| anyhow::anyhow!(message);

        let loaded_engine = match model_info.engine_type {
            EngineType::Whisper => {
                let model_path = self.model_manager.get_model_path(model_id)?;
                let params = WhisperLoadParams {
                    use_gpu: whisper_gpu_available(),
                    ..Default::default()
                };
                let engine = match WhisperEngine::load_with_params(&model_path, params.clone()) {
                    Ok(engine) => engine,
                    Err(err)
                        if params.use_gpu && is_metal_backend_load_failure(&err.to_string()) =>
                    {
                        warn!(
                            "Whisper Metal load failed for '{}', retrying on CPU: {}",
                            model_id, err
                        );
                        WhisperEngine::load_with_params(
                            &model_path,
                            WhisperLoadParams {
                                use_gpu: false,
                                ..params
                            },
                        )
                        .map_err(|cpu_err| {
                            load_error(format!(
                                "Failed to load whisper model {} with Metal ({}), then CPU fallback also failed: {}",
                                model_id, err, cpu_err
                            ))
                        })?
                    }
                    Err(err) => {
                        return Err(load_error(format!(
                            "Failed to load whisper model {}: {}",
                            model_id, err
                        )));
                    }
                };
                LoadedEngine::Whisper(engine)
            }
            EngineType::Parakeet => {
                let model_path = self.model_manager.get_model_path(model_id)?;
                let engine =
                    ParakeetModel::load(&model_path, &Quantization::Int8).map_err(|e| {
                        load_error(format!("Failed to load parakeet model {}: {}", model_id, e))
                    })?;
                LoadedEngine::Parakeet(engine)
            }
            EngineType::Moonshine => {
                let model_path = self.model_manager.get_model_path(model_id)?;
                let engine =
                    MoonshineModel::load(&model_path, MoonshineVariant::Base, &Quantization::FP32)
                        .map_err(|e| {
                            load_error(format!(
                                "Failed to load moonshine model {}: {}",
                                model_id, e
                            ))
                        })?;
                LoadedEngine::Moonshine(engine)
            }
            EngineType::MoonshineStreaming => {
                let model_path = self.model_manager.get_model_path(model_id)?;
                let engine =
                    StreamingModel::load(&model_path, 1, &Quantization::FP32).map_err(|e| {
                        load_error(format!(
                            "Failed to load moonshine streaming model {}: {}",
                            model_id, e
                        ))
                    })?;
                LoadedEngine::MoonshineStreaming(engine)
            }
            EngineType::SenseVoice => {
                let model_path = self.model_manager.get_model_path(model_id)?;
                let engine =
                    SenseVoiceModel::load(&model_path, &Quantization::Int8).map_err(|e| {
                        load_error(format!(
                            "Failed to load SenseVoice model {}: {}",
                            model_id, e
                        ))
                    })?;
                LoadedEngine::SenseVoice(engine)
            }
            EngineType::GigaAM => {
                let model_path = self.model_manager.get_model_path(model_id)?;
                let engine = GigaAMModel::load(&model_path, &Quantization::Int8).map_err(|e| {
                    load_error(format!("Failed to load gigaam model {}: {}", model_id, e))
                })?;
                LoadedEngine::GigaAM(engine)
            }
            EngineType::MlxAudioStt => {
                let sidecar = self
                    .app_handle
                    .try_state::<Arc<crate::sidecar::SidecarManager>>()
                    .ok_or_else(|| anyhow::anyhow!("SidecarManager is not available."))?;
                let model_source = self.model_manager.get_model_path(model_id)?;
                if !mlx_audio_stt_model_dir_is_runnable(model_id, &model_source) {
                    return Err(anyhow::anyhow!(
                        "Install the MLX model through Model Hub before preparation."
                    ));
                }
                let engine = sidecar
                    .prepare_mlx_stt_engine(
                        model_source.to_string_lossy().into_owned(),
                        self.admission.clone(),
                        if self.key == ResourceKey::MlxFile {
                            Lane::Background
                        } else {
                            Lane::Foreground
                        },
                        cancellation,
                    )
                    .map_err(anyhow::Error::msg)?;
                LoadedEngine::MlxAudioStt(engine)
            }
            EngineType::GemmaAudioStt => {
                let sidecar = self
                    .app_handle
                    .try_state::<Arc<crate::sidecar::SidecarManager>>()
                    .ok_or_else(|| anyhow::anyhow!("SidecarManager is not available."))?;
                let source = self
                    .model_manager
                    .get_model_path(model_id)?
                    .to_string_lossy()
                    .into_owned();
                LoadedEngine::GemmaAudioStt(
                    sidecar
                        .prepare_gemma_stt_engine(
                            source,
                            model_id,
                            self.admission.clone(),
                            cancellation,
                        )
                        .map_err(anyhow::Error::msg)?,
                )
            }
            EngineType::HiggsAudioStt => {
                let sidecar = self
                    .app_handle
                    .try_state::<Arc<crate::sidecar::SidecarManager>>()
                    .ok_or_else(|| anyhow::anyhow!("SidecarManager is not available."))?;
                let source = self
                    .model_manager
                    .get_model_path(model_id)?
                    .to_string_lossy()
                    .to_string();
                LoadedEngine::HiggsAudioStt(
                    sidecar
                        .prepare_higgs_stt_engine(
                            source,
                            model_id,
                            self.admission.clone(),
                            cancellation,
                        )
                        .map_err(anyhow::Error::msg)?,
                )
            }
            EngineType::AppleSpeech => {
                LoadedEngine::AppleSpeech(AppleSpeechEngine::new(AppleSpeechMode::Offline)?)
            }
            EngineType::AppleSpeechStreaming => LoadedEngine::AppleSpeechStreaming(
                AppleSpeechEngine::new(AppleSpeechMode::Progressive)?,
            ),
        };

        Ok(loaded_engine)
    }

    /// Run the engine and return ONLY the final post-processed text.
    ///
    /// This is the dictation hot path — it must stay free of any extra
    /// allocations (e.g. segments) so per-recording latency does not change.
    /// File transcription that needs SRT/WebVTT calls
    /// `transcribe_with_loaded_engine_segments` instead.
    fn transcribe_with_loaded_engine(
        &self,
        engine: &mut LoadedEngine,
        audio: &[f32],
        settings: &AppSettings,
        hints: Option<&crate::context_hints::AsrContextHints>,
        cancellation: &Cancellation,
    ) -> Result<String> {
        self.transcribe_with_loaded_engine_inner(
            engine,
            audio,
            settings,
            SegmentCollection::None,
            hints,
            InferenceControl {
                cancellation: Some(cancellation),
                priority: Priority::Dictation,
                text_policy: TranscriptionTextPolicy::Dictation,
                partial: true,
            },
        )
        .map(|(text, _)| text)
    }

    /// Same as `transcribe_with_loaded_engine` but ALSO returns timed
    /// segments when the underlying engine produced any. Engines that do
    /// not expose timestamps return
    /// an empty `Vec`, in which case callers should fall back to text-only
    /// export with a UI hint.
    fn transcribe_with_loaded_engine_segments(
        &self,
        engine: &mut LoadedEngine,
        audio: &[f32],
        settings: &AppSettings,
        text_policy: TranscriptionTextPolicy,
        cancellation: &Cancellation,
    ) -> Result<(String, Vec<TimedSegment>)> {
        self.transcribe_with_loaded_engine_inner(
            engine,
            audio,
            settings,
            SegmentCollection::All,
            None,
            InferenceControl {
                cancellation: Some(cancellation),
                priority: Priority::Background,
                text_policy,
                partial: false,
            },
        )
    }

    fn transcribe_with_loaded_engine_inner(
        &self,
        engine: &mut LoadedEngine,
        audio: &[f32],
        settings: &AppSettings,
        segment_collection: SegmentCollection,
        hints: Option<&crate::context_hints::AsrContextHints>,
        control: InferenceControl<'_>,
    ) -> Result<(String, Vec<TimedSegment>)> {
        // Helper to convert engine-side `TranscriptionSegment` (seconds)
        // to our shared `TimedSegment` (milliseconds). When the caller did
        // not request segments, returns an empty Vec so we never allocate
        // on the hot path.
        let convert_segments = |text: &str,
                                segs: Option<Vec<transcribe_rs::TranscriptionSegment>>|
         -> Vec<TimedSegment> {
            if !segment_collection.needs_segments(text) {
                return Vec::new();
            }
            segs.unwrap_or_default()
                .into_iter()
                .map(|s| TimedSegment::from_seconds(s.start, s.end, s.text))
                .collect()
        };

        let (result, segments) = match engine {
            LoadedEngine::Whisper(whisper_engine) => {
                let whisper_language = if settings.selected_language == "auto" {
                    None
                } else {
                    let normalized = if settings.selected_language == "zh-Hans"
                        || settings.selected_language == "zh-Hant"
                    {
                        "zh".to_string()
                    } else {
                        settings.selected_language.clone()
                    };
                    Some(normalized)
                };

                let whisper_translate_to_english = settings.translation_output_mode
                    == crate::settings::TranslationOutputMode::Translated
                    && settings.translation_target_language == "en"
                    && matches!(
                        settings.translation_route_preference,
                        crate::settings::TranslationRoutePreference::Auto
                            | crate::settings::TranslationRoutePreference::WhisperEnglish
                    );

                let initial_prompt = hints.and_then(|h| h.format_initial_prompt());
                let params = WhisperInferenceParams {
                    language: whisper_language,
                    translate: whisper_translate_to_english,
                    initial_prompt,
                    ..Default::default()
                };

                let r = whisper_engine
                    .transcribe_with(audio, &params)
                    .map_err(|e| anyhow::anyhow!("Whisper transcription failed: {}", e))?;
                let segs = convert_segments(&r.text, r.segments);
                (r.text, segs)
            }
            LoadedEngine::Parakeet(parakeet_engine) => {
                let params = ParakeetParams {
                    timestamp_granularity: Some(TimestampGranularity::Segment),
                    ..Default::default()
                };
                let r = parakeet_engine
                    .transcribe_with(audio, &params)
                    .map_err(|e| anyhow::anyhow!("Parakeet transcription failed: {}", e))?;
                let segs = convert_segments(&r.text, r.segments);
                (r.text, segs)
            }
            LoadedEngine::Moonshine(moonshine_engine) => {
                let r = moonshine_engine
                    .transcribe(audio, &TranscribeOptions::default())
                    .map_err(|e| anyhow::anyhow!("Moonshine transcription failed: {}", e))?;
                let segs = convert_segments(&r.text, r.segments);
                (r.text, segs)
            }
            LoadedEngine::MoonshineStreaming(streaming_engine) => {
                let params = MoonshineStreamingParams::default();
                let r = streaming_engine
                    .transcribe_with(audio, &params)
                    .map_err(|e| {
                        anyhow::anyhow!("Moonshine streaming transcription failed: {}", e)
                    })?;
                let segs = convert_segments(&r.text, r.segments);
                (r.text, segs)
            }
            LoadedEngine::SenseVoice(sense_voice_engine) => {
                let language = match settings.selected_language.as_str() {
                    "zh" | "zh-Hans" | "zh-Hant" => Some("zh".to_string()),
                    "en" | "ja" | "ko" | "yue" => Some(settings.selected_language.clone()),
                    _ => None,
                };
                let params = SenseVoiceParams {
                    language,
                    use_itn: Some(true),
                };
                let r = sense_voice_engine
                    .transcribe_with(audio, &params)
                    .map_err(|e| anyhow::anyhow!("SenseVoice transcription failed: {}", e))?;
                let segs = convert_segments(&r.text, r.segments);
                (r.text, segs)
            }
            LoadedEngine::GigaAM(gigaam_engine) => {
                let r = gigaam_engine
                    .transcribe(audio, &TranscribeOptions::default())
                    .map_err(|e| anyhow::anyhow!("GigaAM transcription failed: {}", e))?;
                let segs = convert_segments(&r.text, r.segments);
                (r.text, segs)
            }
            LoadedEngine::MlxAudioStt(mlx_engine) => {
                let cancellation = control.cancellation.ok_or_else(|| {
                    anyhow::anyhow!("MLX requires an owned transcription request.")
                })?;
                let r = if control.partial {
                    mlx_engine.transcribe_partial(audio, 16_000, cancellation)
                } else {
                    mlx_engine.transcribe_with_segments(
                        audio,
                        16_000,
                        cancellation,
                        control.priority == Priority::Background,
                        control.text_policy,
                        segment_collection.needs_segments(""),
                    )
                }
                .map_err(anyhow::Error::msg)?;
                (r.text, r.segments)
            }
            LoadedEngine::GemmaAudioStt(gemma_engine) => {
                let cancellation = control.cancellation.ok_or_else(|| {
                    anyhow::anyhow!("Gemma requires an owned transcription request.")
                })?;
                let r = if control.partial {
                    gemma_engine.transcribe_partial(audio, 16_000, cancellation)
                } else {
                    gemma_engine.transcribe(
                        audio,
                        16_000,
                        cancellation,
                        control.priority == Priority::Background,
                    )
                }
                .map_err(anyhow::Error::msg)?;
                let segs = convert_segments(&r.text, None);
                (r.text, segs)
            }
            LoadedEngine::HiggsAudioStt(higgs_engine) => {
                let cancellation = control.cancellation.ok_or_else(|| {
                    anyhow::anyhow!("Higgs requires an owned transcription request.")
                })?;
                let r = if control.partial {
                    higgs_engine.transcribe_partial(audio, 16_000, cancellation)
                } else {
                    higgs_engine.transcribe_with_policy(
                        audio,
                        16_000,
                        cancellation,
                        control.priority == Priority::Background,
                        control.text_policy,
                    )
                }
                .map_err(anyhow::Error::msg)?;
                let segs = convert_segments(&r.text, None);
                (r.text, segs)
            }
            LoadedEngine::AppleSpeech(apple_engine)
            | LoadedEngine::AppleSpeechStreaming(apple_engine) => {
                let language = if settings.selected_language == "auto" {
                    None
                } else {
                    Some(settings.selected_language.as_str())
                };
                apple_engine
                    .transcribe(audio, 16_000, language)
                    .map_err(|e| anyhow::anyhow!("Apple Speech transcription failed: {}", e))?
            }
        };

        let text = match control.text_policy {
            TranscriptionTextPolicy::Dictation => {
                Self::clean_transcription_output(result, settings)
            }
            TranscriptionTextPolicy::ProviderText => result,
        };
        Ok((text, segments))
    }

    fn clean_transcription_output(result: String, settings: &AppSettings) -> String {
        let corrected_result = if !settings.custom_words.is_empty() {
            apply_custom_words(
                &result,
                &settings.custom_words,
                settings.word_correction_threshold,
            )
        } else {
            result
        };

        let filter_language = match settings.selected_language.as_str() {
            "auto" => "auto",
            "zh-Hans" | "zh-Hant" => "zh",
            lang => lang,
        };

        filter_transcription_output(
            &corrected_result,
            filter_language,
            &settings.custom_filler_words,
        )
    }

    fn transcribe_partial_snapshot(
        &self,
        engine: &mut LoadedEngine,
        audio: Vec<f32>,
        settings: &AppSettings,
        cancellation: &Cancellation,
    ) -> PartialTranscriptionOutcome {
        match catch_unwind(AssertUnwindSafe(|| {
            self.transcribe_with_loaded_engine(engine, &audio, settings, None, cancellation)
        })) {
            Ok(Ok(text)) => PartialTranscriptionOutcome::Success(text),
            Ok(Err(err)) => PartialTranscriptionOutcome::Error(err),
            Err(panic_payload) => {
                let panic_msg = if let Some(s) = panic_payload.downcast_ref::<&str>() {
                    s.to_string()
                } else if let Some(s) = panic_payload.downcast_ref::<String>() {
                    s.clone()
                } else {
                    "unknown panic".to_string()
                };
                PartialTranscriptionOutcome::Panicked(panic_msg)
            }
        }
    }

    fn run_partial_provider(
        &self,
        generation: u64,
        binding_id: String,
        config: PartialProviderConfig,
        settings: Arc<AppSettings>,
        cancel: Arc<Cancellation>,
        recording_manager: Arc<AudioRecordingManager>,
    ) {
        let mut last_snapshot_len = 0usize;
        let mut last_emitted = String::new();

        while !cancel.is_cancelled()
            && !self.admission.is_closed()
            && self.partials.generation_is_current(generation)
        {
            thread::sleep(config.interval);

            if cancel.is_cancelled()
                || self.admission.is_closed()
                || !self.partials.generation_is_current(generation)
                || self.admission.dictation_pending()
            {
                break;
            }

            // The snapshot is bounded at the recorder so each poll copies at
            // most `max_samples` (the window the engine sees anyway) instead
            // of the whole recording — full-buffer clones every few hundred
            // milliseconds grow O(recording length) and thrash memory on long
            // takes. `total_samples` still reports the full buffer length so
            // growth detection keeps working once the cap is hit.
            let Some(snapshot) = recording_manager.snapshot_recording(config.max_samples) else {
                break;
            };
            let snapshot_len = snapshot.total_samples;
            let growth = snapshot_len.saturating_sub(last_snapshot_len);
            if snapshot_len < config.min_samples || growth < config.min_growth {
                continue;
            }
            last_snapshot_len = snapshot_len;

            let partial_audio = snapshot.samples;

            // Reuse the already-warmed main engine. Partials only proceed when
            // the engine is immediately available; a pending final transcription
            // must never queue behind fresh partial work.
            let partial_text = {
                let Some(_inference_lease) = self.admission.try_partial() else {
                    continue;
                };

                if cancel.is_cancelled()
                    || !self.partials.generation_is_current(generation)
                    || self.admission.dictation_pending()
                {
                    break;
                }

                let mut engine_guard = self.lock_engine();
                let Some(mut engine) = engine_guard.take(settings.selected_model.trim()) else {
                    // Cold preparation can finish between subsequent polls.
                    continue;
                };
                drop(engine_guard);

                let inference_result = self.transcribe_partial_snapshot(
                    &mut engine.engine,
                    partial_audio,
                    &settings,
                    &cancel,
                );

                match inference_result {
                    PartialTranscriptionOutcome::Success(text) => {
                        self.restore_engine(engine);
                        text
                    }
                    PartialTranscriptionOutcome::Error(err) => {
                        self.restore_engine(engine);
                        warn!(
                            "Partial transcription failed for binding {}: {}",
                            binding_id, err
                        );
                        continue;
                    }
                    PartialTranscriptionOutcome::Panicked(panic_msg) => {
                        let retired = self.lock_engine().remove();
                        drop(retired);
                        self.emit_model_state(ModelStateEvent {
                            event_type: "unloaded".to_string(),
                            model_id: None,
                            model_name: None,
                            error: Some(format!(
                                "Partial transcription engine panicked: {}",
                                panic_msg
                            )),
                        });
                        warn!(
                            "Partial transcription engine panicked for binding {}; model has been unloaded: {}",
                            binding_id, panic_msg
                        );
                        break;
                    }
                }
            };

            if cancel.is_cancelled()
                || self.admission.is_closed()
                || !self.partials.generation_is_current(generation)
            {
                break;
            }

            let trimmed = partial_text.trim();
            if trimmed.is_empty() || trimmed == last_emitted {
                continue;
            }

            last_emitted = trimmed.to_string();
            crate::overlay::emit_partial_transcription(&self.app_handle, trimmed);
        }
        if cancel.is_cancelled() {
            self.maybe_unload_immediately("partial cancellation");
        }
    }

    fn run_mlx_realtime_provider(
        &self,
        binding_id: String,
        model_id: String,
        model_source: String,
        cancel: Arc<Cancellation>,
        command_rx: mpsc::Receiver<RealtimeCommand>,
        recording_manager: Arc<AudioRecordingManager>,
    ) {
        let outcome = (|| -> Result<()> {
            let _inference_operation = self.begin_inference(Priority::Dictation, &cancel)?;

            // Keep the requested model and persistent decoder stable through
            // socket completion. Model mutations queue behind this lease;
            // cancelling the recording does not release running native work.
            if cancel.is_cancelled() || self.admission.is_closed() {
                return Ok(());
            }
            // Reuse the existing warm readiness lock; no added health probe,
            // lifecycle lock, model load or executor is on the streaming path.
            let cached_session = {
                let slot = self.lock_engine();
                match slot.prepared(&model_id) {
                    Some(LoadedEngine::MlxAudioStt(engine)) if engine.is_ready() => {
                        Some(engine.realtime_session())
                    }
                    _ => None,
                }
            };
            let mut realtime_session = if let Some(session) = cached_session {
                session
            } else {
                self.load_model_under_lease(&model_id, &cancel, Priority::Dictation, None)?;
                let slot = self.lock_engine();
                match slot.prepared(&model_id) {
                    Some(LoadedEngine::MlxAudioStt(engine)) if engine.is_ready() => {
                        engine.realtime_session()
                    }
                    _ => {
                        return Err(anyhow::anyhow!(
                            "The owned MLX model is not ready for streaming."
                        ))
                    }
                }
            };
            let request = realtime_session.request().map_err(anyhow::Error::msg)?;
            let (mut socket, _) = tungstenite::connect(request)
                .map_err(|err| anyhow::anyhow!("Failed to connect owned realtime STT: {err}"))?;
            set_mlx_realtime_read_timeout(&mut socket, Duration::from_secs(90))?;
            match socket.get_mut() {
                tungstenite::stream::MaybeTlsStream::Plain(stream) => {
                    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
                }
                _ => anyhow::bail!("An owned MLX decoder must use its local session."),
            }

            let mut accumulated = String::new();
            let initial = socket
                .read()
                .map_err(|err| anyhow::anyhow!("Realtime STT did not become ready: {err}"))?;
            process_mlx_realtime_message(
                initial,
                &mut accumulated,
                &cancel,
                realtime_session.lease_id(),
                |text| crate::overlay::emit_partial_transcription(&self.app_handle, text),
            )?;

            send_mlx_realtime_json(
                &mut socket,
                serde_json::json!({
                    "type": "session.update",
                    "session": {
                        "model": model_source,
                        "audio": {
                            "input": {
                                "format": {"type": "audio/pcm", "rate": 16000},
                                "transcription": {"model": model_source},
                                "turn_detection": null
                            }
                        }
                    }
                }),
            )?;
            set_mlx_realtime_read_timeout(&mut socket, Duration::from_millis(10))?;
            let _ = drain_mlx_realtime_messages(
                &self.app_handle,
                &mut socket,
                &mut accumulated,
                &cancel,
                realtime_session.lease_id(),
            )?;

            let mut sent_samples = 0usize;
            const REALTIME_SNAPSHOT_SAMPLES: usize = 64_000;
            loop {
                if cancel.is_cancelled() || self.admission.is_closed() {
                    realtime_session.cancel(&mut socket)?;
                    return Ok(());
                }

                match command_rx.recv_timeout(Duration::from_millis(250)) {
                    Ok(RealtimeCommand::Cancel) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                        realtime_session.cancel(&mut socket)?;
                        return Ok(());
                    }
                    Ok(RealtimeCommand::Finalize { audio, response_tx }) => {
                        let finalize_started = std::time::Instant::now();
                        let remaining_start = sent_samples.min(audio.len());
                        let final_result = (|| -> Result<String> {
                            send_mlx_realtime_audio(
                                &mut socket,
                                &audio[remaining_start..],
                                &cancel,
                            )?;
                            send_mlx_realtime_json(
                                &mut socket,
                                serde_json::json!({"type": "input_audio_buffer.commit"}),
                            )?;
                            set_mlx_realtime_read_timeout(&mut socket, Duration::from_millis(50))?;
                            let deadline = std::time::Instant::now() + Duration::from_secs(90);
                            loop {
                                if cancel.is_cancelled() || self.admission.is_closed() {
                                    realtime_session.cancel(&mut socket)?;
                                    anyhow::bail!("Realtime STT finalization was cancelled.");
                                }
                                if std::time::Instant::now() >= deadline {
                                    anyhow::bail!(
                                        "Realtime STT finalization did not complete in time."
                                    );
                                }
                                let message = match socket.read() {
                                    Ok(message) => message,
                                    Err(tungstenite::Error::Io(error))
                                        if matches!(
                                            error.kind(),
                                            std::io::ErrorKind::WouldBlock
                                                | std::io::ErrorKind::TimedOut
                                        ) =>
                                    {
                                        continue
                                    }
                                    Err(error) => anyhow::bail!(
                                        "Realtime STT finalization did not complete: {error}"
                                    ),
                                };
                                if let Some(final_text) = process_mlx_realtime_message(
                                    message,
                                    &mut accumulated,
                                    &cancel,
                                    realtime_session.lease_id(),
                                    |text| {
                                        crate::overlay::emit_partial_transcription(
                                            &self.app_handle,
                                            text,
                                        )
                                    },
                                )? {
                                    realtime_session.confirm_drained();
                                    return Ok(final_text);
                                }
                            }
                        })();
                        info!(
                            "Realtime STT finalized model '{}' in {}ms",
                            model_id,
                            finalize_started.elapsed().as_millis()
                        );
                        let response = final_result.map_err(|err| err.to_string());
                        let _ = response_tx.send(response);
                        let _ = socket.close(None);
                        return Ok(());
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        let Some(mut snapshot) =
                            recording_manager.snapshot_recording(Some(REALTIME_SNAPSHOT_SAMPLES))
                        else {
                            continue;
                        };
                        if snapshot.total_samples <= sent_samples {
                            continue;
                        }

                        let mut snapshot_start = snapshot
                            .total_samples
                            .saturating_sub(snapshot.samples.len());
                        if sent_samples < snapshot_start {
                            // Usually the fixed four-second window makes each
                            // poll cheap. If inference stalls longer, take one
                            // catch-up snapshot large enough to preserve every
                            // unsent sample instead of silently creating a hole
                            // in the persistent decoder's audio stream.
                            let catch_up_samples =
                                snapshot.total_samples.saturating_sub(sent_samples);
                            if let Some(catch_up) =
                                recording_manager.snapshot_recording(Some(catch_up_samples))
                            {
                                snapshot = catch_up;
                                snapshot_start = snapshot
                                    .total_samples
                                    .saturating_sub(snapshot.samples.len());
                            }
                            if sent_samples < snapshot_start {
                                warn!(
                                    "Realtime STT catch-up snapshot raced recording growth; deferring {} samples to the lossless final append",
                                    snapshot_start - sent_samples
                                );
                                continue;
                            }
                        }
                        let offset = sent_samples.saturating_sub(snapshot_start);
                        send_mlx_realtime_audio(&mut socket, &snapshot.samples[offset..], &cancel)?;
                        sent_samples = snapshot.total_samples;
                        set_mlx_realtime_read_timeout(&mut socket, Duration::from_millis(10))?;
                        let _ = drain_mlx_realtime_messages(
                            &self.app_handle,
                            &mut socket,
                            &mut accumulated,
                            &cancel,
                            realtime_session.lease_id(),
                        )?;
                    }
                }
            }
        })();

        if let Err(err) = outcome {
            if cancel.is_cancelled() || self.admission.is_closed() {
                debug!(
                    "Realtime STT stopped for binding {} and model {}",
                    binding_id, model_id
                );
            } else {
                warn!(
                    "Realtime STT provider failed for binding {} and model {}: {}. Final transcription will fall back to batch mode.",
                    binding_id, model_id, err
                );
            }
        }
    }

    pub fn finish_partial_provider(
        &self,
        session_id: u64,
        binding_id: &str,
        model_id: &str,
        audio: Arc<Vec<f32>>,
    ) -> Option<(String, u64)> {
        let session = self
            .partials
            .take_for(self.key, session_id, binding_id, model_id)?;

        let Some(realtime) = session.realtime else {
            session.cancel.cancel();
            return None;
        };
        let finalize_started = std::time::Instant::now();
        let (response_tx, response_rx) = mpsc::channel();
        if realtime
            .command_tx
            .send(RealtimeCommand::Finalize { audio, response_tx })
            .is_err()
        {
            session.cancel.cancel();
            return None;
        }

        let result = match response_rx.recv_timeout(Duration::from_secs(120)) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                session.cancel.cancel();
                let _ = realtime.command_tx.send(RealtimeCommand::Cancel);
                warn!(
                    "Realtime STT finalization timed out; cancelling its decoder and preserving audio for recovery"
                );
                return None;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                session.cancel.cancel();
                warn!("Realtime STT finalization worker disconnected");
                return None;
            }
        };
        session.cancel.cancel();
        match result {
            Ok(text) => Some((text, finalize_started.elapsed().as_millis() as u64)),
            Err(err) => {
                warn!("Realtime STT finalization failed: {err}");
                None
            }
        }
    }

    pub fn is_model_loaded(&self) -> bool {
        self.lock_engine().is_loaded()
    }

    pub fn supports_asr_context_hints(&self, model_id: &str) -> bool {
        self.model_manager
            .get_model_info(model_id)
            .is_some_and(|model| matches!(model.engine_type, EngineType::Whisper))
    }

    pub(crate) fn start_partial_provider(
        &self,
        binding_id: &str,
        settings: Arc<AppSettings>,
        session: Arc<crate::actions::session::DictationSession>,
        recording_manager: Arc<AudioRecordingManager>,
    ) {
        if !session.is_recording() {
            return;
        }
        let model_id = settings.selected_model.trim().to_string();
        if model_id.is_empty() {
            return;
        }

        let Some(model_info) = self.model_manager.get_model_info(&model_id) else {
            debug!(
                "Skipping partial transcription for binding {} because model {} is unknown",
                binding_id, model_id
            );
            return;
        };

        let use_mlx_realtime = matches!(model_info.engine_type, EngineType::MlxAudioStt)
            && supports_persistent_mlx_streaming(&model_id);
        if !supports_live_partial_provider(&model_info) && !use_mlx_realtime {
            debug!(
                "Skipping partial transcription for binding {} because model {} does not expose a persistent streaming session",
                binding_id, model_id
            );
            return;
        }

        let cancel = Arc::new(Cancellation::default());
        let child = Arc::downgrade(&cancel);
        let parent_registration = session.cancellation.subscribe(move || {
            if let Some(child) = child.upgrade() {
                child.cancel();
            }
        });

        if use_mlx_realtime {
            let model_source = self
                .model_manager
                .get_model_path(&model_id)
                .ok()
                .filter(|path| mlx_audio_stt_model_dir_is_runnable(&model_id, path))
                .map(|path| path.to_string_lossy().to_string());
            let Some(model_source) = model_source else {
                warn!(
                    "Skipping realtime STT for {} because no runnable model source was found",
                    model_id
                );
                return;
            };
            let (command_tx, command_rx) = mpsc::channel();
            let mut active = self
                .partials
                .session
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !session.is_recording() {
                return;
            }
            let generation = self.partials.next_generation();
            *active = Some(PartialProviderSession {
                resource: self.key,
                session_id: session.id(),
                model_id: model_id.clone(),
                generation,
                binding_id: binding_id.to_string(),
                cancel: Arc::clone(&cancel),
                realtime: Some(RealtimePartialHandle { command_tx }),
            });

            drop(active);
            let manager = self.clone();
            let binding_id = binding_id.to_string();
            thread::spawn(move || {
                let _parent_registration = parent_registration;
                manager.run_mlx_realtime_provider(
                    binding_id,
                    model_id,
                    model_source,
                    cancel,
                    command_rx,
                    recording_manager,
                );
            });
            return;
        }

        let config = partial_provider_config_for_model(&model_id);
        let mut active = self
            .partials
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !session.is_recording() {
            return;
        }
        let generation = self.partials.next_generation();
        *active = Some(PartialProviderSession {
            resource: self.key,
            session_id: session.id(),
            model_id,
            generation,
            binding_id: binding_id.to_string(),
            cancel: Arc::clone(&cancel),
            realtime: None,
        });

        drop(active);

        let manager = self.clone();
        let binding_id = binding_id.to_string();
        thread::spawn(move || {
            let _parent_registration = parent_registration;
            if cancel.is_cancelled() {
                return;
            }

            manager.run_partial_provider(
                generation,
                binding_id,
                config,
                settings,
                cancel,
                recording_manager,
            );
        });
    }

    pub(crate) fn unload_model(&self, cancellation: &Cancellation) -> Result<()> {
        let _execution = self.admission.acquire(Priority::Background, cancellation)?;
        self.preloads.cancel_all();
        self.unload_model_under_lease()?;
        // Explicit cache mutations finish their owned teardown before another
        // request reuses the resource. Immediate post-ASR eviction still uses
        // the private deferred path and adds no stop-to-output wait.
        self.wait_for_pending_engine_teardowns();
        Ok(())
    }

    fn unload_model_under_lease(&self) -> Result<()> {
        let unload_start = std::time::Instant::now();
        debug!("Starting to unload model");
        self.stop_partial_session_internal();

        let unloaded_engine = {
            let mut engine = self.lock_engine();
            engine.remove()
        };

        // Emit unloaded event
        self.emit_model_state(ModelStateEvent {
            event_type: "unloaded".to_string(),
            model_id: None,
            model_name: None,
            error: None,
        });

        // Engine teardown can release large Metal/MLX allocations. Keep that
        // work off stop-to-paste when the immediate-unload policy is selected.
        if let Some(engine) = unloaded_engine {
            self.schedule_engine_teardown(engine);
        }

        let unload_duration = unload_start.elapsed();
        debug!(
            "Model unloaded manually (took {}ms)",
            unload_duration.as_millis()
        );
        Ok(())
    }

    /// Unloads the model immediately if the setting is enabled and the model is loaded
    pub fn maybe_unload_immediately(&self, context: &str) {
        if let Some(_maintenance) = self.admission.try_background() {
            self.unload_immediately_under_lease(context);
        } else {
            self.admission.request_idle_maintenance();
        }
    }

    fn unload_immediately_under_lease(&self, context: &str) {
        if self.foreground.load(Ordering::SeqCst) != self.key as usize
            && self.retired.load(Ordering::SeqCst)
        {
            if let Err(error) = self.unload_model_under_lease() {
                warn!("Failed to retire model: {error}");
            }
            return;
        }
        let settings = get_settings(&self.app_handle);
        if settings.model_unload_timeout == ModelUnloadTimeout::Immediately
            && self.is_model_loaded()
        {
            info!("Immediately unloading model after {}", context);
            if let Err(e) = self.unload_model_under_lease() {
                warn!("Failed to immediately unload model: {}", e);
            }
        }
    }

    fn retire_if_idle(&self, wait: bool) {
        if !self.retired.load(Ordering::SeqCst)
            || self.foreground.load(Ordering::SeqCst) == self.key as usize
        {
            return;
        }
        let Some(_lease) = self.admission.try_background() else {
            return;
        };
        if self.foreground.load(Ordering::SeqCst) != self.key as usize
            && self.retired.load(Ordering::SeqCst)
        {
            self.preloads.cancel_all();
            if self.is_model_loaded() {
                if let Err(error) = self.unload_model_under_lease() {
                    warn!("Failed to retire model: {error}");
                }
            }
            if wait {
                self.wait_for_pending_engine_teardowns();
            }
            // Retain the retirement request through deferred teardown. A cold
            // foreground replacement must observe that owned work even if
            // the idle watcher already removed the old cache slot. This check
            // runs only in idle/cold maintenance; inference completion adds no
            // teardown wait or extra lock.
            let (pending, _) = self.pending_engine_teardowns.as_ref();
            if *pending.lock().unwrap_or_else(|e| e.into_inner()) == 0 {
                self.retired.store(false, Ordering::SeqCst);
            }
        }
    }

    fn load_model_under_lease(
        &self,
        model_id: &str,
        cancellation: &Cancellation,
        priority: Priority,
        preparation_ticket: Option<&Preparation>,
    ) -> Result<()> {
        self.admission.check(cancellation)?;
        if self.model_is_ready(model_id) {
            if let Some(ticket) = preparation_ticket {
                ticket.succeeded();
            }
            return Ok(());
        }
        let owned_ticket = preparation_ticket
            .is_none()
            .then(|| self.readiness.begin(model_id));
        let ticket = preparation_ticket.or(owned_ticket.as_ref()).unwrap();
        let preparation = if priority == Priority::Background {
            Some(
                crate::model_preparation::BackgroundPreparation::start(
                    self.admission.clone(),
                    cancellation,
                )
                .map_err(|error| {
                    ticket.failed(error.clone());
                    self.emit_model_state(ModelStateEvent {
                        event_type: "loading_failed".into(),
                        model_id: Some(model_id.to_string()),
                        model_name: None,
                        error: Some(error.clone()),
                    });
                    anyhow::Error::msg(error)
                })?,
            )
        } else {
            None
        };
        let child = preparation
            .as_ref()
            .map(crate::model_preparation::BackgroundPreparation::token);
        let cancellation = child.as_deref().unwrap_or(cancellation);
        self.admission.check(cancellation)?;
        self.emit_model_state(ModelStateEvent {
            event_type: "loading_started".into(),
            model_id: Some(model_id.to_string()),
            model_name: None,
            error: None,
        });
        let result = catch_unwind(AssertUnwindSafe(|| {
            self.replace_engine_under_lease(model_id, cancellation)
        }))
        .unwrap_or_else(|panic| {
            let message = panic
                .downcast_ref::<&str>()
                .map(|s| (*s).to_string())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown panic".into());
            Err(anyhow::anyhow!("Model preparation panicked: {message}"))
        });
        if let Err(error) = result.as_ref() {
            if cancellation.is_cancelled() || self.admission.is_closed() {
                ticket.cancelled();
                let (loaded, current) = self.model_snapshot();
                self.emit_model_state(ModelStateEvent {
                    event_type: if loaded {
                        "loading_completed"
                    } else {
                        "unloaded"
                    }
                    .into(),
                    model_id: current,
                    model_name: None,
                    error: None,
                });
            } else {
                ticket.failed(error.to_string());
                self.emit_model_state(ModelStateEvent {
                    event_type: "loading_failed".into(),
                    model_id: Some(model_id.to_string()),
                    model_name: None,
                    error: Some(error.to_string()),
                });
            }
        } else {
            ticket.succeeded();
        }
        result
    }

    fn replace_engine_under_lease(
        &self,
        model_id: &str,
        cancellation: &Cancellation,
    ) -> Result<()> {
        let load_start = std::time::Instant::now();
        let model_info = self
            .model_manager
            .get_model_info(model_id)
            .ok_or_else(|| anyhow::anyhow!("Model not found: {}", model_id))?;

        if !model_is_available(&model_info) {
            return Err(anyhow::anyhow!("Model not downloaded"));
        }
        self.wait_for_pending_engine_teardowns();
        self.admission.check(cancellation)?;

        // Drop any previously loaded engine BEFORE creating the replacement so
        // two models are never resident at once. Large engines hold multiple GB
        // of RAM/VRAM each; loading the new one alongside the old spikes memory
        // and makes Metal allocations fail, silently downgrading Whisper to the
        // CPU fallback. Keeping the old engine on load failure has no value
        // either: every call path keys off the selected model and reloads on
        // mismatch, so a stale engine never serves another request.
        let mut previous_engine = self.lock_engine().remove();

        if let Some(LoadedEngine::MlxAudioStt(engine)) = previous_engine.as_mut() {
            if let Err(error) = engine.release_and_unload_before_replacement() {
                let message = format!(
                    "Failed to release the previous mlx-audio model before loading '{}': {}",
                    model_id, error
                );
                return Err(anyhow::anyhow!(message));
            }
        }
        if let Some(LoadedEngine::GemmaAudioStt(engine)) = previous_engine.as_mut() {
            engine
                .release_and_unload_before_replacement()
                .map_err(anyhow::Error::msg)?;
        }
        if let Some(LoadedEngine::HiggsAudioStt(engine)) = previous_engine.as_mut() {
            engine
                .release_and_unload_before_replacement()
                .map_err(anyhow::Error::msg)?;
        }
        // Native engines must also finish releasing unified memory before the
        // replacement allocates its weights. This is a cold model-switch path,
        // never the recording/paste hot path.
        drop(previous_engine);

        if let Some(peers) = self.peers.get().and_then(Weak::upgrade) {
            for peer in peers.all() {
                if peer.key != self.key {
                    peer.retire_if_idle(true);
                }
            }
        }
        let loaded_engine = self.create_loaded_engine(model_id, &model_info, cancellation)?;

        // A cancelled or closed request drains native creation but cannot
        // activate its engine after cancellation/shutdown.
        self.admission.check(cancellation)?;

        let alive = match &loaded_engine {
            LoadedEngine::MlxAudioStt(engine) => Some(engine.readiness_signal()),
            LoadedEngine::GemmaAudioStt(engine) => Some(engine.readiness_signal()),
            LoadedEngine::HiggsAudioStt(engine) => Some(engine.readiness_signal()),
            _ => None,
        };
        self.lock_engine()
            .activate_observed(model_id.to_string(), loaded_engine, alive);

        // Emit loading completed event
        self.emit_model_state(ModelStateEvent {
            event_type: "loading_completed".to_string(),
            model_id: Some(model_id.to_string()),
            model_name: Some(model_info.name.clone()),
            error: None,
        });

        let load_duration = load_start.elapsed();
        debug!(
            "Successfully loaded transcription model: {} (took {}ms)",
            model_id,
            load_duration.as_millis()
        );
        Ok(())
    }

    pub(crate) fn load_model(&self, model_id: &str, cancellation: &Cancellation) -> Result<()> {
        self.admission.check(cancellation)?;
        if self.model_is_ready(model_id) {
            return Ok(());
        }
        let _execution = self.admission.acquire(Priority::Background, cancellation)?;
        self.load_model_under_lease(model_id, cancellation, Priority::Background, None)
    }

    fn finish_cancelled_preparation(&self, model_id: &str, ticket: &Preparation) {
        if ticket.cancelled() {
            self.emit_model_state(ModelStateEvent {
                event_type: "preparation_cancelled".into(),
                model_id: Some(model_id.to_string()),
                model_name: None,
                error: None,
            });
        }
    }

    /// Prepare the live engine outside recording. A session owns its request;
    /// startup warming has an independent scope. Both prepare dictation's
    /// resource, so neither can queue behind its own recording reservation.
    pub(crate) fn preload_model(&self, model_id: &str, parent: Option<&Cancellation>) {
        let model_id = model_id.trim();
        if model_id.is_empty()
            || self.admission.is_closed()
            || parent.is_some_and(Cancellation::is_cancelled)
            || self.model_is_ready(model_id)
        {
            return;
        }
        let Some(worker) = self.preloads.submit(model_id.to_string(), parent) else {
            return;
        };
        let manager = self.clone();
        let failure = worker.failure_reporter();
        let spawn = thread::Builder::new()
            .name("stt-preparation".into())
            .spawn(move || {
                while let Some(request) = worker.next() {
                    let cancellation = request.cancellation();
                    let result = catch_unwind(AssertUnwindSafe(|| -> Result<()> {
                        let _execution = manager
                            .admission
                            .acquire(Priority::Preparation, &cancellation)?;
                        // Once dictation has started, its frozen preparation
                        // owns warming. Delayed startup work cannot reload a
                        // model after that session completed immediate eviction.
                        if request.startup
                            && manager
                                .app_handle
                                .try_state::<crate::actions::session::DictationSessions>()
                                .is_some_and(|sessions| sessions.has_started())
                        {
                            return Ok(());
                        }
                        manager.load_model_under_lease(
                            &request.model_id,
                            &cancellation,
                            Priority::Preparation,
                            Some(&request.preparation),
                        )
                    }));
                    match result {
                        Ok(Ok(())) => {
                            // A startup preparation superseded by dictation did
                            // not enter the factory. Finish its projection before
                            // notifying catalog readers.
                            manager.finish_cancelled_preparation(
                                &request.model_id,
                                &request.preparation,
                            );
                        }
                        Ok(Err(error))
                            if cancellation.is_cancelled() || manager.admission.is_closed() =>
                        {
                            manager.finish_cancelled_preparation(
                                &request.model_id,
                                &request.preparation,
                            );
                            debug!("Preparation of '{}' cancelled: {error}", request.model_id);
                        }
                        Ok(Err(error)) => {
                            if request.preparation.is_preparing() {
                                request.preparation.failed(error.to_string());
                                manager.emit_model_state(ModelStateEvent {
                                    event_type: "loading_failed".into(),
                                    model_id: Some(request.model_id.clone()),
                                    model_name: None,
                                    error: Some(error.to_string()),
                                });
                            }
                            error!("Failed to prepare model '{}': {error}", request.model_id)
                        }
                        Err(panic) => {
                            let message = panic
                                .downcast_ref::<&str>()
                                .map(|s| (*s).to_string())
                                .or_else(|| panic.downcast_ref::<String>().cloned())
                                .unwrap_or_else(|| "unknown panic".into());
                            request
                                .preparation
                                .failed(format!("Model preparation panicked: {message}"));
                            manager.emit_model_state(ModelStateEvent {
                                event_type: "loading_failed".into(),
                                model_id: Some(request.model_id.clone()),
                                model_name: None,
                                error: Some(format!("Model preparation panicked: {message}")),
                            });
                        }
                    }
                }
            });
        if let Err(error) = spawn {
            failure.failed(format!("Failed to start model preparation: {error}"));
            self.emit_model_state(ModelStateEvent {
                event_type: "loading_failed".into(),
                model_id: Some(model_id.to_string()),
                model_name: None,
                error: Some(format!("Failed to start model preparation: {error}")),
            });
        }
    }

    pub fn get_current_model(&self) -> Option<String> {
        self.lock_engine().model_id()
    }

    fn model_is_ready(&self, model_id: &str) -> bool {
        self.lock_engine()
            .prepared(model_id)
            .is_some_and(|engine| match engine {
                LoadedEngine::MlxAudioStt(engine) => engine.is_ready(),
                LoadedEngine::GemmaAudioStt(engine) => engine.is_ready(),
                LoadedEngine::HiggsAudioStt(engine) => engine.is_ready(),
                _ => true,
            })
    }

    pub(crate) fn model_snapshot(&self) -> (bool, Option<String>) {
        let slot = self.lock_engine();
        (slot.is_loaded(), slot.model_id())
    }

    pub fn last_activity_ms(&self) -> u64 {
        self.last_activity.load(Ordering::Relaxed)
    }

    /// Background file/reference work never feeds live microphone cloning.
    pub(crate) fn transcribe_with_segments_and_settings(
        &self,
        audio: Arc<Vec<f32>>,
        settings: AppSettings,
        text_policy: TranscriptionTextPolicy,
        cancellation: &Cancellation,
    ) -> Result<(String, Vec<TimedSegment>)> {
        self.admission.check(cancellation)?;

        self.last_activity
            .store(current_unix_millis(), Ordering::Relaxed);

        if audio.is_empty() {
            return Ok((String::new(), Vec::new()));
        }

        let _inference_operation = self.begin_inference(Priority::Background, cancellation)?;
        let selected_model = settings.selected_model.trim();
        if selected_model.is_empty() {
            return Err(anyhow::anyhow!("No transcription model is selected."));
        }
        let result = {
            self.load_model_under_lease(selected_model, cancellation, Priority::Background, None)?;
            self.admission.check(cancellation)?;
            let mut engine_guard = self.lock_engine();
            let mut engine = match engine_guard.take(selected_model) {
                Some(e) => e,
                None => return Err(anyhow::anyhow!("Model failed to load.")),
            };
            drop(engine_guard);

            let r = catch_unwind(AssertUnwindSafe(|| {
                self.transcribe_with_loaded_engine_segments(
                    &mut engine.engine,
                    audio.as_slice(),
                    &settings,
                    text_policy,
                    cancellation,
                )
            }));

            match r {
                Ok(inner) => {
                    self.restore_engine(engine);
                    inner?
                }
                Err(panic_payload) => {
                    let panic_msg = if let Some(s) = panic_payload.downcast_ref::<&str>() {
                        s.to_string()
                    } else if let Some(s) = panic_payload.downcast_ref::<String>() {
                        s.clone()
                    } else {
                        "unknown panic".to_string()
                    };
                    error!("File transcription engine panicked: {}", panic_msg);
                    let retired = self.lock_engine().remove();
                    drop(retired);
                    return Err(anyhow::anyhow!(
                        "Transcription engine panicked: {}",
                        panic_msg
                    ));
                }
            }
        };

        Ok(result)
    }

    pub fn finalize_streamed_transcription(
        &self,
        audio: Arc<Vec<f32>>,
        settings: AppSettings,
        raw_text: String,
        streaming_finalize_ms: u64,
    ) -> TimedTranscription {
        let finalize_started = std::time::Instant::now();
        self.last_activity
            .store(current_unix_millis(), Ordering::Relaxed);

        let model_id = settings.selected_model.trim().to_string();
        let audio_duration_ms = ((audio.len() as u128 * 1000) / 16_000) as u64;
        let final_text = Self::clean_transcription_output(raw_text, &settings);

        if !final_text.is_empty() {
            let app = self.app_handle.clone();
            let transcript_for_cloning = final_text.clone();
            thread::spawn(move || {
                use tauri::Manager;
                if let Some(cloning_manager) = app.try_state::<Arc<ContinuousCloningManager>>() {
                    cloning_manager.process_stt_result(audio.as_slice(), &transcript_for_cloning);
                }
            });
        }

        let cleanup_ms = finalize_started.elapsed().as_millis() as u64;
        TimedTranscription {
            text: final_text,
            segments: Vec::new(),
            asr_prompt_biasing_used: false,
            timing: TranscriptionTiming {
                model_id,
                audio_duration_ms,
                model_ready_at_entry: true,
                model_ready_wait_ms: 0,
                inference_ms: streaming_finalize_ms,
                total_ms: streaming_finalize_ms.saturating_add(cleanup_ms),
            },
        }
    }

    pub(crate) fn transcribe_with_settings_timed(
        &self,
        audio: Arc<Vec<f32>>,
        settings: AppSettings,
        hints: Option<&crate::context_hints::AsrContextHints>,
        cancellation: &Cancellation,
        st: std::time::Instant,
    ) -> Result<TimedTranscription> {
        let model_ready_at_entry = self.model_is_ready(settings.selected_model.trim());
        let _inference_operation = self.begin_inference(Priority::Dictation, cancellation)?;

        // Update last activity timestamp
        self.last_activity
            .store(current_unix_millis(), Ordering::Relaxed);

        debug!("Audio vector length: {}", audio.len());

        if audio.is_empty() {
            debug!("Empty audio vector");
            return Ok(TimedTranscription {
                text: String::new(),
                segments: Vec::new(),
                asr_prompt_biasing_used: false,
                timing: TranscriptionTiming {
                    model_id: settings.selected_model.trim().to_string(),
                    audio_duration_ms: 0,
                    model_ready_at_entry,
                    model_ready_wait_ms: 0,
                    inference_ms: 0,
                    total_ms: st.elapsed().as_millis() as u64,
                },
            });
        }

        // Retain a cheap ref to the same buffer for continuous voice cloning.
        // Arc clone is a refcount bump, and engines borrow the shared samples,
        // so the final transcription path makes no full-recording Vec copy.
        let audio_for_cloning = Arc::clone(&audio);

        let selected_model = settings.selected_model.trim().to_string();
        if selected_model.is_empty() {
            return Err(anyhow::anyhow!("No transcription model is selected."));
        }

        let audio_duration_ms = ((audio.len() as u128 * 1000) / 16_000) as u64;
        let model_ready_wait_ms;
        let inference_started;
        // The requested model remains leased from preparation through inference.
        let result = {
            self.load_model_under_lease(&selected_model, cancellation, Priority::Dictation, None)?;
            self.admission.check(cancellation)?;
            model_ready_wait_ms = st.elapsed().as_millis() as u64;
            inference_started = std::time::Instant::now();
            let mut engine_guard = self.lock_engine();

            // Take the engine out so we own it during transcription.
            // If the engine panics, we simply don't put it back (effectively unloading it)
            // instead of poisoning the mutex.
            let mut engine = match engine_guard.take(&selected_model) {
                Some(e) => e,
                None => {
                    return Err(anyhow::anyhow!(
                        "Model failed to load after auto-load attempt. Please check your model settings."
                    ));
                }
            };

            // Release the lock before transcribing — no mutex held during the engine call
            drop(engine_guard);

            let asr_prompt_biasing_used = matches!(&engine.engine, LoadedEngine::Whisper(_))
                && hints.is_some_and(|hints| !hints.is_empty());

            // All engines borrow the shared recording buffer. This avoids the
            // former full-recording Vec clone while history and continuous
            // voice cloning retain their cheap Arc references.
            let transcribe_result = catch_unwind(AssertUnwindSafe(|| {
                self.transcribe_with_loaded_engine_inner(
                    &mut engine.engine,
                    audio.as_slice(),
                    &settings,
                    SegmentCollection::SpokenRetraction,
                    hints,
                    InferenceControl {
                        cancellation: Some(cancellation),
                        priority: Priority::Dictation,
                        text_policy: TranscriptionTextPolicy::Dictation,
                        partial: false,
                    },
                )
            }));

            match transcribe_result {
                Ok(inner_result) => {
                    // Success or normal error — put the engine back
                    self.restore_engine(engine);
                    (inner_result?, asr_prompt_biasing_used)
                }
                Err(panic_payload) => {
                    // Engine panicked — do NOT put it back (it's in an unknown state).
                    // The engine is dropped here, effectively unloading it.
                    let panic_msg = if let Some(s) = panic_payload.downcast_ref::<&str>() {
                        s.to_string()
                    } else if let Some(s) = panic_payload.downcast_ref::<String>() {
                        s.clone()
                    } else {
                        "unknown panic".to_string()
                    };
                    error!(
                        "Transcription engine panicked: {}. Model has been unloaded.",
                        panic_msg
                    );

                    // Clear the model ID so it will be reloaded on next attempt
                    let retired = self.lock_engine().remove();
                    drop(retired);

                    self.emit_model_state(ModelStateEvent {
                        event_type: "unloaded".to_string(),
                        model_id: None,
                        model_name: None,
                        error: Some(format!("Engine panicked: {}", panic_msg)),
                    });

                    return Err(anyhow::anyhow!(
                        "Transcription engine panicked: {}. The model has been unloaded and will reload on next attempt.",
                        panic_msg
                    ));
                }
            }
        };
        let inference_ms = inference_started.elapsed().as_millis() as u64;

        let et = std::time::Instant::now();
        let translation_note = if settings.translation_output_mode
            == crate::settings::TranslationOutputMode::Translated
            && settings.translation_target_language == "en"
            && matches!(
                settings.translation_route_preference,
                crate::settings::TranslationRoutePreference::Auto
                    | crate::settings::TranslationRoutePreference::WhisperEnglish
            ) {
            " (translated)"
        } else {
            ""
        };
        info!(
            "Transcription completed in {}ms{}",
            (et - st).as_millis(),
            translation_note
        );

        let ((final_result, segments), asr_prompt_biasing_used) = result;

        if final_result.is_empty() {
            info!("Transcription result is empty");
        } else {
            debug!(
                "Transcription produced {} chars after cleanup",
                final_result.len()
            );
        }

        // Feed audio to continuous voice cloning (async, non-blocking).
        // `audio_for_cloning` is an Arc clone — the thread borrows a slice
        // from it; no Vec copy is made for this path.
        if !final_result.is_empty() {
            let app = self.app_handle.clone();
            let transcript_for_cloning = final_result.clone();
            thread::spawn(move || {
                use tauri::Manager;
                if let Some(cloning_manager) = app.try_state::<Arc<ContinuousCloningManager>>() {
                    cloning_manager
                        .process_stt_result(audio_for_cloning.as_slice(), &transcript_for_cloning);
                }
            });
        }

        let total_ms = st.elapsed().as_millis() as u64;
        debug!(
            "Transcription timing model={} audio={}ms ready_at_entry={} model_wait={}ms inference={}ms total={}ms",
            selected_model,
            audio_duration_ms,
            model_ready_at_entry,
            model_ready_wait_ms,
            inference_ms,
            total_ms
        );

        Ok(TimedTranscription {
            text: final_result,
            segments,
            asr_prompt_biasing_used,
            timing: TranscriptionTiming {
                model_id: selected_model,
                audio_duration_ms,
                model_ready_at_entry,
                model_ready_wait_ms,
                inference_ms,
                total_ms,
            },
        })
    }
}

impl Drop for TranscriptionResource {
    fn drop(&mut self) {
        if self.shutdown_on_drop {
            self.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        mlx_audio_stt_model_dir_is_runnable, process_mlx_realtime_message,
        supports_persistent_mlx_streaming,
    };

    #[test]
    fn realtime_catch_up_preserves_pcm_order_with_bounded_frames_and_no_empty_frame() {
        use base64::Engine;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("ws://{}/", listener.local_addr().unwrap());
        let receiver = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                .unwrap();
            stream
                .set_write_timeout(Some(std::time::Duration::from_secs(3)))
                .unwrap();
            let mut socket = tungstenite::accept(stream).unwrap();
            (0..4)
                .map(|_| {
                    let text = socket.read().unwrap().into_text().unwrap();
                    assert!(text.len() < 1_048_576);
                    let payload: serde_json::Value = serde_json::from_str(text.as_str()).unwrap();
                    assert_eq!(payload["type"], "input_audio_buffer.append");
                    super::BASE64_STANDARD
                        .decode(payload["audio"].as_str().unwrap())
                        .unwrap()
                })
                .collect::<Vec<_>>()
        });
        let pattern = [-2.0, -1.0, -0.5, 0.0, 0.5, 1.0, 2.0];
        let samples = (0..128_001)
            .map(|index| pattern[index % pattern.len()])
            .collect::<Vec<_>>();
        let (mut socket, _) = tungstenite::connect(endpoint).unwrap();
        let cancelled = crate::cancellation::Cancellation::default();
        cancelled.cancel();
        assert!(
            super::send_mlx_realtime_audio(&mut socket, &[0.25], &cancelled)
                .unwrap_err()
                .to_string()
                .contains("cancelled")
        );
        let active = crate::cancellation::Cancellation::default();
        super::send_mlx_realtime_audio(&mut socket, &[], &active).unwrap();
        super::send_mlx_realtime_audio(&mut socket, &samples[..64_000], &active).unwrap();
        super::send_mlx_realtime_audio(&mut socket, &samples, &active).unwrap();
        let frames = receiver.join().unwrap();
        assert_eq!(
            frames.iter().map(Vec::len).collect::<Vec<_>>(),
            [128_000, 128_000, 128_000, 2]
        );
        let expected = samples
            .iter()
            .map(|sample| (sample.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16)
            .collect::<Vec<_>>();
        let decode = |bytes: &[u8]| {
            bytes
                .chunks_exact(2)
                .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
                .collect::<Vec<_>>()
        };
        assert_eq!(decode(&frames[0]), expected[..64_000]);
        assert_eq!(decode(&frames[1..].concat()), expected);
    }

    #[test]
    fn completion_from_another_lease_cannot_release_decoder_admission() {
        let completion = tungstenite::Message::Text(
            serde_json::json!({
                "type": "conversation.item.input_audio_transcription.completed",
                "transcript": "stale", "lease_id": "another",
            })
            .to_string()
            .into(),
        );
        let result = process_mlx_realtime_message(
            completion,
            &mut String::new(),
            &crate::cancellation::Cancellation::default(),
            "current",
            |_| panic!("completion cannot publish a partial"),
        );
        assert!(result.unwrap_err().to_string().contains("model lease"));
    }

    #[test]
    fn unrelated_resource_stop_and_stale_completion_preserve_the_live_partial_child() {
        use super::{LivePartials, PartialProviderSession, RealtimePartialHandle};
        use crate::{cancellation::Cancellation, transcription_resources::ResourceKey};
        use std::sync::{mpsc, Arc};
        let partials = LivePartials::default();
        let cancel = Arc::new(Cancellation::default());
        let (commands, received) = mpsc::channel();
        let generation = partials.next_generation();
        *partials.session.lock().unwrap() = Some(PartialProviderSession {
            resource: ResourceKey::MlxAudio,
            session_id: 7,
            model_id: "mlx-realtime".into(),
            generation,
            binding_id: "current".into(),
            cancel: cancel.clone(),
            realtime: Some(RealtimePartialHandle {
                command_tx: commands,
            }),
        });
        partials.stop(Some(ResourceKey::GemmaAudio));
        assert!(!cancel.is_cancelled());
        assert!(partials.generation_is_current(generation));
        assert!(partials
            .take_for(ResourceKey::GemmaAudio, 7, "current", "mlx-realtime")
            .is_none());
        assert!(partials
            .take_for(ResourceKey::MlxAudio, 7, "old", "mlx-realtime")
            .is_none());
        assert!(partials
            .take_for(ResourceKey::MlxAudio, 7, "current", "old-model")
            .is_none());
        assert!(partials
            .take_for(ResourceKey::MlxAudio, 6, "current", "mlx-realtime")
            .is_none());
        assert!(partials.session.lock().unwrap().is_some());
        partials.stop(Some(ResourceKey::MlxAudio));
        assert!(cancel.is_cancelled());
        assert!(!partials.generation_is_current(generation));
        assert!(matches!(
            received.try_recv(),
            Ok(super::RealtimeCommand::Cancel)
        ));
        assert!(partials.session.lock().unwrap().is_none());
    }

    #[test]
    fn matching_finalization_takes_only_its_child_and_shared_stop_is_idempotent() {
        use super::{LivePartials, PartialProviderSession};
        use crate::{cancellation::Cancellation, transcription_resources::ResourceKey};
        use std::sync::Arc;
        let partials = LivePartials::default();
        let cancel = Arc::new(Cancellation::default());
        *partials.session.lock().unwrap() = Some(PartialProviderSession {
            resource: ResourceKey::AppleSpeech,
            session_id: 8,
            model_id: "apple-stream".into(),
            generation: partials.next_generation(),
            binding_id: "apple".into(),
            cancel: cancel.clone(),
            realtime: None,
        });
        let owned = partials
            .take_for(ResourceKey::AppleSpeech, 8, "apple", "apple-stream")
            .unwrap();
        assert!(!cancel.is_cancelled());
        LivePartials::cancel(Some(owned));
        assert!(cancel.is_cancelled());
        partials.stop(None);
        partials.stop(None);
        assert!(partials.session.lock().unwrap().is_none());
    }

    #[test]
    fn cancelled_realtime_deltas_do_not_publish_but_completion_still_drains() {
        let cancellation = crate::cancellation::Cancellation::default();
        let mut accumulated = String::new();
        let mut published = Vec::new();
        let delta = |text: &str| {
            tungstenite::Message::Text(
                serde_json::json!({
                    "type": "conversation.item.input_audio_transcription.delta", "delta": text,
                })
                .to_string()
                .into(),
            )
        };
        assert!(process_mlx_realtime_message(
            delta(" first"),
            &mut accumulated,
            &cancellation,
            "current",
            |text| published.push(text.to_string())
        )
        .unwrap()
        .is_none());
        cancellation.cancel();
        assert!(process_mlx_realtime_message(
            delta(" second"),
            &mut accumulated,
            &cancellation,
            "current",
            |text| published.push(text.to_string())
        )
        .unwrap()
        .is_none());
        assert_eq!(published, ["first"]);
        let completed = tungstenite::Message::Text(
            serde_json::json!({
                "type": "conversation.item.input_audio_transcription.completed",
                "lease_id": "current",
            })
            .to_string()
            .into(),
        );
        assert_eq!(
            process_mlx_realtime_message(
                completed,
                &mut accumulated,
                &cancellation,
                "current",
                |_| panic!("completion is not a partial overlay update")
            )
            .unwrap(),
            Some(" first second".into())
        );
    }

    #[test]
    fn realtime_errors_remain_failures_after_cancellation() {
        let cancellation = crate::cancellation::Cancellation::default();
        cancellation.cancel();
        let error = tungstenite::Message::Text(
            serde_json::json!({
                "type": "error", "error": {"message": "decoder failed"},
            })
            .to_string()
            .into(),
        );
        let result = process_mlx_realtime_message(
            error,
            &mut String::new(),
            &cancellation,
            "current",
            |_| panic!("failed requests cannot publish partials"),
        );
        assert!(result.unwrap_err().to_string().contains("decoder failed"));
    }

    #[test]
    fn persistent_mlx_streaming_is_limited_to_session_capable_models() {
        assert!(supports_persistent_mlx_streaming(
            "mlx-voxtral-mini-4b-realtime"
        ));
        assert!(!supports_persistent_mlx_streaming("mlx-parakeet-v3"));
        assert!(!supports_persistent_mlx_streaming(
            "mlx-nemotron-asr-streaming-0.6b"
        ));
    }

    #[test]
    fn mlx_audio_stt_model_dir_requires_config_and_weights() {
        let dir = tempfile::tempdir().expect("temp dir");

        std::fs::write(dir.path().join("model.safetensors"), b"weights").expect("write weights");
        assert!(!mlx_audio_stt_model_dir_is_runnable(
            "mlx-qwen3-asr",
            dir.path()
        ));

        std::fs::write(dir.path().join("config.json"), b"{}").expect("write config");
        assert!(mlx_audio_stt_model_dir_is_runnable(
            "mlx-qwen3-asr",
            dir.path()
        ));
    }

    #[test]
    fn mlx_audio_stt_model_dir_accepts_sharded_safetensors() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("config.json"), b"{}").expect("write config");
        std::fs::write(
            dir.path().join("model-00001-of-00002.safetensors"),
            b"weights",
        )
        .expect("write shard");

        assert!(mlx_audio_stt_model_dir_is_runnable(
            "mlx-vibevoice-asr-bf16",
            dir.path()
        ));
    }

    #[test]
    fn mlx_audio_stt_model_dir_requires_firered_metadata() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("config.json"), b"{}").expect("write config");
        std::fs::write(dir.path().join("model.safetensors"), b"weights").expect("write weights");
        std::fs::write(dir.path().join("train_bpe1000.model"), b"tokenizer")
            .expect("write tokenizer");
        assert!(!mlx_audio_stt_model_dir_is_runnable(
            "mlx-fireredasr2-aed",
            dir.path()
        ));

        std::fs::write(dir.path().join("cmvn.json"), b"{}").expect("write cmvn");
        std::fs::write(dir.path().join("dict.txt"), b"vocab").expect("write dict");
        assert!(mlx_audio_stt_model_dir_is_runnable(
            "mlx-fireredasr2-aed",
            dir.path()
        ));
    }
}
