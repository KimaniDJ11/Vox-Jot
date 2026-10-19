use crate::model_platform::{
    CapabilityFlags, CatalogModelDescriptor, CatalogSourceKind, DomainCatalog, ModelDomain,
    ProviderDescriptor, RuntimeRequirement,
};
use crate::owned_speech_runtime::{SpeechOperation, SpeechRuntimeSession};
use crate::portable;
use crate::settings::{
    default_tts_model_store_dir, get_settings, is_local_base_url, AppSettings, TtsEnginePreference,
    TtsVoicePreset, TtsVoiceTuningSettings, TTS_MODEL_LFM_AUDIO_GGUF_DEFAULT_ID,
    TTS_MODEL_LOCAL_SIDECAR_DEFAULT_ID, TTS_MODEL_SYSTEM_DEFAULT_ID,
    TTS_MODEL_VIBEVOICE_DEFAULT_ID, TTS_PROVIDER_CHATTERBOX_ID, TTS_PROVIDER_KOKORO_ID,
    TTS_PROVIDER_LFM_AUDIO_GGUF_ID, TTS_PROVIDER_LOCAL_SIDECAR_API_ID,
    TTS_PROVIDER_MLX_BREEZE_TTS_ID, TTS_PROVIDER_MLX_KOKORO_ID, TTS_PROVIDER_MLX_ORPHEUS_ID,
    TTS_PROVIDER_OPENVOICE_ID, TTS_PROVIDER_QWEN3_NATIVE_ID, TTS_PROVIDER_SHERPA_PACK_ID,
    TTS_PROVIDER_SUPERTONIC_ID, TTS_PROVIDER_SYSTEM_BUILTIN_ID, TTS_PROVIDER_VIBEVOICE_ID,
    TTS_PROVIDER_XTTS_ID,
};
use crate::sidecar::SidecarBackend;
use crate::tts_profiles;
use log::{info, warn};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

mod catalog;
mod chunking;
mod controls;
mod downloads;
mod execution;
mod install;
mod migration;
mod readback;
mod runtime;
mod sidecar;
mod voices;

#[cfg(test)]
mod tests;

pub(crate) fn control_contract_fixture() -> serde_json::Value {
    controls::contract_fixture()
}

pub(crate) use catalog::{
    retired_tts_model_ids, supported_voice_profile_compatibility, tts_model_id_for_hf_repo,
};
pub use chunking::{chunk_text, normalize_locale};
pub use readback::{build_auto_speak_plan, choose_readback_locale, default_preview_request};

use catalog::{
    ensure_mlx_audio_definition_available, first_mlx_audio_model_for_provider,
    mlx_audio_definition_available, mlx_audio_model_supports_inline_tags,
    mlx_audio_runtime_supported, mlx_audio_tts_model_definition, provider_is_mlx_audio,
    provider_uses_managed_speech_runtime, ManagedRuntimeModelDefinition,
    MlxAudioTtsModelDefinition, PackDefinition, Qwen3PackDefinition, Qwen3PackFeatures,
    RuntimeListenCapabilities, RuntimeListenCatalogResponse, RuntimeListenModelCatalogEntry,
    RuntimeListenProviderCatalogEntry, RuntimeListenProviderDefinition, RuntimeListenReadiness,
    RuntimeListenState, RuntimeListenVoiceEntry, SherpaPackManifest,
    MANAGED_RUNTIME_MODEL_DEFINITIONS, MLX_AUDIO_TTS_MODEL_DEFINITIONS, PACK_DEFINITIONS,
    QWEN3_PACK_DEFINITIONS,
};
use chunking::{locale_language, locale_matches};
use downloads::SnapshotLayout;
use migration::{legacy_dev_tts_store_dir, migrate_legacy_tts_model_layout};
use readback::{is_preview_trigger, LastOutput};
use runtime::{
    current_runtime_platform_id, ensure_profile_supports_qwen3_base,
    managed_speech_runtime_definition, managed_speech_runtime_entrypoint,
    mlx_audio_language_for_locale, qwen3_language_for_locale, qwen3_runtime_binary_path,
    qwen3_runtime_definition, resolve_extracted_root, sherpa_runtime_binary_path,
    sherpa_runtime_definition, synthesize_lfm_audio_gguf_chunk, synthesize_mlx_audio_chunk,
    synthesize_qwen3_chunk, synthesize_sherpa_chunk, synthesize_system_chunk,
    synthesize_vibevoice_chunk, ManagedSpeechRuntimeDefinition, MlxAudioCloneProfile,
    MlxAudioContext, Qwen3CloneProfile, Qwen3Context, SherpaContext,
};
use sidecar::{
    sidecar_error_detail, sidecar_runtime_target, synthesize_sidecar_chunk, SidecarTransport,
    DEFAULT_SIDECAR_URL,
};
#[cfg(target_os = "macos")]
use voices::macos_system_voices;
#[cfg(target_os = "windows")]
use voices::windows_system_voices;
use voices::{
    is_valid_mlx_voice_id, mlx_voice_label, mlx_voice_locale, mlx_voice_locale_for_provider,
};

const DEFAULT_TTS_ASSET_BASE_URL: &str =
    "https://huggingface.co/IrieDinamik/vox-jot-models/resolve/main/tts/releases";
const HIDDEN_RUNTIME_MODEL_IDS: &[&str] = &[];
const APP_PATH_BLOCKED_TTS_MODEL_ISSUES: &[(&str, &str)] = &[];
const LFM_AUDIO_GGUF_HF_REPO_ID: &str = "IrieDinamik/LiquidAI-LFM2.5-Audio-1.5B-GGUF";
const LFM_AUDIO_GGUF_HF_FILES: &[(&str, &str)] = &[
    ("LFM2.5-Audio-1.5B-Q4_0.gguf", "LFM2.5-Audio-1.5B-Q4_0.gguf"),
    (
        "mmproj-LFM2.5-Audio-1.5B-Q4_0.gguf",
        "mmproj-LFM2.5-Audio-1.5B-Q4_0.gguf",
    ),
    (
        "vocoder-LFM2.5-Audio-1.5B-Q4_0.gguf",
        "vocoder-LFM2.5-Audio-1.5B-Q4_0.gguf",
    ),
    (
        "tokenizer-LFM2.5-Audio-1.5B-Q4_0.gguf",
        "tokenizer-LFM2.5-Audio-1.5B-Q4_0.gguf",
    ),
    (
        "runners/llama-liquid-audio-macos-arm64.zip",
        "llama-liquid-audio-macos-arm64.zip",
    ),
];
const VIBEVOICE_HF_REPO_ID: &str = "IrieDinamik/microsoft-VibeVoice-Realtime-0.5B";
const VIBEVOICE_HF_FILES: &[(&str, &str)] = &[
    ("config.json", "config.json"),
    ("model.safetensors", "model.safetensors"),
    ("preprocessor_config.json", "preprocessor_config.json"),
];
const KUGEL_AUDIO_TOKENIZER_HF_REPO_ID: &str = "Qwen/Qwen2.5-7B";
const KUGEL_AUDIO_TOKENIZER_HF_FILES: &[(&str, &str)] = &[
    ("merges.txt", "merges.txt"),
    ("tokenizer.json", "tokenizer.json"),
    ("tokenizer_config.json", "tokenizer_config.json"),
    ("vocab.json", "vocab.json"),
];

fn app_path_blocked_tts_model_issue(model_id: &str) -> Option<&'static str> {
    APP_PATH_BLOCKED_TTS_MODEL_ISSUES
        .iter()
        .find_map(|(blocked_id, issue)| (*blocked_id == model_id).then_some(*issue))
}

pub(crate) fn managed_speech_runtime_archive_for_app() -> Option<(&'static str, String)> {
    managed_speech_runtime_definition()
        .map(|definition| (definition.platform_id, definition.archive_name))
}

pub(crate) fn resolve_speech_runtime_root_for_app(base_dir: &Path) -> Option<PathBuf> {
    resolve_extracted_root(base_dir)
}

pub(crate) use install::install_bundled_speech_archive;

