use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use log::{info, warn};
use tauri::{AppHandle, Emitter, Manager};

use crate::owned_speech_runtime::{OwnedSpeechRuntime, SpeechRuntimeSession};
use crate::settings::{default_tts_model_store_dir, get_settings};

const DEFAULT_SPEECH_RUNTIME_PATHS: &[&str] = &[
    "Library/Mobile Documents/com~apple~CloudDocs/Apps/Speech",
    "Apps/Speech",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidecarBackend {
    LegacyPythonRuntime,
    MlxAudio,
}

pub struct SidecarManager {
    app_handle: AppHandle,
    mlx_setup: Mutex<()>,
    closing: std::sync::atomic::AtomicBool,
    mlx_runtime: [Arc<OwnedSpeechRuntime>; 2],
    mlx_diarization_runtime: Arc<OwnedSpeechRuntime>,
    mlx_tts_runtime: Arc<OwnedSpeechRuntime>,
    mlx_tts_readiness: Arc<crate::model_readiness::EngineReadiness>,
    mlx_tts_setup: Mutex<()>,
    gemma_runtime: Arc<OwnedSpeechRuntime>,
    gemma_setup: Mutex<()>,
    higgs_runtime: Arc<OwnedSpeechRuntime>,
    higgs_setup: Mutex<()>,
    emotion_runtime: Arc<OwnedSpeechRuntime>,
    emotion_setup: Mutex<()>,
    emotion_admission: Arc<crate::inference_admission::InferenceAdmission>,
    pyannote_runtime: Arc<OwnedSpeechRuntime>,
    pyannote_setup: Mutex<()>,
    pyannote_admission: Arc<crate::inference_admission::InferenceAdmission>,
    polyvoice_runtime: crate::polyvoice_runtime::PolyvoiceRuntime,
    whisperx_runtime: Arc<OwnedSpeechRuntime>,
    whisperx_setup: Mutex<()>,
    whisperx_admission: Arc<crate::inference_admission::InferenceAdmission>,
    transformers_asr_runtime: Arc<OwnedSpeechRuntime>,
    transformers_asr_setup: Mutex<()>,
    transformers_asr_admission: Arc<crate::inference_admission::InferenceAdmission>,
    backend: SidecarBackend,
    speech_runtime: OwnedSpeechRuntime,
}

#[derive(Clone, Copy)]
enum OwnedPcmFamily {
    Gemma,
    Higgs,
    Emotion,
    TransformersAsr,
    Whisperx,
    Pyannote,
}

impl SidecarManager {
    pub fn new(app_handle: &AppHandle) -> Self {
        Self {
            app_handle: app_handle.clone(),
            mlx_setup: Mutex::new(()),
            closing: std::sync::atomic::AtomicBool::new(false),
            mlx_runtime: std::array::from_fn(|_| Arc::new(OwnedSpeechRuntime::default())),
            mlx_diarization_runtime: Arc::new(OwnedSpeechRuntime::default()),
            mlx_tts_runtime: Arc::new(OwnedSpeechRuntime::default()),
            mlx_tts_readiness: Arc::new(crate::model_readiness::EngineReadiness::default()),
            mlx_tts_setup: Mutex::new(()),
            gemma_runtime: Arc::new(OwnedSpeechRuntime::default()),
            gemma_setup: Mutex::new(()),
            higgs_runtime: Arc::new(OwnedSpeechRuntime::default()),
            higgs_setup: Mutex::new(()),
            emotion_runtime: Arc::new(OwnedSpeechRuntime::default()),
            emotion_setup: Mutex::new(()),
            emotion_admission: Arc::new(crate::inference_admission::InferenceAdmission::default()),
            pyannote_runtime: Arc::new(OwnedSpeechRuntime::default()),
            pyannote_setup: Mutex::new(()),
            pyannote_admission: Arc::new(crate::inference_admission::InferenceAdmission::default()),
            polyvoice_runtime: crate::polyvoice_runtime::PolyvoiceRuntime::default(),
            whisperx_runtime: Arc::new(OwnedSpeechRuntime::default()),
            whisperx_setup: Mutex::new(()),
            whisperx_admission: Arc::new(crate::inference_admission::InferenceAdmission::default()),
            transformers_asr_runtime: Arc::new(OwnedSpeechRuntime::default()),
            transformers_asr_setup: Mutex::new(()),
            transformers_asr_admission: Arc::new(
                crate::inference_admission::InferenceAdmission::default(),
            ),
            backend: Self::detect_backend(app_handle),
            speech_runtime: OwnedSpeechRuntime::default(),
        }
    }

    pub fn backend(&self) -> SidecarBackend {
        self.backend
    }

    fn supports_mlx_audio_backend() -> bool {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            true
        }
        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        {
            false
        }
    }

    fn detect_backend(app_handle: &AppHandle) -> SidecarBackend {
        let default_backend = if Self::supports_mlx_audio_backend() {
            SidecarBackend::MlxAudio
        } else {
            SidecarBackend::LegacyPythonRuntime
        };

        let override_value = get_settings(app_handle)
            .speech_backend_override
            .map(|value| value.trim().to_ascii_lowercase())
            .filter(|value| !value.is_empty());

        match override_value.as_deref() {
            Some("legacy") => SidecarBackend::LegacyPythonRuntime,
            Some("mlx_audio") => {
                if Self::supports_mlx_audio_backend() {
                    SidecarBackend::MlxAudio
                } else {
                    warn!(
                        "speech_backend_override=mlx_audio is not supported on this platform; falling back to legacy runtime"
                    );
                    default_backend
                }
            }
            Some(other) => {
                warn!(
                    "Ignoring unknown speech_backend_override '{}'; using auto-detected backend",
                    other
                );
                default_backend
            }
            None => default_backend,
        }
    }

    fn normalize_runtime_root(path: &Path) -> Option<PathBuf> {
        if crate::owned_speech_runtime::managed_python_path(path).is_some()
            && path.join("protocol.json").is_file()
        {
            return Some(path.to_path_buf());
        }
        if path.join("runtime").join("app.py").exists() {
            return Some(path.to_path_buf());
        }

        if path.join("app.py").exists() && path.file_name().is_some_and(|name| name == "runtime") {
            return path.parent().map(|parent| parent.to_path_buf());
        }

        if let Ok(entries) = path.read_dir() {
            for entry in entries.flatten() {
                let child = entry.path();
                if child.is_dir() && child.join("runtime").join("app.py").exists() {
                    return Some(child);
                }
            }
        }

        None
    }

    fn managed_runtime_path(&self) -> Option<PathBuf> {
        let base_dir = crate::storage_paths::tts_runtime_dir(&self.app_handle).ok()?;
        if !base_dir.exists() {
            return None;
        }

        Self::normalize_runtime_root(&base_dir).or_else(|| {
            base_dir
                .read_dir()
                .ok()?
                .filter_map(Result::ok)
                .find_map(|entry| Self::normalize_runtime_root(&entry.path()))
        })
    }

    fn repo_runtime_path(&self) -> Option<PathBuf> {
        #[cfg(not(debug_assertions))]
        {
            None
        }

        #[cfg(debug_assertions)]
        {
            let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let repo_root = manifest_dir.parent()?;
            Self::normalize_runtime_root(&repo_root.join("speech-runtime"))
        }
    }

    pub fn runtime_python_path(runtime_root: &Path) -> Option<PathBuf> {
        #[cfg(target_os = "windows")]
        let candidates = [
            // Relocatable python-build-standalone layout (preferred).
            runtime_root.join(".python").join("python.exe"),
            // Legacy venv layouts.
            runtime_root
                .join("runtime")
                .join(".venv")
                .join("Scripts")
                .join("python.exe"),
            runtime_root
                .join(".venv")
                .join("Scripts")
                .join("python.exe"),
            runtime_root.join("venv").join("Scripts").join("python.exe"),
        ];

        #[cfg(not(target_os = "windows"))]
        let candidates = [
            // Relocatable python-build-standalone layout (preferred). This works
            // from wherever the app extracts the runtime, unlike a venv which
            // hard-references the base interpreter it was built from.
            runtime_root.join(".python").join("bin").join("python3"),
            runtime_root.join(".python").join("bin").join("python3.11"),
            runtime_root.join(".python").join("bin").join("python"),
            // Legacy venv layouts.
            runtime_root
                .join("runtime")
                .join(".venv")
                .join("bin")
                .join("python"),
            runtime_root.join(".venv").join("bin").join("python"),
            runtime_root.join("venv").join("bin").join("python"),
        ];

        candidates.into_iter().find(|candidate| candidate.exists())
    }

    pub fn resolve_runtime_path(&self) -> Option<PathBuf> {
        let settings = get_settings(&self.app_handle);
        if let Some(ref custom_path) = settings.speech_runtime_path {
            if !custom_path.trim().is_empty() {
                let path = PathBuf::from(custom_path);
                if let Some(runtime_root) = Self::normalize_runtime_root(&path) {
                    return Some(runtime_root);
                }
                warn!(
                    "Custom speech_runtime_path '{}' does not contain a valid Speech runtime",
                    custom_path
                );
            }
        }

        // Prefer the repository checkout in debug builds only so `cargo run`
        // picks up local `speech-runtime` changes. Release bundles must not
        // depend on the compile-machine checkout path.
        if let Some(runtime_root) = self.repo_runtime_path() {
            return Some(runtime_root);
        }

        if let Some(runtime_root) = self.managed_runtime_path() {
            return Some(runtime_root);
        }

        let home = dirs::home_dir()?;
        for relative_path in DEFAULT_SPEECH_RUNTIME_PATHS {
            let candidate = home.join(relative_path);
            if let Some(runtime_root) = Self::normalize_runtime_root(&candidate) {
                return Some(runtime_root);
            }
        }

        None
    }

    pub fn has_managed_speech_runtime_install(&self) -> bool {
        self.resolve_owned_speech_runtime_path().is_some()
    }

    pub fn can_auto_start(&self) -> bool {
        match self.backend {
            SidecarBackend::LegacyPythonRuntime => self.has_managed_speech_runtime_install(),
            SidecarBackend::MlxAudio => Self::mlx_stt_runtime_installed_for_app(&self.app_handle),
        }
    }

    pub fn is_running(&self) -> bool {
        match self.backend {
            SidecarBackend::LegacyPythonRuntime => self.is_speech_runtime_running(),
            SidecarBackend::MlxAudio => self.mlx_runtime.iter().any(|owner| owner.is_running()),
        }
    }

    /// Cached owned-process readiness. This never probes or adopts a listener.
    pub fn is_speech_runtime_running(&self) -> bool {
        self.speech_runtime.is_running()
    }

    pub(crate) fn running_speech_session(&self) -> Option<Arc<SpeechRuntimeSession>> {
        self.speech_runtime.running_session()
    }

    pub(crate) fn speech_model_mutation_session(&self) -> Option<Arc<SpeechRuntimeSession>> {
        self.speech_runtime.model_mutation_session()
    }

    fn resolve_owned_speech_runtime_path(&self) -> Option<PathBuf> {
        Self::owned_speech_runtime_root_for_app(&self.app_handle)
    }

    fn owned_speech_runtime_root_for_app(app: &AppHandle) -> Option<PathBuf> {
        // Only an explicit user override or the app-managed install may own
        // this service. Repository/home fallback paths belong to other legacy
        // adapters; they cannot silently substitute a developer venv here.
        let custom = get_settings(app)
            .speech_runtime_path
            .filter(|path| !path.trim().is_empty())
            .and_then(|path| Self::normalize_runtime_root(std::path::Path::new(path.trim())));
        let managed =
            crate::tts::managed_speech_runtime_archive_for_app().and_then(|(platform, _)| {
                let dir = crate::settings::default_speech_runtime_install_dir(app, platform);
                crate::tts::resolve_speech_runtime_root_for_app(&dir)
            });
        [custom, managed].into_iter().flatten().find(|root| {
            crate::owned_speech_runtime::runtime_protocol_is_current(root)
                && crate::owned_speech_runtime::managed_python_path(root).is_some()
        })
    }

    pub fn ensure_speech_runtime(&self) -> Result<Arc<SpeechRuntimeSession>, String> {
        self.ensure_speech_runtime_if(&|| false)
    }

    pub(crate) fn ensure_speech_runtime_if(
        &self,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Arc<SpeechRuntimeSession>, String> {
        self.speech_runtime.ensure_started_if(
            crate::managed_speech_runtime::protocol(),
            cancelled,
            || self.speech_runtime_command(),
        )
    }

    pub(crate) fn stop_speech_session(&self, session: &Arc<SpeechRuntimeSession>) {
        self.speech_runtime.stop_session(session);
    }

    #[cfg(not(feature = "ci-mock-transcription"))]
    pub(crate) fn prepare_mlx_stt_engine(
        &self,
        model_source: String,
        gate: Arc<crate::inference_admission::InferenceAdmission>,
        lane: crate::transcription_resources::Lane,
        cancellation: &crate::cancellation::Cancellation,
    ) -> Result<crate::mlx_runtime::MlxSttEngine, String> {
        if self.closing.load(std::sync::atomic::Ordering::Acquire) {
            return Err("The speech runtime is shutting down.".into());
        }
        let python = self.ensure_mlx_stt_environment(cancellation)?;
        let core = self
            .resolve_owned_speech_runtime_path()
            .ok_or("The managed Python core is missing.")?;
        let adapter =
            crate::portable::resolve_resource(&self.app_handle, "resources/python/vox_jot_mlx")
                .map_err(|err| format!("Failed to resolve the MLX adapter: {err}"))?;
        let owner = &self.mlx_runtime
            [usize::from(lane == crate::transcription_resources::Lane::Background)];
        let session = owner.ensure_started_if(
            crate::mlx_runtime::protocol(),
            &|| {
                cancellation.is_cancelled()
                    || self.closing.load(std::sync::atomic::Ordering::Acquire)
                    || crate::app_shutdown_started()
            },
            || crate::mlx_runtime::command(&python, &adapter, &core),
        )?;
        crate::mlx_runtime::MlxSttEngine::prepare(
            Arc::clone(owner),
            session,
            model_source,
            gate,
            cancellation,
        )
    }

    pub(crate) fn ensure_mlx_stt_environment(
        &self,
        cancellation: &crate::cancellation::Cancellation,
    ) -> Result<PathBuf, String> {
        if !Self::supports_mlx_audio_backend() {
            return Err("MLX speech is available only on Apple Silicon Macs.".into());
        }
        let _setup = loop {
            if cancellation.is_cancelled()
                || self.closing.load(std::sync::atomic::Ordering::Acquire)
            {
                return Err("MLX setup was cancelled.".into());
            }
            match self.mlx_setup.try_lock() {
                Ok(guard) => break guard,
                Err(std::sync::TryLockError::Poisoned(error)) => break error.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => {
                    std::thread::sleep(std::time::Duration::from_millis(50))
                }
            }
        };
        if cancellation.is_cancelled() || self.closing.load(std::sync::atomic::Ordering::Acquire) {
            return Err("MLX setup was cancelled.".into());
        }
        let core = if let Some(core) = self.resolve_owned_speech_runtime_path() {
            core
        } else {
            let tts = self
                .app_handle
                .try_state::<Arc<crate::tts::TtsManager>>()
                .ok_or("The managed Python installer is unavailable.")?;
            self.emit_setup_progress(
                "installing-runtime",
                "Installing the app-managed Python core.",
            );
            let cancel_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let download_cancel = Arc::clone(&cancel_flag);
            let _cancel_download = cancellation.subscribe(move || {
                download_cancel.store(true, std::sync::atomic::Ordering::Release);
            });
            crate::owned_speech_runtime::speech_block_on(
                tts.ensure_managed_speech_runtime_installed(Some(cancel_flag)),
            )??
        };
        let app_data = crate::portable::app_data_dir(&self.app_handle)
            .map_err(|err| format!("Failed to resolve MLX runtime storage: {err}"))?;
        let environment = crate::mlx_runtime::environment_dir(&app_data);
        if !crate::mlx_runtime::environment_is_prepared(&environment, &core) {
            self.emit_setup_progress("installing", "Preparing the owned MLX speech environment.");
        }
        let python =
            crate::mlx_runtime::prepare_environment(&environment, &core, cancellation, || {
                self.closing.load(std::sync::atomic::Ordering::Acquire)
            })?;
        self.emit_setup_progress("ready", "MLX speech is ready.");
        Ok(python)
    }

    #[cfg(not(feature = "ci-mock-transcription"))]
    pub(crate) fn diarize_mlx(
        &self,
        audio: &[f32],
        model_id: &str,
        cancellation: &crate::cancellation::Cancellation,
    ) -> Result<Vec<crate::speech_analysis::SpeakerTurn>, String> {
        crate::mlx_diarization_runtime::canonical_model(model_id)?;
        let manager = self
            .app_handle
            .try_state::<Arc<crate::managers::transcription::TranscriptionManager>>()
            .ok_or("The speech resource manager is unavailable.")?;
        let gate =
            manager.resource_admission(crate::transcription_resources::ResourceKey::MlxAudio);
        let preparation =
            crate::model_preparation::BackgroundPreparation::start(gate.clone(), cancellation)?;
        let cancellation = preparation.token();
        // Environment installation is background work outside GPU admission.
        let python = self.ensure_mlx_stt_environment(&cancellation)?;
        let core = self
            .resolve_owned_speech_runtime_path()
            .ok_or("The managed Python core is missing.")?;
        let adapter = crate::portable::resolve_resource(
            &self.app_handle,
            "resources/python/vox_jot_mlx_diarization",
        )
        .map_err(|error| error.to_string())?;
        let source = crate::storage_paths::speech_analysis_models_dir(&self.app_handle)
            .map_err(|error| error.to_string())?
            .join(model_id)
            .to_string_lossy()
            .into_owned();
        let _admission = gate
            .acquire(
                crate::inference_admission::Priority::Background,
                &cancellation,
            )
            .map_err(|error| error.to_string())?;
        let session = self.mlx_diarization_runtime.ensure_started_if(
            crate::mlx_diarization_runtime::protocol(),
            &|| {
                cancellation.is_cancelled()
                    || self.closing.load(std::sync::atomic::Ordering::Acquire)
                    || crate::app_shutdown_started()
            },
            || crate::mlx_diarization_runtime::command(&python, &adapter, &core),
        )?;
        let mut engine = crate::mlx_diarization_runtime::prepare(
            self.mlx_diarization_runtime.clone(),
            session,
            source,
            model_id,
            gate,
            &cancellation,
        )?;
        let result = engine.diarize(audio, &cancellation)?;
        if result.speaker_turns.iter().any(|turn| {
            turn.source_model_id != model_id
                || turn.end_ms <= turn.start_ms
                || turn.confidence.is_some_and(|value| !value.is_finite())
        }) {
            return Err("Sortformer returned invalid speaker provenance or timing.".into());
        }
        engine.release_cached(&cancellation)?;
        Ok(result.speaker_turns)
    }

    #[cfg(feature = "ci-mock-transcription")]
    pub(crate) fn diarize_mlx(
        &self,
        _audio: &[f32],
        model_id: &str,
        _cancellation: &crate::cancellation::Cancellation,
    ) -> Result<Vec<crate::speech_analysis::SpeakerTurn>, String> {
        crate::mlx_diarization_runtime::canonical_model(model_id)?;
        Err("Real MLX diarization is unavailable in the CI mock build.".into())
    }

    pub(crate) fn mlx_stt_runtime_installed_for_app(app: &AppHandle) -> bool {
        let Ok(app_data) = crate::portable::app_data_dir(app) else {
            return false;
        };
        let Some(core) = Self::owned_speech_runtime_root_for_app(app) else {
            return false;
        };
        crate::mlx_runtime::environment_is_prepared(
            &crate::mlx_runtime::environment_dir(&app_data),
            &core,
        )
    }

    fn speech_runtime_command(&self) -> Result<Command, String> {
        let runtime_path = self
            .resolve_owned_speech_runtime_path()
            .ok_or("Speech runtime is not installed yet.")?;

        info!(
            "Starting Speech runtime sidecar from {}",
            runtime_path.display()
        );

        let settings = get_settings(&self.app_handle);
        let model_store_path = crate::settings::resolve_tts_model_store_dir(
            settings.tts_model_store_path.as_deref(),
            || default_tts_model_store_dir(&self.app_handle),
        );
        let app_data_dir = crate::portable::app_data_dir(&self.app_handle)
            .map_err(|err| format!("Failed to resolve app data dir for Speech runtime: {err}"))?;
        let runtime_state_dir = app_data_dir.join("speech-runtime");
        let voice_profiles_dir = crate::tts_profiles::profiles_root(&self.app_handle)?;
        let fallback_tts_prompt = crate::portable::resolve_resource(
            &self.app_handle,
            "resources/python/mlx_csm_default_prompt.wav",
        )
        .ok()
        .filter(|path| path.exists());

        let adapter =
            crate::portable::resolve_resource(&self.app_handle, "resources/python/vox_jot_speech")
                .map_err(|err| format!("Failed to resolve the bundled Speech adapter: {err}"))?;
        let mut command = crate::managed_speech_runtime::command(
            &runtime_path,
            &adapter,
            &model_store_path,
            &runtime_state_dir,
            &voice_profiles_dir,
        )?;
        if let Some(prompt_path) = fallback_tts_prompt {
            command.env("VOX_JOT_TTS_FALLBACK_PROMPT", prompt_path);
        }

        command.env("PYTHONUNBUFFERED", "1");
        Ok(command)
    }

    fn emit_setup_progress(&self, stage: &str, detail: &str) {
        let _ = self.app_handle.emit(
            "speech-backend-setup-progress",
            serde_json::json!({
                "backend": "mlx_audio",
                "stage": stage,
                "detail": detail,
            }),
        );
    }

    pub fn gemma_audio_runtime_installed_for_app(app: &tauri::AppHandle) -> bool {
        let Ok(app_data_dir) = crate::portable::app_data_dir(app) else {
            return false;
        };
        let Some(core) = Self::owned_speech_runtime_root_for_app(app) else {
            return false;
        };
        crate::gemma_runtime::environment_is_prepared(
            &crate::gemma_runtime::environment_dir(&app_data_dir),
            &core,
        )
    }

    pub(crate) fn emotion_runtime_installed_for_app(app: &AppHandle) -> bool {
        let Ok(data) = crate::portable::app_data_dir(app) else {
            return false;
        };
        let Some(core) = Self::owned_speech_runtime_root_for_app(app) else {
            return false;
        };
        crate::emotion_runtime::environment_is_prepared(
            &crate::emotion_runtime::environment_dir(&data),
            &core,
        )
    }

    pub(crate) fn pyannote_runtime_installed_for_app(app: &AppHandle) -> bool {
        let Ok(data) = crate::portable::app_data_dir(app) else {
            return false;
        };
        let Some(core) = Self::owned_speech_runtime_root_for_app(app) else {
            return false;
        };
        crate::pyannote_runtime::environment_is_prepared(
            &crate::pyannote_runtime::environment_dir(&data),
            &core,
        )
    }

    #[cfg(not(feature = "ci-mock-transcription"))]
    pub(crate) fn diarize_pyannote(
        &self,
        audio: &[f32],
        model_id: &str,
        cancellation: &crate::cancellation::Cancellation,
    ) -> Result<Vec<crate::speech_analysis::SpeakerTurn>, String> {
        let whisper = crate::speech_analysis::model_uses_owned_whisperx(model_id);
        let backend = if whisper {
            crate::whisperx_runtime::speaker_component()
                .model_id
                .as_str()
        } else {
            crate::pyannote_runtime::canonical_model(model_id)?
        };
        let python = self.ensure_pyannote_environment(cancellation)?;
        let core = self
            .resolve_owned_speech_runtime_path()
            .ok_or("The managed Python core is missing.")?;
        let adapter = crate::portable::resolve_resource(
            &self.app_handle,
            "resources/python/vox_jot_pyannote",
        )
        .map_err(|error| error.to_string())?;
        let source = crate::speech_analysis::get_model(&self.app_handle, model_id)
            .filter(|model| model.installed)
            .and_then(|model| model.local_path)
            .ok_or("Install the canonical speaker pipeline through Model Hub.")?;
        let source = if whisper {
            std::path::Path::new(&source)
                .join(&crate::whisperx_runtime::speaker_component().folder)
                .to_string_lossy()
                .into_owned()
        } else {
            source
        };
        let session = self.pyannote_runtime.ensure_started_if(
            crate::pyannote_runtime::protocol(),
            &|| {
                cancellation.is_cancelled()
                    || self.closing.load(std::sync::atomic::Ordering::Acquire)
                    || crate::app_shutdown_started()
            },
            || crate::pyannote_runtime::command(&python, &adapter, &core),
        )?;
        // The authenticated device descriptor is cached before any model load.
        // Metal competes with MLX; CPU remains independent on every platform.
        let gate = match session.execution_device() {
            Some(crate::owned_speech_runtime::SpeechExecutionDevice::Mps) => self
                .app_handle
                .try_state::<Arc<crate::managers::transcription::TranscriptionManager>>()
                .ok_or("The speech resource manager is unavailable.")?
                .resource_admission(crate::transcription_resources::ResourceKey::MlxAudio),
            Some(
                crate::owned_speech_runtime::SpeechExecutionDevice::Cpu
                | crate::owned_speech_runtime::SpeechExecutionDevice::Cuda,
            ) => self.pyannote_admission.clone(),
            None => {
                self.pyannote_runtime.preempt_session(&session);
                return Err("The speaker execution resource was not identified.".into());
            }
        };
        let _admission = gate
            .acquire(
                crate::inference_admission::Priority::Background,
                cancellation,
            )
            .map_err(|error| error.to_string())?;
        let mut model = crate::pyannote_runtime::prepare(
            self.pyannote_runtime.clone(),
            session,
            source,
            backend,
            gate,
            cancellation,
        )?;
        let result = model.diarize(audio, cancellation)?;
        model.release_cached(cancellation)?;
        Ok(if whisper {
            crate::whisperx_runtime::canonical_speaker_turns(result.speaker_turns)
        } else {
            result.speaker_turns
        })
    }

    #[cfg(feature = "ci-mock-transcription")]
    pub(crate) fn diarize_pyannote(
        &self,
        _audio: &[f32],
        _model_id: &str,
        _cancellation: &crate::cancellation::Cancellation,
    ) -> Result<Vec<crate::speech_analysis::SpeakerTurn>, String> {
        Err("Real Pyannote speaker is unavailable in the CI mock build.".into())
    }

    pub(crate) fn whisperx_runtime_installed_for_app(app: &AppHandle) -> bool {
        let Ok(data) = crate::portable::app_data_dir(app) else {
            return false;
        };
        let Some(core) = Self::owned_speech_runtime_root_for_app(app) else {
            return false;
        };
        crate::whisperx_runtime::environment_is_prepared(
            &crate::whisperx_runtime::environment_dir(&data),
            &core,
        )
    }

    #[cfg(not(feature = "ci-mock-transcription"))]
    pub(crate) fn transcribe_whisperx(
        &self,
        audio: &[f32],
        model_id: &str,
        cancellation: &crate::cancellation::Cancellation,
    ) -> Result<(String, Vec<crate::helpers::subtitles::TimedSegment>), String> {
        crate::whisperx_runtime::canonical_model(model_id)?;
        let python = self.ensure_whisperx_environment(cancellation)?;
        let core = self
            .resolve_owned_speech_runtime_path()
            .ok_or("The managed Python core is missing.")?;
        let adapter = crate::portable::resolve_resource(
            &self.app_handle,
            "resources/python/vox_jot_whisperx",
        )
        .map_err(|error| error.to_string())?;
        let source = crate::speech_analysis::get_model(&self.app_handle, model_id)
            .filter(|model| model.installed)
            .and_then(|model| model.local_path)
            .ok_or("Install the canonical WhisperX ASR model through Model Hub.")?;
        let session = self.whisperx_runtime.ensure_started_if(
            crate::whisperx_runtime::protocol(),
            &|| {
                cancellation.is_cancelled()
                    || self.closing.load(std::sync::atomic::Ordering::Acquire)
                    || crate::app_shutdown_started()
            },
            || crate::whisperx_runtime::command(&python, &adapter, &core),
        )?;
        // The authenticated device descriptor is cached before any model load.
        // CTranslate2 uses CPU/CUDA; it never claims the MLX/Metal resource.
        let gate = match session.execution_device() {
            Some(
                crate::owned_speech_runtime::SpeechExecutionDevice::Cpu
                | crate::owned_speech_runtime::SpeechExecutionDevice::Cuda,
            ) => self.whisperx_admission.clone(),
            _ => {
                self.whisperx_runtime.preempt_session(&session);
                return Err("The ASR execution resource was not identified.".into());
            }
        };
        let _admission = gate
            .acquire(
                crate::inference_admission::Priority::Background,
                cancellation,
            )
            .map_err(|error| error.to_string())?;
        let mut model = crate::whisperx_runtime::prepare(
            self.whisperx_runtime.clone(),
            session,
            source,
            model_id,
            gate,
            cancellation,
        )?;
        let result = model.transcribe_with_segments(
            audio,
            16000,
            cancellation,
            true,
            crate::managers::TranscriptionTextPolicy::ProviderText,
            true,
        )?;
        model.release_cached(cancellation)?;
        Ok((result.text, result.segments))
    }

    #[cfg(feature = "ci-mock-transcription")]
    pub(crate) fn transcribe_whisperx(
        &self,
        _audio: &[f32],
        _model_id: &str,
        _cancellation: &crate::cancellation::Cancellation,
    ) -> Result<(String, Vec<crate::helpers::subtitles::TimedSegment>), String> {
        Err("Real WhisperX ASR is unavailable in the CI mock build.".into())
    }

    pub(crate) fn transformers_asr_runtime_installed_for_app(app: &AppHandle) -> bool {
        let Ok(data) = crate::portable::app_data_dir(app) else {
            return false;
        };
        let Some(core) = Self::owned_speech_runtime_root_for_app(app) else {
            return false;
        };
        crate::transformers_asr_runtime::environment_is_prepared(
            &crate::transformers_asr_runtime::environment_dir(&data),
            &core,
        )
    }

    #[cfg(not(feature = "ci-mock-transcription"))]
    pub(crate) fn transcribe_transformers_asr(
        &self,
        audio: &[f32],
        model_id: &str,
        cancellation: &crate::cancellation::Cancellation,
    ) -> Result<(String, Vec<crate::helpers::subtitles::TimedSegment>), String> {
        crate::transformers_asr_runtime::canonical_model(model_id)?;
        let python = self.ensure_transformers_asr_environment(cancellation)?;
        let core = self
            .resolve_owned_speech_runtime_path()
            .ok_or("The managed Python core is missing.")?;
        let adapter = crate::portable::resolve_resource(
            &self.app_handle,
            "resources/python/vox_jot_transformers_asr",
        )
        .map_err(|error| error.to_string())?;
        let source = crate::speech_analysis::get_model(&self.app_handle, model_id)
            .filter(|model| model.installed)
            .and_then(|model| model.local_path)
            .ok_or("Install the canonical ASR model through Model Hub.")?;
        let session = self.transformers_asr_runtime.ensure_started_if(
            crate::transformers_asr_runtime::protocol(),
            &|| {
                cancellation.is_cancelled()
                    || self.closing.load(std::sync::atomic::Ordering::Acquire)
                    || crate::app_shutdown_started()
            },
            || crate::transformers_asr_runtime::command(&python, &adapter, &core),
        )?;
        // The authenticated device descriptor is cached before any model load.
        // Metal competes with MLX; CPU remains independent on every platform.
        let gate = match session.execution_device() {
            Some(crate::owned_speech_runtime::SpeechExecutionDevice::Mps) => self
                .app_handle
                .try_state::<Arc<crate::managers::transcription::TranscriptionManager>>()
                .ok_or("The speech resource manager is unavailable.")?
                .resource_admission(crate::transcription_resources::ResourceKey::MlxAudio),
            Some(
                crate::owned_speech_runtime::SpeechExecutionDevice::Cpu
                | crate::owned_speech_runtime::SpeechExecutionDevice::Cuda,
            ) => self.transformers_asr_admission.clone(),
            None => {
                self.transformers_asr_runtime.preempt_session(&session);
                return Err("The ASR execution resource was not identified.".into());
            }
        };
        let _admission = gate
            .acquire(
                crate::inference_admission::Priority::Background,
                cancellation,
            )
            .map_err(|error| error.to_string())?;
        let mut model = crate::transformers_asr_runtime::prepare(
            self.transformers_asr_runtime.clone(),
            session,
            source,
            model_id,
            gate,
            cancellation,
        )?;
        let result = model.transcribe_with_policy(
            audio,
            16000,
            cancellation,
            true,
            crate::managers::TranscriptionTextPolicy::ProviderText,
        )?;
        model.release_cached(cancellation)?;
        Ok((result.text, result.segments))
    }

    #[cfg(feature = "ci-mock-transcription")]
    pub(crate) fn transcribe_transformers_asr(
        &self,
        _audio: &[f32],
        _model_id: &str,
        _cancellation: &crate::cancellation::Cancellation,
    ) -> Result<(String, Vec<crate::helpers::subtitles::TimedSegment>), String> {
        Err("Real Transformers ASR is unavailable in the CI mock build.".into())
    }

    #[cfg(not(feature = "ci-mock-transcription"))]
    pub(crate) fn classify_emotion(
        &self,
        audio: &[f32],
        model_id: &str,
        cancellation: &crate::cancellation::Cancellation,
    ) -> Result<crate::speech_analysis::EmotionResult, String> {
        if !crate::speech_analysis::model_uses_owned_emotion(model_id) {
            return Err("Unknown canonical emotion model.".into());
        }
        let python = self.ensure_emotion_environment(cancellation)?;
        let core = self
            .resolve_owned_speech_runtime_path()
            .ok_or("The managed Python core is missing.")?;
        let adapter =
            crate::portable::resolve_resource(&self.app_handle, "resources/python/vox_jot_emotion")
                .map_err(|error| error.to_string())?;
        let source = crate::storage_paths::speech_analysis_models_dir(&self.app_handle)
            .map_err(|error| error.to_string())?
            .join(model_id)
            .to_string_lossy()
            .into_owned();
        // All file/meeting/watch/API emotion requests share this CPU owner.
        // It has no GPU or live-dictation demand: unrelated inference stays independent.
        let gate = self.emotion_admission.clone();
        let _admission = gate
            .acquire(
                crate::inference_admission::Priority::Background,
                cancellation,
            )
            .map_err(|error| error.to_string())?;
        let session = self.emotion_runtime.ensure_started_if(
            crate::emotion_runtime::protocol(),
            &|| {
                cancellation.is_cancelled()
                    || self.closing.load(std::sync::atomic::Ordering::Acquire)
                    || crate::app_shutdown_started()
            },
            || crate::emotion_runtime::command(&python, &adapter, &core),
        )?;
        let mut model = crate::emotion_runtime::prepare(
            self.emotion_runtime.clone(),
            session,
            source,
            gate,
            cancellation,
        )?;
        let result = model.classify_emotion(audio, cancellation)?;
        model.release_cached(cancellation)?;
        Ok(result.emotion)
    }

    #[cfg(feature = "ci-mock-transcription")]
    pub(crate) fn classify_emotion(
        &self,
        _audio: &[f32],
        _model_id: &str,
        _cancellation: &crate::cancellation::Cancellation,
    ) -> Result<crate::speech_analysis::EmotionResult, String> {
        Err("Real emotion analysis is unavailable in the CI mock build.".into())
    }

    pub fn higgs_audio_runtime_installed_for_app(app: &tauri::AppHandle) -> bool {
        let Ok(app_data_dir) = crate::portable::app_data_dir(app) else {
            return false;
        };
        let Some(core) = Self::owned_speech_runtime_root_for_app(app) else {
            return false;
        };
        crate::higgs_runtime::environment_is_prepared(
            &crate::higgs_runtime::environment_dir(&app_data_dir),
            &core,
        )
    }

    pub(crate) fn ensure_mlx_tts_runtime(
        &self,
        cancelled: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<Arc<SpeechRuntimeSession>, String> {
        if !Self::supports_mlx_audio_backend() {
            return Err("MLX speech is available only on Apple Silicon Macs.".into());
        }
        let cancel = || {
            cancelled.load(std::sync::atomic::Ordering::Acquire)
                || self.closing.load(std::sync::atomic::Ordering::Acquire)
        };
        let _setup = loop {
            if cancel() {
                return Err("Speech output was cancelled.".into());
            }
            match self.mlx_tts_setup.try_lock() {
                Ok(guard) => break guard,
                Err(std::sync::TryLockError::Poisoned(error)) => break error.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => {
                    std::thread::sleep(std::time::Duration::from_millis(20))
                }
            }
        };
        let core = if let Some(core) = self.resolve_owned_speech_runtime_path() {
            core
        } else {
            let tts = self
                .app_handle
                .try_state::<Arc<crate::tts::TtsManager>>()
                .ok_or("The managed Python installer is unavailable.")?;
            self.emit_setup_progress(
                "installing-runtime",
                "Installing the app-managed Python core.",
            );
            crate::owned_speech_runtime::speech_block_on(
                tts.ensure_managed_speech_runtime_installed(Some(cancelled.clone())),
            )??
        };
        let data =
            crate::portable::app_data_dir(&self.app_handle).map_err(|error| error.to_string())?;
        self.emit_setup_progress(
            "preparing-runtime",
            "Preparing the owned MLX speech environment.",
        );
        let python = crate::mlx_tts_runtime::prepare_environment(
            &crate::mlx_tts_runtime::environment_dir(&data),
            &core,
            &cancel,
        )?;
        let adapter =
            crate::portable::resolve_resource(&self.app_handle, "resources/python/vox_jot_mlx_tts")
                .map_err(|error| error.to_string())?;
        let session = self.mlx_tts_runtime.ensure_started_if(
            crate::mlx_tts_runtime::protocol(),
            &cancel,
            || crate::mlx_tts_runtime::command(&python, &adapter, &core),
        )?;
        self.emit_setup_progress("ready", "The MLX speech runtime is ready.");
        Ok(session)
    }

    pub(crate) fn prepare_mlx_tts_model(
        &self,
        model_id: &str,
        model: crate::tts::assets::Lease,
        dependencies_root: String,
        cancelled: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<crate::mlx_tts_runtime::MlxTtsLease, String> {
        let preparation = crate::mlx_tts_runtime::TtsPreparation::new(
            self.mlx_tts_readiness.clone(),
            model_id,
            model.binding(),
        );
        let setup = (|| {
            let session = self.ensure_mlx_tts_runtime(cancelled.clone())?;
            let manager = self
                .app_handle
                .try_state::<Arc<crate::managers::transcription::TranscriptionManager>>()
                .ok_or("The speech resource manager is unavailable.")?;
            let gate =
                manager.resource_admission(crate::transcription_resources::ResourceKey::MlxAudio);
            Ok::<_, String>((session, gate))
        })();
        let (session, gate) = setup.inspect_err(|error| preparation.failed(&cancelled, error))?;
        crate::mlx_tts_runtime::MlxTtsLease::prepare(
            self.mlx_tts_runtime.clone(),
            session,
            model,
            dependencies_root,
            gate,
            &cancelled,
            preparation,
        )
    }

    /// Mutation uses the blocking owned-child snapshot/reap boundary, never
    /// the nonblocking catalog probe to infer that no warm worker exists.
    pub(crate) fn mlx_tts_model_mutation_owner(&self) -> Arc<OwnedSpeechRuntime> {
        self.mlx_tts_runtime.clone()
    }

    pub(crate) fn mlx_tts_catalog_readiness(
        &self,
        model_id: &str,
        installed: bool,
        binding: Option<&crate::tts::assets::Binding>,
    ) -> crate::model_platform::ModelReadiness {
        let identity = binding.map(|binding| binding.readiness_identity());
        self.mlx_tts_readiness
            .for_model_with_identity(model_id, installed, identity.as_deref())
    }

    fn ensure_owned_pcm_environment(
        &self,
        family: OwnedPcmFamily,
        cancellation: &crate::cancellation::Cancellation,
    ) -> Result<PathBuf, String> {
        let (setup, backend, label) = match family {
            OwnedPcmFamily::Gemma => (&self.gemma_setup, "gemma_audio", "Gemma audio"),
            OwnedPcmFamily::Higgs => (&self.higgs_setup, "higgs_audio", "Higgs audio"),
            OwnedPcmFamily::Emotion => (&self.emotion_setup, "emotion", "emotion analysis"),
            OwnedPcmFamily::Pyannote => (&self.pyannote_setup, "pyannote", "Pyannote speaker"),
            OwnedPcmFamily::Whisperx => (&self.whisperx_setup, "whisperx", "WhisperX ASR"),
            OwnedPcmFamily::TransformersAsr => (
                &self.transformers_asr_setup,
                "transformers_asr",
                "Transformers file ASR",
            ),
        };
        let cancelled = || {
            cancellation.is_cancelled()
                || self.closing.load(std::sync::atomic::Ordering::Acquire)
                || crate::app_shutdown_started()
        };
        let _setup = loop {
            if cancelled() {
                return Err(format!("{label} setup was cancelled."));
            }
            match setup.try_lock() {
                Ok(guard) => break guard,
                Err(std::sync::TryLockError::Poisoned(error)) => break error.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => {
                    std::thread::sleep(std::time::Duration::from_millis(20))
                }
            }
        };
        let core = if let Some(core) = self.resolve_owned_speech_runtime_path() {
            core
        } else {
            let tts = self
                .app_handle
                .try_state::<Arc<crate::tts::TtsManager>>()
                .ok_or("The managed Python installer is unavailable.")?;
            let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let cancel_flag = flag.clone();
            let _registration = cancellation.subscribe(move || {
                cancel_flag.store(true, std::sync::atomic::Ordering::Release);
            });
            crate::owned_speech_runtime::speech_block_on(
                tts.ensure_managed_speech_runtime_installed(Some(flag)),
            )??
        };
        let data =
            crate::portable::app_data_dir(&self.app_handle).map_err(|error| error.to_string())?;
        let environment = match family {
            OwnedPcmFamily::Gemma => crate::gemma_runtime::environment_dir(&data),
            OwnedPcmFamily::Higgs => crate::higgs_runtime::environment_dir(&data),
            OwnedPcmFamily::Emotion => crate::emotion_runtime::environment_dir(&data),
            OwnedPcmFamily::Pyannote => crate::pyannote_runtime::environment_dir(&data),
            OwnedPcmFamily::Whisperx => crate::whisperx_runtime::environment_dir(&data),
            OwnedPcmFamily::TransformersAsr => {
                crate::transformers_asr_runtime::environment_dir(&data)
            }
        };
        // File-only WhisperX prepares bundled assets once. Reusing its profile
        // does not emit another install cycle or reread its large VAD payload.
        if matches!(family, OwnedPcmFamily::Whisperx)
            && crate::whisperx_runtime::environment_is_prepared(&environment, &core)
        {
            return Ok(crate::owned_python_environment::python(&environment));
        }
        let _ = self.app_handle.emit("speech-backend-setup-progress", serde_json::json!({
            "backend":backend, "stage":"preparing-runtime", "detail":format!("Preparing the app-managed {label} environment.")
        }));
        let python = match family {
            OwnedPcmFamily::Gemma => {
                crate::gemma_runtime::prepare_environment(&environment, &core, &cancelled)
            }
            OwnedPcmFamily::Higgs => {
                crate::higgs_runtime::prepare_environment(&environment, &core, &cancelled)
            }
            OwnedPcmFamily::Whisperx => {
                let adapter = crate::portable::resolve_resource(
                    &self.app_handle,
                    "resources/python/vox_jot_whisperx",
                )
                .map_err(|error| error.to_string())?;
                crate::whisperx_runtime::prepare_environment(
                    &environment,
                    &core,
                    &adapter,
                    &cancelled,
                )
            }
            OwnedPcmFamily::Emotion => {
                crate::emotion_runtime::prepare_environment(&environment, &core, &cancelled)
            }
            OwnedPcmFamily::Pyannote => {
                crate::pyannote_runtime::prepare_environment(&environment, &core, &cancelled)
            }
            OwnedPcmFamily::TransformersAsr => {
                crate::transformers_asr_runtime::prepare_environment(
                    &environment,
                    &core,
                    &cancelled,
                )
            }
        }?;
        let _ = self.app_handle.emit("speech-backend-setup-progress", serde_json::json!({
            "backend":backend, "stage":"ready", "detail":format!("The {label} environment is prepared.")
        }));
        Ok(python)
    }

    pub(crate) fn ensure_gemma_audio_environment(
        &self,
        cancellation: &crate::cancellation::Cancellation,
    ) -> Result<PathBuf, String> {
        self.ensure_owned_pcm_environment(OwnedPcmFamily::Gemma, cancellation)
    }
    pub(crate) fn ensure_higgs_audio_environment(
        &self,
        cancellation: &crate::cancellation::Cancellation,
    ) -> Result<PathBuf, String> {
        self.ensure_owned_pcm_environment(OwnedPcmFamily::Higgs, cancellation)
    }
    pub(crate) fn ensure_emotion_environment(
        &self,
        cancellation: &crate::cancellation::Cancellation,
    ) -> Result<PathBuf, String> {
        self.ensure_owned_pcm_environment(OwnedPcmFamily::Emotion, cancellation)
    }
    pub(crate) fn ensure_pyannote_environment(
        &self,
        cancellation: &crate::cancellation::Cancellation,
    ) -> Result<PathBuf, String> {
        self.ensure_owned_pcm_environment(OwnedPcmFamily::Pyannote, cancellation)
    }
    pub(crate) fn invalidate_pyannote(&self) {
        self.pyannote_runtime.stop();
    }
    pub(crate) fn ensure_whisperx_environment(
        &self,
        cancellation: &crate::cancellation::Cancellation,
    ) -> Result<PathBuf, String> {
        self.ensure_owned_pcm_environment(OwnedPcmFamily::Whisperx, cancellation)
    }
    pub(crate) fn invalidate_whisperx(&self) {
        self.whisperx_runtime.stop();
    }
    pub(crate) fn ensure_transformers_asr_environment(
        &self,
        cancellation: &crate::cancellation::Cancellation,
    ) -> Result<PathBuf, String> {
        self.ensure_owned_pcm_environment(OwnedPcmFamily::TransformersAsr, cancellation)
    }

    /// Model mutations end the cache generation before replacing/removing its files.
    pub(crate) fn invalidate_transformers_asr(&self) {
        self.transformers_asr_runtime.stop();
    }
    #[cfg(not(feature = "ci-mock-transcription"))]
    pub(crate) fn prepare_gemma_stt_engine(
        &self,
        source: String,
        model_id: &str,
        gate: Arc<crate::inference_admission::InferenceAdmission>,
        cancellation: &crate::cancellation::Cancellation,
    ) -> Result<crate::gemma_runtime::GemmaSttEngine, String> {
        let backend = crate::gemma_runtime::backend_for_model(model_id)?;
        let python = self.ensure_gemma_audio_environment(cancellation)?;
        let core = self
            .resolve_owned_speech_runtime_path()
            .ok_or("The managed Python core is missing.")?;
        let adapter =
            crate::portable::resolve_resource(&self.app_handle, "resources/python/vox_jot_gemma")
                .map_err(|error| error.to_string())?;
        let session = self.gemma_runtime.ensure_started_if(
            crate::gemma_runtime::protocol(),
            &|| {
                cancellation.is_cancelled()
                    || self.closing.load(std::sync::atomic::Ordering::Acquire)
                    || crate::app_shutdown_started()
            },
            || crate::gemma_runtime::command(&python, &adapter, &core),
        )?;
        crate::gemma_runtime::GemmaSttEngine::prepare(
            self.gemma_runtime.clone(),
            session,
            source,
            backend,
            gate,
            cancellation,
        )
    }

    #[cfg(not(feature = "ci-mock-transcription"))]
    pub(crate) fn prepare_higgs_stt_engine(
        &self,
        source: String,
        model_id: &str,
        gate: Arc<crate::inference_admission::InferenceAdmission>,
        cancellation: &crate::cancellation::Cancellation,
    ) -> Result<crate::higgs_runtime::HiggsSttEngine, String> {
        let backend = crate::higgs_runtime::backend_for_model(model_id)?;
        let python = self.ensure_higgs_audio_environment(cancellation)?;
        let core = self
            .resolve_owned_speech_runtime_path()
            .ok_or("The managed Python core is missing.")?;
        let adapter =
            crate::portable::resolve_resource(&self.app_handle, "resources/python/vox_jot_higgs")
                .map_err(|error| error.to_string())?;
        let session = self.higgs_runtime.ensure_started_if(
            crate::higgs_runtime::protocol(),
            &|| {
                cancellation.is_cancelled()
                    || self.closing.load(std::sync::atomic::Ordering::Acquire)
                    || crate::app_shutdown_started()
            },
            || crate::higgs_runtime::command(&python, &adapter, &core),
        )?;
        crate::higgs_runtime::HiggsSttEngine::prepare(
            self.higgs_runtime.clone(),
            session,
            source,
            backend,
            gate,
            cancellation,
        )
    }

    pub(crate) fn diarize_polyvoice(
        &self,
        audio: &[f32],
        model_id: &str,
        cancellation: &crate::cancellation::Cancellation,
    ) -> Result<Vec<crate::speech_analysis::SpeakerTurn>, String> {
        if model_id != crate::speech_analysis::POLYVOICE_DIARIZATION_ID {
            return Err("Unknown canonical native speaker model.".into());
        }
        self.polyvoice_runtime.diarize(audio, cancellation, || {
            crate::portable::resolve_resource(&self.app_handle, "resources/models/polyvoice")
                .map_err(|error| format!("The bundled Polyvoice models are unavailable: {error}"))
        })
    }

    pub fn process_ids(&self) -> Vec<u32> {
        [
            self.speech_runtime.process_id(),
            self.mlx_runtime[0].process_id(),
            self.mlx_runtime[1].process_id(),
            self.mlx_diarization_runtime.process_id(),
            self.mlx_tts_runtime.process_id(),
            self.gemma_runtime.process_id(),
            self.higgs_runtime.process_id(),
            self.emotion_runtime.process_id(),
            self.transformers_asr_runtime.process_id(),
            self.whisperx_runtime.process_id(),
            self.pyannote_runtime.process_id(),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    pub fn stop(&self) {
        self.closing
            .store(true, std::sync::atomic::Ordering::Release);
        self.emotion_admission.close();
        self.transformers_asr_admission.close();
        self.whisperx_admission.close();
        self.pyannote_admission.close();
        self.polyvoice_runtime.stop();
        self.speech_runtime.stop();
        for owner in &self.mlx_runtime {
            owner.stop();
        }
        self.mlx_diarization_runtime.stop();
        self.mlx_tts_runtime.stop();
        self.gemma_runtime.stop();
        self.higgs_runtime.stop();
        self.emotion_runtime.stop();
        self.transformers_asr_runtime.stop();
        self.whisperx_runtime.stop();
        self.pyannote_runtime.stop();
    }
}

impl Drop for SidecarManager {
    fn drop(&mut self) {
        self.stop();
    }
}
