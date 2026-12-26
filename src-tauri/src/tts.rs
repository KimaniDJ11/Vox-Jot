use crate::model_platform::{
    CapabilityFlags, CatalogModelDescriptor, CatalogSourceKind, DomainCatalog, ModelDomain,
    ModelReadinessState, ProviderDescriptor, RuntimeRequirement,
};
use crate::owned_speech_runtime::SpeechRuntimeSession;
use crate::portable;
use crate::settings::{
    default_tts_model_store_dir, get_settings, is_local_base_url, AppSettings, TtsVoicePreset,
    TtsVoiceSelection, TtsVoiceTuningSettings, TTS_MODEL_LFM_AUDIO_GGUF_DEFAULT_ID,
    TTS_MODEL_LOCAL_SIDECAR_DEFAULT_ID, TTS_MODEL_SYSTEM_DEFAULT_ID,
    TTS_MODEL_VIBEVOICE_DEFAULT_ID, TTS_PROVIDER_CHATTERBOX_ID, TTS_PROVIDER_KOKORO_ID,
    TTS_PROVIDER_LFM_AUDIO_GGUF_ID, TTS_PROVIDER_LOCAL_SIDECAR_API_ID,
    TTS_PROVIDER_MLX_BREEZE_TTS_ID, TTS_PROVIDER_MLX_KOKORO_ID, TTS_PROVIDER_MLX_ORPHEUS_ID,
    TTS_PROVIDER_OPENVOICE_ID, TTS_PROVIDER_QWEN3_NATIVE_ID, TTS_PROVIDER_SHERPA_PACK_ID,
    TTS_PROVIDER_SUPERTONIC_ID, TTS_PROVIDER_SYSTEM_BUILTIN_ID, TTS_PROVIDER_VIBEVOICE_ID,
    TTS_PROVIDER_XTTS_ID,
};
use crate::tts_profiles;
use log::{info, warn};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager};

pub(crate) mod assets;
mod binary;
mod catalog;
mod chunking;
mod controls;
mod downloads;
mod execution;
mod install;
mod installation;
mod lfm;
mod managed;
mod mlx;
mod presets;
mod readback;
pub use presets::TtsCatalogVoiceSelection;
pub(crate) use presets::{preset_from_input, PreparedCatalogVoice};
pub(crate) mod reader;
mod runtime;
mod sidecar;
mod vibevoice;
mod voices;

#[cfg(test)]
mod tests;

pub(crate) fn managed_contract() -> serde_json::Value {
    managed::contract()
}

pub(crate) fn installation_contract_fixture() -> serde_json::Value {
    installation::contract_fixture()
}

pub(crate) fn control_contract_fixture() -> serde_json::Value {
    controls::contract_fixture()
}

pub(crate) use installation::Installation;

pub(crate) use catalog::{provider_is_mlx_audio, provider_uses_managed_speech_runtime};
pub(crate) use catalog::{retired_tts_model_ids, supported_voice_profile_compatibility};
pub use chunking::{chunk_text, normalize_locale};
pub use readback::{build_auto_speak_plan, choose_readback_locale, default_preview_request};

use catalog::{
    ensure_mlx_audio_definition_available, first_mlx_audio_model_for_provider,
    mlx_audio_definition_available, mlx_audio_model_supports_inline_tags,
    mlx_audio_runtime_supported, mlx_audio_tts_model_definition, ManagedRuntimeModelDefinition,
    MlxAudioTtsModelDefinition, PackDefinition, Qwen3PackDefinition, Qwen3PackFeatures,
    RuntimeListenCapabilities, RuntimeListenModelCatalogEntry, RuntimeListenProviderCatalogEntry,
    RuntimeListenProviderDefinition, RuntimeListenReadiness, RuntimeListenState,
    RuntimeListenVoiceEntry, SherpaPackManifest, MANAGED_RUNTIME_MODEL_DEFINITIONS,
    MLX_AUDIO_TTS_MODEL_DEFINITIONS, PACK_DEFINITIONS, QWEN3_PACK_DEFINITIONS,
};
use chunking::{locale_language, locale_matches};
use downloads::SnapshotLayout;
use readback::{is_preview_trigger, LastOutput};
use runtime::{
    current_runtime_platform_id, ensure_profile_supports_qwen3_base,
    managed_speech_runtime_definition, mlx_audio_language_for_locale, qwen3_language_for_locale,
    qwen3_runtime_definition, resolve_extracted_root, sherpa_runtime_definition,
    synthesize_lfm_audio_gguf_chunk, synthesize_mlx_audio_chunk, synthesize_qwen3_chunk,
    synthesize_sherpa_chunk, synthesize_system_chunk, ManagedSpeechRuntimeDefinition,
    MlxAudioCloneProfile, MlxAudioContext, Qwen3CloneProfile, Qwen3Context, SherpaContext,
};
use sidecar::{synthesize_sidecar_chunk, SidecarTransport, DEFAULT_SIDECAR_URL};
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
    (
        crate::lfm_audio_gguf::MODEL_FILES[0],
        crate::lfm_audio_gguf::MODEL_FILES[0],
    ),
    (
        crate::lfm_audio_gguf::MODEL_FILES[1],
        crate::lfm_audio_gguf::MODEL_FILES[1],
    ),
    (
        crate::lfm_audio_gguf::MODEL_FILES[2],
        crate::lfm_audio_gguf::MODEL_FILES[2],
    ),
    (
        crate::lfm_audio_gguf::MODEL_FILES[3],
        crate::lfm_audio_gguf::MODEL_FILES[3],
    ),
    (
        "runners/llama-liquid-audio-macos-arm64.zip",
        crate::lfm_audio_gguf::RUNNER_ARCHIVE,
    ),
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
    crate::owned_speech_runtime::runtime_protocol_is_current(root)
        && crate::owned_speech_runtime::managed_python_path(root).is_some()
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
    pub provider_id: String,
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
    managed_model_roots: Arc<managed::RootCache>,
    managed_catalog: Arc<managed::CatalogObserver>,
    active_model_uses: Arc<Mutex<HashMap<(String, String), usize>>>,
    model_assets: Arc<assets::Assets>,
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
    preset: TtsVoicePreset,
) -> AppSettings {
    let mut effective_settings = settings.clone();
    effective_settings.tts_voice_selection = TtsVoiceSelection::configured(preset);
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
    speak_owned_request(manager, request, operation, None, None).await
}