fn managed_speech_runtime_is_current(root: &Path) -> bool {
    if managed_speech_runtime_entrypoint(root).is_none()
        || !crate::owned_speech_runtime::runtime_protocol_is_current(root)
        || crate::owned_speech_runtime::managed_python_path(root).is_none()
    {
        return false;
    }

    let config_path = root.join("runtime").join("config.py");
    let config_path = if config_path.exists() {
        config_path
    } else {
        root.join("config.py")
    };
    let Ok(config) = fs::read_to_string(&config_path) else {
        return false;
    };

    let missing_model_ids: Vec<_> = MANAGED_RUNTIME_MODEL_DEFINITIONS
        .iter()
        .filter(|definition| !config.contains(definition.model_id))
        .map(|definition| definition.model_id)
        .collect();
    if !missing_model_ids.is_empty() {
        warn!(
            "Installed Speech runtime is missing managed model support: {}",
            missing_model_ids.join(", ")
        );
        return false;
    }

    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum TtsEngineKind {
    System,
    SherpaOnnx,
    Sidecar,
    MlxNative,
    Qwen3Native,
    LfmAudioGguf,
    VibeVoice,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct VoiceInfo {
    pub id: String,
    pub label: String,
    pub locale: Option<String>,
    pub engine: TtsEngineKind,
    pub installed: bool,
    pub available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct TtsPackInfo {
    pub id: String,
    pub label: String,
    pub locale: String,
    pub voice_id: String,
    pub archive_name: String,
    pub source_url: String,
    pub installed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct SpeakRequest {
    pub text: String,
    pub locale: Option<String>,
    pub preferred_voice_id: Option<String>,
    pub preset_id: Option<String>,
    pub inline_preset: Option<TtsVoicePreset>,
    pub trigger: Option<String>,
    pub remember_last_output: bool,
}

#[derive(Debug, Clone, Default)]
pub struct TtsHistoryContext {
    pub tts_requested: Option<bool>,
    pub tts_engine: Option<String>,
    pub tts_voice_id: Option<String>,
    pub tts_locale: Option<String>,
    pub tts_trigger: Option<String>,
    pub tts_status: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TtsAutoSpeakPlan {
    pub should_speak: bool,
    pub text: String,
    pub locale: Option<String>,
    pub trigger: String,
    pub tts_requested: bool,
    pub tts_engine: Option<String>,
    pub tts_voice_id: Option<String>,
    pub tts_locale: Option<String>,
    pub tts_status: Option<String>,
}

pub struct TtsManager {
    app_handle: AppHandle,
    playback_tracker: Mutex<TtsPlaybackTracker>,
    audio_policy: Arc<crate::audio_policy::AudioPolicy>,
    jobs: execution::SpeechJobs,
    last_output: Mutex<Option<LastOutput>>,
    cached_system_voices: Mutex<Option<Vec<VoiceInfo>>>,
    active_model_uses: Arc<Mutex<HashMap<String, usize>>>,
}

/// Completed renderer outputs stay owned through worker/response handoff.
/// Errors, cancellation and a dropped receiver delete them automatically.
#[derive(Default)]
pub(crate) struct RenderedAudioFiles(Vec<PathBuf>);

impl RenderedAudioFiles {
    /// Public synthesis APIs explicitly hand these paths to their authenticated
    /// caller. This transfers ownership without copying files or adding I/O.
    pub(crate) fn into_paths(mut self) -> Vec<PathBuf> {
        std::mem::take(&mut self.0)
    }
}
impl AsRef<[PathBuf]> for RenderedAudioFiles {
    fn as_ref(&self) -> &[PathBuf] {
        &self.0
    }
}
impl From<Vec<PathBuf>> for RenderedAudioFiles {
    fn from(paths: Vec<PathBuf>) -> Self {
        Self(paths)
    }
}
impl Drop for RenderedAudioFiles {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

pub(crate) struct TtsRenderCancellation {
    pub(crate) flag: Arc<AtomicBool>,
    policy: std::sync::Weak<crate::audio_policy::AudioPolicy>,
}
impl TtsRenderCancellation {
    pub(crate) fn for_app(app: &AppHandle) -> Self {
        Self::for_policy(&app.state::<Arc<crate::audio_policy::AudioPolicy>>())
    }
    pub(crate) fn for_policy(policy: &Arc<crate::audio_policy::AudioPolicy>) -> Self {
        Self {
            flag: Arc::new(AtomicBool::new(false)),
            policy: Arc::downgrade(policy),
        }
    }
}
impl Drop for TtsRenderCancellation {
    fn drop(&mut self) {
        self.flag.store(true, Ordering::Release);
        if let Some(policy) = self.policy.upgrade() {
            policy.request_observation();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TtsPlaybackPhase {
    #[allow(dead_code)]
    Queued,
    Preparing,
    Speaking,
    Completed,
    Stopped,
    Failed,
}

impl TtsPlaybackPhase {
    fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Preparing | Self::Speaking)
    }

    fn as_overlay_phase(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Preparing => "preparing",
            Self::Speaking => "speaking",
            Self::Failed => "failed",
            Self::Completed | Self::Stopped => "stopped",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TtsPlaybackStatusEvent {
    request_id: u64,
    phase: TtsPlaybackPhase,
}

#[derive(Debug, Clone)]
pub(crate) struct TtsPlaybackTicket {
    pub(crate) request_id: u64,
    pub(crate) stop_flag: Arc<AtomicBool>,
    _playback: crate::audio_policy::PlaybackLease,
}

#[derive(Default)]
pub(crate) struct TtsPlaybackTracker {
    pub(crate) active: Option<TtsPlaybackProjection>,
}

/// Status projection only. The running operation owns the lease; an unwinding
/// worker cannot leave the tracker holding playback admission open forever.
pub(crate) struct TtsPlaybackProjection {
    pub(crate) request_id: u64,
    pub(crate) stop_flag: Arc<AtomicBool>,
}

impl TtsPlaybackTracker {
    pub(crate) fn begin(
        &mut self,
        playback: crate::audio_policy::PlaybackLease,
    ) -> Option<TtsPlaybackTicket> {
        let stop_flag = playback.cancellation();
        if stop_flag.load(Ordering::Acquire) {
            return None;
        }
        let ticket = TtsPlaybackTicket {
            request_id: playback.id(),
            stop_flag,
            _playback: playback,
        };
        self.active = Some(TtsPlaybackProjection {
            request_id: ticket.request_id,
            stop_flag: ticket.stop_flag.clone(),
        });
        Some(ticket)
    }

    pub(crate) fn take_cancelled(&mut self) -> Option<TtsPlaybackProjection> {
        if self.active.as_ref()?.stop_flag.load(Ordering::Acquire) {
            self.active.take()
        } else {
            None
        }
    }

    pub(crate) fn is_active(&self, ticket: &TtsPlaybackTicket) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.request_id == ticket.request_id)
            && !ticket.stop_flag.load(Ordering::Relaxed)
    }

    pub(crate) fn finish_if_active(&mut self, ticket: &TtsPlaybackTicket) -> bool {
        if self
            .active
            .as_ref()
            .is_none_or(|active| active.request_id != ticket.request_id)
        {
            return false;
        }

        self.active.take();
        true
    }
}

#[derive(Debug, Clone)]
pub(crate) struct TtsSpeakSession {
    pub(crate) ticket: TtsPlaybackTicket,
    snapshot: execution::SpeechSettings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TtsPlaybackOutcome {
    Played,
    Cancelled,
}

pub(crate) fn effective_tts_settings_for_preset(
    settings: &AppSettings,
    selected_preset: Option<&TtsVoicePreset>,
) -> AppSettings {
    let mut effective_settings = settings.clone();
    if let Some(preset) = selected_preset {
        effective_settings.tts_active_preset_id = None;
        effective_settings.selected_tts_provider_id = preset.provider_id.clone();
        effective_settings.selected_tts_model_id = Some(preset.model_id.clone());
        effective_settings.selected_tts_profile_id = preset.voice_profile_id.clone();
        effective_settings.selected_tts_voice_id = preset.voice_id.clone();
        effective_settings.tts_default_voice_id = preset.voice_id.clone();
        effective_settings.tts_rate = preset.tuning.tempo_rate.clamp(0.5, 2.0);
    }
    effective_settings
}

fn is_cancellation_error(err: &str) -> bool {
    let lower = err.to_lowercase();
    lower.contains("cancelled") || lower.contains("canceled")
}

pub(crate) async fn speak_request(
    manager: Arc<TtsManager>,
    request: SpeakRequest,
    operation: &'static str,
) -> Result<TtsPlaybackOutcome, String> {
    let Some(session) = manager.begin_speak_session(&request)? else {
        return Ok(TtsPlaybackOutcome::Played);
    };
    // Client loss cancels only this operation. Its worker still owns its model,
    // request slot and native lease until a noninterruptible call drains.
    struct ClientScope(crate::audio_policy::PlaybackLease);
    impl Drop for ClientScope {
        fn drop(&mut self) {
            self.0.cancel();
        }
    }
    let _client = ClientScope(session.ticket._playback.clone());
    // Engine selection can inspect installed assets (LFM/VibeVoice/Linux).
    // Keep that existing control IO off IPC callbacks, as for Reader/HTTP.
    let outcome = crate::background::run_background(operation, move || async move {
        manager.speak(request, session).await
    })
    .await;
    if let Err(error) = &outcome {
        warn!("{operation}: {error}");
    }
    outcome
}

pub(crate) struct TtsModelUseGuard {
    active_model_uses: Arc<Mutex<HashMap<String, usize>>>,
    model_id: Option<String>,
}

impl Drop for TtsModelUseGuard {
    fn drop(&mut self) {
        let Some(model_id) = self.model_id.as_deref() else {
            return;
        };
        let mut active = self
            .active_model_uses
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let Some(count) = active.get_mut(model_id) else {
            return;
        };
        *count = count.saturating_sub(1);
        if *count == 0 {
            active.remove(model_id);
        }
    }
}

impl TtsManager {
    pub fn new(app_handle: &AppHandle) -> Self {
        let audio_policy = app_handle
            .state::<Arc<crate::audio_policy::AudioPolicy>>()
            .inner()
            .clone();
        let manager = Self {
            jobs: execution::SpeechJobs::new(audio_policy.clone()),
            app_handle: app_handle.clone(),
            playback_tracker: Mutex::new(TtsPlaybackTracker::default()),
            audio_policy,
            last_output: Mutex::new(None),
            cached_system_voices: Mutex::new(None),
            active_model_uses: Arc::new(Mutex::new(HashMap::new())),
        };

        if let Err(err) = migrate_legacy_tts_model_layout(app_handle) {
            warn!("Failed to migrate legacy TTS assets: {err}");
        }

        manager
    }

    /// Snapshot the voice configuration while a caller still represents the
    /// user's explicit action. The actual synthesis work may wait behind a
    /// model load, so reading settings later could otherwise make an old
    /// shortcut speak using a voice the user has already replaced.
    fn begin_speak_session(
        &self,
        request: &SpeakRequest,
    ) -> Result<Option<TtsSpeakSession>, String> {
        if request.text.trim().is_empty() {
            return Ok(None);
        }

        let snapshot = execution::SpeechSettings::capture(self, request);
        let ticket = self.begin_playback_ticket()?;
        self.emit_playback_status(&ticket, TtsPlaybackPhase::Preparing);
        Ok(Some(TtsSpeakSession { ticket, snapshot }))
    }

    pub(crate) fn begin_playback_ticket(&self) -> Result<TtsPlaybackTicket, String> {
        let playback = self.audio_policy.begin_playback()?;
        self.playback_tracker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .begin(playback)
            .ok_or_else(|| "Speech playback was cancelled or replaced.".into())
    }

    pub(crate) fn is_playback_ticket_active(&self, ticket: &TtsPlaybackTicket) -> bool {
        self.playback_tracker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_active(ticket)
    }

    pub(crate) fn finish_playback_ticket(
        &self,
        ticket: &TtsPlaybackTicket,
        phase: TtsPlaybackPhase,
    ) {
        let finished_current_request = self
            .playback_tracker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .finish_if_active(ticket);
        if finished_current_request {
            self.emit_playback_status(ticket, phase);
        }
    }

    pub(crate) fn emit_playback_status(&self, ticket: &TtsPlaybackTicket, phase: TtsPlaybackPhase) {
        if phase.is_active() && !self.is_playback_ticket_active(ticket) {
            return;
        }

        self.emit_status(ticket.request_id, phase);
    }

    fn emit_status(&self, request_id: u64, phase: TtsPlaybackPhase) {
        let event = TtsPlaybackStatusEvent { request_id, phase };
        let _ = self.app_handle.emit("tts-status", event);

        if phase.is_active() {
            crate::overlay::show_speech_overlay(
                &self.app_handle,
                request_id,
                phase.as_overlay_phase(),
            );
        } else if phase == TtsPlaybackPhase::Failed {
            crate::overlay::show_speech_overlay(&self.app_handle, request_id, "failed");
            let app_handle = self.app_handle.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(2500));
                crate::overlay::hide_speech_overlay(&app_handle, request_id);
            });
        } else {
            crate::overlay::hide_speech_overlay(&self.app_handle, request_id);
        }
    }

    pub(crate) fn request_was_cancelled(&self, ticket: &TtsPlaybackTicket) -> bool {
        ticket.stop_flag.load(Ordering::Relaxed) || !self.is_playback_ticket_active(ticket)
    }

    pub(crate) fn track_model_use(&self, model_id: Option<&str>) -> TtsModelUseGuard {
        let model_id = model_id
            .map(str::trim)
            .filter(|model_id| !model_id.is_empty())
            .map(ToOwned::to_owned);
        if let Some(model_id) = model_id.as_deref() {
            let mut active = self
                .active_model_uses
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            *active.entry(model_id.to_string()).or_insert(0) += 1;
        }
        TtsModelUseGuard {
            active_model_uses: Arc::clone(&self.active_model_uses),
            model_id,
        }
    }

    fn model_in_use(&self, model_id: &str) -> bool {
        let active = self
            .active_model_uses
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        active.get(model_id).copied().unwrap_or(0) > 0
    }

    fn ensure_pack_not_in_use_for_delete(&self, pack_id: &str) -> Result<(), String> {
        if self.model_in_use(pack_id) {
            return Err(format!(
                "The speech model '{pack_id}' is currently being used. Try deleting it again after playback, rendering, or voice conversion finishes."
            ));
        }
        let settings = get_settings(&self.app_handle);
        if crate::commands::story_studio::active_story_render_references_tts_model(
            &settings, pack_id,
        ) {
            return Err(format!(
                "The speech model '{pack_id}' is referenced by a queued or running Studio render. Cancel or wait for the render before deleting it."
            ));
        }
        Ok(())
    }

    fn qwen3_pack_features(&self, definition: &Qwen3PackDefinition) -> Qwen3PackFeatures {
        match definition.id {
            "qwen3-0.6b-base" => Qwen3PackFeatures {
                description: "Voice cloning from reference audio.",
                supports_voice_cloning: true,
                supports_instruction_prompt: false,
            },
            _ => Qwen3PackFeatures {
                description: "Qwen3 Native text-to-speech engine model.",
                supports_voice_cloning: false,
                supports_instruction_prompt: false,
            },
        }
    }

    fn qwen3_pack_archive_name(&self, definition: &Qwen3PackDefinition) -> String {
        format!("{}.tar.gz", definition.id)
    }

    fn tts_model_store_root(&self) -> PathBuf {
        let configured = get_settings(&self.app_handle)
            .tts_model_store_path
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(PathBuf::from);

        if let Some(path) = configured {
            if legacy_dev_tts_store_dir()
                .as_ref()
                .is_some_and(|legacy| legacy == &path)
            {
                return default_tts_model_store_dir(&self.app_handle);
            }

            return path;
        }

        default_tts_model_store_dir(&self.app_handle)
    }

    fn mlx_audio_model_candidate_paths(
        &self,
        definition: &MlxAudioTtsModelDefinition,
    ) -> Vec<PathBuf> {
        let mut candidates = Vec::new();
        let configured_store = self.tts_model_store_root();
        let (hf_repo_namespace, hf_repo_basename) = definition
            .hf_model_id
            .rsplit_once('/')
            .map(|(namespace, basename)| (Some(namespace), basename))
            .unwrap_or((None, definition.model_id));

        for store in [configured_store.clone(), configured_store.join("MLX")] {
            candidates.push(store.join(definition.model_id));
            candidates.push(store.join(hf_repo_basename));
            for dir_name in definition.local_dir_names {
                candidates.push(store.join(dir_name));
            }
            if let Some(namespace) = hf_repo_namespace {
                candidates.push(store.join(namespace).join(hf_repo_basename));
                candidates.push(store.join(namespace).join(definition.model_id));
                for dir_name in definition.local_dir_names {
                    candidates.push(store.join(namespace).join(dir_name));
                }
            }
        }

        crate::external_model_storage::expand_candidates(candidates)
    }

    fn resolved_mlx_audio_model_root(
        &self,
        definition: &MlxAudioTtsModelDefinition,
    ) -> Option<PathBuf> {
        self.mlx_audio_model_candidate_paths(definition)
            .into_iter()
            .find_map(|candidate| {
                if !candidate.exists() {
                    return None;
                }

                if candidate.is_dir() && candidate.join("config.json").exists() {
                    if Self::mlx_audio_model_root_has_weights(&candidate) {
                        return Some(candidate);
                    }
                    warn!(
                        "Ignoring incomplete MLX audio model directory '{}': config.json exists but no root weight file was found",
                        candidate.display()
                    );
                    return None;
                }

                resolve_extracted_root(&candidate).and_then(|root| {
                    if root.join("config.json").exists()
                        && Self::mlx_audio_model_root_has_weights(&root)
                    {
                        Some(root)
                    } else {
                        if root.join("config.json").exists() {
                            warn!(
                                "Ignoring incomplete MLX audio model directory '{}': config.json exists but no root weight file was found",
                                root.display()
                            );
                        }
                        None
                    }
                })
            })
    }

    fn mlx_audio_model_root_has_weights(root: &Path) -> bool {
        let Ok(entries) = fs::read_dir(root) else {
            return false;
        };

        entries.filter_map(Result::ok).any(|entry| {
            let path = entry.path();
            path.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext == "safetensors" || ext == "npz")
        })
    }

    fn mlx_audio_model_install_dir(&self, definition: &MlxAudioTtsModelDefinition) -> PathBuf {
        let repo_basename = definition
            .hf_model_id
            .rsplit('/')
            .next()
            .unwrap_or(definition.model_id);
        let directory_name = definition
            .local_dir_names
            .first()
            .copied()
            .unwrap_or(repo_basename);
        self.tts_model_store_root().join("MLX").join(directory_name)
    }

    fn mlx_audio_model_installed(&self, definition: &MlxAudioTtsModelDefinition) -> bool {
        self.resolved_mlx_audio_model_root(definition).is_some()
    }

    fn ensure_mlx_audio_model_root(
        &self,
        definition: &MlxAudioTtsModelDefinition,
    ) -> Result<PathBuf, String> {
        self.resolved_mlx_audio_model_root(definition)
            .ok_or_else(|| {
                format!(
                    "{} is not installed yet. Download it from Speech Output settings first.",
                    definition.label
                )
            })
    }

    fn resolve_mlx_audio_model_source(&self, definition: &MlxAudioTtsModelDefinition) -> String {
        self.resolved_mlx_audio_model_root(definition)
            .unwrap_or_else(|| PathBuf::from(definition.hf_model_id))
            .to_string_lossy()
            .to_string()
    }

    fn settings_for_voice_selection(
        &self,
        provider_id: &str,
        model_id: Option<&str>,
    ) -> AppSettings {
        let mut settings = get_settings(&self.app_handle);
        settings.tts_active_preset_id = None;
        settings.selected_tts_provider_id = provider_id.to_string();
        settings.selected_tts_model_id = model_id.map(str::to_string);
        settings.selected_tts_voice_id = None;
        settings.selected_tts_profile_id = None;
        settings
    }

    fn mlx_audio_voice_inventory(&self, settings: &AppSettings) -> Vec<VoiceInfo> {
        let provider_id = self.selected_provider_id(settings);
        let definition = settings
            .explicit_active_tts_preset()
            .and_then(|preset| mlx_audio_tts_model_definition(&preset.model_id))
            .or_else(|| {
                settings
                    .selected_tts_model_id
                    .as_deref()
                    .and_then(mlx_audio_tts_model_definition)
            })
            .or_else(|| first_mlx_audio_model_for_provider(&provider_id));

        definition
            .map(|definition| self.mlx_audio_voice_inventory_for_definition(definition))
            .unwrap_or_default()
    }

    fn mlx_audio_voice_inventory_for_definition(
        &self,
        definition: &MlxAudioTtsModelDefinition,
    ) -> Vec<VoiceInfo> {
        let provider_id = definition.provider_id;
        let model_source = PathBuf::from(self.resolve_mlx_audio_model_source(definition));

        let voices = if provider_id == TTS_PROVIDER_MLX_KOKORO_ID {
            self.kokoro_voice_inventory(&model_source)
        } else if provider_id == TTS_PROVIDER_MLX_ORPHEUS_ID {
            self.orpheus_voice_inventory()
        } else if provider_id == TTS_PROVIDER_MLX_BREEZE_TTS_ID {
            self.breeze_voice_inventory()
        } else {
            self.mlx_embedded_voice_inventory(&model_source, provider_id)
        };

        if !voices.is_empty() {
            return voices
                .into_iter()
                .map(|mut voice| {
                    if voice.locale.is_none() {
                        voice.locale = mlx_voice_locale_for_provider(provider_id, &voice.id);
                    }
                    voice
                })
                .collect();
        }

        self.mlx_config_voice_inventory(&model_source, provider_id)
    }

    fn kokoro_voice_inventory(&self, model_source: &Path) -> Vec<VoiceInfo> {
        let voices_dir = [
            model_source.join("checkpoints").join("voices"),
            model_source.join("voices"),
        ]
        .into_iter()
        .find(|candidate| candidate.is_dir());

        let Some(voices_dir) = voices_dir else {
            return Vec::new();
        };

        let Ok(entries) = fs::read_dir(&voices_dir) else {
            warn!(
                "Failed to enumerate Kokoro voices from {}",
                voices_dir.display()
            );
            return Vec::new();
        };

        let mut voices = entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let path = entry.path();
                let is_voice_file = path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .map(|ext| ext.eq_ignore_ascii_case("pt"))
                    .unwrap_or(false);
                if !is_voice_file {
                    return None;
                }

                let voice_id = path.file_stem()?.to_str()?.to_string();
                Some(VoiceInfo {
                    label: mlx_voice_label(&voice_id),
                    locale: mlx_voice_locale(&voice_id).map(str::to_string),
                    id: voice_id,
                    engine: TtsEngineKind::MlxNative,
                    installed: true,
                    available: true,
                })
            })
            .collect::<Vec<_>>();

        voices.sort_by(|left, right| left.label.cmp(&right.label).then(left.id.cmp(&right.id)));
        voices
    }

    fn orpheus_voice_inventory(&self) -> Vec<VoiceInfo> {
        ["tara", "leah", "jess", "leo", "dan", "mia", "zac", "zoe"]
            .into_iter()
            .map(|voice_id| VoiceInfo {
                label: mlx_voice_label(voice_id),
                locale: Some("en-US".to_string()),
                id: voice_id.to_string(),
                engine: TtsEngineKind::MlxNative,
                installed: true,
                available: true,
            })
            .collect()
    }

    fn breeze_voice_inventory(&self) -> Vec<VoiceInfo> {
        ["S0", "S1", "S2", "S3", "S4", "S5", "S6", "S7", "S8", "S9"]
            .into_iter()
            .map(|voice_id| VoiceInfo {
                label: if voice_id == "S0" {
                    "Speaker S0 (Default)".to_string()
                } else {
                    format!("Speaker {}", voice_id)
                },
                locale: Some("en/zh-TW".to_string()),
                id: voice_id.to_string(),
                engine: TtsEngineKind::MlxNative,
                installed: true,
                available: true,
            })
            .collect()
    }

    fn mlx_embedded_voice_inventory(
        &self,
        model_source: &Path,
        provider_id: &str,
    ) -> Vec<VoiceInfo> {
        let voices_dir = ["voice_embedding", "embeddings", "voices"]
            .into_iter()
            .map(|dir| model_source.join(dir))
            .find(|candidate| candidate.is_dir());
        let Some(voices_dir) = voices_dir else {
            return Vec::new();
        };

        let Ok(entries) = fs::read_dir(&voices_dir) else {
            warn!(
                "Failed to enumerate MLX embedded voices from {}",
                voices_dir.display()
            );
            return Vec::new();
        };

        let mut voices = entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let path = entry.path();
                let extension = path.extension().and_then(|ext| ext.to_str())?;
                let is_embedding_file = matches!(
                    extension.to_ascii_lowercase().as_str(),
                    "safetensors" | "pt" | "bin"
                );
                if !is_embedding_file {
                    return None;
                }

                let voice_id = path.file_stem()?.to_str()?.to_string();
                Some(VoiceInfo {
                    label: mlx_voice_label(&voice_id),
                    locale: mlx_voice_locale_for_provider(provider_id, &voice_id),
                    id: voice_id,
                    engine: TtsEngineKind::MlxNative,
                    installed: true,
                    available: true,
                })
            })
            .collect::<Vec<_>>();

        voices.sort_by(|left, right| left.label.cmp(&right.label).then(left.id.cmp(&right.id)));
        voices
    }

    fn mlx_config_voice_inventory(&self, model_source: &Path, provider_id: &str) -> Vec<VoiceInfo> {
        let voice_ids = ["config.json", "params.json"]
            .into_iter()
            .filter_map(|filename| {
                let path = model_source.join(filename);
                let raw = fs::read_to_string(path).ok()?;
                let value = serde_json::from_str::<serde_json::Value>(&raw).ok()?;
                value
                    .pointer("/multimodal/audio_tokenizer_args/voice")
                    .and_then(|voice_map| voice_map.as_object())
                    .map(|voice_map| voice_map.keys().cloned().collect::<Vec<_>>())
            })
            .flatten()
            .collect::<std::collections::BTreeSet<_>>();

        voice_ids
            .into_iter()
            .map(|voice_id| VoiceInfo {
                label: mlx_voice_label(&voice_id),
                locale: mlx_voice_locale_for_provider(provider_id, &voice_id),
                id: voice_id,
                engine: TtsEngineKind::MlxNative,
                installed: true,
                available: true,
            })
            .collect()
    }

    pub fn get_available_voices_for_selection(
        &self,
        provider_id: &str,
        model_id: Option<&str>,
    ) -> Result<Vec<VoiceInfo>, String> {
        if provider_is_mlx_audio(provider_id) {
            if let Some(definition) = model_id
                .and_then(mlx_audio_tts_model_definition)
                .or_else(|| first_mlx_audio_model_for_provider(provider_id))
            {
                ensure_mlx_audio_definition_available(definition)?;
            }
        }

        let settings = self.settings_for_voice_selection(provider_id, model_id);
        match self.resolve_engine_kind(&settings, None)? {
            TtsEngineKind::System => self.system_voices(),
            TtsEngineKind::SherpaOnnx => Ok(self.installed_pack_voices()),
            TtsEngineKind::MlxNative => Ok(self.mlx_audio_voice_inventory(&settings)),
            TtsEngineKind::Qwen3Native => Ok(self.installed_qwen3_voices()),
            TtsEngineKind::Sidecar => self.runtime_managed_voices(&settings),
            TtsEngineKind::LfmAudioGguf | TtsEngineKind::VibeVoice => Ok(Vec::new()),
        }
    }

    fn managed_runtime_model_definition(
        &self,
        model_id: &str,
    ) -> Option<&'static ManagedRuntimeModelDefinition> {
        MANAGED_RUNTIME_MODEL_DEFINITIONS
            .iter()
            .find(|definition| definition.model_id == model_id)
    }

    fn managed_runtime_model_install_dir(
        &self,
        definition: &ManagedRuntimeModelDefinition,
    ) -> PathBuf {
        self.tts_model_store_root().join(definition.install_subdir)
    }

    fn managed_runtime_model_source_dir(
        &self,
        definition: &ManagedRuntimeModelDefinition,
    ) -> Option<PathBuf> {
        let configured_store = self.tts_model_store_root();
        let source_repo_dir = definition.source_repo_dir?;
        let configured_path = configured_store.join(source_repo_dir);
        if configured_path.exists() {
            return Some(configured_path);
        }

        None
    }

    fn managed_runtime_model_required_files(
        definition: &ManagedRuntimeModelDefinition,
    ) -> &'static [&'static str] {
        match definition.model_id {
            "supertonic-3" => &[
                "config.json",
                "onnx/duration_predictor.onnx",
                "onnx/text_encoder.onnx",
                "onnx/tts.json",
                "onnx/unicode_indexer.json",
                "onnx/vector_estimator.onnx",
                "onnx/vocoder.onnx",
                "voice_styles/M1.json",
                "voice_styles/F1.json",
            ],
            _ => &[],
        }
    }

    fn managed_runtime_model_root_ready(
        definition: &ManagedRuntimeModelDefinition,
        root: &Path,
    ) -> bool {
        if !root.exists() {
            return false;
        }

        let required_files = Self::managed_runtime_model_required_files(definition);
        if required_files.is_empty() {
            return root
                .read_dir()
                .map(|mut entries| entries.next().is_some())
                .unwrap_or(false);
        }

        required_files
            .iter()
            .all(|relative| root.join(relative).exists())
    }

    fn managed_runtime_model_installed(&self, definition: &ManagedRuntimeModelDefinition) -> bool {
        let install_dir = self.managed_runtime_model_install_dir(definition);
        for candidate in crate::external_model_storage::expand_candidate(install_dir) {
            let resolved = resolve_extracted_root(&candidate).unwrap_or(candidate);
            if Self::managed_runtime_model_root_ready(definition, &resolved) {
                return true;
            }
        }

        self.managed_runtime_model_source_dir(definition)
            .map(|source_dir| Self::managed_runtime_model_root_ready(definition, &source_dir))
            .unwrap_or(false)
    }

    fn managed_runtime_model_candidate_paths(
        &self,
        definition: &ManagedRuntimeModelDefinition,
    ) -> Vec<PathBuf> {
        let mut candidates = Vec::new();

        for relative_path in [
            format!("resources/tts-runtime-models/{}", definition.archive_name),
            format!("resources/tts-runtime-models/{}", definition.model_id),
        ] {
            if let Ok(path) = portable::resolve_resource(&self.app_handle, &relative_path) {
                candidates.push(path);
            }
        }

        #[cfg(debug_assertions)]
        {
            let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let repo_root = manifest_dir
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or(manifest_dir.clone());
            candidates.push(
                manifest_dir
                    .join("resources")
                    .join("tts-runtime-models")
                    .join(definition.archive_name),
            );
            candidates.push(
                manifest_dir
                    .join("resources")
                    .join("tts-runtime-models")
                    .join(definition.model_id),
            );
            candidates.push(repo_root.join(definition.archive_name));
            candidates.push(repo_root.join(definition.model_id));
        }

        crate::external_model_storage::expand_candidates(candidates)
    }

    fn qwen3_pack_candidate_paths(&self, definition: &Qwen3PackDefinition) -> Vec<PathBuf> {
        let mut candidates = Vec::new();
        let archive_name = self.qwen3_pack_archive_name(definition);

        for relative_path in [
            format!("resources/tts-packs/qwen3/{archive_name}"),
            format!("resources/tts-packs/qwen3/{}", definition.id),
            format!("resources/tts/qwen3/{archive_name}"),
            format!("resources/tts/qwen3/{}", definition.id),
        ] {
            if let Ok(path) = portable::resolve_resource(&self.app_handle, &relative_path) {
                candidates.push(path);
            }
        }

        #[cfg(debug_assertions)]
        {
            let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let repo_root = manifest_dir
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or(manifest_dir.clone());
            candidates.push(
                manifest_dir
                    .join("resources")
                    .join("tts-packs")
                    .join("qwen3")
                    .join(&archive_name),
            );
            candidates.push(
                manifest_dir
                    .join("resources")
                    .join("tts-packs")
                    .join("qwen3")
                    .join(definition.id),
            );
            candidates.push(repo_root.join(&archive_name));
            candidates.push(repo_root.join(definition.id));
        }

        let configured_store = self.tts_model_store_root();
        for central_store in [configured_store.join("qwen3"), configured_store] {
            candidates.push(central_store.join(&archive_name));
            candidates.push(central_store.join(definition.id));
        }

        crate::external_model_storage::expand_candidates(candidates)
    }

    fn resolved_qwen3_pack_root(&self, definition: &Qwen3PackDefinition) -> Option<PathBuf> {
        if let Some(root) = self.installed_pack_root(definition.id) {
            return Some(root);
        }

        self.qwen3_pack_candidate_paths(definition)
            .into_iter()
            .find(|candidate| {
                candidate.is_dir()
                    && candidate.join("config.json").exists()
                    && candidate.join("speech_tokenizer").exists()
            })
    }

    async fn install_qwen3_pack(
        &self,
        definition: &Qwen3PackDefinition,
        cancel_flag: Option<Arc<AtomicBool>>,
    ) -> Result<(), String> {
        crate::artifact_download::ensure_download_not_cancelled(cancel_flag.as_ref())?;
        let install_dir = self.pack_install_dir(definition.id);
        self.ensure_qwen3_runtime_installed(cancel_flag.clone())
            .await?;
        // Try the Vox Jot Hugging Face archive first, then the canonical model
        // snapshot when a prepackaged mirror is unavailable.
        let archive_name = self.qwen3_pack_archive_name(definition);
        let mirror_result = self
            .download_and_extract_archive(
                &[self.asset_download_url(&archive_name)],
                self.qwen3_pack_candidate_paths(definition)
                    .into_iter()
                    .find(|p| p.is_file()),
                &install_dir,
                definition.id,
                install::Validation::QwenPack,
                cancel_flag.clone(),
            )
            .await;

        match mirror_result {
            Ok(()) => Ok(()),
            Err(mirror_error) => {
                if let Some(hf_repo) = definition.hf_repo_id {
                    crate::artifact_download::ensure_download_not_cancelled(cancel_flag.as_ref())?;
                    info!(
                        "Prepackaged TTS mirror failed ({mirror_error}), trying verified Hugging Face snapshot {hf_repo}"
                    );
                    self.download_hf_snapshot(
                        hf_repo,
                        &install_dir,
                        definition.id,
                        SnapshotLayout::RepositorySubdirectory,
                        install::Validation::QwenPack,
                        cancel_flag,
                    )
                    .await
                } else {
                    Err(mirror_error)
                }
            }
        }
    }

    pub(crate) async fn ensure_managed_speech_runtime_installed(
        &self,
        cancel_flag: Option<Arc<AtomicBool>>,
    ) -> Result<PathBuf, String> {
        crate::artifact_download::ensure_download_not_cancelled(cancel_flag.as_ref())?;
        let definition = managed_speech_runtime_definition().ok_or_else(|| {
            "The managed Speech runtime is not available on this platform yet.".to_string()
        })?;

        let install_dir = crate::settings::default_speech_runtime_install_dir(
            &self.app_handle,
            definition.platform_id,
        );
        if let Some(root) = resolve_extracted_root(&install_dir) {
            if managed_speech_runtime_is_current(&root) {
                return Ok(root);
            }
        }

        self.download_and_extract_archive(
            &[self.asset_download_url(&definition.archive_name)],
            self.find_managed_speech_runtime_source(&definition),
            &install_dir,
            &format!("speech-runtime:{}", definition.platform_id),
            install::Validation::SpeechRuntime,
            cancel_flag.clone(),
        )
        .await?;

        let root = resolve_extracted_root(&install_dir)
            .ok_or_else(|| "Speech runtime extraction did not produce any files.".to_string())?;

        Ok(root)
    }

    pub async fn ensure_managed_speech_runtime_available(
        &self,
        provider_id: &str,
    ) -> Result<(), String> {
        if provider_uses_managed_speech_runtime(provider_id) {
            // Cached owned readiness or a compatible self-contained install
            // can skip setup. Another backend's health cannot establish this.
            if let Some(sidecar) = self
                .app_handle
                .try_state::<std::sync::Arc<crate::sidecar::SidecarManager>>()
            {
                let sidecar = Arc::clone(&*sidecar);
                let runtime_state = tokio::task::spawn_blocking(move || {
                    let running = sidecar.is_speech_runtime_running();
                    running || sidecar.has_managed_speech_runtime_install()
                })
                .await
                .map_err(|err| format!("Failed to check speech runtime availability: {err}"))?;
                if runtime_state {
                    return Ok(());
                }
            }
            let _ = self.ensure_managed_speech_runtime_installed(None).await?;
        }
        Ok(())
    }

    pub async fn prepare_sidecar_provider(
        &self,
        provider_id: &str,
        model_id: Option<&str>,
    ) -> Result<(), String> {
        if provider_is_mlx_audio(provider_id) {
            let definition = match model_id {
                Some(id) => mlx_audio_tts_model_definition(id),
                None => first_mlx_audio_model_for_provider(provider_id),
            }
            .filter(|definition| definition.provider_id == provider_id)
            .ok_or_else(|| format!("No canonical MLX model is configured for '{provider_id}'."))?;
            let _model_use = self.track_model_use(Some(definition.model_id));
            ensure_mlx_audio_definition_available(definition)?;
            let source = self
                .ensure_mlx_audio_model_root(definition)?
                .to_string_lossy()
                .into_owned();
            let dependencies = self
                .tts_model_store_root()
                .join("MLX")
                .to_string_lossy()
                .into_owned();
            let sidecar = self
                .app_handle
                .try_state::<Arc<crate::sidecar::SidecarManager>>()
                .map(|state| Arc::clone(&*state))
                .ok_or("MLX speech runtime manager is unavailable.")?;
            tokio::task::spawn_blocking(move || {
                let cancelled = Arc::new(AtomicBool::new(false));
                let model =
                    sidecar.prepare_mlx_tts_model(source, dependencies, cancelled.clone())?;
                let voices = model.voices(&cancelled)?;
                drop(model);
                Ok::<_, String>(voices)
            })
            .await
            .map_err(|error| format!("Failed to prepare MLX speech: {error}"))??;
            return Ok(());
        }

        self.ensure_managed_speech_runtime_available(provider_id)
            .await?;
        let session = self.prepare_owned_speech_session().await?;
        let response = session
            .request(SpeechOperation::Prepare, Duration::from_secs(600))?
            .json(&serde_json::json!({
                "provider_id": provider_id,
                "model_id": model_id,
            }))
            .send()
            .await
            .map_err(|err| {
                format!(
                    "Failed to reach speech runtime while preparing {}: {err}",
                    sidecar_runtime_target(provider_id, model_id)
                )
            })?;
        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            let detail = sidecar_error_detail(&body);
            return Err(if detail.is_empty() {
                format!(
                    "{} preparation failed with HTTP {status}",
                    sidecar_runtime_target(provider_id, model_id)
                )
            } else {
                format!(
                    "{} preparation failed: {detail}",
                    sidecar_runtime_target(provider_id, model_id)
                )
            });
        }

        Ok(())
    }

    fn managed_speech_runtime_candidate_paths(
        &self,
        definition: &ManagedSpeechRuntimeDefinition,
    ) -> Vec<PathBuf> {
        let mut candidates = Vec::new();

        if let Ok(path) = portable::resolve_resource(
            &self.app_handle,
            &format!("resources/tts-runtime/{}", definition.archive_name),
        ) {
            candidates.push(path);
        }

        #[cfg(debug_assertions)]
        {
            let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let repo_root = manifest_dir
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| manifest_dir.clone());
            candidates.push(
                manifest_dir
                    .join("resources")
                    .join("tts-runtime")
                    .join(&definition.archive_name),
            );
            candidates.push(repo_root.join("dist").join(&definition.archive_name));
            candidates.push(repo_root.join(&definition.archive_name));
        }

        candidates
    }

    fn find_managed_speech_runtime_source(
        &self,
        definition: &ManagedSpeechRuntimeDefinition,
    ) -> Option<PathBuf> {
        self.managed_speech_runtime_candidate_paths(definition)
            .into_iter()
            .find(|candidate| candidate.exists())
    }

    async fn install_managed_runtime_model(
        &self,
        definition: &ManagedRuntimeModelDefinition,
        cancel_flag: Option<Arc<AtomicBool>>,
    ) -> Result<(), String> {
        crate::artifact_download::ensure_download_not_cancelled(cancel_flag.as_ref())?;
        let install_dir = self.managed_runtime_model_install_dir(definition);
        // Prepare the dependency first, so a runtime failure cannot replace a
        // usable model with a generation that cannot be run.
        self.ensure_managed_speech_runtime_installed(cancel_flag.clone())
            .await?;
        // Try the Vox Jot Hugging Face archive first.
        let mirror_result = self
            .download_and_extract_archive(
                &[self.asset_download_url(definition.archive_name)],
                self.managed_runtime_model_candidate_paths(definition)
                    .into_iter()
                    .find(|p| p.is_file()),
                &install_dir,
                definition.model_id,
                install::Validation::ManagedModel(definition.clone()),
                cancel_flag.clone(),
            )
            .await;

        match mirror_result {
            Ok(()) => Ok(()),
            Err(mirror_error) => {
                if let Some(hf_repo) = definition.hf_repo_id {
                    crate::artifact_download::ensure_download_not_cancelled(cancel_flag.as_ref())?;
                    info!(
                        "Prepackaged TTS mirror failed ({mirror_error}), trying verified Hugging Face snapshot {hf_repo}"
                    );
                    self.download_hf_snapshot(
                        hf_repo,
                        &install_dir,
                        definition.model_id,
                        SnapshotLayout::RepositorySubdirectory,
                        install::Validation::ManagedModel(definition.clone()),
                        cancel_flag.clone(),
                    )
                    .await
                } else {
                    Err(mirror_error)
                }
            }
        }
    }

    async fn install_mlx_audio_model(
        &self,
        definition: &MlxAudioTtsModelDefinition,
        cancel_flag: Option<Arc<AtomicBool>>,
    ) -> Result<(), String> {
        crate::artifact_download::ensure_download_not_cancelled(cancel_flag.as_ref())?;
        let install_dir = self.mlx_audio_model_install_dir(definition);

        self.download_hf_snapshot(
            definition.hf_model_id,
            &install_dir,
            definition.model_id,
            SnapshotLayout::ExactDirectory,
            install::Validation::MlxModel,
            cancel_flag.clone(),
        )
        .await?;

        Ok(())
    }

    async fn install_lfm_audio_gguf_model(
        &self,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<(), String> {
        let install_dir = crate::storage_paths::lfm_audio_gguf_dir(&self.app_handle)
            .map_err(|err| format!("Failed to resolve LFM Audio install dir: {err}"))?;
        self.download_hf_file_set_into_dir(
            LFM_AUDIO_GGUF_HF_REPO_ID,
            LFM_AUDIO_GGUF_HF_FILES,
            &install_dir,
            TTS_MODEL_LFM_AUDIO_GGUF_DEFAULT_ID,
            cancel,
        )
        .await
    }

    async fn install_vibevoice_model(&self, cancel: Option<Arc<AtomicBool>>) -> Result<(), String> {
        let install_dir = crate::storage_paths::vibevoice_dir(&self.app_handle)
            .map_err(|err| format!("Failed to resolve VibeVoice install dir: {err}"))?;
        self.download_hf_file_set_into_dir(
            VIBEVOICE_HF_REPO_ID,
            VIBEVOICE_HF_FILES,
            &install_dir,
            TTS_MODEL_VIBEVOICE_DEFAULT_ID,
            cancel,
        )
        .await
    }

    pub fn stop(&self) {
        self.audio_policy.stop();
        self.synchronize_audio_policy();
    }

    pub(crate) fn synchronize_audio_policy(&self) {
        let stopped = self
            .playback_tracker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take_cancelled();
        if let Some(ticket) = stopped {
            self.emit_status(ticket.request_id, TtsPlaybackPhase::Stopped);
        }
    }

    pub fn set_last_output(&self, text: String, locale: Option<String>) {
        *self.last_output.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(LastOutput { text, locale });
    }

    pub fn speak_last_output_request(&self) -> Result<SpeakRequest, String> {
        let Some(last_output) = self
            .last_output
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        else {
            return Err("No previous output is available to speak yet.".to_string());
        };

        Ok(SpeakRequest {
            text: last_output.text,
            locale: last_output.locale,
            preferred_voice_id: None,
            preset_id: None,
            inline_preset: None,
            trigger: Some("speak_last_output".to_string()),
            remember_last_output: false,
        })
    }

    pub fn get_available_voices(&self) -> Result<Vec<VoiceInfo>, String> {
        let settings = get_settings(&self.app_handle);
        match self.resolve_engine_kind(&settings, None)? {
            TtsEngineKind::System => self.system_voices(),
            TtsEngineKind::SherpaOnnx => Ok(self.installed_pack_voices()),
            TtsEngineKind::MlxNative => Ok(self.mlx_audio_voice_inventory(&settings)),
            TtsEngineKind::Qwen3Native => Ok(self.installed_qwen3_voices()),
            TtsEngineKind::Sidecar => self.runtime_managed_voices(&settings),
            TtsEngineKind::LfmAudioGguf | TtsEngineKind::VibeVoice => Ok(Vec::new()),
        }
    }

    pub fn warm_system_voice_cache(&self) -> Result<(), String> {
        let _ = self.system_voices()?;
        Ok(())
    }

    fn get_available_sherpa_packs(&self) -> Vec<TtsPackInfo> {
        PACK_DEFINITIONS
            .iter()
            .map(|definition| TtsPackInfo {
                id: definition.id.to_string(),
                label: definition.label.to_string(),
                locale: definition.locale.to_string(),
                voice_id: definition.voice_id.to_string(),
                archive_name: definition.archive_name.to_string(),
                source_url: definition.source_url.to_string(),
                installed: self.installed_pack_root(definition.id).is_some(),
            })
            .collect()
    }

    fn get_available_qwen3_packs(&self) -> Vec<TtsPackInfo> {
        QWEN3_PACK_DEFINITIONS
            .iter()
            .map(|definition| TtsPackInfo {
                id: definition.id.to_string(),
                label: definition.label.to_string(),
                locale: definition.locale.to_string(),
                voice_id: definition.id.to_string(),
                archive_name: self.qwen3_pack_archive_name(definition),
                source_url: definition
                    .hf_repo_id
                    .map(|repo| format!("https://huggingface.co/{repo}"))
                    .unwrap_or_else(|| {
                        "https://huggingface.co/Qwen/Qwen3-TTS-12Hz-0.6B-Base".to_string()
                    }),
                installed: self.resolved_qwen3_pack_root(definition).is_some(),
            })
            .collect()
    }

    pub fn get_available_packs(&self) -> Vec<TtsPackInfo> {
        let mut packs = self.get_available_sherpa_packs();
        packs.extend(self.get_available_qwen3_packs());
        packs
    }

    fn sidecar_backend(&self) -> Option<SidecarBackend> {
        self.app_handle
            .try_state::<Arc<crate::sidecar::SidecarManager>>()
            .map(|sidecar| sidecar.backend())
    }

    fn mlx_audio_runtime_state(&self) -> RuntimeListenState {
        let providers = MLX_AUDIO_TTS_MODEL_DEFINITIONS
            .iter()
            .filter(|definition| mlx_audio_definition_available(definition))
            .fold(Vec::new(), |mut entries, definition| {
                if entries
                    .iter()
                    .any(|entry: &RuntimeListenProviderCatalogEntry| {
                        entry.id == definition.provider_id
                    })
                {
                    return entries;
                }

                entries.push(RuntimeListenProviderCatalogEntry {
                    id: definition.provider_id.to_string(),
                    label: definition.provider_label.to_string(),
                    description: definition.provider_description.to_string(),
                    source_label: "mlx-audio runtime".to_string(),
                    provider: RuntimeListenProviderDefinition {
                        id: definition.provider_id.to_string(),
                        label: definition.provider_label.to_string(),
                        engine_family: definition.engine_family.to_string(),
                        supported_platforms: vec!["darwin".to_string()],
                        license_label: definition.license_label.map(str::to_string),
                    },
                });
                entries
            });

        let models = MLX_AUDIO_TTS_MODEL_DEFINITIONS
            .iter()
            .filter(|definition| mlx_audio_definition_available(definition))
            .map(|definition| {
                let installed = self.mlx_audio_model_installed(definition);
                let blocked_issue = app_path_blocked_tts_model_issue(definition.model_id);
                RuntimeListenModelCatalogEntry {
                    id: definition.model_id.to_string(),
                    provider_id: definition.provider_id.to_string(),
                    label: definition.label.to_string(),
                    description: definition.description.to_string(),
                    source_label: "mlx-audio runtime".to_string(),
                    capabilities: RuntimeListenCapabilities {
                        supports_basic_tts: true,
                        supports_voice_cloning: definition.supports_voice_cloning,
                        supports_instruction_prompt: definition.supports_instruction_prompt,
                        supports_inline_tags: mlx_audio_model_supports_inline_tags(
                            definition.model_id,
                        ),
                        supports_streaming: false,
                    },
                    readiness: RuntimeListenReadiness {
                        status: if installed && blocked_issue.is_some() {
                            "blocked".to_string()
                        } else if installed {
                            "ready".to_string()
                        } else {
                            "missing".to_string()
                        },
                        runtime_label: "mlx-audio runtime".to_string(),
                        issues: if let Some(issue) = blocked_issue {
                            vec![issue.to_string()]
                        } else if installed {
                            Vec::new()
                        } else {
                            vec![format!(
                                "{} is available from Hugging Face but is not installed locally yet.",
                                definition.label
                            )]
                        },
                    },
                    supported_languages: definition
                        .supported_languages
                        .iter()
                        .map(|value| value.to_string())
                        .collect(),
                    style_controls: Vec::new(),
                }
            })
            .collect();

        RuntimeListenState {
            providers,
            models,
            selection: None,
        }
    }

    fn managed_runtime_provider_descriptors(&self) -> Vec<ProviderDescriptor> {
        let mut providers = Vec::new();

        for definition in MANAGED_RUNTIME_MODEL_DEFINITIONS {
            if providers
                .iter()
                .any(|provider: &ProviderDescriptor| provider.id == definition.provider_id)
            {
                continue;
            }

            let provider_definitions = MANAGED_RUNTIME_MODEL_DEFINITIONS
                .iter()
                .filter(|candidate| candidate.provider_id == definition.provider_id)
                .collect::<Vec<_>>();

            providers.push(ProviderDescriptor {
                id: definition.provider_id.to_string(),
                domain: ModelDomain::Tts,
                source_kind: CatalogSourceKind::Builtin,
                label: definition.label.to_string(),
                description: format!(
                    "{} Managed by Vox Jot and served through the bundled Speech runtime.",
                    definition.description
                ),
                source_label: "Vox Jot managed runtime".to_string(),
                source_url: definition
                    .hf_repo_id
                    .map(|repo| format!("https://huggingface.co/{repo}")),
                runtime: RuntimeRequirement {
                    id: format!("managed_{}", definition.provider_id),
                    label: "Speech runtime".to_string(),
                    engine_family: definition.engine_family.to_string(),
                    auto_routed: true,
                },
                available: managed_speech_runtime_definition().is_some(),
                local_only: true,
                license_label: definition.license_label.map(str::to_string),
                capabilities: CapabilityFlags {
                    downloadable: true,
                    loadable: true,
                    local_only: true,
                    supports_translation: false,
                    supports_streaming: false,
                    supports_voice_cloning: provider_definitions
                        .iter()
                        .any(|candidate| candidate.supports_voice_cloning),
                    supports_instruction_prompt: provider_definitions
                        .iter()
                        .any(|candidate| candidate.supports_instruction_prompt),
                    supports_inline_tags: provider_definitions
                        .iter()
                        .any(|candidate| candidate.supports_inline_tags),
                },
            });
        }

        providers
    }

    fn managed_runtime_catalog_models(
        &self,
        selected_provider_id: &str,
        selected_model_id: Option<&str>,
    ) -> Vec<CatalogModelDescriptor> {
        MANAGED_RUNTIME_MODEL_DEFINITIONS
            .iter()
            .map(|definition| {
                let installed = self.managed_runtime_model_installed(definition);
                let blocked_issue = app_path_blocked_tts_model_issue(definition.model_id);
                let runnable = installed && blocked_issue.is_none();
                let selected = selected_provider_id == definition.provider_id
                    && selected_model_id == Some(definition.model_id);
                CatalogModelDescriptor {
                    id: definition.model_id.to_string(),
                    provider_id: definition.provider_id.to_string(),
                    domain: ModelDomain::Tts,
                    source_kind: CatalogSourceKind::Builtin,
                    label: definition.label.to_string(),
                    description: definition.description.to_string(),
                    installed,
                    selected,
                    active: selected && runnable,
                    runnable,
                    downloadable: true,
                    source_label: "Vox Jot model assets".to_string(),
                    source_url: definition
                        .hf_repo_id
                        .map(|repo| format!("https://huggingface.co/{repo}")),
                    runtime: RuntimeRequirement {
                        id: format!("managed_{}", definition.provider_id),
                        label: "Speech runtime".to_string(),
                        engine_family: definition.engine_family.to_string(),
                        auto_routed: true,
                    },
                    license_label: definition.license_label.map(str::to_string),
                    locale: definition.locale.map(str::to_string),
                    supported_languages: definition
                        .supported_languages
                        .iter()
                        .map(|value| value.to_string())
                        .collect(),
                    readiness_status: Some(
                        if installed && blocked_issue.is_some() {
                            "blocked"
                        } else if installed {
                            "ready"
                        } else {
                            "missing"
                        }
                        .to_string(),
                    ),
                    readiness_issues: if let Some(issue) = blocked_issue {
                        vec![issue.to_string()]
                    } else if installed {
                        Vec::new()
                    } else {
                        vec![format!(
                            "{} is available to download and Vox Jot will install the required Speech runtime automatically.",
                            definition.label
                        )]
                    },
                    capabilities: CapabilityFlags {
                        downloadable: true,
                        loadable: true,
                        local_only: true,
                        supports_translation: false,
                        supports_streaming: false,
                        supports_voice_cloning: definition.supports_voice_cloning,
                        supports_instruction_prompt: definition.supports_instruction_prompt,
                        supports_inline_tags: definition.supports_inline_tags,
                    },
                    delivery_support: controls::Controls::managed_runtime_definition_delivery_support(definition),
                    storage_location: None,
                }
            })
            .collect()
    }

    fn local_binary_provider_descriptors(&self, settings: &AppSettings) -> Vec<ProviderDescriptor> {
        let mut descriptors = Vec::new();

        let lfm_capabilities = CapabilityFlags {
            downloadable: true,
            loadable: true,
            local_only: true,
            supports_translation: false,
            supports_streaming: false,
            supports_voice_cloning: false,
            supports_instruction_prompt: false,
            supports_inline_tags: false,
        };
        let lfm_runtime = RuntimeRequirement {
            id: "lfm_audio_gguf".to_string(),
            label: "LFM Audio native runner".to_string(),
            engine_family: "lfm_audio_gguf".to_string(),
            auto_routed: true,
        };
        descriptors.push(ProviderDescriptor {
            id: TTS_PROVIDER_LFM_AUDIO_GGUF_ID.to_string(),
            domain: ModelDomain::Tts,
            source_kind: CatalogSourceKind::Builtin,
            label: "LFM Audio (GGUF)".to_string(),
            description:
                "Liquid LFM2.5-Audio 1.5B running through the bundled native llama-liquid-audio runner."
                    .to_string(),
            source_label: "Vox Jot model assets".to_string(),
            source_url: Some("https://huggingface.co/LiquidAI/LFM2.5-Audio-1.5B".to_string()),
            runtime: lfm_runtime,
            available: self.ensure_lfm_audio_gguf_supported().is_ok(),
            local_only: true,
            license_label: Some("LFM Open License v1.0".to_string()),
            capabilities: lfm_capabilities,
        });

        let vv_capabilities = CapabilityFlags {
            downloadable: true,
            loadable: true,
            local_only: true,
            supports_translation: false,
            supports_streaming: false,
            supports_voice_cloning: false,
            supports_instruction_prompt: false,
            supports_inline_tags: false,
        };
        let vv_runtime = RuntimeRequirement {
            id: "vibevoice".to_string(),
            label: "VibeVoice Python bridge".to_string(),
            engine_family: "vibevoice".to_string(),
            auto_routed: true,
        };
        descriptors.push(ProviderDescriptor {
            id: TTS_PROVIDER_VIBEVOICE_ID.to_string(),
            domain: ModelDomain::Tts,
            source_kind: CatalogSourceKind::Builtin,
            label: "VibeVoice (Experimental)".to_string(),
            description:
                "Microsoft VibeVoice-Realtime 0.5B via PyTorch/MPS bridge. Research license — enable Labs to use."
                    .to_string(),
            source_label: "Research-licensed model".to_string(),
            source_url: Some("https://huggingface.co/microsoft/VibeVoice-Realtime-0.5B".to_string()),
            runtime: vv_runtime,
            available: settings.experimental_enabled
                && self.ensure_vibevoice_supported(settings).is_ok(),
            local_only: true,
            license_label: Some("Research-only".to_string()),
            capabilities: vv_capabilities,
        });

        descriptors
    }

    fn local_binary_catalog_models(
        &self,
        settings: &AppSettings,
        selected_provider_id: &str,
        selected_model_id: Option<&str>,
    ) -> Vec<CatalogModelDescriptor> {
        let mut models = Vec::new();

        let lfm_installed =
            crate::lfm_audio_gguf::LfmAudioGgufContext::from_managed_store(&self.app_handle)
                .map(|ctx| ctx.is_ready())
                .unwrap_or(false);
        let lfm_selected = selected_provider_id == TTS_PROVIDER_LFM_AUDIO_GGUF_ID
            && selected_model_id == Some(TTS_MODEL_LFM_AUDIO_GGUF_DEFAULT_ID);
        models.push(CatalogModelDescriptor {
            id: TTS_MODEL_LFM_AUDIO_GGUF_DEFAULT_ID.to_string(),
            provider_id: TTS_PROVIDER_LFM_AUDIO_GGUF_ID.to_string(),
            domain: ModelDomain::Tts,
            source_kind: CatalogSourceKind::Builtin,
            label: "LFM2.5 Audio 1.5B (Q4_0 GGUF)".to_string(),
            description: "Quantized Liquid Audio model running through a native CLI runner."
                .to_string(),
            installed: lfm_installed,
            selected: lfm_selected,
            active: lfm_selected && lfm_installed,
            runnable: lfm_installed,
            downloadable: true,
            source_label: "Vox Jot model assets".to_string(),
            source_url: Some(
                "https://huggingface.co/LiquidAI/LFM2.5-Audio-1.5B".to_string(),
            ),
            runtime: RuntimeRequirement {
                id: "lfm_audio_gguf".to_string(),
                label: "LFM Audio native runner".to_string(),
                engine_family: "lfm_audio_gguf".to_string(),
                auto_routed: true,
            },
            license_label: Some("LFM Open License v1.0".to_string()),
            locale: Some("en".to_string()),
            supported_languages: vec!["en".to_string()],
            readiness_status: Some(if lfm_installed { "ready" } else { "missing" }.to_string()),
            readiness_issues: if lfm_installed {
                Vec::new()
            } else {
                vec![
                    "Download the LFM2.5 Audio GGUF assets from Hugging Face to install the Q4_0 model and macOS runner."
                        .to_string(),
                ]
            },
            capabilities: CapabilityFlags {
                downloadable: true,
                loadable: true,
                local_only: true,
                supports_translation: false,
                supports_streaming: false,
                supports_voice_cloning: false,
                supports_instruction_prompt: false,
                supports_inline_tags: false,
            },
            delivery_support: controls::Controls::builtin_delivery_support(TTS_PROVIDER_LFM_AUDIO_GGUF_ID),
            storage_location: None,
        });

        let vv_dir_ok = crate::storage_paths::vibevoice_dir(&self.app_handle)
            .ok()
            .and_then(|dir| {
                crate::external_model_storage::resolve_existing(&dir)
                    .map(|(path, _)| path)
                    .or(Some(dir))
            })
            .map(|dir| dir.join("model.safetensors").exists())
            .unwrap_or(false);
        let vv_supported = self.ensure_vibevoice_supported(settings).is_ok();
        let vv_selected = selected_provider_id == TTS_PROVIDER_VIBEVOICE_ID
            && selected_model_id == Some(TTS_MODEL_VIBEVOICE_DEFAULT_ID);
        models.push(CatalogModelDescriptor {
            id: TTS_MODEL_VIBEVOICE_DEFAULT_ID.to_string(),
            provider_id: TTS_PROVIDER_VIBEVOICE_ID.to_string(),
            domain: ModelDomain::Tts,
            source_kind: CatalogSourceKind::Builtin,
            label: "VibeVoice Realtime 0.5B".to_string(),
            description:
                "Research-only VibeVoice. Requires Labs flag and a Python venv with torch + transformers + soundfile."
                    .to_string(),
            installed: vv_dir_ok,
            selected: vv_selected,
            active: vv_selected && vv_supported,
            runnable: vv_supported,
            downloadable: !vv_dir_ok,
            source_label: "Research-licensed model".to_string(),
            source_url: Some("https://huggingface.co/microsoft/VibeVoice-Realtime-0.5B".to_string()),
            runtime: RuntimeRequirement {
                id: "vibevoice".to_string(),
                label: "VibeVoice Python bridge".to_string(),
                engine_family: "vibevoice".to_string(),
                auto_routed: true,
            },
            license_label: Some("Research-only".to_string()),
            locale: None,
            supported_languages: Vec::new(),
            readiness_status: Some(
                if vv_supported {
                    "ready"
                } else if vv_dir_ok {
                    "blocked"
                } else {
                    "missing"
                }
                .to_string(),
            ),
            readiness_issues: if vv_supported {
                Vec::new()
            } else if !settings.experimental_enabled {
                vec![
                    "Enable experimental features in Settings → Labs to use VibeVoice."
                        .to_string(),
                ]
            } else if vv_dir_ok {
                vec![
                    "VibeVoice model files are present, but the managed speech runtime is missing the VibeVoice bridge, Python environment, or voice preset files."
                        .to_string(),
                ]
            } else {
                vec![
                    "Download the VibeVoice model files. Vox Jot will keep the model blocked until the managed runtime validates."
                        .to_string(),
                ]
            },
            capabilities: CapabilityFlags {
                downloadable: !vv_dir_ok,
                loadable: true,
                local_only: true,
                supports_translation: false,
                supports_streaming: false,
                supports_voice_cloning: false,
                supports_instruction_prompt: false,
                supports_inline_tags: false,
            },
            delivery_support: controls::Controls::builtin_delivery_support(TTS_PROVIDER_VIBEVOICE_ID),
            storage_location: None,
        });

        models
    }

    fn resolved_preset_for_request(
        &self,
        settings: &AppSettings,
        request: &SpeakRequest,
    ) -> Option<TtsVoicePreset> {
        request
            .inline_preset
            .clone()
            .or_else(|| {
                request
                    .preset_id
                    .as_deref()
                    .and_then(|preset_id| settings.tts_preset(preset_id).cloned())
            })
            .or_else(|| settings.active_tts_preset().cloned())
    }

    pub fn selected_provider_id(&self, settings: &AppSettings) -> String {
        if let Some(preset) = settings.explicit_active_tts_preset() {
            if !preset.provider_id.trim().is_empty() {
                return preset.provider_id.clone();
            }
        }
        if !settings.selected_tts_provider_id.trim().is_empty() {
            return settings.selected_tts_provider_id.clone();
        }

        match settings.tts_engine_preference {
            TtsEnginePreference::System => TTS_PROVIDER_SYSTEM_BUILTIN_ID.to_string(),
            TtsEnginePreference::SherpaOnnx => TTS_PROVIDER_SHERPA_PACK_ID.to_string(),
            TtsEnginePreference::Sidecar => TTS_PROVIDER_LOCAL_SIDECAR_API_ID.to_string(),
            TtsEnginePreference::Auto => {
                #[cfg(any(target_os = "macos", target_os = "windows"))]
                {
                    TTS_PROVIDER_SYSTEM_BUILTIN_ID.to_string()
                }
                #[cfg(target_os = "linux")]
                {
                    TTS_PROVIDER_SHERPA_PACK_ID.to_string()
                }
                #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
                {
                    TTS_PROVIDER_LOCAL_SIDECAR_API_ID.to_string()
                }
            }
        }
    }

    pub fn selected_model_id(&self, settings: &AppSettings) -> Option<String> {
        if let Some(preset) = settings.explicit_active_tts_preset() {
            if !preset.model_id.trim().is_empty() {
                return Some(preset.model_id.clone());
            }
        }
        settings
            .selected_tts_model_id
            .clone()
            .or_else(|| settings.selected_tts_voice_id.clone())
            .or_else(|| settings.tts_default_voice_id.clone())
            .or_else(|| {
                let provider_id = self.selected_provider_id(settings);
                match provider_id.as_str() {
                    TTS_PROVIDER_SYSTEM_BUILTIN_ID => Some(TTS_MODEL_SYSTEM_DEFAULT_ID.to_string()),
                    TTS_PROVIDER_LOCAL_SIDECAR_API_ID => {
                        Some(TTS_MODEL_LOCAL_SIDECAR_DEFAULT_ID.to_string())
                    }
                    _ => None,
                }
            })
    }

    pub async fn domain_catalog(&self, settings: &AppSettings) -> DomainCatalog {
        let requested_provider_id = self.selected_provider_id(settings);
        let requested_model_id = self.selected_model_id(settings);
        let runtime_listen_state = self.fetch_runtime_listen_state().await;
        let runtime_provider_ids = runtime_listen_state
            .as_ref()
            .map(|state| {
                state
                    .providers
                    .iter()
                    .map(|provider| provider.id.clone())
                    .collect::<std::collections::HashSet<_>>()
            })
            .unwrap_or_default();
        let runtime_selected_provider_id = runtime_listen_state
            .as_ref()
            .and_then(|state| state.selection.as_ref())
            .and_then(|selection| selection.selected_provider_id.clone());
        let runtime_selected_model_id = runtime_listen_state
            .as_ref()
            .and_then(|state| state.selection.as_ref())
            .and_then(|selection| selection.selected_model_id.clone());
        let selected_provider_id = if runtime_listen_state.is_some()
            && (requested_provider_id == TTS_PROVIDER_LOCAL_SIDECAR_API_ID
                || runtime_provider_ids.contains(&requested_provider_id))
        {
            runtime_selected_provider_id.unwrap_or(requested_provider_id.clone())
        } else {
            requested_provider_id.clone()
        };
        let selected_model_id = if runtime_listen_state.is_some()
            && (requested_provider_id == TTS_PROVIDER_LOCAL_SIDECAR_API_ID
                || runtime_provider_ids.contains(&requested_provider_id))
        {
            runtime_selected_model_id.or(requested_model_id.clone())
        } else {
            requested_model_id.clone()
        };
        let runtime_catalog_available = runtime_listen_state
            .as_ref()
            .map(|state| !state.models.is_empty())
            .unwrap_or(false);
        let show_local_sidecar_api = std::env::var("VOX_JOT_ENABLE_LOCAL_SIDECAR_API")
            .ok()
            .as_deref()
            == Some("1");

        let system_runtime = RuntimeRequirement {
            id: "system_tts".to_string(),
            label: "OS speech runtime".to_string(),
            engine_family: "system".to_string(),
            auto_routed: true,
        };
        let sherpa_runtime = RuntimeRequirement {
            id: "sherpa_onnx".to_string(),
            label: "Sherpa ONNX offline runtime".to_string(),
            engine_family: "sherpa_onnx".to_string(),
            auto_routed: true,
        };
        let sidecar_runtime = RuntimeRequirement {
            id: "local_sidecar_api".to_string(),
            label: "Local speech API runtime".to_string(),
            engine_family: "sidecar".to_string(),
            auto_routed: true,
        };

        let qwen3_capabilities = CapabilityFlags {
            downloadable: true,
            loadable: true,
            local_only: true,
            supports_translation: false,
            supports_streaming: true,
            supports_voice_cloning: true,
            supports_instruction_prompt: true,
            supports_inline_tags: false,
        };
        let qwen3_models = QWEN3_PACK_DEFINITIONS.iter().collect::<Vec<_>>();

        let system_engine_supported = self.ensure_system_engine_supported().is_ok();
        let mut providers = vec![
            ProviderDescriptor {
                id: TTS_PROVIDER_SYSTEM_BUILTIN_ID.to_string(),
                domain: ModelDomain::Tts,
                source_kind: CatalogSourceKind::Builtin,
                label: "System Built-In".to_string(),
                description:
                    "Use platform speech synthesis and choose from installed system voices."
                        .to_string(),
                source_label: "Platform runtime".to_string(),
                source_url: None,
                runtime: system_runtime.clone(),
                available: system_engine_supported,
                local_only: true,
                license_label: None,
                capabilities: CapabilityFlags {
                    downloadable: false,
                    loadable: true,
                    local_only: true,
                    supports_translation: false,
                    supports_streaming: false,
                    supports_voice_cloning: false,
                    supports_instruction_prompt: false,
                    supports_inline_tags: false,
                },
            },
            ProviderDescriptor {
                id: TTS_PROVIDER_SHERPA_PACK_ID.to_string(),
                domain: ModelDomain::Tts,
                source_kind: CatalogSourceKind::Builtin,
                label: "Sherpa Pack".to_string(),
                description:
                    "Use Vox Jot-managed offline voice packs with automatic local runtime routing."
                        .to_string(),
                source_label: "Vox Jot curated assets".to_string(),
                source_url: Some(
                    "https://github.com/k2-fsa/sherpa-onnx/releases/tag/tts-models".to_string(),
                ),
                runtime: sherpa_runtime.clone(),
                available: true,
                local_only: true,
                license_label: Some("Sherpa ONNX model assets".to_string()),
                capabilities: CapabilityFlags {
                    downloadable: true,
                    loadable: true,
                    local_only: true,
                    supports_translation: false,
                    supports_streaming: false,
                    supports_voice_cloning: false,
                    supports_instruction_prompt: false,
                    supports_inline_tags: false,
                },
            },
        ];

        if !runtime_catalog_available && show_local_sidecar_api {
            providers.push(ProviderDescriptor {
                id: TTS_PROVIDER_LOCAL_SIDECAR_API_ID.to_string(),
                domain: ModelDomain::Tts,
                source_kind: CatalogSourceKind::Builtin,
                label: "Local Sidecar API".to_string(),
                description:
                    "Route speech to a local OpenAI-compatible speech endpoint managed outside the app."
                        .to_string(),
                source_label: "User-managed local endpoint".to_string(),
                source_url: None,
                runtime: sidecar_runtime.clone(),
                available: self.ensure_sidecar_supported(settings).is_ok(),
                local_only: true,
                license_label: None,
                capabilities: CapabilityFlags {
                    downloadable: false,
                    loadable: true,
                    local_only: true,
                    supports_translation: false,
                    supports_streaming: false,
                    supports_voice_cloning: false,
                    supports_instruction_prompt: false,
                    supports_inline_tags: false,
                },
            });
        }

        providers.push(ProviderDescriptor {
            id: TTS_PROVIDER_QWEN3_NATIVE_ID.to_string(),
            domain: ModelDomain::Tts,
            source_kind: CatalogSourceKind::Builtin,
            label: "Qwen3 Native".to_string(),
            description:
                "Native Qwen3 runtime with preset voices, instructions, and cloning support."
                    .to_string(),
            source_label: "Provider-hosted model weights".to_string(),
            source_url: Some("https://huggingface.co/Qwen/Qwen3-TTS-12Hz-0.6B-Base".to_string()),
            runtime: RuntimeRequirement {
                id: "qwen3_native".to_string(),
                label: "Qwen3 native runtime".to_string(),
                engine_family: "qwen3".to_string(),
                auto_routed: true,
            },
            available: qwen3_runtime_definition().is_some(),
            local_only: true,
            license_label: Some("Apache-2.0".to_string()),
            capabilities: qwen3_capabilities.clone(),
        });

        providers.extend(self.managed_runtime_provider_descriptors());
        providers.extend(self.local_binary_provider_descriptors(settings));

        let mut models = vec![CatalogModelDescriptor {
            id: TTS_MODEL_SYSTEM_DEFAULT_ID.to_string(),
            provider_id: TTS_PROVIDER_SYSTEM_BUILTIN_ID.to_string(),
            domain: ModelDomain::Tts,
            source_kind: CatalogSourceKind::Builtin,
            label: "System Voices".to_string(),
            description: "Uses the operating system voice inventory.".to_string(),
            installed: true,
            selected: selected_provider_id == TTS_PROVIDER_SYSTEM_BUILTIN_ID
                && selected_model_id.as_deref() == Some(TTS_MODEL_SYSTEM_DEFAULT_ID),
            active: selected_provider_id == TTS_PROVIDER_SYSTEM_BUILTIN_ID
                && selected_model_id.as_deref() == Some(TTS_MODEL_SYSTEM_DEFAULT_ID),
            runnable: system_engine_supported,
            downloadable: false,
            source_label: "Platform runtime".to_string(),
            source_url: None,
            runtime: system_runtime,
            license_label: None,
            locale: None,
            supported_languages: Vec::new(),
            readiness_status: Some(
                if system_engine_supported {
                    "ready"
                } else {
                    "blocked"
                }
                .to_string(),
            ),
            readiness_issues: if system_engine_supported {
                Vec::new()
            } else {
                vec!["System TTS is not available on this platform.".to_string()]
            },
            capabilities: CapabilityFlags {
                downloadable: false,
                loadable: true,
                local_only: true,
                supports_translation: false,
                supports_streaming: false,
                supports_voice_cloning: false,
                supports_instruction_prompt: false,
                supports_inline_tags: false,
            },
            delivery_support: controls::Controls::builtin_delivery_support(
                TTS_PROVIDER_SYSTEM_BUILTIN_ID,
            ),
            storage_location: None,
        }];

        if !runtime_catalog_available && show_local_sidecar_api {
            models.push(CatalogModelDescriptor {
                id: TTS_MODEL_LOCAL_SIDECAR_DEFAULT_ID.to_string(),
                provider_id: TTS_PROVIDER_LOCAL_SIDECAR_API_ID.to_string(),
                domain: ModelDomain::Tts,
                source_kind: CatalogSourceKind::Builtin,
                label: "OpenAI-Compatible Speech API".to_string(),
                description: "Routes synthesis to the configured local speech endpoint."
                    .to_string(),
                installed: true,
                selected: selected_provider_id == TTS_PROVIDER_LOCAL_SIDECAR_API_ID
                    && selected_model_id.as_deref() == Some(TTS_MODEL_LOCAL_SIDECAR_DEFAULT_ID),
                active: selected_provider_id == TTS_PROVIDER_LOCAL_SIDECAR_API_ID
                    && selected_model_id.as_deref() == Some(TTS_MODEL_LOCAL_SIDECAR_DEFAULT_ID),
                runnable: self.ensure_sidecar_supported(settings).is_ok(),
                downloadable: false,
                source_label: "User-managed local endpoint".to_string(),
                source_url: None,
                runtime: sidecar_runtime.clone(),
                license_label: None,
                locale: None,
                supported_languages: Vec::new(),
                readiness_status: Some("ready".to_string()),
                readiness_issues: Vec::new(),
                capabilities: CapabilityFlags {
                    downloadable: false,
                    loadable: true,
                    local_only: true,
                    supports_translation: false,
                    supports_streaming: false,
                    supports_voice_cloning: false,
                    supports_instruction_prompt: false,
                    supports_inline_tags: false,
                },
                delivery_support: controls::Controls::builtin_delivery_support(
                    TTS_PROVIDER_LOCAL_SIDECAR_API_ID,
                ),
                storage_location: None,
            });
        }

        models.extend(
            self.managed_runtime_catalog_models(
                &selected_provider_id,
                selected_model_id.as_deref(),
            ),
        );
        models.extend(self.local_binary_catalog_models(
            settings,
            &selected_provider_id,
            selected_model_id.as_deref(),
        ));

        models.extend(
            qwen3_models
                .into_iter()
                .map(|pack| {
                    let installed = self.resolved_qwen3_pack_root(pack).is_some();
                    let selected = selected_provider_id == TTS_PROVIDER_QWEN3_NATIVE_ID
                        && selected_model_id.as_deref() == Some(pack.id);
                    let features = self.qwen3_pack_features(pack);
                    let mut capabilities = qwen3_capabilities.clone();
                    capabilities.supports_voice_cloning = features.supports_voice_cloning;
                    capabilities.supports_instruction_prompt = features.supports_instruction_prompt;
                    CatalogModelDescriptor {
                        id: pack.id.to_string(),
                        provider_id: TTS_PROVIDER_QWEN3_NATIVE_ID.to_string(),
                        domain: ModelDomain::Tts,
                        source_kind: CatalogSourceKind::Builtin,
                        label: pack.label.to_string(),
                        description: features.description.to_string(),
                        installed,
                        selected,
                        active: selected && installed,
                        runnable: installed,
                        downloadable: true,
                        source_label: "Vox Jot model assets".to_string(),
                        source_url: pack
                            .hf_repo_id
                            .map(|repo| format!("https://huggingface.co/{repo}")),
                        runtime: RuntimeRequirement {
                            id: "qwen3_native".to_string(),
                            label: "Qwen3 native runtime".to_string(),
                            engine_family: "qwen3".to_string(),
                            auto_routed: true,
                        },
                        license_label: Some("Apache-2.0".to_string()),
                        locale: Some(pack.locale.to_string()),
                        supported_languages: vec![pack.locale.to_string()],
                        readiness_status: Some(if installed { "ready" } else { "missing" }.to_string()),
                        readiness_issues: if installed {
                            Vec::new()
                        } else {
                            vec![format!(
                                "{} is available from Vox Jot model assets, but it has not been installed locally yet.",
                                pack.label
                            )]
                        },
                        capabilities,
                        delivery_support: controls::Controls::qwen3_delivery_support(features),
                        storage_location: None,
                    }
                }),
        );

        models.extend(self.get_available_packs().into_iter().map(|pack| {
            let selected = selected_provider_id == TTS_PROVIDER_SHERPA_PACK_ID
                && selected_model_id.as_deref() == Some(pack.id.as_str());
            CatalogModelDescriptor {
                id: pack.id.clone(),
                provider_id: TTS_PROVIDER_SHERPA_PACK_ID.to_string(),
                domain: ModelDomain::Tts,
                source_kind: CatalogSourceKind::Builtin,
                label: pack.label.clone(),
                description: format!("Offline pack for {}", pack.locale),
                installed: pack.installed,
                selected,
                active: selected && pack.installed,
                runnable: pack.installed,
                downloadable: true,
                source_label: "Vox Jot curated assets".to_string(),
                source_url: Some(pack.source_url.clone()),
                runtime: sherpa_runtime.clone(),
                license_label: Some("Sherpa ONNX model assets".to_string()),
                locale: Some(pack.locale.clone()),
                supported_languages: vec![pack.locale.clone()],
                readiness_status: Some(
                    if pack.installed { "ready" } else { "missing" }.to_string(),
                ),
                readiness_issues: if pack.installed {
                    Vec::new()
                } else {
                    vec![format!(
                        "{} is listed in Vox Jot but not downloaded yet.",
                        pack.label
                    )]
                },
                capabilities: CapabilityFlags {
                    downloadable: true,
                    loadable: true,
                    local_only: true,
                    supports_translation: false,
                    supports_streaming: false,
                    supports_voice_cloning: false,
                    supports_instruction_prompt: false,
                    supports_inline_tags: false,
                },
                delivery_support: controls::Controls::builtin_delivery_support(
                    TTS_PROVIDER_SHERPA_PACK_ID,
                ),
                storage_location: None,
            }
        }));

        if let Some(runtime_state) = runtime_listen_state {
            let current_platform = current_runtime_platform_id();
            let runtime_models = runtime_state
                .models
                .into_iter()
                .filter(|model| {
                    model.capabilities.supports_basic_tts
                        && !HIDDEN_RUNTIME_MODEL_IDS.contains(&model.id.as_str())
                })
                .collect::<Vec<_>>();
            let runtime_provider_ids = runtime_models
                .iter()
                .map(|model| model.provider_id.clone())
                .collect::<std::collections::HashSet<_>>();

            for provider in runtime_state.providers.into_iter().filter(|provider| {
                provider
                    .provider
                    .supported_platforms
                    .iter()
                    .any(|platform| platform.eq_ignore_ascii_case(current_platform))
                    && runtime_provider_ids.contains(&provider.id)
            }) {
                let provider_models = runtime_models
                    .iter()
                    .filter(|model| model.provider_id == provider.id)
                    .collect::<Vec<_>>();
                let descriptor = ProviderDescriptor {
                    id: provider.id.clone(),
                    domain: ModelDomain::Tts,
                    source_kind: CatalogSourceKind::Runtime,
                    label: provider.label.clone(),
                    description: provider.description.clone(),
                    source_label: provider.source_label.clone(),
                    source_url: None,
                    runtime: RuntimeRequirement {
                        id: format!("runtime_{}", provider.provider.id),
                        label: format!("{} runtime", provider.provider.label),
                        engine_family: provider.provider.engine_family.clone(),
                        auto_routed: true,
                    },
                    available: true,
                    local_only: true,
                    license_label: provider.provider.license_label.clone(),
                    capabilities: CapabilityFlags {
                        downloadable: provider_is_mlx_audio(&provider.id),
                        loadable: true,
                        local_only: true,
                        supports_translation: false,
                        supports_streaming: provider_models
                            .iter()
                            .any(|model| model.capabilities.supports_streaming),
                        supports_voice_cloning: provider_models
                            .iter()
                            .any(|model| model.capabilities.supports_voice_cloning),
                        supports_instruction_prompt: provider_models
                            .iter()
                            .any(|model| model.capabilities.supports_instruction_prompt),
                        supports_inline_tags: provider_models
                            .iter()
                            .any(|model| model.capabilities.supports_inline_tags),
                    },
                };

                if let Some(existing) = providers.iter_mut().find(|item| item.id == descriptor.id) {
                    *existing = descriptor;
                } else {
                    providers.push(descriptor);
                }
            }

            let runtime_provider_map = providers
                .iter()
                .filter(|provider| provider.source_kind == CatalogSourceKind::Runtime)
                .map(|provider| (provider.id.clone(), provider))
                .collect::<std::collections::HashMap<_, _>>();

            models.extend(runtime_models.into_iter().filter_map(|model| {
                let provider = runtime_provider_map.get(&model.provider_id)?;
                let selected = selected_provider_id == model.provider_id
                    && selected_model_id.as_deref() == Some(model.id.as_str());
                let is_mlx_runtime_model = provider_is_mlx_audio(&model.provider_id);
                let source_url = mlx_audio_tts_model_definition(&model.id)
                    .map(|definition| format!("https://huggingface.co/{}", definition.hf_model_id));
                let installed = !model.readiness.status.eq_ignore_ascii_case("missing");
                let runnable = model.readiness.status.eq_ignore_ascii_case("ready");
                Some(CatalogModelDescriptor {
                    id: model.id.clone(),
                    provider_id: model.provider_id.clone(),
                    domain: ModelDomain::Tts,
                    source_kind: CatalogSourceKind::Runtime,
                    label: model.label.clone(),
                    description: model.description.clone(),
                    installed,
                    selected,
                    active: selected && runnable,
                    runnable,
                    downloadable: is_mlx_runtime_model,
                    source_label: model.source_label.clone(),
                    source_url,
                    runtime: RuntimeRequirement {
                        id: provider.runtime.id.clone(),
                        label: model.readiness.runtime_label.clone(),
                        engine_family: provider.runtime.engine_family.clone(),
                        auto_routed: true,
                    },
                    license_label: provider.license_label.clone(),
                    locale: None,
                    supported_languages: model.supported_languages.clone(),
                    readiness_status: Some(model.readiness.status.clone()),
                    readiness_issues: model.readiness.issues.clone(),
                    capabilities: CapabilityFlags {
                        downloadable: is_mlx_runtime_model,
                        loadable: true,
                        local_only: true,
                        supports_translation: false,
                        supports_streaming: model.capabilities.supports_streaming,
                        supports_voice_cloning: model.capabilities.supports_voice_cloning,
                        supports_instruction_prompt: model.capabilities.supports_instruction_prompt,
                        supports_inline_tags: model.capabilities.supports_inline_tags,
                    },
                    delivery_support: controls::Controls::runtime_delivery_support(&model),
                    storage_location: None,
                })
            }));

            let mut deduped_models: Vec<CatalogModelDescriptor> = Vec::with_capacity(models.len());
            for model in models.into_iter() {
                if let Some(existing) = deduped_models
                    .iter_mut()
                    .find(|item| item.id == model.id && item.provider_id == model.provider_id)
                {
                    let prefer_runtime = model.source_kind == CatalogSourceKind::Runtime
                        || (!existing.installed && model.installed);
                    if prefer_runtime {
                        *existing = model;
                    }
                } else {
                    deduped_models.push(model);
                }
            }
            models = deduped_models;
        }

        self.attach_storage_locations(&mut models);
        DomainCatalog { providers, models }
    }

    async fn fetch_runtime_listen_state(&self) -> Option<RuntimeListenState> {
        if self.sidecar_backend() == Some(SidecarBackend::MlxAudio) {
            return Some(self.mlx_audio_runtime_state());
        }
        let sidecar = self
            .app_handle
            .try_state::<Arc<crate::sidecar::SidecarManager>>()?;
        if !sidecar.is_speech_runtime_running() && !sidecar.has_managed_speech_runtime_install() {
            return None;
        }
        let session = self.prepare_owned_speech_session().await.ok()?;
        let catalog = session
            .request(SpeechOperation::Catalog, Duration::from_secs(5))
            .ok()?
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?
            .json::<RuntimeListenCatalogResponse>()
            .await
            .ok()?;

        Some(RuntimeListenState {
            providers: catalog.providers,
            models: catalog.models,
            selection: Some(catalog.selection),
        })
    }

    pub async fn sync_runtime_selection(
        &self,
        provider_id: &str,
        model_id: &str,
        profile_id: Option<&str>,
    ) -> Result<(), String> {
        if provider_is_mlx_audio(provider_id) {
            return Ok(());
        }

        let session = self.prepare_owned_speech_session().await?;
        let payload = serde_json::json!({
            "provider_id": provider_id,
            "model_id": model_id,
            "profile_id": profile_id,
        });
        let response = session
            .request(SpeechOperation::Selection, Duration::from_millis(1500))?
            .json(&payload)
            .send()
            .await
            .map_err(|err| format!("Failed to save runtime selection: {err}"))?;

        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            let detail = body.trim();
            return Err(if detail.is_empty() {
                format!("Runtime selection update failed with HTTP {}.", status)
            } else {
                format!(
                    "Runtime selection update failed with HTTP {}: {}",
                    status, detail
                )
            });
        }

        Ok(())
    }

    async fn prepare_owned_speech_session(&self) -> Result<Arc<SpeechRuntimeSession>, String> {
        let sidecar = self
            .app_handle
            .try_state::<Arc<crate::sidecar::SidecarManager>>()
            .map(|state| Arc::clone(&*state))
            .ok_or_else(|| "The managed Speech runtime manager is not available.".to_string())?;
        tokio::task::spawn_blocking(move || sidecar.ensure_speech_runtime())
            .await
            .map_err(|err| format!("Failed to start managed Speech runtime: {err}"))?
    }

    async fn prepare_sidecar_transport(
        &self,
        provider_id: &str,
        access: crate::http_transport::Access,
    ) -> Result<SidecarTransport, String> {
        if provider_id == TTS_PROVIDER_LOCAL_SIDECAR_API_ID {
            if let Ok(url) = std::env::var("VOX_JOT_TTS_SIDECAR_URL") {
                return SidecarTransport::configured(&url, access);
            }
        }
        // The normal app path installs the self-contained runtime. An explicit
        // external endpoint never substitutes for its authenticated session.
        self.ensure_managed_speech_runtime_available(provider_id)
            .await?;
        if !provider_uses_managed_speech_runtime(provider_id) {
            self.ensure_managed_speech_runtime_installed(None).await?;
        }
        self.prepare_owned_speech_session()
            .await
            .map(SidecarTransport::Managed)
    }

    fn fetch_runtime_listen_voices(
        &self,
        provider_id: &str,
        model_id: Option<&str>,
    ) -> Result<Vec<VoiceInfo>, String> {
        if provider_is_mlx_audio(provider_id) {
            return Ok(Vec::new());
        }

        let sidecar = self
            .app_handle
            .try_state::<Arc<crate::sidecar::SidecarManager>>()
            .ok_or_else(|| "The managed Speech runtime manager is not available.".to_string())?;
        let session = sidecar.ensure_speech_runtime()?;
        let runtime_voices: Vec<RuntimeListenVoiceEntry> = session.voices(provider_id, model_id)?;

        Ok(runtime_voices
            .into_iter()
            .map(|voice| VoiceInfo {
                id: voice.id,
                label: voice.label,
                locale: voice.locale,
                engine: TtsEngineKind::Sidecar,
                installed: voice.installed,
                available: voice.available,
            })
            .collect())
    }

    fn runtime_managed_voices(&self, settings: &AppSettings) -> Result<Vec<VoiceInfo>, String> {
        let provider_id = self.selected_provider_id(settings);
        if !provider_uses_managed_speech_runtime(&provider_id) {
            return Ok(Vec::new());
        }

        let model_id = self.selected_model_id(settings);
        self.fetch_runtime_listen_voices(&provider_id, model_id.as_deref())
    }

    pub async fn download_pack(
        &self,
        pack_id: &str,
        cancel_flag: Option<Arc<AtomicBool>>,
    ) -> Result<(), String> {
        crate::artifact_download::ensure_download_not_cancelled(cancel_flag.as_ref())?;
        if let Some(definition) = PACK_DEFINITIONS
            .iter()
            .find(|definition| definition.id == pack_id)
        {
            let install_dir = self.pack_install_dir(definition.id);
            self.ensure_sherpa_runtime_installed(cancel_flag.clone())
                .await?;
            self.download_and_extract_archive(
                &[
                    self.asset_download_url(definition.archive_name),
                    definition.source_url.to_string(),
                ],
                None,
                &install_dir,
                definition.id,
                install::Validation::SherpaPack(definition.clone()),
                cancel_flag.clone(),
            )
            .await?;

            return Ok(());
        }

        if let Some(definition) = QWEN3_PACK_DEFINITIONS
            .iter()
            .find(|definition| definition.id == pack_id)
        {
            crate::artifact_download::ensure_download_not_cancelled(cancel_flag.as_ref())?;
            return self
                .install_qwen3_pack(definition, cancel_flag.clone())
                .await;
        }

        if let Some(definition) = mlx_audio_tts_model_definition(pack_id) {
            crate::artifact_download::ensure_download_not_cancelled(cancel_flag.as_ref())?;
            return self
                .install_mlx_audio_model(definition, cancel_flag.clone())
                .await;
        }

        if let Some(definition) = self.managed_runtime_model_definition(pack_id) {
            crate::artifact_download::ensure_download_not_cancelled(cancel_flag.as_ref())?;
            return self
                .install_managed_runtime_model(definition, cancel_flag.clone())
                .await;
        }

        if pack_id == TTS_MODEL_LFM_AUDIO_GGUF_DEFAULT_ID {
            crate::artifact_download::ensure_download_not_cancelled(cancel_flag.as_ref())?;
            return self.install_lfm_audio_gguf_model(cancel_flag).await;
        }

        if pack_id == TTS_MODEL_VIBEVOICE_DEFAULT_ID {
            crate::artifact_download::ensure_download_not_cancelled(cancel_flag.as_ref())?;
            return self.install_vibevoice_model(cancel_flag).await;
        }

        Err(format!("Unknown TTS pack '{pack_id}'"))
    }

    pub fn remove_pack(&self, pack_id: &str) -> Result<(), String> {
        self.ensure_pack_not_in_use_for_delete(pack_id)?;

        if pack_id == TTS_MODEL_LFM_AUDIO_GGUF_DEFAULT_ID {
            let install_dir = crate::storage_paths::lfm_audio_gguf_dir(&self.app_handle)
                .map_err(|err| format!("Failed to resolve LFM Audio install dir: {err}"))?;
            if install_dir.exists() {
                fs::remove_dir_all(&install_dir)
                    .map_err(|err| format!("Failed to remove LFM Audio assets: {err}"))?;
            }
            self.prune_tts_presets_for_removed_pack(pack_id);
            return Ok(());
        }

        if pack_id == TTS_MODEL_VIBEVOICE_DEFAULT_ID {
            let install_dir = crate::storage_paths::vibevoice_dir(&self.app_handle)
                .map_err(|err| format!("Failed to resolve VibeVoice install dir: {err}"))?;
            if install_dir.exists() {
                fs::remove_dir_all(&install_dir)
                    .map_err(|err| format!("Failed to remove VibeVoice assets: {err}"))?;
            }
            self.prune_tts_presets_for_removed_pack(pack_id);
            return Ok(());
        }

        if let Some(definition) = mlx_audio_tts_model_definition(pack_id) {
            let install_dir = self.mlx_audio_model_install_dir(definition);
            if install_dir.exists() {
                fs::remove_dir_all(&install_dir).map_err(|err| {
                    format!(
                        "Failed to remove MLX TTS model '{}': {err}",
                        definition.model_id
                    )
                })?;
            }
            self.prune_tts_presets_for_removed_pack(pack_id);
            return Ok(());
        }

        if let Some(definition) = self.managed_runtime_model_definition(pack_id) {
            let install_dir = self.managed_runtime_model_install_dir(definition);
            if install_dir.exists() {
                fs::remove_dir_all(&install_dir).map_err(|err| {
                    format!(
                        "Failed to remove downloaded runtime model '{}': {err}",
                        definition.model_id
                    )
                })?;
            }
            self.prune_tts_presets_for_removed_pack(pack_id);
            return Ok(());
        }

        // Pack ids that look like HF repo slugs (`<author>/<name>`) come from
        // the verified TTS collection augmenter. Route them to the per-repo
        // install dir under `models/tts/store/hf/`.
        if pack_id.contains('/') {
            if let Ok(hf_root) = crate::storage_paths::tts_hf_models_dir(&self.app_handle) {
                let sanitized: String = pack_id
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                            c
                        } else {
                            '_'
                        }
                    })
                    .collect();
                let install_dir = hf_root.join(&sanitized);
                if install_dir.exists() {
                    fs::remove_dir_all(&install_dir).map_err(|err| {
                        format!("Failed to remove HF TTS model '{}': {err}", pack_id)
                    })?;
                }
                self.prune_tts_presets_for_removed_pack(pack_id);
                return Ok(());
            }
        }

        let install_dir = self.pack_install_dir(pack_id);
        if install_dir.exists() {
            fs::remove_dir_all(&install_dir)
                .map_err(|err| format!("Failed to remove TTS pack: {err}"))?;
        }
        self.prune_tts_presets_for_removed_pack(pack_id);
        Ok(())
    }

    fn prune_tts_presets_for_removed_pack(&self, pack_id: &str) {
        let removed_presets = crate::settings::update(&self.app_handle, |settings| {
            let selected_removed_model = settings.selected_tts_model_id.as_deref() == Some(pack_id);
            let removed_presets = settings.delete_tts_presets_for_model(pack_id);
            if selected_removed_model
                && settings.selected_tts_model_id.is_none()
                && settings.explicit_active_tts_preset().is_none()
            {
                settings.selected_tts_provider_id = TTS_PROVIDER_SYSTEM_BUILTIN_ID.to_string();
                settings.selected_tts_model_id = Some(TTS_MODEL_SYSTEM_DEFAULT_ID.to_string());
                settings.selected_tts_profile_id = None;
                settings.selected_tts_voice_id = None;
                settings.tts_default_voice_id = None;
                settings.tts_engine_preference = TtsEnginePreference::System;
            }
            removed_presets
        });
        if removed_presets > 0 {
            info!(
                "Removed {} saved TTS voice preset(s) that referenced deleted model '{}'",
                removed_presets, pack_id
            );
        }
    }

    async fn speak(
        self: &Arc<Self>,
        request: SpeakRequest,
        session: TtsSpeakSession,
    ) -> Result<TtsPlaybackOutcome, String> {
        let TtsSpeakSession { ticket, snapshot } = session;
        if self.request_was_cancelled(&ticket) {
            return Ok(TtsPlaybackOutcome::Cancelled);
        }
        if request.remember_last_output {
            self.set_last_output(request.text.trim().to_string(), request.locale.clone());
        }
        let delivery = execution::Delivery::Playback {
            manager: self.clone(),
            ticket: ticket.clone(),
            device: snapshot.settings.selected_output_device.clone(),
            volume: snapshot.settings.tts_volume.clamp(0.0, 1.0),
        };
        let result = self
            .run_synthesis(request, snapshot, ticket.stop_flag.clone(), delivery)
            .await;
        if self.request_was_cancelled(&ticket) {
            self.finish_playback_ticket(&ticket, TtsPlaybackPhase::Stopped);
            return Ok(TtsPlaybackOutcome::Cancelled);
        }
        match result {
            Ok(_) => {
                self.finish_playback_ticket(&ticket, TtsPlaybackPhase::Completed);
                Ok(TtsPlaybackOutcome::Played)
            }
            Err(error) if is_cancellation_error(&error) => {
                self.finish_playback_ticket(&ticket, TtsPlaybackPhase::Stopped);
                Ok(TtsPlaybackOutcome::Cancelled)
            }
            Err(error) => {
                self.finish_playback_ticket(&ticket, TtsPlaybackPhase::Failed);
                Err(error)
            }
        }
    }

    pub(crate) async fn synthesize_to_temp_files(
        self: &Arc<Self>,
        request: SpeakRequest,
        cancelled: Arc<AtomicBool>,
    ) -> Result<RenderedAudioFiles, String> {
        if cancelled.load(Ordering::Acquire) {
            return Err("Speech rendering was cancelled.".into());
        }
        if request.text.trim().is_empty() {
            return Ok(RenderedAudioFiles::default());
        }
        let snapshot = execution::SpeechSettings::capture(self, &request);
        self.run_synthesis(request, snapshot, cancelled, execution::Delivery::Files)
            .await
    }

    pub(crate) fn close_execution(&self) {
        self.jobs.close();
    }

    pub fn sidecar_base_url(&self) -> String {
        std::env::var("VOX_JOT_TTS_SIDECAR_URL").unwrap_or_else(|_| DEFAULT_SIDECAR_URL.to_string())
    }

    fn tts_asset_base_url(&self) -> String {
        std::env::var("VOX_JOT_TTS_MODELS_BASE_URL")
            .unwrap_or_else(|_| DEFAULT_TTS_ASSET_BASE_URL.to_string())
    }

    fn resolve_engine_kind(
        &self,
        settings: &AppSettings,
        locale: Option<&str>,
    ) -> Result<TtsEngineKind, String> {
        match self.selected_provider_id(settings).as_str() {
            TTS_PROVIDER_SYSTEM_BUILTIN_ID => return self.ensure_system_engine_supported(),
            TTS_PROVIDER_SHERPA_PACK_ID => return Ok(TtsEngineKind::SherpaOnnx),
            TTS_PROVIDER_LOCAL_SIDECAR_API_ID => return self.ensure_sidecar_supported(settings),
            TTS_PROVIDER_QWEN3_NATIVE_ID => return Ok(TtsEngineKind::Qwen3Native),
            TTS_PROVIDER_LFM_AUDIO_GGUF_ID => return self.ensure_lfm_audio_gguf_supported(),
            TTS_PROVIDER_VIBEVOICE_ID => return self.ensure_vibevoice_supported(settings),
            provider_id if provider_is_mlx_audio(provider_id) => {
                return self.ensure_mlx_audio_supported()
            }
            TTS_PROVIDER_OPENVOICE_ID
            | TTS_PROVIDER_CHATTERBOX_ID
            | TTS_PROVIDER_KOKORO_ID
            | TTS_PROVIDER_SUPERTONIC_ID
            | TTS_PROVIDER_XTTS_ID => return self.ensure_sidecar_supported(settings),
            other if !other.is_empty() => {
                // Unknown provider IDs are assumed to be runtime-managed providers
                // served through the sidecar.
                return self.ensure_sidecar_supported(settings);
            }
            _ => {}
        }

        match settings.tts_engine_preference {
            TtsEnginePreference::System => self.ensure_system_engine_supported(),
            TtsEnginePreference::SherpaOnnx => Ok(TtsEngineKind::SherpaOnnx),
            TtsEnginePreference::Sidecar => self.ensure_sidecar_supported(settings),
            TtsEnginePreference::Auto => {
                #[cfg(any(target_os = "macos", target_os = "windows"))]
                {
                    let _ = locale;
                    self.ensure_system_engine_supported()
                }
                #[cfg(target_os = "linux")]
                {
                    if self.has_installed_pack_for_locale(locale) {
                        Ok(TtsEngineKind::SherpaOnnx)
                    } else {
                        self.ensure_sidecar_supported(settings).map_err(|_| {
                            "Install a TTS pack or configure a local sidecar to enable speech output on Linux.".to_string()
                        })
                    }
                }
            }
        }
    }

    fn ensure_mlx_audio_supported(&self) -> Result<TtsEngineKind, String> {
        if mlx_audio_runtime_supported() {
            Ok(TtsEngineKind::MlxNative)
        } else {
            Err("MLX speech models currently require macOS on Apple Silicon.".to_string())
        }
    }

    fn ensure_lfm_audio_gguf_supported(&self) -> Result<TtsEngineKind, String> {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            let context = crate::lfm_audio_gguf::LfmAudioGgufContext::from_managed_store(
                &self.app_handle,
            )
            .ok_or_else(|| {
                "LFM Audio GGUF model is not installed. Download it from Model Hub before selecting it.".to_string()
            })?;
            if !context.is_ready() {
                return Err(
                    "LFM Audio GGUF assets are present but the runner zip or quant files are incomplete.".to_string()
                );
            }
            Ok(TtsEngineKind::LfmAudioGguf)
        }
        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        {
            Err("LFM Audio GGUF currently only ships a macOS arm64 runner.".to_string())
        }
    }

    fn ensure_vibevoice_supported(&self, settings: &AppSettings) -> Result<TtsEngineKind, String> {
        if !settings.experimental_enabled {
            return Err(
                "VibeVoice is research-licensed and only available when experimental features are enabled in Settings → Labs.".to_string()
            );
        }
        let model_dir = crate::storage_paths::vibevoice_dir(&self.app_handle)
            .map_err(|err| format!("Failed to resolve VibeVoice model dir: {err}"))?;
        for name in ["model.safetensors", "preprocessor_config.json"] {
            if !model_dir.join(name).exists() {
                return Err(format!(
                    "VibeVoice snapshot is incomplete (missing {name}). Re-download it from Model Hub."
                ));
            }
        }
        self.prepare_vibevoice_context()?;
        Ok(TtsEngineKind::VibeVoice)
    }

    fn ensure_system_engine_supported(&self) -> Result<TtsEngineKind, String> {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            Ok(TtsEngineKind::System)
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            Err("System TTS is not available on this platform.".to_string())
        }
    }

    fn ensure_sidecar_supported(&self, settings: &AppSettings) -> Result<TtsEngineKind, String> {
        let base_url = self.sidecar_base_url();
        if settings.local_privacy_mode
            && self.selected_provider_id(settings) == TTS_PROVIDER_LOCAL_SIDECAR_API_ID
            && !is_local_base_url(&base_url)
        {
            return Err("Local privacy mode requires a localhost TTS sidecar URL.".to_string());
        }
        Ok(TtsEngineKind::Sidecar)
    }

    fn asset_download_url(&self, archive_name: &str) -> String {
        format!(
            "{}/{}",
            self.tts_asset_base_url().trim_end_matches('/'),
            archive_name
        )
    }

    fn pack_install_dir(&self, pack_id: &str) -> PathBuf {
        crate::storage_paths::tts_packs_dir(&self.app_handle)
            .unwrap_or_else(|_| default_tts_model_store_dir(&self.app_handle))
            .join(pack_id)
    }

    fn runtime_install_dir(&self, platform_id: &str) -> PathBuf {
        crate::storage_paths::tts_runtime_dir(&self.app_handle)
            .unwrap_or_else(|_| default_tts_model_store_dir(&self.app_handle))
            .join(platform_id)
    }

    fn qwen3_runtime_install_dir(&self, platform_id: &str) -> PathBuf {
        crate::storage_paths::tts_runtime_dir(&self.app_handle)
            .unwrap_or_else(|_| default_tts_model_store_dir(&self.app_handle))
            .join(format!("qwen3-{platform_id}"))
    }

    #[cfg(target_os = "linux")]
    fn has_installed_pack_for_locale(&self, locale: Option<&str>) -> bool {
        let Some(locale) = locale else {
            return self
                .get_available_sherpa_packs()
                .iter()
                .any(|pack| pack.installed);
        };
        self.get_available_sherpa_packs()
            .iter()
            .any(|pack| pack.installed && locale_matches(Some(pack.locale.as_str()), Some(locale)))
    }

    fn installed_pack_voices(&self) -> Vec<VoiceInfo> {
        self.get_available_sherpa_packs()
            .into_iter()
            .filter(|pack| pack.installed)
            .map(|pack| VoiceInfo {
                id: pack.id,
                label: pack.label,
                locale: Some(pack.locale),
                engine: TtsEngineKind::SherpaOnnx,
                installed: true,
                available: true,
            })
            .collect()
    }

    fn installed_pack_root(&self, pack_id: &str) -> Option<PathBuf> {
        crate::external_model_storage::expand_candidate(self.pack_install_dir(pack_id))
            .into_iter()
            .find_map(|candidate| resolve_extracted_root(&candidate))
    }

    fn attach_storage_locations(&self, models: &mut [CatalogModelDescriptor]) {
        for model in models.iter_mut() {
            if !model.installed {
                model.storage_location = None;
                continue;
            }
            if model.storage_location.is_some() {
                continue;
            }
            model.storage_location = self.storage_location_for_catalog_model(model);
        }
    }

    fn storage_location_for_catalog_model(
        &self,
        model: &CatalogModelDescriptor,
    ) -> Option<crate::external_model_storage::ModelStorageLocation> {
        use crate::external_model_storage::location_of_resolved;

        if model.provider_id == TTS_PROVIDER_SYSTEM_BUILTIN_ID
            || model.provider_id == TTS_PROVIDER_LOCAL_SIDECAR_API_ID
        {
            return None;
        }

        if let Some(definition) = mlx_audio_tts_model_definition(&model.id) {
            if let Some(root) = self.resolved_mlx_audio_model_root(definition) {
                return location_of_resolved(&root);
            }
        }

        if let Some(root) = self.installed_pack_root(&model.id) {
            return location_of_resolved(&root);
        }

        if let Some(definition) = QWEN3_PACK_DEFINITIONS
            .iter()
            .find(|candidate| candidate.id == model.id)
        {
            if let Some(root) = self.resolved_qwen3_pack_root(definition) {
                return location_of_resolved(&root);
            }
        }

        if let Some(definition) = self.managed_runtime_model_definition(&model.id) {
            let install_dir = self.managed_runtime_model_install_dir(definition);
            for candidate in crate::external_model_storage::expand_candidate(install_dir) {
                let resolved = resolve_extracted_root(&candidate).unwrap_or(candidate);
                if Self::managed_runtime_model_root_ready(definition, &resolved) {
                    return location_of_resolved(&resolved);
                }
            }
            if let Some(source) = self.managed_runtime_model_source_dir(definition) {
                return location_of_resolved(&source);
            }
        }

        if model.provider_id == TTS_PROVIDER_LFM_AUDIO_GGUF_ID {
            if let Some(ctx) =
                crate::lfm_audio_gguf::LfmAudioGgufContext::from_managed_store(&self.app_handle)
            {
                return location_of_resolved(&ctx.root_dir);
            }
        }

        if model.provider_id == TTS_PROVIDER_VIBEVOICE_ID {
            if let Ok(dir) = crate::storage_paths::vibevoice_dir(&self.app_handle) {
                if let Some((path, location)) =
                    crate::external_model_storage::resolve_existing(&dir)
                {
                    if path.join("model.safetensors").exists() {
                        return Some(location);
                    }
                } else if dir.join("model.safetensors").exists() {
                    return location_of_resolved(&dir);
                }
            }
        }

        if let Ok(hf_root) = crate::storage_paths::tts_hf_models_dir(&self.app_handle) {
            let sanitized = model.id.replace('/', "--");
            let candidate = hf_root.join(&sanitized);
            if let Some((_, location)) = crate::external_model_storage::resolve_existing(&candidate)
            {
                return Some(location);
            }
        }

        None
    }

    fn definition_for_voice(&self, voice: &VoiceInfo) -> Option<&'static PackDefinition> {
        PACK_DEFINITIONS
            .iter()
            .find(|definition| definition.id == voice.id || definition.voice_id == voice.id)
    }

    async fn prepare_sherpa_context(
        &self,
        locale: Option<&str>,
        voice: Option<&VoiceInfo>,
    ) -> Result<SherpaContext, String> {
        let runtime_root = self.ensure_sherpa_runtime_installed(None).await?;

        let definition = if let Some(voice) = voice {
            self.definition_for_voice(voice)
        } else {
            PACK_DEFINITIONS.iter().find(|definition| {
                self.installed_pack_root(definition.id).is_some()
                    && locale_matches(Some(definition.locale), locale)
            })
        }
        .or_else(|| {
            PACK_DEFINITIONS
                .iter()
                .find(|definition| self.installed_pack_root(definition.id).is_some())
        })
        .ok_or_else(|| {
            "No Sherpa-ONNX TTS pack is installed yet. Download a pack in Speech Output settings first."
                .to_string()
        })?;

        let pack_root = self
            .installed_pack_root(definition.id)
            .ok_or_else(|| format!("Installed pack '{}' is missing on disk", definition.id))?;
        let manifest = self.default_pack_manifest(definition);

        Ok(SherpaContext {
            runtime_root,
            pack_root,
            manifest,
        })
    }

    async fn ensure_sherpa_runtime_installed(
        &self,
        cancel_flag: Option<Arc<AtomicBool>>,
    ) -> Result<PathBuf, String> {
        let definition = sherpa_runtime_definition().ok_or_else(|| {
            "Sherpa-ONNX runtime is not supported on this platform yet.".to_string()
        })?;

        let install_dir = self.runtime_install_dir(definition.platform_id);
        if let Some(root) = resolve_extracted_root(&install_dir) {
            if sherpa_runtime_binary_path(&root).exists() {
                return Ok(root);
            }
        }

        self.download_and_extract_archive(
            &[
                self.asset_download_url(definition.archive_name),
                definition.source_url.to_string(),
            ],
            None,
            &install_dir,
            &format!("sherpa-runtime:{}", definition.platform_id),
            install::Validation::SherpaRuntime,
            cancel_flag,
        )
        .await?;

        let root = resolve_extracted_root(&install_dir).ok_or_else(|| {
            "Sherpa-ONNX runtime extraction did not produce any files.".to_string()
        })?;

        Ok(root)
    }

    async fn ensure_qwen3_runtime_installed(
        &self,
        cancel_flag: Option<Arc<AtomicBool>>,
    ) -> Result<PathBuf, String> {
        let (platform_id, archive_name, source_url) =
            qwen3_runtime_definition().ok_or_else(|| {
                "Qwen3 TTS runtime is not supported on this platform yet.".to_string()
            })?;

        let install_dir = self.qwen3_runtime_install_dir(platform_id);
        if let Some(root) = resolve_extracted_root(&install_dir) {
            if qwen3_runtime_binary_path(&root).exists() {
                return Ok(root);
            }
        }

        self.download_and_extract_archive(
            &[
                self.asset_download_url(archive_name),
                source_url.to_string(),
            ],
            None,
            &install_dir,
            &format!("qwen3-runtime:{platform_id}"),
            install::Validation::QwenRuntime,
            cancel_flag,
        )
        .await?;

        let root = resolve_extracted_root(&install_dir).ok_or_else(|| {
            "Qwen3 Native runtime extraction did not produce any files.".to_string()
        })?;

        Ok(root)
    }

    fn installed_qwen3_voices(&self) -> Vec<VoiceInfo> {
        QWEN3_PACK_DEFINITIONS
            .iter()
            .filter(|definition| self.resolved_qwen3_pack_root(definition).is_some())
            .map(|def| VoiceInfo {
                id: def.id.to_string(),
                label: def.label.to_string(),
                locale: Some(def.locale.to_string()),
                engine: TtsEngineKind::Qwen3Native,
                installed: true,
                available: true,
            })
            .collect()
    }

    async fn prepare_qwen3_context(
        &self,
        settings: &AppSettings,
        locale: Option<&str>,
        voice: Option<&VoiceInfo>,
    ) -> Result<Qwen3Context, String> {
        let runtime_root = self.ensure_qwen3_runtime_installed(None).await?;

        let voice = voice
            .cloned()
            .or_else(|| self.installed_qwen3_voices().first().cloned())
            .ok_or_else(|| {
                "No Qwen3 Native models installed. Download one from settings.".to_string()
            })?;

        let model_root = self
            .resolved_qwen3_pack_root(
                QWEN3_PACK_DEFINITIONS
                    .iter()
                    .find(|definition| definition.id == voice.id)
                    .ok_or_else(|| {
                        format!("Unknown Qwen3 model '{}' is not supported", voice.id)
                    })?,
            )
            .ok_or_else(|| format!("Installed Qwen3 model '{}' is missing on disk", voice.id))?;

        let features = QWEN3_PACK_DEFINITIONS
            .iter()
            .find(|definition| definition.id == voice.id)
            .map(|definition| self.qwen3_pack_features(definition))
            .ok_or_else(|| format!("Unknown Qwen3 model '{}' is not supported", voice.id))?;
        let clone_profile = self.resolve_qwen3_clone_profile(settings, &voice.id)?;

        Ok(Qwen3Context {
            runtime_root,
            model_root,
            clone_profile,
            language: qwen3_language_for_locale(locale),
            supports_instruction_prompt: features.supports_instruction_prompt,
        })
    }

    fn prepare_vibevoice_context(&self) -> Result<crate::vibevoice::VibeVoiceContext, String> {
        let sidecar = self
            .app_handle
            .try_state::<Arc<crate::sidecar::SidecarManager>>()
            .ok_or_else(|| "Sidecar manager is not initialized.".to_string())?;
        let runtime_root = sidecar.resolve_runtime_path().ok_or_else(|| {
            "VibeVoice requires the speech-runtime checkout (with vibevoice_bridge.py) — install it or set speech_runtime_path in settings.".to_string()
        })?;
        let python_path = crate::sidecar::SidecarManager::runtime_python_path(&runtime_root)
            .ok_or_else(|| {
                format!(
                    "VibeVoice requires a Python venv inside the speech runtime at {}.",
                    runtime_root.display()
                )
            })?;
        crate::vibevoice::VibeVoiceContext::from_managed_store(
            &self.app_handle,
            python_path,
            &runtime_root,
        )
        .ok_or_else(|| {
            "VibeVoice is not ready: need models/tts/store/vibevoice/{config.json,model.safetensors,preprocessor_config.json}, speech-runtime/vibevoice_bridge.py, vendor voice .pt presets, and `pip install -e speech-runtime/vendor/VibeVoice[streamingtts]`."
                .to_string()
        })
    }

    async fn prepare_mlx_audio_context(
        &self,
        settings: &AppSettings,
        locale: Option<&str>,
        cancelled: Arc<AtomicBool>,
    ) -> Result<MlxAudioContext, String> {
        let provider_id = self.selected_provider_id(settings);
        let definition = settings
            .explicit_active_tts_preset()
            .and_then(|preset| mlx_audio_tts_model_definition(&preset.model_id))
            .or_else(|| {
                settings
                    .selected_tts_model_id
                    .as_deref()
                    .and_then(mlx_audio_tts_model_definition)
            })
            .or_else(|| first_mlx_audio_model_for_provider(&provider_id))
            .ok_or_else(|| format!("No MLX model is configured for provider '{provider_id}'."))?;
        ensure_mlx_audio_definition_available(definition)?;
        let model_root = self.ensure_mlx_audio_model_root(definition)?;
        let clone_profile = self.resolve_mlx_audio_clone_profile(settings, definition)?;

        let sidecar = self
            .app_handle
            .try_state::<Arc<crate::sidecar::SidecarManager>>()
            .map(|state| Arc::clone(&*state))
            .ok_or_else(|| "MLX speech runtime manager is not available.".to_string())?;
        let dependencies = self
            .tts_model_store_root()
            .join("MLX")
            .to_string_lossy()
            .into_owned();
        let source = model_root.to_string_lossy().into_owned();
        let model = tokio::task::spawn_blocking(move || {
            sidecar.prepare_mlx_tts_model(source, dependencies, cancelled)
        })
        .await
        .map_err(|error| format!("Failed to prepare MLX speech: {error}"))??;

        Ok(MlxAudioContext {
            supports_exaggeration: definition.control_profile.supports_exaggeration(),
            provider_id: definition.provider_id.to_string(),
            model_id: definition.model_id.to_string(),
            model_label: definition.label.to_string(),
            model,
            clone_profile,
            language: mlx_audio_language_for_locale(locale),
            supports_instruction_prompt: definition.supports_instruction_prompt,
        })
    }

    fn resolve_qwen3_clone_profile(
        &self,
        settings: &AppSettings,
        model_id: &str,
    ) -> Result<Option<Qwen3CloneProfile>, String> {
        let Some(profile_id) = settings
            .selected_tts_profile_id
            .as_deref()
            .filter(|profile_id| !profile_id.trim().is_empty())
        else {
            return Ok(None);
        };

        if model_id != "qwen3-0.6b-base" {
            return Err(
                "Voice cloning currently requires the Qwen3 0.6B Base model. Switch the speech model or clear the selected voice profile."
                    .to_string(),
            );
        }

        let profile = tts_profiles::resolve_voice_profile(&self.app_handle, profile_id)?;
        ensure_profile_supports_qwen3_base(&profile)?;

        Ok(Some(Qwen3CloneProfile {
            reference_audio_path: profile.reference_audio_path,
            transcript: profile.transcript,
        }))
    }

    fn resolve_mlx_audio_clone_profile(
        &self,
        settings: &AppSettings,
        definition: &MlxAudioTtsModelDefinition,
    ) -> Result<Option<MlxAudioCloneProfile>, String> {
        let Some(profile_id) = settings
            .selected_tts_profile_id
            .as_deref()
            .filter(|profile_id| !profile_id.trim().is_empty())
        else {
            return Ok(None);
        };

        if !definition.supports_voice_cloning {
            return Ok(None);
        }

        let profile = tts_profiles::resolve_voice_profile(&self.app_handle, profile_id)?;
        let provider_compatible = profile.compatible_provider_ids.is_empty()
            || profile
                .compatible_provider_ids
                .iter()
                .any(|provider_id| provider_id == definition.provider_id);
        let model_compatible = profile.compatible_model_ids.is_empty()
            || profile
                .compatible_model_ids
                .iter()
                .any(|model_id| model_id == definition.model_id);

        if !(provider_compatible && model_compatible) {
            return Ok(None);
        }

        Ok(Some(MlxAudioCloneProfile {
            reference_audio_path: profile.reference_audio_path,
            transcript: profile.transcript,
        }))
    }

    fn default_pack_manifest(&self, definition: &PackDefinition) -> SherpaPackManifest {
        SherpaPackManifest {
            id: definition.id.to_string(),
            label: definition.label.to_string(),
            locale: definition.locale.to_string(),
            source_url: definition.source_url.to_string(),
            source_name: definition.source_name.to_string(),
            model_family: definition.model_family,
            model_file: definition.model_file.to_string(),
            tokens_file: definition.tokens_file.to_string(),
            data_dir: definition.data_dir.map(ToString::to_string),
            lexicon_file: definition.lexicon_file.map(ToString::to_string),
            rule_fsts: definition
                .rule_fsts
                .iter()
                .map(|value| value.to_string())
                .collect(),
        }
    }

    fn system_voices(&self) -> Result<Vec<VoiceInfo>, String> {
        {
            let cache = self
                .cached_system_voices
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(voices) = cache.as_ref() {
                return Ok(voices.clone());
            }
        }

        let voices = {
            #[cfg(target_os = "macos")]
            {
                macos_system_voices()?
            }
            #[cfg(target_os = "windows")]
            {
                windows_system_voices()?
            }
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            {
                Vec::new()
            }
        };

        let mut cache = self
            .cached_system_voices
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *cache = Some(voices.clone());
        Ok(voices)
    }

    /// Clear the cached system voices so the next call re-enumerates.
    pub fn invalidate_voice_cache(&self) {
        let mut cache = self
            .cached_system_voices
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *cache = None;
    }

    fn select_voice(
        &self,
        settings: &AppSettings,
        engine: TtsEngineKind,
        locale: Option<&str>,
        preferred_voice_id: Option<&str>,
    ) -> Result<Option<VoiceInfo>, String> {
        let voices = match engine {
            TtsEngineKind::System => self.system_voices()?,
            TtsEngineKind::SherpaOnnx => self.installed_pack_voices(),
            TtsEngineKind::MlxNative => self.mlx_audio_voice_inventory(settings),
            TtsEngineKind::Qwen3Native => self.installed_qwen3_voices(),
            TtsEngineKind::Sidecar => Vec::new(),
            TtsEngineKind::LfmAudioGguf | TtsEngineKind::VibeVoice => Vec::new(),
        };

        if voices.is_empty() {
            return Ok(None);
        }

        if let Some(voice_id) = preferred_voice_id {
            if let Some(voice) = voices.iter().find(|voice| voice.id == voice_id) {
                return Ok(Some(voice.clone()));
            }
        }

        if let Some(voice_id) = settings
            .selected_tts_voice_id
            .as_deref()
            .filter(|voice_id| !voice_id.trim().is_empty())
        {
            if let Some(voice) = voices.iter().find(|voice| voice.id == voice_id) {
                return Ok(Some(voice.clone()));
            }
        }

        if let Some(model_id) = settings
            .selected_tts_model_id
            .as_deref()
            .filter(|model_id| !model_id.trim().is_empty())
        {
            if let Some(voice) = voices.iter().find(|voice| voice.id == model_id) {
                return Ok(Some(voice.clone()));
            }
        }

        if let Some(voice_id) = settings
            .tts_default_voice_id
            .as_deref()
            .filter(|voice_id| !voice_id.trim().is_empty())
        {
            if let Some(voice) = voices.iter().find(|voice| voice.id == voice_id) {
                return Ok(Some(voice.clone()));
            }
        }

        if let Some(locale) = locale {
            if let Some(voice) = voices
                .iter()
                .find(|voice| locale_matches(voice.locale.as_deref(), Some(locale)))
            {
                return Ok(Some(voice.clone()));
            }

            let language = locale_language(locale);
            if let Some(voice) = voices.iter().find(|voice| {
                voice
                    .locale
                    .as_deref()
                    .map(locale_language)
                    .map(|voice_language| voice_language == language)
                    .unwrap_or(false)
            }) {
                return Ok(Some(voice.clone()));
            }
        }

        Ok(voices.first().cloned())
    }
}