pub(crate) async fn speak_reader_request(
    manager: Arc<TtsManager>,
    request: SpeakRequest,
    flag: Arc<AtomicBool>,
    retained: Arc<dyn Send + Sync>,
) -> Result<TtsPlaybackOutcome, String> {
    speak_owned_request(
        manager,
        request,
        "tts-reader-document-listen",
        Some(flag),
        Some(retained),
    )
    .await
}

async fn speak_owned_request(
    manager: Arc<TtsManager>,
    request: SpeakRequest,
    operation: &'static str,
    flag: Option<Arc<AtomicBool>>,
    retained: Option<Arc<dyn Send + Sync>>,
) -> Result<TtsPlaybackOutcome, String> {
    let Some(session) = manager.begin_speak_session(&request, flag)? else {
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
    // Engine selection can inspect native installed assets (LFM/Linux).
    // Keep that existing control IO off IPC callbacks, as for Reader/HTTP.
    let outcome = crate::background::run_background(operation, move || async move {
        manager.speak(request, session, retained).await
    })
    .await;
    if let Err(error) = &outcome {
        warn!("{operation}: {error}");
    }
    outcome
}

pub(crate) struct TtsModelUseGuard {
    active_model_uses: Arc<Mutex<HashMap<(String, String), usize>>>,
    identity: Option<(String, String)>,
}

impl Drop for TtsModelUseGuard {
    fn drop(&mut self) {
        let Some(identity) = self.identity.as_ref() else {
            return;
        };
        let mut active = self
            .active_model_uses
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let Some(count) = active.get_mut(identity) else {
            return;
        };
        *count = count.saturating_sub(1);
        if *count == 0 {
            active.remove(identity);
        }
    }
}

impl TtsManager {
    pub fn new(app_handle: &AppHandle) -> Self {
        let audio_policy = app_handle
            .state::<Arc<crate::audio_policy::AudioPolicy>>()
            .inner()
            .clone();
        Self {
            jobs: execution::SpeechJobs::new(audio_policy.clone()),
            app_handle: app_handle.clone(),
            playback_tracker: Mutex::new(TtsPlaybackTracker::default()),
            audio_policy,
            last_output: Mutex::new(None),
            cached_system_voices: Mutex::new(None),
            managed_model_roots: Arc::default(),
            managed_catalog: Arc::default(),
            active_model_uses: Arc::new(Mutex::new(HashMap::new())),
            model_assets: Default::default(),
        }
    }

    /// Snapshot the voice configuration while a caller still represents the
    /// user's explicit action. The actual synthesis work may wait behind a
    /// model load, so reading settings later could otherwise make an old
    /// shortcut speak using a voice the user has already replaced.
    fn begin_speak_session(
        &self,
        request: &SpeakRequest,
        flag: Option<Arc<AtomicBool>>,
    ) -> Result<Option<TtsSpeakSession>, String> {
        if request.text.trim().is_empty() {
            return Ok(None);
        }

        let snapshot = execution::SpeechSettings::capture(self, request);
        let ticket = self.playback_ticket(match flag {
            Some(flag) => self.audio_policy.begin_playback_with_flag(flag)?,
            None => self.audio_policy.begin_playback()?,
        })?;
        self.emit_playback_status(&ticket, TtsPlaybackPhase::Preparing);
        Ok(Some(TtsSpeakSession { ticket, snapshot }))
    }

    fn playback_ticket(
        &self,
        playback: crate::audio_policy::PlaybackLease,
    ) -> Result<TtsPlaybackTicket, String> {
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

    pub(crate) fn track_model_use(
        &self,
        provider_id: &str,
        model_id: Option<&str>,
    ) -> TtsModelUseGuard {
        // Owned Speech and native binary contexts retain destination leases.
        let identity = model_id
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .filter(|_| {
                !provider_uses_managed_speech_runtime(provider_id)
                    && !binary::owns_provider(provider_id)
                    && provider_id != TTS_PROVIDER_LFM_AUDIO_GGUF_ID
                    && !provider_is_mlx_audio(provider_id)
            })
            .map(|id| (provider_id.to_string(), id.to_string()));
        if let Some(identity) = &identity {
            let mut active = self
                .active_model_uses
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *active.entry(identity.clone()).or_insert(0) += 1;
        }
        TtsModelUseGuard {
            active_model_uses: self.active_model_uses.clone(),
            identity,
        }
    }

    fn ensure_model_removal_policy(&self, provider_id: &str, model_id: &str) -> Result<(), String> {
        if !provider_uses_managed_speech_runtime(provider_id)
            && !binary::owns_provider(provider_id)
            && provider_id != TTS_PROVIDER_LFM_AUDIO_GGUF_ID
            && !provider_is_mlx_audio(provider_id)
        {
            let active = self
                .active_model_uses
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if active
                .get(&(provider_id.to_string(), model_id.to_string()))
                .copied()
                .unwrap_or(0)
                > 0
            {
                return Err(format!("The speech model '{provider_id}/{model_id}' is currently being used. Retry after playback or rendering finishes."));
            }
            drop(active);
        }
        let settings = get_settings(&self.app_handle);
        if crate::commands::story_studio::active_story_render_references_tts_model(
            &settings,
            provider_id,
            model_id,
        ) {
            return Err(format!("The speech model '{provider_id}/{model_id}' is referenced by a queued or running Studio render. Cancel or wait for the render before deleting it."));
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
        crate::settings::resolve_tts_model_store_dir(
            get_settings(&self.app_handle)
                .tts_model_store_path
                .as_deref(),
            || default_tts_model_store_dir(&self.app_handle),
        )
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
        self.observe_mlx_model(definition)
            .ok()
            .flatten()
            .map(|lease| lease.path().into())
    }

    fn mlx_audio_model_root_has_weights(root: &Path) -> bool {
        let Ok(entries) = fs::read_dir(root) else {
            return false;
        };

        entries.filter_map(Result::ok).any(|entry| {
            let path = entry.path();
            path.metadata().is_ok_and(|m| m.is_file() && m.len() > 0)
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
        self.mlx_model_removal_target(definition).is_some()
    }

    fn settings_for_voice_selection(
        &self,
        provider_id: &str,
        model_id: Option<&str>,
    ) -> AppSettings {
        let mut settings = get_settings(&self.app_handle);
        let mut voice = crate::settings::default_tts_preset(&settings, None);
        voice.provider_id = provider_id.into();
        voice.model_id = model_id.unwrap_or_default().into();
        voice.voice_id = None;
        voice.voice_profile_id = None;
        settings.tts_voice_selection = TtsVoiceSelection::configured(voice);
        settings
    }

    fn mlx_audio_voice_inventory(&self, settings: &AppSettings) -> Vec<VoiceInfo> {
        let provider_id = self.selected_provider_id(settings);
        let definition = settings
            .active_tts_preset()
            .and_then(|preset| mlx_audio_tts_model_definition(&preset.model_id))
            .or_else(|| {
                settings
                    .tts_model_id()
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
        let Ok(model) = self.acquire_mlx_model(definition) else {
            return Vec::new();
        };
        let model_source = model.path();

        let voices = if provider_id == TTS_PROVIDER_MLX_KOKORO_ID {
            self.kokoro_voice_inventory(model_source)
        } else if provider_id == TTS_PROVIDER_MLX_ORPHEUS_ID {
            self.orpheus_voice_inventory()
        } else if provider_id == TTS_PROVIDER_MLX_BREEZE_TTS_ID {
            self.breeze_voice_inventory()
        } else {
            self.mlx_embedded_voice_inventory(model_source, provider_id)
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

        self.mlx_config_voice_inventory(model_source, provider_id)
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

    pub async fn get_available_voices_for_selection(
        self: &Arc<Self>,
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
        self.voice_inventory(settings).await
    }

    fn managed_runtime_model_install_dir(
        &self,
        definition: &ManagedRuntimeModelDefinition,
    ) -> PathBuf {
        self.tts_model_store_root().join(definition.install_subdir)
    }

    fn managed_model_root_in_store(
        &self,
        definition: &'static ManagedRuntimeModelDefinition,
        store: &Path,
    ) -> Result<Option<managed::ModelLease>, String> {
        // Prefer the transaction container so nested payload aliases share its
        // one physical destination owner and receipt.
        for relative in
            std::iter::once(definition.install_subdir).chain(definition.model_dirs.iter().copied())
        {
            for candidate in crate::external_model_storage::expand_candidate(store.join(relative)) {
                if let Some(lease) = self
                    .managed_model_roots
                    .discover(definition, store, &candidate)?
                {
                    return Ok(Some(lease));
                }
            }
        }
        self.managed_model_roots.forget(definition);
        Ok(None)
    }

    pub(crate) fn acquire_managed_model(
        &self,
        provider_id: &str,
        model_id: Option<&str>,
    ) -> Result<managed::ModelLease, String> {
        let definition = MANAGED_RUNTIME_MODEL_DEFINITIONS
            .iter()
            .find(|model| {
                model.provider_id == provider_id && model_id.is_none_or(|id| id == model.model_id)
            })
            .ok_or("An explicit canonical managed provider/model is required.")?;
        let store = self.tts_model_store_root();
        self.managed_model_roots.get(definition, &store)?
            .map(Ok).unwrap_or_else(|| self.managed_model_root_in_store(definition, &store)?.ok_or_else(|| "The model is missing required inference files. Install it through Model Hub.".into()))
    }

    fn managed_model_removal_target(
        &self,
        model: &ManagedRuntimeModelDefinition,
    ) -> Option<PathBuf> {
        let store = self.tts_model_store_root();
        let cached = self.managed_model_roots.removal_target(model, &store);
        cached
            .into_iter()
            .chain(
                std::iter::once(model.install_subdir)
                    .chain(model.model_dirs.iter().copied())
                    .flat_map(|relative| {
                        crate::external_model_storage::expand_candidate(store.join(relative))
                    }),
            )
            .find(|target| target.is_dir())
            .and_then(|target| target.canonicalize().ok())
    }

    fn installation_guard(
        &self,
        target: &Path,
        artifact_id: &str,
        validation: &install::Validation,
    ) -> impl FnOnce() -> Result<install::CommitGuard, String> + Send + 'static {
        let model = match validation {
            install::Validation::ManagedModel(model) => Some(model.clone()),
            _ => None,
        };
        let binary = matches!(
            validation,
            install::Validation::SherpaRuntime
                | install::Validation::QwenRuntime
                | install::Validation::SherpaPack(_)
                | install::Validation::QwenPack
                | install::Validation::LfmPrepared
        );
        let mlx = matches!(validation, install::Validation::MlxModel);
        let target = target.to_path_buf();
        let roots = self.managed_model_roots.clone();
        let model_assets = self.model_assets.clone();
        let artifact_id = artifact_id.to_string();
        let app = self.app_handle.clone();
        move || {
            if let Some(model) = model {
                let session = app
                    .try_state::<Arc<crate::sidecar::SidecarManager>>()
                    .and_then(|manager| manager.speech_model_mutation_session());
                roots
                    .begin_mutation(&model, &target, session)
                    .map(install::CommitGuard::Managed)
            } else if mlx {
                let files = model_assets.begin_mutation(&target)?;
                let owner = app
                    .try_state::<Arc<crate::sidecar::SidecarManager>>()
                    .map(|m| m.mlx_tts_model_mutation_owner());
                crate::mlx_tts_runtime::ModelMutation::begin(files, owner, artifact_id)
                    .map(install::CommitGuard::Mlx)
            } else if binary {
                model_assets
                    .begin_mutation(&target)
                    .map(install::CommitGuard::Binary)
                    .map_err(|error| format!("Cannot activate {artifact_id}: {error}"))
            } else {
                Ok(install::CommitGuard::Unrestricted)
            }
        }
    }

    fn managed_model_mutation(
        &self,
        model: &ManagedRuntimeModelDefinition,
        target: &Path,
    ) -> Result<managed::access::ModelMutation, String> {
        let session = self
            .app_handle
            .try_state::<Arc<crate::sidecar::SidecarManager>>()
            .and_then(|manager| manager.speech_model_mutation_session());
        self.managed_model_roots
            .begin_mutation(model, target, session)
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

    async fn install_qwen3_pack(
        &self,
        definition: &'static Qwen3PackDefinition,
        cancel_flag: Option<Arc<AtomicBool>>,
    ) -> Result<(), String> {
        let artifact_id = catalog::InstallDefinition::Qwen3(definition).artifact_id();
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
                &artifact_id,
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
                        &artifact_id,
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
        self.ensure_managed_speech_runtime_available_with_cancel(provider_id, None)
            .await
    }

    async fn ensure_managed_speech_runtime_available_with_cancel(
        &self,
        provider_id: &str,
        cancelled: Option<Arc<AtomicBool>>,
    ) -> Result<(), String> {
        crate::artifact_download::ensure_download_not_cancelled(cancelled.as_ref())?;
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
            let _ = self
                .ensure_managed_speech_runtime_installed(cancelled)
                .await?;
        }
        Ok(())
    }

    pub async fn prepare_sidecar_provider(
        &self,
        provider_id: &str,
        model_id: Option<&str>,
        cancelled: Arc<AtomicBool>,
    ) -> Result<(), String> {
        crate::artifact_download::ensure_download_not_cancelled(Some(&cancelled))?;
        let _capture = managed::preparation::CaptureGuard::begin(
            self.audio_policy.clone(),
            cancelled.clone(),
        )?;
        if provider_id == TTS_PROVIDER_VIBEVOICE_ID {
            if let Some(issue) = vibevoice::blocked_issue(
                crate::settings::get_settings(&self.app_handle).experimental_enabled,
            ) {
                return Err(issue.into());
            }
        }
        if provider_is_mlx_audio(provider_id) {
            let definition = match model_id {
                Some(id) => mlx_audio_tts_model_definition(id),
                None => first_mlx_audio_model_for_provider(provider_id),
            }
            .filter(|definition| definition.provider_id == provider_id)
            .ok_or_else(|| format!("No canonical MLX model is configured for '{provider_id}'."))?;
            ensure_mlx_audio_definition_available(definition)?;
            let model = self.acquire_mlx_model(definition)?;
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
            crate::artifact_download::spawn_preparation(Some(cancelled.clone()), move || {
                let model = sidecar.prepare_mlx_tts_model(
                    definition.model_id,
                    model,
                    dependencies,
                    cancelled.clone(),
                )?;
                let voices = model.voices(&cancelled)?;
                drop(model);
                Ok::<_, String>(voices)
            })
            .await
            .map_err(|error| format!("Failed to prepare MLX speech: {error}"))??;
            return Ok(());
        }

        if !provider_uses_managed_speech_runtime(provider_id) {
            return Ok(());
        }
        self.ensure_managed_speech_runtime_available_with_cancel(
            provider_id,
            Some(cancelled.clone()),
        )
        .await?;
        let session = self
            .prepare_owned_speech_session(Some(cancelled.clone()))
            .await?;
        let definition = MANAGED_RUNTIME_MODEL_DEFINITIONS
            .iter()
            .find(|definition| {
                definition.provider_id == provider_id
                    && model_id.is_none_or(|id| definition.model_id == id)
            })
            .ok_or("Unknown canonical managed Speech model.")?;
        let model = self.acquire_managed_model(provider_id, Some(definition.model_id))?;
        let sidecar = self
            .app_handle
            .try_state::<Arc<crate::sidecar::SidecarManager>>()
            .map(|state| Arc::clone(&*state))
            .ok_or("The managed Speech runtime manager is unavailable.")?;
        managed::preparation::prepare(session, model, cancelled, move |session| {
            sidecar.stop_speech_session(&session);
        })
        .await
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
        definition: &'static ManagedRuntimeModelDefinition,
        cancel_flag: Option<Arc<AtomicBool>>,
    ) -> Result<(), String> {
        let artifact_id = catalog::InstallDefinition::Managed(definition).artifact_id();
        if definition.provider_id == TTS_PROVIDER_VIBEVOICE_ID && !vibevoice::supported() {
            return Err(vibevoice::blocked_issue(true).unwrap().into());
        }
        crate::artifact_download::ensure_download_not_cancelled(cancel_flag.as_ref())?;
        let install_dir = self.managed_runtime_model_install_dir(definition);
        // Prepare the dependency first, so a runtime failure cannot replace a
        // usable model with a generation that cannot be run.
        self.ensure_managed_speech_runtime_installed(cancel_flag.clone())
            .await?;
        if definition.provider_id == TTS_PROVIDER_VIBEVOICE_ID {
            return self
                .install_vibevoice_managed(definition, cancel_flag)
                .await;
        }
        // Try the Vox Jot Hugging Face archive first.
        let mirror_result = self
            .download_and_extract_archive(
                &[self.asset_download_url(definition.archive_name)],
                self.managed_runtime_model_candidate_paths(definition)
                    .into_iter()
                    .find(|p| p.is_file()),
                &install_dir,
                &artifact_id,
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
                        &artifact_id,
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
        definition: &'static MlxAudioTtsModelDefinition,
        cancel_flag: Option<Arc<AtomicBool>>,
    ) -> Result<(), String> {
        let artifact_id = catalog::InstallDefinition::Mlx(definition).artifact_id();
        crate::artifact_download::ensure_download_not_cancelled(cancel_flag.as_ref())?;
        let install_dir = self.mlx_audio_model_install_dir(definition);

        self.download_hf_snapshot(
            definition.hf_model_id,
            &install_dir,
            &artifact_id,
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
        if !lfm::SUPPORTED {
            return Err(lfm::PLATFORM_ISSUE.into());
        }
        let install_dir = self.lfm_install_target();
        self.download_hf_file_set_into_dir(
            LFM_AUDIO_GGUF_HF_REPO_ID,
            LFM_AUDIO_GGUF_HF_FILES,
            &install_dir,
            &catalog::InstallDefinition::LfmAudio.artifact_id(),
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

    pub async fn get_available_voices(self: &Arc<Self>) -> Result<Vec<VoiceInfo>, String> {
        self.voice_inventory(get_settings(&self.app_handle)).await
    }

    async fn voice_inventory(
        self: &Arc<Self>,
        settings: AppSettings,
    ) -> Result<Vec<VoiceInfo>, String> {
        enum InventoryPlan {
            Managed {
                provider: String,
                model: managed::ModelLease,
            },
            Voices(Vec<VoiceInfo>),
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        // Own cancellation before routing/file validation or setup is queued.
        let mut waiter = crate::artifact_download::DownloadScope::new(Some(cancelled.clone()));
        let provider = self.selected_provider_id(&settings);
        let selected = self.selected_model_id(&settings);
        let _capture = if provider_uses_managed_speech_runtime(&provider) {
            Some(managed::preparation::CaptureGuard::begin(self.audio_policy.clone(), cancelled.clone())
                .map_err(|_| "Voice listing was cancelled by recording or shutdown. Retry after recording stops.".to_string())?)
        } else {
            None
        };
        let manager = self.clone();
        let routing_cancel = cancelled.clone();
        // Routing can validate LFM files. Keep that work and static inventories
        // together on the same control worker, as before this async boundary.
        let plan =
            crate::artifact_download::spawn_preparation(Some(cancelled.clone()), move || {
                let check = || {
                    if routing_cancel.load(Ordering::Acquire) {
                        Err("Voice listing was cancelled.".to_string())
                    } else {
                        Ok(())
                    }
                };
                check()?;
                let kind = manager.resolve_engine_kind(&settings, None)?;
                let plan = match kind {
                    TtsEngineKind::Sidecar | TtsEngineKind::VibeVoice
                        if provider_uses_managed_speech_runtime(&provider) =>
                    {
                        let model =
                            manager.acquire_managed_model(&provider, selected.as_deref())?;
                        InventoryPlan::Managed { provider, model }
                    }
                    TtsEngineKind::Sidecar | TtsEngineKind::VibeVoice => {
                        InventoryPlan::Voices(Vec::new())
                    }
                    TtsEngineKind::System => InventoryPlan::Voices(manager.system_voices()?),
                    TtsEngineKind::SherpaOnnx => {
                        InventoryPlan::Voices(manager.installed_pack_voices())
                    }
                    TtsEngineKind::MlxNative => {
                        InventoryPlan::Voices(manager.mlx_audio_voice_inventory(&settings))
                    }
                    TtsEngineKind::Qwen3Native => {
                        InventoryPlan::Voices(manager.installed_qwen3_voices())
                    }
                    TtsEngineKind::LfmAudioGguf => InventoryPlan::Voices(manager.lfm_voices()),
                };
                check()?;
                Ok::<_, String>(plan)
            })
            .await
            .map_err(|error| format!("Voice listing worker failed: {error}"))??;
        let result = match plan {
            InventoryPlan::Managed { provider, model } => {
                self.fetch_runtime_listen_voices(&provider, model, cancelled)
                    .await
            }
            InventoryPlan::Voices(voices) => Ok(voices),
        };
        waiter.finish();
        result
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
                provider_id: TTS_PROVIDER_SHERPA_PACK_ID.to_string(),
                label: definition.label.to_string(),
                locale: definition.locale.to_string(),
                voice_id: definition.voice_id.to_string(),
                archive_name: definition.archive_name.to_string(),
                source_url: definition.source_url.to_string(),
                installed: self
                    .binary_model_present(catalog::InstallDefinition::Sherpa(definition)),
            })
            .collect()
    }

    fn get_available_qwen3_packs(&self) -> Vec<TtsPackInfo> {
        QWEN3_PACK_DEFINITIONS
            .iter()
            .map(|definition| TtsPackInfo {
                id: definition.id.to_string(),
                provider_id: TTS_PROVIDER_QWEN3_NATIVE_ID.to_string(),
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
                installed: self.binary_model_present(catalog::InstallDefinition::Qwen3(definition)),
            })
            .collect()
    }

    pub fn get_available_packs(&self) -> Vec<TtsPackInfo> {
        let mut packs = self.get_available_sherpa_packs();
        packs.extend(self.get_available_qwen3_packs());
        packs
    }

    fn mlx_audio_runtime_state(&self) -> RuntimeListenState {
        let sidecar = self
            .app_handle
            .try_state::<Arc<crate::sidecar::SidecarManager>>();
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
                let observed = self.observe_mlx_model(definition);
                let installed = self.mlx_audio_model_installed(definition);
                let binding = observed
                    .as_ref()
                    .ok()
                    .and_then(|lease| lease.as_ref())
                    .map(|lease| lease.binding());
                let blocked_issue = app_path_blocked_tts_model_issue(definition.model_id);
                let mut readiness = sidecar.as_ref().map_or_else(
                    || crate::model_platform::ModelReadiness {
                        state: if installed {
                            ModelReadinessState::Installed
                        } else {
                            ModelReadinessState::Missing
                        },
                        issues: Vec::new(),
                        active: false,
                    },
                    |sidecar| {
                        sidecar.mlx_tts_catalog_readiness(definition.model_id, installed, binding)
                    },
                );
                if let Err(error) = &observed {
                    readiness.state = if matches!(error, assets::AccessError::Busy) {
                        ModelReadinessState::Preparing
                    } else {
                        ModelReadinessState::Blocked
                    };
                    readiness.issues = vec![error.to_string()];
                    readiness.active = false;
                }
                if let Some(issue) = blocked_issue {
                    readiness.state = ModelReadinessState::Blocked;
                    readiness.issues = vec![issue.into()];
                    readiness.active = false;
                } else if !installed {
                    readiness.issues.push(format!(
                        "{} is available from Hugging Face but is not installed locally yet.",
                        definition.label
                    ));
                }
                RuntimeListenModelCatalogEntry {
                    model_generation: binding.map(|binding| binding.model_generation.clone()),
                    local_path: binding
                        .map(|binding| binding.model_path.to_string_lossy().into_owned()),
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
                        status: readiness.state.as_str().into(),
                        runtime_label: "mlx-audio runtime".to_string(),
                        issues: readiness.issues,
                        active: readiness.active,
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

        RuntimeListenState { providers, models }
    }

    fn managed_runtime_provider_descriptors(&self) -> Vec<ProviderDescriptor> {
        let mut providers = Vec::new();

        for definition in MANAGED_RUNTIME_MODEL_DEFINITIONS.iter() {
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
        runtime: Option<&RuntimeListenState>,
    ) -> Vec<CatalogModelDescriptor> {
        MANAGED_RUNTIME_MODEL_DEFINITIONS
            .iter()
            .map(|definition| {
                let root =
                    self.managed_model_root_in_store(definition, &self.tts_model_store_root());
                let issue = root.as_ref().err().cloned();
                let root = root.ok().flatten();
                let partial = root.is_none() && self.managed_model_removal_target(definition).is_some();
                let installed = root.is_some() || partial;
                let blocked_issue = app_path_blocked_tts_model_issue(definition.model_id)
                    .or(issue.as_deref()).or(partial.then_some("Model files are incomplete. Reinstall or remove this model from Model Hub, then retry."));
                let observation = runtime.and_then(|state| {
                    managed::observation(
                        definition,
                        root.as_ref().map(|lease| lease.binding()),
                        &state.models,
                    )
                });
                let (readiness, runnable, active, issues) =
                    managed::readiness(installed, blocked_issue, observation);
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
                    active,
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
                    readiness_status: Some(readiness),
                    readiness_issues: issues,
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
                    delivery_support:
                        controls::Controls::managed_runtime_definition_delivery_support(definition),
                    storage_location: None,
                }
            })
            .collect()
    }

    fn local_binary_provider_descriptors(
        &self,
        _settings: &AppSettings,
    ) -> Vec<ProviderDescriptor> {
        let mut descriptors = Vec::new();

        let lfm_capabilities = CapabilityFlags {
            downloadable: lfm::SUPPORTED,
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
            available: lfm::SUPPORTED,
            local_only: true,
            license_label: Some("LFM Open License v1.0".to_string()),
            capabilities: lfm_capabilities,
        });

        descriptors
    }

    fn local_binary_catalog_models(
        &self,
        _settings: &AppSettings,
        selected_provider_id: &str,
        selected_model_id: Option<&str>,
    ) -> Vec<CatalogModelDescriptor> {
        let mut models = Vec::new();

        let (lfm_installed, lfm_state, lfm_issues, lfm_active) = self.lfm_readiness();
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
            active: lfm_active,
            runnable: lfm_state == ModelReadinessState::Ready,
            downloadable: lfm::SUPPORTED,
            source_label: "Vox Jot model assets".to_string(),
            source_url: Some("https://huggingface.co/LiquidAI/LFM2.5-Audio-1.5B".to_string()),
            runtime: RuntimeRequirement {
                id: "lfm_audio_gguf".to_string(),
                label: "LFM Audio native runner".to_string(),
                engine_family: "lfm_audio_gguf".to_string(),
                auto_routed: true,
            },
            license_label: Some("LFM Open License v1.0".to_string()),
            locale: Some("en".to_string()),
            supported_languages: vec!["en".to_string()],
            readiness_status: Some(lfm_state),
            readiness_issues: lfm_issues,
            capabilities: CapabilityFlags {
                downloadable: lfm::SUPPORTED,
                loadable: true,
                local_only: true,
                supports_translation: false,
                supports_streaming: false,
                supports_voice_cloning: false,
                supports_instruction_prompt: false,
                supports_inline_tags: false,
            },
            delivery_support: controls::Controls::builtin_delivery_support(
                TTS_PROVIDER_LFM_AUDIO_GGUF_ID,
            ),
            storage_location: None,
        });

        models
    }

    fn preset_override_for_request(
        &self,
        settings: &AppSettings,
        request: &SpeakRequest,
    ) -> Option<TtsVoicePreset> {
        request.inline_preset.clone().or_else(|| {
            request
                .preset_id
                .as_deref()
                .and_then(|preset_id| settings.tts_preset(preset_id).cloned())
        })
    }

    pub fn selected_provider_id(&self, settings: &AppSettings) -> String {
        settings.tts_provider_id().into()
    }

    pub fn selected_model_id(&self, settings: &AppSettings) -> Option<String> {
        match settings.tts_provider_id() {
            TTS_PROVIDER_VIBEVOICE_ID => Some(vibevoice::selected_model_id(settings).into()),
            TTS_PROVIDER_LFM_AUDIO_GGUF_ID => Some(lfm::selected_model_id(settings).into()),
            _ => settings.tts_model_id().map(str::to_owned),
        }
    }

    pub async fn domain_catalog(&self, settings: &AppSettings) -> DomainCatalog {
        let selected_provider_id = self.selected_provider_id(settings);
        let selected_model_id = self.selected_model_id(settings);
        let runtime_listen_state = self.fetch_runtime_listen_state().await;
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
            readiness_status: Some(if system_engine_supported {
                ModelReadinessState::Ready
            } else {
                ModelReadinessState::Blocked
            }),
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
                readiness_status: Some(ModelReadinessState::Ready),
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

        models.extend(self.managed_runtime_catalog_models(
            &selected_provider_id,
            selected_model_id.as_deref(),
            runtime_listen_state.as_ref(),
        ));
        models.extend(self.local_binary_catalog_models(
            settings,
            &selected_provider_id,
            selected_model_id.as_deref(),
        ));

        models.extend(qwen3_models.into_iter().map(|pack| {
            let (installed, readiness, issues) =
                self.binary_model_readiness(catalog::InstallDefinition::Qwen3(pack));
            let runnable = readiness == ModelReadinessState::Ready;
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
                active: selected && runnable,
                runnable,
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
                readiness_status: Some(readiness),
                readiness_issues: issues,
                capabilities,
                delivery_support: controls::Controls::qwen3_delivery_support(features),
                storage_location: None,
            }
        }));

        models.extend(self.get_available_sherpa_packs().into_iter().map(|pack| {
            let definition = PACK_DEFINITIONS
                .iter()
                .find(|model| model.id == pack.id)
                .expect("canonical Sherpa pack");
            let (installed, readiness, issues) =
                self.binary_model_readiness(catalog::InstallDefinition::Sherpa(definition));
            let runnable = readiness == ModelReadinessState::Ready;
            let selected = selected_provider_id == TTS_PROVIDER_SHERPA_PACK_ID
                && selected_model_id.as_deref() == Some(pack.id.as_str());
            CatalogModelDescriptor {
                id: pack.id.clone(),
                provider_id: TTS_PROVIDER_SHERPA_PACK_ID.to_string(),
                domain: ModelDomain::Tts,
                source_kind: CatalogSourceKind::Builtin,
                label: pack.label.clone(),
                description: format!("Offline pack for {}", pack.locale),
                installed,
                selected,
                active: selected && runnable,
                runnable,
                downloadable: true,
                source_label: "Vox Jot curated assets".to_string(),
                source_url: Some(pack.source_url.clone()),
                runtime: sherpa_runtime.clone(),
                license_label: Some("Sherpa ONNX model assets".to_string()),
                locale: Some(pack.locale.clone()),
                supported_languages: vec![pack.locale.clone()],
                readiness_status: Some(readiness),
                readiness_issues: issues,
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
                        && managed::definition(&model.provider_id, &model.id).is_none()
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
                    active: model.readiness.active && runnable,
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
                    readiness_status: Some(ModelReadinessState::from_runtime(
                        &model.readiness.status,
                    )),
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

        vibevoice::apply_labs_policy(settings.experimental_enabled, &mut providers, &mut models);
        self.attach_storage_locations(&mut models);
        DomainCatalog { providers, models }
    }

    async fn fetch_runtime_listen_state(&self) -> Option<RuntimeListenState> {
        // MLX metadata is native. Observe an already-owned Speech worker as
        // well, regardless of the STT backend, without launching one merely
        // to render Model Hub or waiting behind a cold preparation lock.
        let sidecar = self
            .app_handle
            .try_state::<Arc<crate::sidecar::SidecarManager>>();
        let mut state = if sidecar
            .as_ref()
            .is_some_and(|manager| manager.backend() == crate::sidecar::SidecarBackend::MlxAudio)
        {
            self.mlx_audio_runtime_state()
        } else {
            RuntimeListenState {
                providers: Vec::new(),
                models: Vec::new(),
            }
        };
        let session = sidecar.and_then(|manager| manager.running_speech_session());
        if let Some(session) = session {
            if let Some(observed) = self.managed_catalog.snapshot(&session) {
                state.providers.extend(observed.providers);
                state.models.extend(observed.models);
            }
            self.managed_catalog
                .refresh(session, self.app_handle.clone());
        } else {
            self.managed_catalog.clear();
        }
        Some(state)
    }

    async fn prepare_owned_speech_session(
        &self,
        cancelled: Option<Arc<AtomicBool>>,
    ) -> Result<Arc<SpeechRuntimeSession>, String> {
        let sidecar = self
            .app_handle
            .try_state::<Arc<crate::sidecar::SidecarManager>>()
            .map(|state| Arc::clone(&*state))
            .ok_or_else(|| "The managed Speech runtime manager is not available.".to_string())?;
        crate::artifact_download::spawn_preparation(cancelled.clone(), move || {
            sidecar.ensure_speech_runtime_if(&|| {
                cancelled
                    .as_ref()
                    .is_some_and(|flag| flag.load(Ordering::Acquire))
            })
        })
        .await
        .map_err(|err| format!("Failed to start managed Speech runtime: {err}"))?
    }

    pub(crate) fn managed_speech_job(
        &self,
        session: Arc<SpeechRuntimeSession>,
        model: managed::ModelLease,
        retained: Option<Box<dyn Send>>,
    ) -> Result<Arc<managed::jobs::Job>, String> {
        let sidecar = self
            .app_handle
            .try_state::<Arc<crate::sidecar::SidecarManager>>()
            .map(|state| Arc::clone(&*state))
            .ok_or("The managed Speech runtime manager is unavailable.")?;
        Ok(managed::jobs::Job::new(
            session,
            model,
            retained,
            tokio::runtime::Handle::current(),
            move |session| sidecar.stop_speech_session(&session),
        ))
    }

    async fn prepare_sidecar_transport(
        &self,
        provider_id: &str,
        model_id: Option<&str>,
        access: crate::http_transport::Access,
        retained: Option<Box<dyn Send>>,
    ) -> Result<SidecarTransport, String> {
        if provider_id == TTS_PROVIDER_LOCAL_SIDECAR_API_ID {
            return SidecarTransport::configured(&self.sidecar_base_url(), access);
        }
        // The normal app path installs the self-contained runtime. An explicit
        // external endpoint never substitutes for its authenticated session.
        self.ensure_managed_speech_runtime_available(provider_id)
            .await?;
        if !provider_uses_managed_speech_runtime(provider_id) {
            self.ensure_managed_speech_runtime_installed(None).await?;
        }
        let session = self.prepare_owned_speech_session(None).await?;
        let model = self.acquire_managed_model(provider_id, model_id)?;
        let job = self.managed_speech_job(session.clone(), model.clone(), retained)?;
        Ok(SidecarTransport::Managed {
            session,
            model,
            job,
        })
    }

    async fn fetch_runtime_listen_voices(
        self: &Arc<Self>,
        provider_id: &str,
        model: managed::ModelLease,
        cancelled: Arc<AtomicBool>,
    ) -> Result<Vec<VoiceInfo>, String> {
        self.ensure_managed_speech_runtime_available_with_cancel(
            provider_id,
            Some(cancelled.clone()),
        )
        .await?;
        let session = self
            .prepare_owned_speech_session(Some(cancelled.clone()))
            .await?;
        let job = self.managed_speech_job(session, model.clone(), None)?;
        let runtime_voices: Vec<RuntimeListenVoiceEntry> =
            job.voices(model.binding(), &cancelled).await?;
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

    async fn install_definition(
        &self,
        definition: catalog::InstallDefinition,
        cancel_flag: Option<Arc<AtomicBool>>,
    ) -> Result<(), String> {
        use catalog::InstallDefinition;
        let artifact_id = definition.artifact_id();
        crate::artifact_download::ensure_download_not_cancelled(cancel_flag.as_ref())?;
        match definition {
            InstallDefinition::Sherpa(definition) => {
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
                    &artifact_id,
                    install::Validation::SherpaPack(definition.clone()),
                    cancel_flag,
                )
                .await
            }
            InstallDefinition::Qwen3(definition) => {
                self.install_qwen3_pack(definition, cancel_flag).await
            }
            InstallDefinition::Mlx(definition) => {
                self.install_mlx_audio_model(definition, cancel_flag).await
            }
            InstallDefinition::Managed(definition) => {
                self.install_managed_runtime_model(definition, cancel_flag)
                    .await
            }
            InstallDefinition::LfmAudio => self.install_lfm_audio_gguf_model(cancel_flag).await,
        }
    }

    pub fn remove_model(&self, provider_id: &str, model_id: &str) -> Result<(), String> {
        use catalog::InstallDefinition;
        let definition = catalog::install_definition(provider_id, model_id)?;
        self.ensure_model_removal_policy(provider_id, model_id)?;
        let artifact = definition.artifact_id();
        match definition {
            InstallDefinition::Managed(model) => {
                let target = self.managed_model_removal_target(model).ok_or("No installed model files were found to remove. Refresh Model Hub or reconnect the selected store, then retry.")?;
                crate::artifact_install::DirectoryInstall::begin(&target, &artifact, None)?
                    .remove_active(|| self.managed_model_mutation(model, &target))?;
                self.managed_model_roots.forget(model);
            }
            InstallDefinition::Mlx(model) => {
                let target = self.mlx_model_removal_target(model).ok_or("No installed model files were found to remove. Refresh Model Hub or reconnect the selected store, then retry.")?;
                crate::artifact_install::DirectoryInstall::begin(&target, &artifact, None)?
                    .remove_active(|| self.mlx_model_mutation(&artifact, &target))?;
            }
            InstallDefinition::LfmAudio => {
                let target = self.lfm_target().ok_or("The selected LFM model store is unavailable. Reconnect or refresh Model Hub, then retry.")?;
                crate::artifact_install::DirectoryInstall::begin(&target, &artifact, None)?
                    .remove_active(|| self.model_assets.begin_mutation(&target))?;
            }
            InstallDefinition::Sherpa(_) | InstallDefinition::Qwen3(_) => {
                let target = self.binary_model_target(definition).ok_or("No installed model files were found to remove. Refresh Model Hub or reconnect the selected store, then retry.")?;
                crate::artifact_install::DirectoryInstall::begin(&target, &artifact, None)?
                    .remove_active(|| self.model_assets.begin_mutation(&target))?;
            }
        }
        self.prune_tts_presets_for_removed_pack(provider_id, model_id);
        let _ = self.app_handle.emit(
            "tts-voice-inventory-changed",
            serde_json::json!({
                "provider_id": provider_id,
                "model_id": model_id,
            }),
        );
        Ok(())
    }

    fn prune_tts_presets_for_removed_pack(&self, provider_id: &str, pack_id: &str) {
        let removed_presets = crate::settings::update(&self.app_handle, |settings| {
            settings.delete_tts_presets_for_model(provider_id, pack_id)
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
        retained: Option<Arc<dyn Send + Sync>>,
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
            .run_synthesis(
                request,
                snapshot,
                ticket.stop_flag.clone(),
                delivery,
                retained,
            )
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
        retained: Option<Arc<dyn Send + Sync>>,
    ) -> Result<RenderedAudioFiles, String> {
        if cancelled.load(Ordering::Acquire) {
            return Err("Speech rendering was cancelled.".into());
        }
        if request.text.trim().is_empty() {
            return Ok(RenderedAudioFiles::default());
        }
        let snapshot = execution::SpeechSettings::capture(self, &request);
        self.run_synthesis(
            request,
            snapshot,
            cancelled,
            execution::Delivery::Files,
            retained,
        )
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
            TTS_PROVIDER_LFM_AUDIO_GGUF_ID => {
                return self.ensure_lfm_audio_gguf_supported(settings)
            }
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

        let _ = locale;
        Err("No speech provider is selected.".into())
    }

    fn ensure_mlx_audio_supported(&self) -> Result<TtsEngineKind, String> {
        if mlx_audio_runtime_supported() {
            Ok(TtsEngineKind::MlxNative)
        } else {
            Err("MLX speech models currently require macOS on Apple Silicon.".to_string())
        }
    }

    fn ensure_lfm_audio_gguf_supported(
        &self,
        settings: &AppSettings,
    ) -> Result<TtsEngineKind, String> {
        lfm::validate_selection(settings)?;
        if !lfm::SUPPORTED {
            return Err(lfm::PLATFORM_ISSUE.into());
        }
        self.prepare_lfm_context()?;
        Ok(TtsEngineKind::LfmAudioGguf)
    }

    fn ensure_vibevoice_supported(&self, settings: &AppSettings) -> Result<TtsEngineKind, String> {
        vibevoice::validate_settings(settings)?;
        self.ensure_sidecar_supported(settings)?;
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

        if binary::owns_provider(&model.provider_id) {
            return catalog::install_definition(&model.provider_id, &model.id)
                .ok()
                .and_then(|definition| self.binary_model_target(definition))
                .and_then(|root| location_of_resolved(&root));
        }

        if let Some(definition) = managed::definition(&model.provider_id, &model.id) {
            if let Ok(Some(root)) =
                self.managed_model_root_in_store(definition, &self.tts_model_store_root())
            {
                return location_of_resolved(&root.binding().model_path);
            }
        }

        if model.provider_id == TTS_PROVIDER_LFM_AUDIO_GGUF_ID {
            return self
                .lfm_target()
                .and_then(|path| location_of_resolved(&path));
        }

        None
    }

    async fn prepare_mlx_audio_context(
        &self,
        settings: &AppSettings,
        locale: Option<&str>,
        cancelled: Arc<AtomicBool>,
    ) -> Result<MlxAudioContext, String> {
        let provider_id = self.selected_provider_id(settings);
        let definition = settings
            .active_tts_preset()
            .and_then(|preset| mlx_audio_tts_model_definition(&preset.model_id))
            .or_else(|| {
                settings
                    .tts_model_id()
                    .and_then(mlx_audio_tts_model_definition)
            })
            .or_else(|| first_mlx_audio_model_for_provider(&provider_id))
            .ok_or_else(|| format!("No MLX model is configured for provider '{provider_id}'."))?;
        ensure_mlx_audio_definition_available(definition)?;
        let model_files = self.acquire_mlx_model(definition)?;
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
        let model = tokio::task::spawn_blocking(move || {
            sidecar.prepare_mlx_tts_model(definition.model_id, model_files, dependencies, cancelled)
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
            .tts_profile_id()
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
            .tts_profile_id()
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
            TtsEngineKind::LfmAudioGguf => self.lfm_voices(),
            TtsEngineKind::VibeVoice => Vec::new(),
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
            .tts_voice_id()
            .filter(|voice_id| !voice_id.trim().is_empty())
        {
            if let Some(voice) = voices.iter().find(|voice| voice.id == voice_id) {
                return Ok(Some(voice.clone()));
            }
        }

        if let Some(model_id) = settings
            .tts_model_id()
            .filter(|model_id| !model_id.trim().is_empty())
        {
            if let Some(voice) = voices.iter().find(|voice| voice.id == model_id) {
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
