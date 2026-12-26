//! Loopback HTTP API for Vox Jot.
//!
//! ## What it is, in plain terms
//!
//! When the user flips **Settings → Diagnostics → Enable local API** on,
//! we start a tiny `axum` web server bound to `127.0.0.1:<port>` (default
//! `8978`). Anything that wants to drive Vox Jot programmatically — the
//! `vox-jot transcribe` CLI, a shell script, a Raycast extension — POSTs
//! audio here and gets JSON back, instead of having to fake keystrokes
//! against the GUI.
//!
//! ## Lifecycle
//!
//! - `HttpApiManager::new()` returns a handle but does NOT start a server.
//! - `start()` spawns one Tokio task that owns the listener. If the
//!   server is already running on the same port we no-op.
//! - `stop()` aborts that task. The server's resources are dropped
//!   immediately.
//! - The `lib.rs` settings-change listener calls `start()`/`stop()` based
//!   on `http_api_enabled`, so the user toggle in the UI is the single
//!   source of truth.
//!
//! ## Latency note
//!
//! App startup is unaffected because we never start the server unless
//! the setting is on. While running, every request runs on its own
//! Tokio task. Background work uses an independent in-process engine or
//! the shared remote owner with dictation priority and cancellable admission.
//! An already-running native request drains before that owner is reused.

use crate::background::run_background;
use crate::tts::preset_from_input;

mod settings_contract;
use settings_contract::{apply_settings_command, parse_setting_updates, protected_settings_route};

use crate::commands::story_studio::{
    download_creative_audio_model, generate_story_sound, get_creative_audio_model_catalog,
    render_story_audio, render_story_audio_now, CreativeAudioModelCatalog,
    CreativeAudioModelDescriptor, GenerateStorySoundRequest, StoryAudioItem,
    StoryRenderEnqueueResult, StoryRenderRequest, StoryRenderResult, StorySoundMode,
};
use crate::commands::transcription::{
    CleanAudioFileResult, EnhanceAudioFileResult, EnhanceAudioOptions, TranscriptionFileResult,
};
use crate::commands::tts::{
    ReaderAudioCacheUnit, ReaderAudioUnitRender, ReaderAudiobookChapter, VoiceChangerResult,
};
use crate::commands::{self, audio::AudioDevice};
use crate::correction_tracker::store::{CorrectionStore, StoredCorrection};
use crate::helpers::subtitles::TimedSegment;
use crate::managers::audio::AudioRecordingManager;
use crate::managers::history::{HistoryEntriesPage, HistoryEntry, HistoryManager};
use crate::managers::model::ModelManager;
use crate::managers::transcription::TranscriptionManager;
use crate::post_processing::WriteRule;
use crate::settings::{
    default_tts_preset, TtsVoicePreset, TtsVoicePresetInput, TtsVoiceTuningSettings,
};
use crate::settings::{get_settings, get_settings_without_secrets, SettingUpdate};
use crate::sidecar::SidecarManager;
use crate::snippets::Snippet;
use crate::tts::{speak_request, SpeakRequest, TtsManager, VoiceInfo};
use crate::tts_profiles::{list_voice_profiles, TtsVoiceProfileDescriptor};
use axum::{
    extract::{DefaultBodyLimit, Multipart, State as AxumState},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json},
    routing::{get, post},
    Router,
};
use log::{info, warn};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use uuid::Uuid;

const MAX_TRANSCRIBE_UPLOAD_BYTES: usize = 128 * 1024 * 1024;
const API_TOKEN_HEADER: &str = "x-vox-jot-api-token";

#[derive(Clone)]
pub(crate) struct ApiState {
    pub(crate) app: AppHandle,
}

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
    version: &'static str,
}

#[derive(Serialize)]
struct TranscribeResponse {
    text: String,
    segments: Vec<TimedSegment>,
}

#[derive(Serialize)]
struct ModelsResponse {
    current: Option<String>,
    available: Vec<String>,
}

#[derive(Serialize)]
struct ReadinessGateResponse {
    id: &'static str,
    state: &'static str,
    detail: String,
}

#[derive(Serialize)]
struct ReadinessResponse {
    overall: &'static str,
    gates: Vec<ReadinessGateResponse>,
    updated_at_ms: u128,
}

#[derive(Deserialize)]
struct SpeakApiRequest {
    text: String,
    locale: Option<String>,
    preferred_voice_id: Option<String>,
    preset_id: Option<String>,
    remember_last_output: Option<bool>,
}

#[derive(Deserialize)]
struct TtsSynthesizeApiRequest {
    text: String,
    locale: Option<String>,
    preferred_voice_id: Option<String>,
    preset_id: Option<String>,
    inline_preset: Option<TtsVoicePresetInput>,
}

#[derive(Deserialize)]
struct CreativeAudioDownloadApiRequest {
    model_id: String,
}

#[derive(Deserialize)]
struct CreativeAudioGenerateApiRequest {
    prompt: String,
    model_id: String,
    mode: StorySoundMode,
    duration_seconds: u32,
    title: Option<String>,
    project_id: Option<String>,
    seed: Option<u32>,
    render_id: Option<String>,
}

#[derive(Deserialize)]
struct AppShowApiRequest {
    section: Option<String>,
}

#[derive(Deserialize)]
struct AppNavigateApiRequest {
    view: String,
    section: Option<String>,
}

#[derive(Serialize, Clone)]
struct AppNavigateEvent {
    view: String,
    section: Option<String>,
}

#[derive(Deserialize)]
struct ShortcutBindingApiRequest {
    id: String,
    binding: Option<String>,
}

#[derive(Deserialize)]
struct SettingsCommandApiRequest {
    key: String,
    value: Value,
}

#[derive(Deserialize)]
struct AudioDeviceSelectionApiRequest {
    device_name: String,
}

#[derive(Deserialize)]
struct DictationControlApiRequest {
    binding_id: Option<String>,
}

#[derive(Deserialize)]
struct SttSelectApiRequest {
    model_id: String,
    provider_id: Option<String>,
}

#[derive(Deserialize)]
struct SttDownloadApiRequest {
    model_id: String,
}

#[derive(Deserialize)]
struct TtsSelectApiRequest {
    provider_id: String,
    model_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TtsDownloadApiRequest {
    provider_id: String,
    model_id: String,
}

#[derive(Deserialize)]
struct ArtifactCancelApiRequest {
    domain: String,
    artifact_id: String,
}

#[derive(Deserialize)]
struct OcrModelApiRequest {
    catalog_id: String,
}

#[derive(Deserialize)]
struct OcrSelectApiRequest {
    neural_model_id: Option<String>,
}

#[derive(Deserialize)]
struct HistoryPageApiQuery {
    offset: Option<usize>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
struct RefinePreviewApiRequest {
    text: String,
    app_bundle_id_override: Option<String>,
}

#[derive(Deserialize)]
struct CorrectionCreateApiRequest {
    original: String,
    corrected: String,
    exact_only: Option<bool>,
}

#[derive(Deserialize)]
struct CorrectionUpdateApiRequest {
    id: i64,
    original: String,
    corrected: String,
}

#[derive(Deserialize)]
struct CorrectionIdApiRequest {
    id: i64,
}

#[derive(Deserialize)]
struct CorrectionToggleApiRequest {
    id: i64,
    active: bool,
}

#[derive(Deserialize)]
struct CorrectionDisabledAppsApiRequest {
    id: i64,
    bundle_ids: Vec<String>,
}

#[derive(Deserialize)]
struct DictionaryImportApiRequest {
    json: Option<String>,
    #[serde(alias = "source_path")]
    path: Option<String>,
}

#[derive(Deserialize)]
struct PhraseKeyCreateApiRequest {
    id: Option<String>,
    trigger: String,
    expansion: String,
    enabled: Option<bool>,
}

#[derive(Deserialize)]
struct PhraseKeyUpdateApiRequest {
    id: String,
    trigger: String,
    expansion: String,
    enabled: Option<bool>,
}

#[derive(Deserialize)]
struct PhraseKeyIdApiRequest {
    id: String,
}

#[derive(Deserialize)]
struct PhraseKeysImportApiRequest {
    json: String,
}

#[derive(Deserialize)]
struct PhraseKeysEnabledApiRequest {
    enabled: bool,
}

#[derive(Deserialize)]
struct PhraseKeysReorderApiRequest {
    ordered_ids: Vec<String>,
}

#[derive(Deserialize)]
struct WriteRuleDeleteApiRequest {
    id: String,
}

#[derive(Deserialize)]
struct WriteRulePreviewApiRequest {
    rule_id: String,
    text: String,
}

#[derive(Deserialize)]
struct WriteRuleReorderApiRequest {
    ordered_ids: Vec<String>,
}

#[derive(Deserialize)]
struct WriteRuleResolveApiRequest {
    bundle_id: Option<String>,
    app_name: Option<String>,
    url: Option<String>,
}

#[derive(Deserialize)]
struct WriteRulesEnabledApiRequest {
    enabled: Option<bool>,
}

#[derive(Deserialize)]
struct WriteRulesUrlCaptureApiRequest {
    enabled: bool,
}

#[derive(Deserialize)]
struct AudioFileApiRequest {
    path: String,
    output_path: Option<String>,
}

#[derive(Deserialize)]
struct AudioEnhanceApiRequest {
    path: String,
    output_path: Option<String>,
    options: Option<EnhanceAudioOptions>,
}

#[derive(Deserialize)]
struct ReaderDocumentApiRequest {
    source_path: String,
}

#[derive(Deserialize)]
struct ReaderSectionVoiceApiRequest {
    section_index: usize,
    preset_id: Option<String>,
    enabled: Option<bool>,
}

#[derive(Deserialize)]
struct ReaderExportAudioApiRequest {
    source_path: String,
    output_path: Option<String>,
    format: Option<String>,
    playback_rate: Option<f32>,
    language: Option<String>,
    title: Option<String>,
    author: Option<String>,
    default_preset_id: Option<String>,
    section_voices: Option<Vec<ReaderSectionVoiceApiRequest>>,
    max_units: Option<usize>,
}

#[derive(Serialize)]
struct ReaderExportAudioApiResponse {
    document_id: String,
    document_name: String,
    section_count: usize,
    unit_count: usize,
    output_path: String,
    duration_ms: u32,
    format: String,
}

#[derive(Deserialize)]
struct ReaderSynthesizeUnitApiRequest {
    document: commands::reader::ReaderDocumentHandle,
    unit: ReaderAudioCacheUnit,
    playback_rate: Option<f32>,
    language: Option<String>,
}

#[derive(Deserialize)]
struct ReaderTransformApiRequest {
    text: String,
    task: String,
}

#[derive(Deserialize)]
struct VoiceProfileCreateApiRequest {
    label: String,
    description: Option<String>,
    transcript: Option<String>,
}

#[derive(Deserialize)]
struct VoiceProfileImportApiRequest {
    profile_id: String,
    source_path: String,
    transcript: Option<String>,
}

#[derive(Deserialize)]
struct TtsPresetActiveApiRequest {
    preset_id: String,
}

#[derive(Deserialize)]
struct VoiceCloneSynthesizeApiRequest {
    text: String,
    profile_id: String,
    provider_id: Option<String>,
    model_id: Option<String>,
    voice_id: Option<String>,
    label: Option<String>,
    locale: Option<String>,
    tuning: Option<TtsVoiceTuningSettings>,
}

#[derive(Deserialize)]
struct VoiceChangerConvertApiRequest {
    source_path: String,
    profile_id: String,
    tau: Option<f32>,
    provider_id: Option<String>,
    model_id: Option<String>,
}

#[derive(Serialize)]
struct SettingFieldDescriptor {
    key: String,
    value_type: &'static str,
    patchable: bool,
    route: Option<&'static str>,
    note: Option<&'static str>,
}

#[derive(Serialize)]
struct SettingsSchemaResponse {
    fields: Vec<SettingFieldDescriptor>,
    protected_fields: Vec<String>,
}

#[derive(Serialize)]
struct NavigationViewDescriptor {
    view: &'static str,
    sections: Vec<&'static str>,
}

#[derive(Serialize)]
struct NavigationSchemaResponse {
    views: Vec<NavigationViewDescriptor>,
    aliases: HashMap<&'static str, &'static str>,
}

#[derive(Serialize)]
struct AppWindowDescriptor {
    label: String,
    title: Option<String>,
    visible: Option<bool>,
    focused: Option<bool>,
    minimized: Option<bool>,
}

#[derive(Serialize)]
struct AppWindowsResponse {
    windows: Vec<AppWindowDescriptor>,
}

#[derive(Serialize)]
struct SpeakApiResponse {
    status: &'static str,
}

#[derive(Serialize)]
struct TtsSynthesizeApiResponse {
    status: &'static str,
    output_paths: Vec<String>,
}

#[derive(Serialize)]
struct StatusResponse {
    status: &'static str,
}

#[derive(Serialize)]
struct DictationStatusResponse {
    recording: bool,
    current_model: Option<String>,
}

#[derive(Serialize)]
struct DictationControlResponse {
    status: &'static str,
    binding_id: String,
    recording: bool,
}

#[derive(Serialize)]
struct AudioDevicesResponse {
    microphones: Vec<AudioDevice>,
    selected_microphone: Option<String>,
    output_devices: Vec<AudioDevice>,
    selected_output_device: Option<String>,
    clamshell_microphone: Option<String>,
    always_on_microphone: bool,
    recording: bool,
}

#[derive(Serialize)]
struct DownloadResponse {
    artifact_id: String,
    status: &'static str,
    path: Option<String>,
}

#[derive(Serialize)]
struct SettingsPatchResponse {
    status: &'static str,
    updated_keys: Vec<String>,
    settings: crate::settings::AppSettings,
}

#[derive(Serialize)]
struct CorrectionMutationResponse {
    status: &'static str,
    corrections: Vec<StoredCorrection>,
}

#[derive(Serialize)]
struct DictionaryImportApiResponse {
    status: &'static str,
    imported: usize,
    skipped: usize,
    corrections: Vec<StoredCorrection>,
}

#[derive(Serialize)]
struct JsonExportResponse {
    json: String,
}

#[derive(Serialize)]
struct PhraseKeysResponse {
    enabled: bool,
    snippets: Vec<Snippet>,
}

#[derive(Serialize)]
struct PhraseKeysMutationResponse {
    status: &'static str,
    enabled: bool,
    snippets: Vec<Snippet>,
}

#[derive(Serialize)]
struct PhraseKeysImportApiResponse {
    status: &'static str,
    imported: usize,
    enabled: bool,
    snippets: Vec<Snippet>,
}

#[derive(Serialize)]
struct WriteRulesResponse {
    enabled: bool,
    url_capture_enabled: bool,
    rules: Vec<WriteRule>,
}

#[derive(Serialize)]
struct WriteRulesMutationResponse {
    status: &'static str,
    enabled: bool,
    url_capture_enabled: bool,
    rules: Vec<WriteRule>,
}

#[derive(Serialize)]
struct ErrorResponse {
    error: String,
}

pub struct HttpApiManager {
    app: AppHandle,
    /// `Some(handle)` while the server is running. We `abort()` it on
    /// stop and replace with `None`.
    task: Mutex<Option<RunningServer>>,
    next_server_id: AtomicU64,
}

struct RunningServer {
    id: u64,
    port: u16,
    handle: JoinHandle<()>,
}

impl HttpApiManager {
    pub fn new(app: &AppHandle) -> Arc<Self> {
        Arc::new(Self {
            app: app.clone(),
            task: Mutex::new(None),
            next_server_id: AtomicU64::new(1),
        })
    }

    /// Start (or restart, if the port changed) the loopback server.
    /// Idempotent: a no-op if the server is already running on the
    /// requested port.
    pub async fn start(self: &Arc<Self>, port: u16) {
        let mut guard = self.task.lock().await;
        if guard
            .as_ref()
            .is_some_and(|running| running.handle.is_finished())
        {
            // A panicked task cannot run its normal self-cleanup. Dropping the
            // completed handle here lets a same-port start bind again.
            *guard = None;
        }
        if let Some(running) = guard.as_ref() {
            if running.port == port {
                return;
            }
            // Port changed; tear down before re-binding.
            running.handle.abort();
            *guard = None;
        }

        let state = ApiState {
            app: self.app.clone(),
        };

        let router = Router::new()
            .route("/v1/health", get(handle_health))
            .route("/v1/readiness", get(handle_readiness))
            .route("/v1/app/settings", get(handle_app_settings))
            .route(
                "/v1/settings",
                get(handle_app_settings).post(handle_settings_patch),
            )
            .route("/v1/settings/schema", get(handle_settings_schema))
            .route("/v1/settings/patch", post(handle_settings_patch))
            .route("/v1/settings/command", post(handle_settings_command))
            .route("/v1/settings/shortcut", post(handle_shortcut_binding))
            .route("/v1/settings/shortcut/reset", post(handle_shortcut_reset))
            .route("/v1/app/show", post(handle_app_show))
            .route("/v1/app/navigate", post(handle_app_navigate))
            .route("/v1/app/windows", get(handle_app_windows))
            .route(
                "/v1/app/navigation-schema",
                get(handle_app_navigation_schema),
            )
            .route("/v1/app/cancel", post(handle_app_cancel))
            .route("/v1/dictation/status", get(handle_dictation_status))
            .route("/v1/dictation/start", post(handle_dictation_start))
            .route("/v1/dictation/stop", post(handle_dictation_stop))
            .route("/v1/dictation/toggle", post(handle_dictation_toggle))
            .route("/v1/model-platform", get(handle_model_platform))
            .route("/v1/models/stt/select", post(handle_stt_select))
            .route("/v1/models/stt/download", post(handle_stt_download))
            .route("/v1/models/tts/select", post(handle_tts_select))
            .route("/v1/models/tts/download", post(handle_tts_download))
            .route("/v1/models/downloads/cancel", post(handle_cancel_download))
            .route("/v1/ocr/models", get(handle_ocr_models))
            .route("/v1/ocr/download", post(handle_ocr_download))
            .route("/v1/ocr/prepare", post(handle_ocr_prepare))
            .route("/v1/ocr/select", post(handle_ocr_select))
            .route("/v1/ocr/downloads", get(handle_ocr_downloads))
            .route("/v1/audio/devices", get(handle_audio_devices))
            .route("/v1/audio/microphone", post(handle_set_microphone))
            .route("/v1/audio/output", post(handle_set_output_device))
            .route(
                "/v1/audio/clamshell-microphone",
                post(handle_set_clamshell_microphone),
            )
            .route("/v1/audio/transcribe-file", post(handle_transcribe_file))
            .route("/v1/audio/clean", post(handle_audio_clean))
            .route("/v1/audio/enhance", post(handle_audio_enhance))
            .route(
                "/v1/history",
                get(handle_history_page_default).post(handle_history_page),
            )
            .route("/v1/history/latest", get(handle_latest_history))
            .route("/v1/stats/dictation", get(handle_dictation_stats))
            .route(
                "/v1/screen-context/diagnostics",
                get(handle_screen_context_diagnostics),
            )
            .route(
                "/v1/dictionary/corrections",
                get(handle_dictionary_corrections).post(handle_dictionary_correction_create),
            )
            .route(
                "/v1/dictionary/corrections/update",
                post(handle_dictionary_correction_update),
            )
            .route(
                "/v1/dictionary/corrections/toggle",
                post(handle_dictionary_correction_toggle),
            )
            .route(
                "/v1/dictionary/corrections/disabled-apps",
                post(handle_dictionary_correction_disabled_apps),
            )
            .route(
                "/v1/dictionary/corrections/delete",
                post(handle_dictionary_correction_delete),
            )
            .route(
                "/v1/dictionary/corrections/import",
                post(handle_dictionary_corrections_import),
            )
            .route(
                "/v1/dictionary/corrections/export",
                get(handle_dictionary_corrections_export),
            )
            .route(
                "/v1/phrase-keys",
                get(handle_phrase_keys).post(handle_phrase_key_create),
            )
            .route("/v1/phrase-keys/update", post(handle_phrase_key_update))
            .route("/v1/phrase-keys/delete", post(handle_phrase_key_delete))
            .route("/v1/phrase-keys/import", post(handle_phrase_keys_import))
            .route("/v1/phrase-keys/export", get(handle_phrase_keys_export))
            .route("/v1/phrase-keys/enabled", post(handle_phrase_keys_enabled))
            .route("/v1/phrase-keys/reorder", post(handle_phrase_keys_reorder))
            .route(
                "/v1/write-rules",
                get(handle_write_rules).post(handle_write_rule_upsert),
            )
            .route("/v1/write-rules/delete", post(handle_write_rule_delete))
            .route("/v1/write-rules/preview", post(handle_write_rule_preview))
            .route("/v1/write-rules/reorder", post(handle_write_rules_reorder))
            .route(
                "/v1/write-rules/test-resolve",
                post(handle_write_rule_test_resolve),
            )
            .route("/v1/write-rules/enabled", post(handle_write_rules_enabled))
            .route(
                "/v1/write-rules/url-capture-enabled",
                post(handle_write_rules_url_capture_enabled),
            )
            .route("/v1/refine/preview", post(handle_refine_preview))
            .route("/v1/models", get(handle_models))
            .route("/v1/voices", get(handle_voices))
            .route("/v1/speak", post(handle_speak))
            .route("/v1/tts/synthesize", post(handle_tts_synthesize))
            .route(
                "/v1/tts/presets",
                get(handle_tts_presets).post(handle_tts_preset_create),
            )
            .route("/v1/tts/presets/active", post(handle_tts_preset_active))
            .route(
                "/v1/tts/profiles",
                get(handle_tts_profiles).post(handle_voice_profile_create),
            )
            .route(
                "/v1/tts/profiles/import-sample",
                post(handle_voice_profile_import_sample),
            )
            .route(
                "/v1/voice-clone/profiles",
                get(handle_tts_profiles).post(handle_voice_profile_create),
            )
            .route(
                "/v1/voice-clone/import-sample",
                post(handle_voice_profile_import_sample),
            )
            .route(
                "/v1/voice-clone/synthesize",
                post(handle_voice_clone_synthesize),
            )
            .route(
                "/v1/voice-changer/convert",
                post(handle_voice_changer_convert),
            )
            .route("/v1/reader/documents", get(handle_reader_documents))
            .route("/v1/reader/document", post(handle_reader_document))
            .route("/v1/reader/export-audio", post(handle_reader_export_audio))
            .route(
                "/v1/reader/synthesize-unit",
                post(handle_reader_synthesize_unit),
            )
            .route("/v1/reader/transform", post(handle_reader_transform))
            .route(
                "/v1/creative-audio/models",
                get(handle_creative_audio_models),
            )
            .route(
                "/v1/creative-audio/download",
                post(handle_creative_audio_download),
            )
            .route(
                "/v1/creative-audio/generate",
                post(handle_creative_audio_generate),
            )
            .route("/v1/story/audio", get(handle_story_audio))
            .route("/v1/story/jobs", get(handle_story_jobs))
            .route("/v1/story/render", post(handle_story_render))
            .route("/v1/story/render-sync", post(handle_story_render_sync))
            .route("/v1/transcribe", post(handle_transcribe))
            .route("/mcp", post(crate::mcp::handle_mcp))
            .layer(DefaultBodyLimit::max(MAX_TRANSCRIBE_UPLOAD_BYTES))
            .with_state(state);

        let bind_addr = format!("127.0.0.1:{}", port);
        let listener = match tokio::net::TcpListener::bind(&bind_addr).await {
            Ok(l) => l,
            Err(err) => {
                warn!("http_api: failed to bind {}: {}", bind_addr, err);
                let _ = self.app.emit(
                    "http-api-status",
                    ApiStatusEvent::failed(port, err.to_string()),
                );
                return;
            }
        };

        info!("http_api: listening on {}", bind_addr);
        let _ = self
            .app
            .emit("http-api-status", ApiStatusEvent::running(port));

        let app_for_event = self.app.clone();
        let manager = Arc::downgrade(self);
        let server_id = self.next_server_id.fetch_add(1, Ordering::Relaxed);
        let handle = tokio::spawn(async move {
            if let Err(err) = axum::serve(listener, router).await {
                warn!("http_api: server task exited: {}", err);
                let _ = app_for_event.emit(
                    "http-api-status",
                    ApiStatusEvent::failed(port, err.to_string()),
                );
            }
            if let Some(manager) = manager.upgrade() {
                manager.clear_finished_server(server_id).await;
            }
        });

        *guard = Some(RunningServer {
            id: server_id,
            port,
            handle,
        });
    }

    async fn clear_finished_server(&self, server_id: u64) {
        let mut guard = self.task.lock().await;
        if guard
            .as_ref()
            .is_some_and(|running| running.id == server_id)
        {
            *guard = None;
        }
    }

    pub async fn stop(self: &Arc<Self>) {
        let mut guard = self.task.lock().await;
        if let Some(running) = guard.take() {
            running.handle.abort();
            info!("http_api: stopped (was on port {})", running.port);
            let _ = self.app.emit("http-api-status", ApiStatusEvent::stopped());
        }
    }
}

#[derive(Serialize, Clone)]
pub struct ApiStatusEvent {
    pub running: bool,
    pub port: Option<u16>,
    pub error: Option<String>,
}

impl ApiStatusEvent {
    fn running(port: u16) -> Self {
        Self {
            running: true,
            port: Some(port),
            error: None,
        }
    }
    fn stopped() -> Self {
        Self {
            running: false,
            port: None,
            error: None,
        }
    }
    fn failed(port: u16, msg: String) -> Self {
        Self {
            running: false,
            port: Some(port),
            error: Some(msg),
        }
    }
}

// ─────────────────────────── Route handlers ───────────────────────────

async fn handle_health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
    })
}

fn require_authorized(
    app: &AppHandle,
    headers: &HeaderMap,
) -> Result<(), Box<axum::response::Response>> {
    require_api_token(app, headers)
}

fn api_error(status: StatusCode, error: impl Into<String>) -> axum::response::Response {
    (
        status,
        Json(ErrorResponse {
            error: error.into(),
        }),
    )
        .into_response()
}

fn ok_response() -> axum::response::Response {
    Json(StatusResponse { status: "ok" }).into_response()
}

fn navigation_schema() -> NavigationSchemaResponse {
    NavigationSchemaResponse {
        views: vec![
            NavigationViewDescriptor {
                view: "dictate",
                sections: vec![
                    "history",
                    "corrections",
                    "file-transcription",
                    "meetings",
                    "reader",
                    "enhance-audio",
                ],
            },
            NavigationViewDescriptor {
                view: "refine",
                sections: vec!["write-profiles", "phrase-keys", "translation"],
            },
            NavigationViewDescriptor {
                view: "listen",
                sections: vec![
                    "story-studio",
                    "voice-design",
                    "voice-cloning",
                    "voice-changer",
                    "story-audio-history",
                ],
            },
            NavigationViewDescriptor {
                view: "settings",
                sections: vec![
                    "general",
                    "shortcuts",
                    "recording-devices",
                    "output-paste",
                    "corrections-settings",
                    "ai-setup",
                    "model-testing",
                    "screen-context",
                    "privacy",
                    "legal-model-terms",
                    "automation-agents",
                    "diagnostics",
                    "about",
                ],
            },
        ],
        aliases: HashMap::from([
            ("story_studio", "listen/story-studio"),
            ("story-studio", "listen/story-studio"),
            ("create-voices", "listen/voice-design"),
        ]),
    }
}

fn normalize_navigation_request(
    request: AppNavigateApiRequest,
) -> Result<AppNavigateEvent, String> {
    let raw_view = request.view.trim();
    let (view, default_section) = match raw_view {
        "dictate" => ("dictate", None),
        "refine" => ("refine", None),
        "listen" => ("listen", None),
        "settings" => ("settings", None),
        "story_studio" | "story-studio" => ("listen", Some("story-studio")),
        _ => {
            return Err(format!(
                "Unknown view '{raw_view}'. Use dictate, refine, listen, settings, or story_studio."
            ))
        }
    };

    let section = request
        .section
        .as_deref()
        .map(str::trim)
        .filter(|section| !section.is_empty())
        .or(default_section)
        .map(|section| match section {
            "create-voices" if view == "listen" => "voice-design".to_string(),
            _ => section.to_string(),
        });

    Ok(AppNavigateEvent {
        view: view.to_string(),
        section,
    })
}

async fn handle_app_settings(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    Json(get_settings_without_secrets(&state.app)).into_response()
}

async fn handle_settings_schema(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match settings_schema_for_app(&state.app) {
        Ok(schema) => Json(schema).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_settings_patch(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    let updates = match parse_setting_updates(body) {
        Ok(updates) => updates,
        Err(error) => return api_error(StatusCode::BAD_REQUEST, error),
    };

    let updated_keys = updates
        .iter()
        .map(|update| update.key().to_string())
        .collect();
    match apply_setting_updates(&state.app, updates).await {
        Ok(_) => Json(SettingsPatchResponse {
            status: "ok",
            updated_keys,
            settings: get_settings_without_secrets(&state.app),
        })
        .into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_settings_command(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<SettingsCommandApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match apply_settings_command(&state.app, request.key, request.value).await {
        Ok(updated_keys) => Json(SettingsPatchResponse {
            status: "ok",
            updated_keys,
            settings: get_settings_without_secrets(&state.app),
        })
        .into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_shortcut_binding(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<ShortcutBindingApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    let Some(binding) = request
        .binding
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return api_error(StatusCode::BAD_REQUEST, "binding is required.");
    };

    match crate::shortcut::change_binding(state.app.clone(), request.id, binding.to_string()) {
        Ok(response) => Json(response).into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_shortcut_reset(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<ShortcutBindingApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match crate::shortcut::reset_binding(state.app.clone(), request.id) {
        Ok(response) => Json(response).into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

fn settings_schema_for_app(app: &AppHandle) -> Result<SettingsSchemaResponse, String> {
    let settings = serde_json::to_value(get_settings_without_secrets(app))
        .map_err(|err| format!("Failed to serialize settings: {err}"))?;
    let object = settings
        .as_object()
        .ok_or_else(|| "Settings did not serialize to an object.".to_string())?;

    let mut fields = object
        .iter()
        .map(|(key, value)| {
            let route = protected_settings_route(key);
            let patchable = route.is_none();
            SettingFieldDescriptor {
                key: key.clone(),
                value_type: json_value_type(value),
                patchable,
                route: route.map(|(route, _)| route),
                note: route.map(|(_, note)| note),
            }
        })
        .collect::<Vec<_>>();
    fields.sort_by(|a, b| a.key.cmp(&b.key));

    let protected_fields = fields
        .iter()
        .filter(|field| !field.patchable)
        .map(|field| field.key.clone())
        .collect();

    Ok(SettingsSchemaResponse {
        fields,
        protected_fields,
    })
}

fn json_value_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(number) if number.is_i64() || number.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

async fn apply_setting_updates(
    app: &AppHandle,
    updates: Vec<SettingUpdate>,
) -> Result<Vec<String>, String> {
    let app = app.clone();
    tokio::task::spawn_blocking(move || {
        crate::settings_runtime::apply_setting_updates(&app, updates)
    })
    .await
    .unwrap_or_else(|error| Err(format!("Settings update did not finish: {error}")))
}

fn required_trimmed(value: String, field: &str) -> Result<String, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(format!("{field} is required."));
    }
    Ok(trimmed.to_string())
}

fn list_corrections(app: &AppHandle) -> Result<Vec<StoredCorrection>, String> {
    commands::corrections::get_corrections(app.clone())
}

fn phrase_keys_response(app: &AppHandle) -> PhraseKeysResponse {
    let settings = get_settings(app);
    PhraseKeysResponse {
        enabled: settings.snippets_enabled,
        snippets: settings.snippets,
    }
}

fn phrase_keys_mutation_response(app: &AppHandle) -> PhraseKeysMutationResponse {
    let response = phrase_keys_response(app);
    PhraseKeysMutationResponse {
        status: "ok",
        enabled: response.enabled,
        snippets: response.snippets,
    }
}

fn normalize_phrase_key(
    id: Option<String>,
    trigger: String,
    expansion: String,
    enabled: Option<bool>,
) -> Result<Snippet, String> {
    let id = id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("snippet_{}", Uuid::new_v4().simple()));
    let snippet = Snippet {
        id,
        trigger: trigger.trim().to_string(),
        expansion: expansion.trim().to_string(),
        enabled: enabled.unwrap_or(true),
    };
    crate::snippets::validate_snippet(&snippet)?;
    Ok(snippet)
}

fn trigger_taken(snippets: &[Snippet], trigger: &str, except_id: Option<&str>) -> bool {
    snippets.iter().any(|existing| {
        Some(existing.id.as_str()) != except_id
            && existing.trigger.trim().eq_ignore_ascii_case(trigger.trim())
    })
}

fn create_phrase_key(
    app: &AppHandle,
    request: PhraseKeyCreateApiRequest,
) -> Result<PhraseKeysMutationResponse, String> {
    let snippet = normalize_phrase_key(
        request.id,
        request.trigger,
        request.expansion,
        request.enabled,
    )?;
    crate::settings::try_update(app, |settings| {
        if settings
            .snippets
            .iter()
            .any(|existing| existing.id == snippet.id)
        {
            return Err(format!("Phrase key id '{}' already exists.", snippet.id));
        }
        if trigger_taken(&settings.snippets, &snippet.trigger, None) {
            return Err(format!(
                "A phrase key for trigger '{}' already exists.",
                snippet.trigger
            ));
        }
        settings.snippets.push(snippet);
        crate::snippets::validate_snippets(&settings.snippets)
    })?;
    Ok(phrase_keys_mutation_response(app))
}

fn update_phrase_key(
    app: &AppHandle,
    request: PhraseKeyUpdateApiRequest,
) -> Result<PhraseKeysMutationResponse, String> {
    let id = required_trimmed(request.id, "id")?;
    let snippet = normalize_phrase_key(
        Some(id.clone()),
        request.trigger,
        request.expansion,
        request.enabled,
    )?;
    crate::settings::try_update(app, |settings| {
        if trigger_taken(&settings.snippets, &snippet.trigger, Some(&id)) {
            return Err(format!(
                "A phrase key for trigger '{}' already exists.",
                snippet.trigger
            ));
        }
        let existing = settings
            .snippets
            .iter_mut()
            .find(|existing| existing.id == id)
            .ok_or_else(|| format!("Phrase key id '{id}' was not found."))?;
        *existing = snippet;
        Ok(())
    })?;
    Ok(phrase_keys_mutation_response(app))
}

fn delete_phrase_key(app: &AppHandle, id: String) -> Result<PhraseKeysMutationResponse, String> {
    let id = required_trimmed(id, "id")?;
    crate::settings::try_update(app, |settings| {
        let before = settings.snippets.len();
        settings.snippets.retain(|snippet| snippet.id != id);
        if settings.snippets.len() == before {
            return Err(format!("Phrase key id '{id}' was not found."));
        }
        Ok(())
    })?;
    Ok(phrase_keys_mutation_response(app))
}

fn reorder_phrase_keys(
    app: &AppHandle,
    ordered_ids: Vec<String>,
) -> Result<PhraseKeysMutationResponse, String> {
    let order = ordered_ids
        .into_iter()
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
        .enumerate()
        .map(|(index, id)| (id, index))
        .collect::<HashMap<_, _>>();
    if order.is_empty() {
        return Err("ordered_ids must include at least one phrase key id.".to_string());
    }
    crate::settings::update(app, |settings| {
        let original_positions = settings
            .snippets
            .iter()
            .enumerate()
            .map(|(index, snippet)| (snippet.id.clone(), index))
            .collect::<HashMap<_, _>>();
        settings.snippets.sort_by_key(|snippet| {
            (
                order.get(&snippet.id).copied().unwrap_or(usize::MAX / 2),
                original_positions
                    .get(&snippet.id)
                    .copied()
                    .unwrap_or(usize::MAX / 2),
            )
        });
    });
    Ok(phrase_keys_mutation_response(app))
}

fn write_rules_response(app: &AppHandle) -> WriteRulesResponse {
    let settings = get_settings(app);
    WriteRulesResponse {
        enabled: settings.write_rules_enabled(),
        url_capture_enabled: settings.write_rules_url_capture_enabled,
        rules: settings.write_rules,
    }
}

fn write_rules_mutation_response(app: &AppHandle) -> WriteRulesMutationResponse {
    let response = write_rules_response(app);
    WriteRulesMutationResponse {
        status: "ok",
        enabled: response.enabled,
        url_capture_enabled: response.url_capture_enabled,
        rules: response.rules,
    }
}

async fn handle_app_show(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<AppShowApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    if let Some(section) = request.section.filter(|section| !section.trim().is_empty()) {
        crate::detail_view::show_detail_view(&state.app, section.trim());
    } else {
        crate::show_main_window(&state.app);
    }
    ok_response()
}

async fn handle_app_navigate(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<AppNavigateApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    let event = match normalize_navigation_request(request) {
        Ok(event) => event,
        Err(error) => return api_error(StatusCode::BAD_REQUEST, error),
    };

    crate::show_main_window(&state.app);
    if let Err(error) = state.app.emit("navigate", event.clone()) {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to emit navigation event: {error}"),
        );
    }

    Json(serde_json::json!({
        "status": "ok",
        "view": event.view,
        "section": event.section,
    }))
    .into_response()
}

async fn handle_app_navigation_schema(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    Json(navigation_schema()).into_response()
}

async fn handle_app_windows(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    let mut windows = state
        .app
        .webview_windows()
        .into_iter()
        .map(|(label, window)| AppWindowDescriptor {
            label,
            title: window.title().ok(),
            visible: window.is_visible().ok(),
            focused: window.is_focused().ok(),
            minimized: window.is_minimized().ok(),
        })
        .collect::<Vec<_>>();
    windows.sort_by(|left, right| left.label.cmp(&right.label));

    Json(AppWindowsResponse { windows }).into_response()
}

async fn handle_app_cancel(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    crate::utils::cancel_current_operation(&state.app);
    ok_response()
}

async fn handle_dictation_status(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    let recording = state
        .app
        .try_state::<Arc<AudioRecordingManager>>()
        .is_some_and(|manager| manager.is_recording());
    let current_model = state
        .app
        .try_state::<Arc<TranscriptionManager>>()
        .and_then(|manager| manager.get_current_model());

    Json(DictationStatusResponse {
        recording,
        current_model,
    })
    .into_response()
}

async fn handle_dictation_start(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<DictationControlApiRequest>,
) -> axum::response::Response {
    handle_dictation_control(state, headers, request, DictationControlVerb::Start)
}

async fn handle_dictation_stop(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<DictationControlApiRequest>,
) -> axum::response::Response {
    handle_dictation_control(state, headers, request, DictationControlVerb::Stop)
}

async fn handle_dictation_toggle(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<DictationControlApiRequest>,
) -> axum::response::Response {
    handle_dictation_control(state, headers, request, DictationControlVerb::Toggle)
}

enum DictationControlVerb {
    Start,
    Stop,
    Toggle,
}

fn handle_dictation_control(
    state: ApiState,
    headers: HeaderMap,
    request: DictationControlApiRequest,
    verb: DictationControlVerb,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    let binding_id = match normalize_api_binding_id(request.binding_id.as_deref()) {
        Ok(binding_id) => binding_id,
        Err(error) => return api_error(StatusCode::BAD_REQUEST, error),
    };

    let recording = state
        .app
        .try_state::<Arc<AudioRecordingManager>>()
        .is_some_and(|manager| manager.is_recording());

    let Some(coordinator) = state.app.try_state::<crate::TranscriptionCoordinator>() else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "TranscriptionCoordinator is unavailable.",
        );
    };

    let status = match verb {
        DictationControlVerb::Start if recording => "already_recording",
        DictationControlVerb::Start => {
            coordinator.send_input(&binding_id, "Local API", true, false);
            "started"
        }
        DictationControlVerb::Stop if !recording => "idle",
        DictationControlVerb::Stop => {
            coordinator.send_input(&binding_id, "Local API", true, false);
            "stopping"
        }
        DictationControlVerb::Toggle => {
            coordinator.send_input(&binding_id, "Local API", true, false);
            if recording {
                "stopping"
            } else {
                "started"
            }
        }
    };

    Json(DictationControlResponse {
        status,
        binding_id,
        recording,
    })
    .into_response()
}

fn normalize_api_binding_id(binding_id: Option<&str>) -> Result<String, String> {
    let binding_id = binding_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("transcribe");
    if crate::transcription_coordinator::is_transcribe_binding(binding_id) {
        Ok(binding_id.to_string())
    } else {
        Err(format!(
            "Unsupported dictation binding '{}'. Use transcribe, transcribe_with_post_process, or rewrite_selection.",
            binding_id
        ))
    }
}

async fn handle_model_platform(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match commands::models::get_model_platform_overview(state.app.clone()).await {
        Ok(overview) => Json(overview).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_stt_select(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<SttSelectApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    let Some(model_manager) = state.app.try_state::<Arc<ModelManager>>() else {
        return api_error(StatusCode::SERVICE_UNAVAILABLE, "ModelManager not ready.");
    };
    let Some(transcription_manager) = state.app.try_state::<Arc<TranscriptionManager>>() else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "TranscriptionManager not ready.",
        );
    };

    let model_manager = model_manager.inner().clone();
    let transcription_manager = transcription_manager.inner().clone();
    let result = if let Some(provider_id) = request
        .provider_id
        .as_deref()
        .map(str::trim)
        .filter(|provider_id| !provider_id.is_empty())
    {
        commands::models::set_stt_platform_selection_impl(
            state.app.clone(),
            model_manager,
            transcription_manager,
            provider_id.to_string(),
            request.model_id,
            None,
        )
        .await
    } else {
        commands::models::set_active_model_impl(
            state.app.clone(),
            model_manager,
            transcription_manager,
            request.model_id,
            None,
        )
        .await
    };

    match result {
        Ok(()) => ok_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_stt_download(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<SttDownloadApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    let Some(model_manager) = state.app.try_state::<Arc<ModelManager>>() else {
        return api_error(StatusCode::SERVICE_UNAVAILABLE, "ModelManager not ready.");
    };
    match model_manager
        .inner()
        .clone()
        .download_model(&request.model_id)
        .await
    {
        Ok(()) => ok_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    }
}

async fn handle_tts_select(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<TtsSelectApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match commands::models::set_tts_platform_selection(
        state.app.clone(),
        request.provider_id,
        request.model_id,
    )
    .await
    {
        Ok(_) => ok_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_tts_download(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<TtsDownloadApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    let installation =
        match crate::tts::Installation::begin(&request.provider_id, &request.model_id) {
            Ok(installation) => installation,
            Err(error) => return api_error(StatusCode::BAD_REQUEST, error),
        };

    let Some(manager) = state.app.try_state::<Arc<TtsManager>>() else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "TTS manager is unavailable.",
        );
    };
    let artifact_id = installation.artifact_id();
    match manager.inner().install_model(installation).await {
        Ok(()) => Json(DownloadResponse {
            artifact_id,
            status: "ok",
            path: None,
        })
        .into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_cancel_download(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<ArtifactCancelApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match commands::models::cancel_artifact_download(request.domain, request.artifact_id) {
        Ok(()) => ok_response(),
        Err(error) => api_error(StatusCode::NOT_FOUND, error),
    }
}

async fn handle_ocr_models(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match crate::ocr_models::get_ocr_model_catalog_impl(&state.app) {
        Ok(catalog) => Json(catalog).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_ocr_download(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<OcrModelApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match crate::ocr_models::download_ocr_model_impl(&state.app, request.catalog_id).await {
        Ok(model) => Json(model).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_ocr_prepare(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<OcrModelApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match crate::ocr_models::prepare_ocr_runtime_impl(&state.app, request.catalog_id).await {
        Ok(model) => Json(model).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_ocr_select(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<OcrSelectApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match crate::ocr_models::set_ocr_model_selection_impl(&state.app, request.neural_model_id) {
        Ok(()) => ok_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_ocr_downloads(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    Json(crate::ocr_models::get_active_ocr_downloads_impl().await).into_response()
}

async fn handle_audio_devices(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    let microphones = match commands::audio::get_available_microphones() {
        Ok(devices) => devices,
        Err(error) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    };
    let output_devices = match commands::audio::get_available_output_devices() {
        Ok(devices) => devices,
        Err(error) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    };
    let settings = get_settings(&state.app);

    Json(AudioDevicesResponse {
        microphones,
        selected_microphone: settings.selected_microphone,
        output_devices,
        selected_output_device: settings.selected_output_device,
        clamshell_microphone: settings.clamshell_microphone,
        always_on_microphone: settings.always_on_microphone,
        recording: commands::audio::is_recording(state.app.clone()),
    })
    .into_response()
}

async fn handle_transcribe_file(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<AudioFileApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    let path = request.path.trim();
    if path.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "Audio file path is required.");
    }
    let Some(sidecar_manager) = state.app.try_state::<Arc<SidecarManager>>() else {
        return api_error(StatusCode::SERVICE_UNAVAILABLE, "SidecarManager not ready.");
    };
    let Some(correction_store) = state.app.try_state::<Arc<CorrectionStore>>() else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "CorrectionStore not ready.",
        );
    };
    let app = state.app.clone();
    let sidecar_manager = Arc::clone(&*sidecar_manager);
    let correction_store = Arc::clone(&*correction_store);

    match commands::transcription::transcribe_file_impl(
        app,
        sidecar_manager,
        correction_store,
        path.to_string(),
    )
    .await
    {
        Ok(result) => Json::<TranscriptionFileResult>(result).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_audio_clean(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<AudioFileApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }
    let path = request.path.trim();
    if path.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "Audio file path is required.");
    }

    match commands::transcription::clean_audio_file(
        state.app,
        path.to_string(),
        request.output_path,
    )
    .await
    {
        Ok(result) => Json::<CleanAudioFileResult>(result).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_audio_enhance(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<AudioEnhanceApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }
    let path = request.path.trim();
    if path.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "Audio file path is required.");
    }

    match commands::transcription::enhance_audio_file(
        state.app,
        path.to_string(),
        request.output_path,
        request.options,
    )
    .await
    {
        Ok(result) => Json::<EnhanceAudioFileResult>(result).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_set_microphone(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<AudioDeviceSelectionApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match commands::settings::preferences::set_selected_microphone(
        state.app.clone(),
        request.device_name,
    )
    .await
    {
        Ok(()) => ok_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_set_output_device(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<AudioDeviceSelectionApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match commands::settings::preferences::set_selected_output_device(
        state.app.clone(),
        request.device_name,
    )
    .await
    {
        Ok(()) => ok_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_set_clamshell_microphone(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<AudioDeviceSelectionApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match commands::settings::preferences::set_clamshell_microphone(
        state.app.clone(),
        request.device_name,
    )
    .await
    {
        Ok(()) => ok_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_history_page(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(query): Json<HistoryPageApiQuery>,
) -> axum::response::Response {
    history_page_response(state, headers, query.offset, query.limit).await
}

async fn handle_history_page_default(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    history_page_response(state, headers, None, None).await
}

async fn history_page_response(
    state: ApiState,
    headers: HeaderMap,
    offset: Option<usize>,
    limit: Option<usize>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    let Some(history_manager) = state.app.try_state::<Arc<HistoryManager>>() else {
        return api_error(StatusCode::SERVICE_UNAVAILABLE, "HistoryManager not ready.");
    };
    let offset = offset.unwrap_or(0);
    let limit = limit.unwrap_or(50).clamp(1, 200);
    match history_manager
        .inner()
        .get_history_entries_page(offset, limit)
        .await
    {
        Ok(page) => Json::<HistoryEntriesPage>(page).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    }
}

async fn handle_latest_history(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    let Some(history_manager) = state.app.try_state::<Arc<HistoryManager>>() else {
        return api_error(StatusCode::SERVICE_UNAVAILABLE, "HistoryManager not ready.");
    };
    match history_manager.inner().get_latest_entry() {
        Ok(entry) => Json::<Option<HistoryEntry>>(entry).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    }
}

async fn handle_dictation_stats(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    let Some(history_manager) = state.app.try_state::<Arc<HistoryManager>>() else {
        return api_error(StatusCode::SERVICE_UNAVAILABLE, "HistoryManager not ready.");
    };
    match commands::stats::get_dictation_stats_impl(history_manager.inner().clone()).await {
        Ok(stats) => Json(stats).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_screen_context_diagnostics(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match commands::get_screen_context_diagnostics(state.app.clone()) {
        Ok(diagnostics) => Json(diagnostics).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_dictionary_corrections(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match list_corrections(&state.app) {
        Ok(corrections) => Json(corrections).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_dictionary_correction_create(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<CorrectionCreateApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    let original = match required_trimmed(request.original, "original") {
        Ok(value) => value,
        Err(error) => return api_error(StatusCode::BAD_REQUEST, error),
    };
    let corrected = match required_trimmed(request.corrected, "corrected") {
        Ok(value) => value,
        Err(error) => return api_error(StatusCode::BAD_REQUEST, error),
    };

    match commands::corrections::add_manual_correction(
        state.app.clone(),
        original,
        corrected,
        request.exact_only.unwrap_or(false),
    )
    .and_then(|_| list_corrections(&state.app))
    {
        Ok(corrections) => Json(CorrectionMutationResponse {
            status: "ok",
            corrections,
        })
        .into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_dictionary_correction_update(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<CorrectionUpdateApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    let original = match required_trimmed(request.original, "original") {
        Ok(value) => value,
        Err(error) => return api_error(StatusCode::BAD_REQUEST, error),
    };
    let corrected = match required_trimmed(request.corrected, "corrected") {
        Ok(value) => value,
        Err(error) => return api_error(StatusCode::BAD_REQUEST, error),
    };

    match commands::corrections::update_correction(
        state.app.clone(),
        request.id,
        original,
        corrected,
    )
    .and_then(|_| list_corrections(&state.app))
    {
        Ok(corrections) => Json(CorrectionMutationResponse {
            status: "ok",
            corrections,
        })
        .into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_dictionary_correction_toggle(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<CorrectionToggleApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match commands::corrections::toggle_correction(state.app.clone(), request.id, request.active)
        .and_then(|_| list_corrections(&state.app))
    {
        Ok(corrections) => Json(CorrectionMutationResponse {
            status: "ok",
            corrections,
        })
        .into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_dictionary_correction_disabled_apps(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<CorrectionDisabledAppsApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    let bundle_ids = request
        .bundle_ids
        .into_iter()
        .map(|bundle_id| bundle_id.trim().to_string())
        .filter(|bundle_id| !bundle_id.is_empty())
        .collect::<Vec<_>>();
    match commands::corrections::set_correction_disabled_apps(
        state.app.clone(),
        request.id,
        bundle_ids,
    )
    .and_then(|_| list_corrections(&state.app))
    {
        Ok(corrections) => Json(CorrectionMutationResponse {
            status: "ok",
            corrections,
        })
        .into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_dictionary_correction_delete(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<CorrectionIdApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match commands::corrections::delete_correction(state.app.clone(), request.id)
        .and_then(|_| list_corrections(&state.app))
    {
        Ok(corrections) => Json(CorrectionMutationResponse {
            status: "ok",
            corrections,
        })
        .into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_dictionary_corrections_import(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<DictionaryImportApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    let json = request
        .json
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let path = request
        .path
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let (imported, skipped) = match (json, path) {
        (Some(json), None) => {
            match commands::corrections::import_corrections(state.app.clone(), json.to_string()) {
                Ok(imported) => (imported, 0),
                Err(error) => return api_error(StatusCode::BAD_REQUEST, error),
            }
        }
        (None, Some(path)) => {
            match commands::corrections::import_dictionary_file(state.app.clone(), path.to_string())
            {
                Ok(summary) => (summary.imported, summary.skipped),
                Err(error) => return api_error(StatusCode::BAD_REQUEST, error),
            }
        }
        (Some(_), Some(_)) => {
            return api_error(
                StatusCode::BAD_REQUEST,
                "Provide either json or path, not both.",
            )
        }
        (None, None) => {
            return api_error(
                StatusCode::BAD_REQUEST,
                "Provide json or path for dictionary import.",
            )
        }
    };

    match list_corrections(&state.app) {
        Ok(corrections) => Json(DictionaryImportApiResponse {
            status: "ok",
            imported,
            skipped,
            corrections,
        })
        .into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_dictionary_corrections_export(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match commands::corrections::export_corrections(state.app) {
        Ok(json) => Json(JsonExportResponse { json }).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_phrase_keys(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    Json(phrase_keys_response(&state.app)).into_response()
}

async fn handle_phrase_key_create(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<PhraseKeyCreateApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match create_phrase_key(&state.app, request) {
        Ok(response) => Json(response).into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_phrase_key_update(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<PhraseKeyUpdateApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match update_phrase_key(&state.app, request) {
        Ok(response) => Json(response).into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_phrase_key_delete(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<PhraseKeyIdApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match delete_phrase_key(&state.app, request.id) {
        Ok(response) => Json(response).into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_phrase_keys_import(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<PhraseKeysImportApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    if request.json.trim().is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "json is required.");
    }
    match commands::snippets::import_snippets(state.app.clone(), request.json) {
        Ok(imported) => {
            let response = phrase_keys_response(&state.app);
            Json(PhraseKeysImportApiResponse {
                status: "ok",
                imported,
                enabled: response.enabled,
                snippets: response.snippets,
            })
            .into_response()
        }
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_phrase_keys_export(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match commands::snippets::export_snippets(state.app) {
        Ok(json) => Json(JsonExportResponse { json }).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_phrase_keys_enabled(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<PhraseKeysEnabledApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match apply_setting_updates(
        &state.app,
        vec![SettingUpdate::SnippetsEnabled(request.enabled)],
    )
    .await
    {
        Ok(_) => Json(phrase_keys_mutation_response(&state.app)).into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_phrase_keys_reorder(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<PhraseKeysReorderApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match reorder_phrase_keys(&state.app, request.ordered_ids) {
        Ok(response) => Json(response).into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_write_rules(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    Json(write_rules_response(&state.app)).into_response()
}

async fn handle_write_rule_upsert(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(rule): Json<WriteRule>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match commands::write_rules::upsert_write_rule(state.app.clone(), rule) {
        Ok(_) => Json(write_rules_mutation_response(&state.app)).into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_write_rule_delete(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<WriteRuleDeleteApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    let id = match required_trimmed(request.id, "id") {
        Ok(value) => value,
        Err(error) => return api_error(StatusCode::BAD_REQUEST, error),
    };
    match commands::write_rules::delete_write_rule(state.app.clone(), id) {
        Ok(()) => Json(write_rules_mutation_response(&state.app)).into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_write_rule_preview(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<WriteRulePreviewApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    let rule_id = match required_trimmed(request.rule_id, "rule_id") {
        Ok(value) => value,
        Err(error) => return api_error(StatusCode::BAD_REQUEST, error),
    };
    match commands::write_rules::preview_write_rule_text(state.app, rule_id, request.text).await {
        Ok(result) => Json(result).into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_write_rules_reorder(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<WriteRuleReorderApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match commands::write_rules::reorder_write_rules(state.app.clone(), request.ordered_ids) {
        Ok(()) => Json(write_rules_mutation_response(&state.app)).into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_write_rule_test_resolve(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<WriteRuleResolveApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match commands::write_rules::test_resolve_write_rule(
        state.app,
        request.bundle_id,
        request.app_name,
        request.url,
    ) {
        Ok(resolved) => Json(resolved).into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_write_rules_enabled(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<WriteRulesEnabledApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match apply_setting_updates(
        &state.app,
        vec![SettingUpdate::WriteRulesEnabledOverride(request.enabled)],
    )
    .await
    {
        Ok(_) => Json(write_rules_mutation_response(&state.app)).into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_write_rules_url_capture_enabled(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<WriteRulesUrlCaptureApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match apply_setting_updates(
        &state.app,
        vec![SettingUpdate::WriteRulesUrlCaptureEnabled(request.enabled)],
    )
    .await
    {
        Ok(_) => Json(write_rules_mutation_response(&state.app)).into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_refine_preview(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<RefinePreviewApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }
    let text = request.text.trim();
    if text.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "Text is required.");
    }
    if text.chars().count() > 40_000 {
        return api_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Text is too large for refine preview.",
        );
    }

    match crate::actions::preview_post_process(
        &state.app,
        text,
        request.app_bundle_id_override.as_deref(),
    )
    .await
    {
        Ok(result) => Json(result).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_reader_documents(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match commands::reader::list_reader_documents(state.app).await {
        Ok(documents) => Json(documents).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_reader_document(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<ReaderDocumentApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }
    let source_path = request.source_path.trim();
    if source_path.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "Reader source_path is required.");
    }

    match commands::reader::open_reader_document(state.app, source_path.to_string()).await {
        Ok(document) => Json(document).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_reader_export_audio(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<ReaderExportAudioApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }
    let source_path = request.source_path.trim();
    if source_path.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "Reader source_path is required.");
    }

    let format = normalize_reader_export_format(request.format.as_deref());
    let output_path = match request
        .output_path
        .clone()
        .filter(|path| !path.trim().is_empty())
    {
        Some(path) => path,
        None => match default_reader_export_path(&state.app, source_path, &format) {
            Ok(path) => path,
            Err(error) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
        },
    };

    let document =
        match commands::reader::open_reader_document(state.app.clone(), source_path.to_string())
            .await
        {
            Ok(document) => document,
            Err(error) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
        };
    let chapters = match build_reader_api_chapters(&document.document, &request) {
        Ok(chapters) => chapters,
        Err(error) => return api_error(StatusCode::BAD_REQUEST, error),
    };
    let unit_count = chapters.iter().map(|chapter| chapter.units.len()).sum();
    let title = request
        .title
        .clone()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| Some(strip_file_extension(&document.document.name)));

    match commands::tts::export_reader_audiobook_for_document(
        state.app,
        document.handle,
        chapters,
        output_path,
        format.clone(),
        request.playback_rate,
        request.language,
        title,
        request.author,
        None,
    )
    .await
    {
        Ok(result) => {
            let response = ReaderExportAudioApiResponse {
                document_id: document.document.id,
                document_name: document.document.name,
                section_count: document.document.sections.len(),
                unit_count,
                output_path: result.output_path,
                duration_ms: result.duration_ms,
                format,
            };
            Json(response).into_response()
        }
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_reader_synthesize_unit(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<ReaderSynthesizeUnitApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    let render_scope = crate::tts::TtsRenderCancellation::for_app(&state.app);
    match commands::tts::render_reader_audio_unit(
        state.app,
        request.document,
        request.unit,
        request.playback_rate,
        request.language,
        render_scope.flag.clone(),
    )
    .await
    {
        Ok(result) => Json::<ReaderAudioUnitRender>(result).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_reader_transform(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<ReaderTransformApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match commands::reader::transform_reader_request(state.app, request.text, request.task).await {
        Ok(result) => Json(serde_json::json!({ "text": result })).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_models(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(response) = require_api_token(&state.app, &headers) {
        return *response;
    }
    handle_models_authorized(state).await
}

async fn handle_models_authorized(state: ApiState) -> axum::response::Response {
    let manager = match state.app.try_state::<Arc<TranscriptionManager>>() {
        Some(m) => m.inner().clone(),
        None => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(ErrorResponse {
                    error: "TranscriptionManager not ready".into(),
                }),
            )
                .into_response();
        }
    };
    let model_manager = match state
        .app
        .try_state::<Arc<crate::managers::model::ModelManager>>()
    {
        Some(m) => m.inner().clone(),
        None => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(ErrorResponse {
                    error: "ModelManager not ready".into(),
                }),
            )
                .into_response();
        }
    };
    let available = model_manager
        .get_available_models()
        .iter()
        .filter(|info| crate::managers::model::model_is_available(info))
        .map(|info| info.id.clone())
        .collect();
    Json(ModelsResponse {
        current: manager.get_current_model(),
        available,
    })
    .into_response()
}

async fn handle_readiness(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_api_token(&state.app, &headers) {
        return *response;
    }

    let settings = get_settings_without_secrets(&state.app);
    let loaded_model = state
        .app
        .try_state::<Arc<TranscriptionManager>>()
        .and_then(|manager| manager.get_current_model());
    let selected_model = settings.selected_model.clone();
    let gates = vec![
        ReadinessGateResponse {
            id: "stt_model",
            state: if selected_model.trim().is_empty() {
                "blocked"
            } else if loaded_model.as_deref() == Some(selected_model.as_str()) {
                "ready"
            } else {
                "warning"
            },
            detail: if selected_model.trim().is_empty() {
                "No speech model is selected.".to_string()
            } else if loaded_model.as_deref() == Some(selected_model.as_str()) {
                format!("{selected_model} is loaded.")
            } else {
                format!("{selected_model} is selected but not loaded.")
            },
        },
        ReadinessGateResponse {
            id: "paste_method",
            state: if matches!(settings.paste_method, crate::settings::PasteMethod::None) {
                "warning"
            } else {
                "ready"
            },
            detail: format!("Paste method: {:?}", settings.paste_method),
        },
        ReadinessGateResponse {
            id: "post_processing",
            state: if settings.post_process_enabled {
                "warning"
            } else {
                "ready"
            },
            detail: if settings.post_process_enabled {
                "Refine is enabled and may add post-processing latency.".to_string()
            } else {
                "Refine is disabled for the lowest-latency path.".to_string()
            },
        },
        ReadinessGateResponse {
            id: "screen_context",
            state: "ready",
            detail: if settings.screen_context_enabled {
                "Screen context is enabled.".to_string()
            } else {
                "Screen context is disabled.".to_string()
            },
        },
    ];
    let overall = if gates.iter().any(|gate| gate.state == "blocked") {
        "blocked"
    } else if gates.iter().any(|gate| gate.state == "warning") {
        "warning"
    } else {
        "ready"
    };

    Json(ReadinessResponse {
        overall,
        gates,
        updated_at_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis())
            .unwrap_or_default(),
    })
    .into_response()
}

async fn handle_voices(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_api_token(&state.app, &headers) {
        return *response;
    }
    let Some(manager) = state.app.try_state::<Arc<TtsManager>>() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(ErrorResponse {
                error: "TTS manager is unavailable.".to_string(),
            }),
        )
            .into_response();
    };
    let manager = manager.inner().clone();
    match manager.get_available_voices().await {
        Ok(voices) => Json::<Vec<VoiceInfo>>(voices).into_response(),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error }),
        )
            .into_response(),
    }
}

async fn handle_tts_profiles(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_api_token(&state.app, &headers) {
        return *response;
    }
    match list_voice_profiles(&state.app) {
        Ok(profiles) => Json::<Vec<TtsVoiceProfileDescriptor>>(profiles).into_response(),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error }),
        )
            .into_response(),
    }
}

async fn handle_tts_presets(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_api_token(&state.app, &headers) {
        return *response;
    }

    match commands::tts::list_tts_voice_presets(state.app) {
        Ok(presets) => Json::<Vec<TtsVoicePreset>>(presets).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_tts_preset_create(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(input): Json<TtsVoicePresetInput>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match commands::tts::create_tts_voice_preset(state.app, input) {
        Ok(preset) => Json::<TtsVoicePreset>(preset).into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_tts_preset_active(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<TtsPresetActiveApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match commands::tts::set_active_tts_voice_preset(state.app, request.preset_id) {
        Ok(preset) => Json::<TtsVoicePreset>(preset).into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_voice_profile_create(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<VoiceProfileCreateApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match commands::tts::create_tts_voice_profile(
        state.app,
        request.label,
        request.description,
        request.transcript,
    ) {
        Ok(profile) => Json::<TtsVoiceProfileDescriptor>(profile).into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_voice_profile_import_sample(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<VoiceProfileImportApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }
    let app = state.app.clone();

    match commands::tts::import_tts_voice_profile_sample_impl(
        app,
        request.profile_id,
        request.source_path,
        request.transcript,
    )
    .await
    {
        Ok(profile) => Json::<TtsVoiceProfileDescriptor>(profile).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_voice_clone_synthesize(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<VoiceCloneSynthesizeApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }
    let text = request.text.trim();
    if text.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "Text is required.");
    }
    if text.chars().count() > 20_000 {
        return api_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Text is too large for voice clone synthesis.",
        );
    }
    let profile_id = request.profile_id.trim();
    if profile_id.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "profile_id is required.");
    }
    let profile = match list_voice_profiles(&state.app).and_then(|profiles| {
        profiles
            .into_iter()
            .find(|profile| profile.id == profile_id)
            .ok_or_else(|| format!("Unknown voice profile '{profile_id}'."))
    }) {
        Ok(profile) => profile,
        Err(error) => return api_error(StatusCode::BAD_REQUEST, error),
    };
    let Some(manager) = state.app.try_state::<Arc<TtsManager>>() else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "TTS manager is unavailable.",
        );
    };

    let settings = get_settings(&state.app);
    let mut preset = if request.provider_id.is_some() || request.model_id.is_some() {
        TtsVoicePreset {
            id: format!("local-api-clone-{}", Uuid::new_v4()),
            label: request
                .label
                .clone()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| profile.label.clone()),
            provider_id: request
                .provider_id
                .clone()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| {
                    non_empty_or_default(settings.tts_provider_id(), "mlx_kitten_tts")
                }),
            model_id: request
                .model_id
                .clone()
                .filter(|value| !value.trim().is_empty())
                .or_else(|| settings.tts_model_id().map(str::to_owned))
                .unwrap_or_else(|| "kitten-tts-nano-0.8".to_string()),
            voice_id: request
                .voice_id
                .clone()
                .filter(|value| !value.trim().is_empty()),
            voice_profile_id: Some(profile.id.clone()),
            voice_label_snapshot: Some(profile.label.clone()),
            locale_snapshot: request
                .locale
                .clone()
                .filter(|value| !value.trim().is_empty()),
            tuning: request.tuning.unwrap_or_else(default_tts_tuning),
        }
    } else {
        let mut preset = settings
            .active_tts_preset()
            .cloned()
            .unwrap_or_else(|| default_tts_preset(&settings, None));
        preset.id = format!("local-api-clone-{}", Uuid::new_v4());
        preset.label = request
            .label
            .clone()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| profile.label.clone());
        preset.voice_profile_id = Some(profile.id.clone());
        preset.voice_label_snapshot = Some(profile.label.clone());
        if let Some(voice_id) = request
            .voice_id
            .clone()
            .filter(|value| !value.trim().is_empty())
        {
            preset.voice_id = Some(voice_id);
        }
        if let Some(locale) = request
            .locale
            .clone()
            .filter(|value| !value.trim().is_empty())
        {
            preset.locale_snapshot = Some(locale);
        }
        if let Some(tuning) = request.tuning {
            preset.tuning = tuning;
        }
        preset
    };
    sanitize_tts_preset_for_api(&mut preset);

    let render_request = SpeakRequest {
        text: text.to_string(),
        locale: preset.locale_snapshot.clone(),
        preferred_voice_id: preset.voice_id.clone(),
        preset_id: None,
        inline_preset: Some(preset),
        trigger: Some("local_api_voice_clone".to_string()),
        remember_last_output: false,
    };
    let manager = Arc::clone(&*manager);
    let render_scope = crate::tts::TtsRenderCancellation::for_app(&state.app);
    let render_cancel = render_scope.flag.clone();
    match run_background("http-api-voice-clone-synthesize", move || async move {
        manager
            .synthesize_to_temp_files(render_request, render_cancel, None)
            .await
    })
    .await
    {
        Ok(paths) => Json(TtsSynthesizeApiResponse {
            status: "ok",
            output_paths: paths
                .into_paths()
                .into_iter()
                .map(|path| path.display().to_string())
                .collect(),
        })
        .into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_voice_changer_convert(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<VoiceChangerConvertApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }

    match commands::tts::convert_voice_sample(
        state.app,
        request.source_path,
        request.profile_id,
        request.tau,
        request.provider_id,
        request.model_id,
    )
    .await
    {
        Ok(result) => Json::<VoiceChangerResult>(result).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_speak(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<SpeakApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_api_token(&state.app, &headers) {
        return *response;
    }
    let text = request.text.trim();
    if text.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(ErrorResponse {
                error: "Text is required.".to_string(),
            }),
        )
            .into_response();
    }
    if text.chars().count() > 20_000 {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(ErrorResponse {
                error: "Text is too large for /v1/speak.".to_string(),
            }),
        )
            .into_response();
    }
    let Some(manager) = state.app.try_state::<Arc<TtsManager>>() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(ErrorResponse {
                error: "TTS manager is unavailable.".to_string(),
            }),
        )
            .into_response();
    };
    let manager = manager.inner().clone();
    match speak_request(
        manager,
        SpeakRequest {
            text: text.to_string(),
            locale: request.locale,
            preferred_voice_id: request.preferred_voice_id,
            preset_id: request.preset_id,
            inline_preset: None,
            trigger: Some("local_api".to_string()),
            remember_last_output: request.remember_last_output.unwrap_or(false),
        },
        "http-api-speak",
    )
    .await
    {
        Ok(_) => Json(SpeakApiResponse { status: "ok" }).into_response(),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error }),
        )
            .into_response(),
    }
}

async fn handle_tts_synthesize(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<TtsSynthesizeApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_api_token(&state.app, &headers) {
        return *response;
    }
    let text = request.text.trim();
    if text.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(ErrorResponse {
                error: "Text is required.".to_string(),
            }),
        )
            .into_response();
    }
    if text.chars().count() > 20_000 {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(ErrorResponse {
                error: "Text is too large for /v1/tts/synthesize.".to_string(),
            }),
        )
            .into_response();
    }

    let Some(manager) = state.app.try_state::<Arc<TtsManager>>() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(ErrorResponse {
                error: "TTS manager is unavailable.".to_string(),
            }),
        )
            .into_response();
    };

    let inline_preset = match request.inline_preset {
        Some(input) => match preset_from_input(input, None) {
            Ok(preset) => Some(preset),
            Err(error) => {
                return (StatusCode::BAD_REQUEST, Json(ErrorResponse { error })).into_response();
            }
        },
        None => None,
    };

    let render_scope = crate::tts::TtsRenderCancellation::for_app(&state.app);
    let stop_flag = render_scope.flag.clone();
    let render_request = SpeakRequest {
        text: text.to_string(),
        locale: request.locale,
        preferred_voice_id: request.preferred_voice_id,
        preset_id: request.preset_id,
        inline_preset,
        trigger: Some("local_api_tts_synthesize".to_string()),
        remember_last_output: false,
    };

    let manager = Arc::clone(&*manager);
    match run_background("http-api-tts-synthesize", move || async move {
        manager
            .synthesize_to_temp_files(render_request, stop_flag, None)
            .await
    })
    .await
    {
        Ok(paths) => Json(TtsSynthesizeApiResponse {
            status: "ok",
            output_paths: paths
                .into_paths()
                .into_iter()
                .map(|path| path.display().to_string())
                .collect(),
        })
        .into_response(),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error }),
        )
            .into_response(),
    }
}

async fn handle_creative_audio_models(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_api_token(&state.app, &headers) {
        return *response;
    }
    match get_creative_audio_model_catalog(state.app) {
        Ok(catalog) => Json::<CreativeAudioModelCatalog>(catalog).into_response(),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error }),
        )
            .into_response(),
    }
}

async fn handle_creative_audio_download(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<CreativeAudioDownloadApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_api_token(&state.app, &headers) {
        return *response;
    }
    match download_creative_audio_model(state.app, request.model_id).await {
        Ok(model) => Json::<CreativeAudioModelDescriptor>(model).into_response(),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error }),
        )
            .into_response(),
    }
}

async fn handle_creative_audio_generate(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(request): Json<CreativeAudioGenerateApiRequest>,
) -> axum::response::Response {
    if let Err(response) = require_api_token(&state.app, &headers) {
        return *response;
    }
    let prompt = request.prompt.trim();
    if prompt.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(ErrorResponse {
                error: "Prompt is required.".to_string(),
            }),
        )
            .into_response();
    }
    if prompt.chars().count() > 4_000 {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(ErrorResponse {
                error: "Prompt is too large for /v1/creative-audio/generate.".to_string(),
            }),
        )
            .into_response();
    }

    let generate_request = GenerateStorySoundRequest {
        render_id: request
            .render_id
            .filter(|id| !id.trim().is_empty())
            .unwrap_or_else(|| Uuid::new_v4().to_string()),
        project_id: request.project_id,
        title: request
            .title
            .unwrap_or_else(|| "Creative Audio Benchmark".to_string()),
        prompt: prompt.to_string(),
        model_id: request.model_id,
        mode: request.mode,
        duration_seconds: request.duration_seconds,
        seed: request.seed,
    };

    match generate_story_sound(state.app, generate_request).await {
        Ok(item) => Json::<StoryAudioItem>(item).into_response(),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse { error }),
        )
            .into_response(),
    }
}

async fn handle_story_audio(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_api_token(&state.app, &headers) {
        return *response;
    }

    match commands::story_studio::list_story_audio(state.app) {
        Ok(items) => Json::<Vec<StoryAudioItem>>(items).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_story_jobs(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(response) = require_api_token(&state.app, &headers) {
        return *response;
    }

    match commands::story_studio::list_story_render_jobs() {
        Ok(jobs) => Json(jobs).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_story_render(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(mut request): Json<StoryRenderRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }
    if request.render_id.trim().is_empty() {
        request.render_id = Uuid::new_v4().to_string();
    }

    match render_story_audio(state.app, request).await {
        Ok(result) => Json::<StoryRenderEnqueueResult>(result).into_response(),
        Err(error) => api_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn handle_story_render_sync(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    Json(mut request): Json<StoryRenderRequest>,
) -> axum::response::Response {
    if let Err(response) = require_authorized(&state.app, &headers) {
        return *response;
    }
    if request.render_id.trim().is_empty() {
        request.render_id = Uuid::new_v4().to_string();
    }

    match render_story_audio_now(state.app, request).await {
        Ok(result) => Json::<StoryRenderResult>(result).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn handle_transcribe(
    AxumState(state): AxumState<ApiState>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> impl IntoResponse {
    if let Err(response) = require_api_token(&state.app, &headers) {
        return *response;
    }

    // Pull the first file field — `file=@audio.wav` matches the way
    // the CLI and most clients (curl, Raycast, Python requests) post
    // audio.
    let mut audio_bytes: Option<Vec<u8>> = None;
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(err) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(ErrorResponse {
                        error: format!("invalid multipart upload: {}", err),
                    }),
                )
                    .into_response();
            }
        };

        if field.name() != Some("file") {
            continue;
        }

        match field.bytes().await {
            Ok(bytes) => {
                audio_bytes = Some(bytes.to_vec());
                break;
            }
            Err(err) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(ErrorResponse {
                        error: format!("failed to read file field: {}", err),
                    }),
                )
                    .into_response();
            }
        }
    }

    let Some(bytes) = audio_bytes else {
        return (
            StatusCode::BAD_REQUEST,
            Json(ErrorResponse {
                error: "missing 'file' multipart field".into(),
            }),
        )
            .into_response();
    };

    // Decode WAV → 16 kHz mono f32. We currently only accept WAV uploads
    // here to keep the route ffmpeg-free; clients that want to send mp3
    // can transcode locally first. We can extend later if needed.
    let samples = match decode_wav_bytes(&bytes) {
        Ok(s) => s,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(ErrorResponse {
                    error: format!("could not decode WAV upload: {}", err),
                }),
            )
                .into_response();
        }
    };

    let settings = get_settings(&state.app);
    let scope = crate::cancellation::CancellationScope::default();
    let cancellation = scope.token();
    let manager = match crate::managers::background_transcription(&state.app) {
        Some(m) => m,
        None => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(ErrorResponse {
                    error: "TranscriptionManager not ready".into(),
                }),
            )
                .into_response();
        }
    };

    let result = tokio::task::spawn_blocking(move || {
        manager.transcribe_with_segments_and_settings(
            Arc::new(samples),
            settings,
            crate::managers::TranscriptionTextPolicy::Dictation,
            &cancellation,
        )
    })
    .await;

    match result {
        Ok(Ok((text, segments))) => Json(TranscribeResponse { text, segments }).into_response(),
        Ok(Err(err)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: err.to_string(),
            }),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: format!("task join: {}", err),
            }),
        )
            .into_response(),
    }
}

const READER_API_MAX_UNIT_CHARS: usize = 480;

fn normalize_reader_export_format(format: Option<&str>) -> String {
    match format
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("wav")
        .to_ascii_lowercase()
        .as_str()
    {
        "mp3" => "mp3".to_string(),
        "m4b" => "m4b".to_string(),
        _ => "wav".to_string(),
    }
}

fn default_reader_export_path(
    app: &AppHandle,
    source_path: &str,
    format: &str,
) -> Result<String, String> {
    let app_data_dir = crate::portable::app_data_dir(app)
        .map_err(|err| format!("Failed to resolve app data directory: {err}"))?;
    let dir = app_data_dir.join("local-api").join("reader-exports");
    std::fs::create_dir_all(&dir)
        .map_err(|err| format!("Failed to create Reader API export directory: {err}"))?;
    let stem = Path::new(source_path)
        .file_stem()
        .and_then(|value| value.to_str())
        .map(sanitize_api_file_stem)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "reader-export".to_string());
    Ok(dir
        .join(format!("{stem}-{}.{}", Uuid::new_v4(), format))
        .to_string_lossy()
        .to_string())
}

fn sanitize_api_file_stem(value: &str) -> String {
    value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                ch
            } else {
                '-'
            }
        })
        .collect::<String>()
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

fn strip_file_extension(name: &str) -> String {
    Path::new(name)
        .file_stem()
        .and_then(|value| value.to_str())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(name)
        .to_string()
}

fn build_reader_api_chapters(
    document: &commands::reader::ReaderDocument,
    request: &ReaderExportAudioApiRequest,
) -> Result<Vec<ReaderAudiobookChapter>, String> {
    let default_preset_id = normalize_optional_api_string(request.default_preset_id.clone());
    let mut disabled_sections = HashSet::new();
    let mut preset_by_section: HashMap<usize, Option<String>> = HashMap::new();
    for voice in request.section_voices.as_deref().unwrap_or(&[]) {
        if voice.enabled == Some(false) {
            disabled_sections.insert(voice.section_index);
            continue;
        }
        preset_by_section.insert(
            voice.section_index,
            normalize_optional_api_string(voice.preset_id.clone()),
        );
    }

    let mut chapters = Vec::new();
    let max_units = request.max_units.unwrap_or(usize::MAX);
    if max_units == 0 {
        return Err("max_units must be greater than zero.".to_string());
    }
    let mut total_units = 0usize;
    for section in &document.sections {
        if disabled_sections.contains(&section.index) {
            continue;
        }
        let preset_id = preset_by_section
            .get(&section.index)
            .cloned()
            .flatten()
            .or_else(|| default_preset_id.clone());
        let mut units = Vec::new();
        for chunk in reader_section_chunks(&section.text) {
            if total_units >= max_units {
                break;
            }
            units.push(ReaderAudioCacheUnit {
                id: format!(
                    "s{}-p{}-c{}",
                    section.index, chunk.paragraph_index, chunk.chunk_index
                ),
                text: chunk.text,
                preset_id: preset_id.clone(),
            });
            total_units += 1;
        }
        if !units.is_empty() {
            chapters.push(ReaderAudiobookChapter {
                title: if section.title.trim().is_empty() {
                    format!("Section {}", section.index + 1)
                } else {
                    section.title.clone()
                },
                units,
            });
        }
        if total_units >= max_units {
            break;
        }
    }

    if chapters.is_empty() {
        return Err("Reader document produced no speakable sections.".to_string());
    }
    Ok(chapters)
}

struct ReaderApiChunk {
    paragraph_index: usize,
    chunk_index: usize,
    text: String,
}

fn reader_section_chunks(text: &str) -> Vec<ReaderApiChunk> {
    let mut out = Vec::new();
    let mut paragraph_index = 0usize;
    let mut paragraph = String::new();
    let mut flush_paragraph = |paragraph: &mut String, paragraph_index: &mut usize| {
        let chunks = reader_chunk_text(paragraph, READER_API_MAX_UNIT_CHARS);
        if !chunks.is_empty() {
            for (chunk_index, chunk) in chunks.into_iter().enumerate() {
                out.push(ReaderApiChunk {
                    paragraph_index: *paragraph_index,
                    chunk_index,
                    text: chunk,
                });
            }
            *paragraph_index += 1;
        }
        paragraph.clear();
    };

    for line in text.replace("\r\n", "\n").replace('\r', "\n").lines() {
        if line.trim().is_empty() {
            flush_paragraph(&mut paragraph, &mut paragraph_index);
            continue;
        }
        if !paragraph.is_empty() {
            paragraph.push(' ');
        }
        paragraph.push_str(line.trim());
    }
    flush_paragraph(&mut paragraph, &mut paragraph_index);
    out
}

fn reader_chunk_text(text: &str, max_len: usize) -> Vec<String> {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return Vec::new();
    }
    if normalized.chars().count() <= max_len {
        return vec![normalized];
    }

    let mut chunks = Vec::new();
    let mut current = String::new();
    for sentence in reader_split_sentences(&normalized) {
        if sentence.chars().count() > max_len {
            if !current.is_empty() {
                chunks.push(std::mem::take(&mut current));
            }
            chunks.extend(reader_hard_split(&sentence, max_len));
            continue;
        }
        let next_len = current.chars().count()
            + if current.is_empty() { 0 } else { 1 }
            + sentence.chars().count();
        if !current.is_empty() && next_len > max_len {
            chunks.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(&sentence);
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

fn reader_split_sentences(text: &str) -> Vec<String> {
    let mut sentences = Vec::new();
    let mut start = 0usize;
    for (index, ch) in text.char_indices() {
        if matches!(ch, '.' | '!' | '?' | '…') {
            let end = index + ch.len_utf8();
            let sentence = text[start..end].trim();
            if !sentence.is_empty() {
                sentences.push(sentence.to_string());
            }
            start = end;
        }
    }
    let tail = text[start..].trim();
    if !tail.is_empty() {
        sentences.push(tail.to_string());
    }
    if sentences.is_empty() {
        sentences.push(text.trim().to_string());
    }
    sentences
}

fn reader_hard_split(text: &str, max_len: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        if word.chars().count() > max_len {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            let chars = word.chars().collect::<Vec<_>>();
            for chunk in chars.chunks(max_len) {
                out.push(chunk.iter().collect());
            }
            continue;
        }
        let next_len =
            current.chars().count() + if current.is_empty() { 0 } else { 1 } + word.chars().count();
        if !current.is_empty() && next_len > max_len {
            out.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn normalize_optional_api_string(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn non_empty_or_default(value: &str, fallback: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

fn default_tts_tuning() -> TtsVoiceTuningSettings {
    TtsVoiceTuningSettings {
        tempo_rate: 1.0,
        expressiveness: 0.5,
        exaggeration: 0.5,
        randomness: 0.7,
        guidance: 0.5,
        stability: 0.5,
        repetition_penalty: 1.2,
        style_instructions: None,
        advanced_overrides: HashMap::new(),
    }
}

fn sanitize_tts_preset_for_api(preset: &mut TtsVoicePreset) {
    preset.provider_id = preset.provider_id.trim().to_string();
    preset.model_id = preset.model_id.trim().to_string();
    preset.voice_id = normalize_optional_api_string(preset.voice_id.clone());
    preset.voice_profile_id = normalize_optional_api_string(preset.voice_profile_id.clone());
    preset.voice_label_snapshot =
        normalize_optional_api_string(preset.voice_label_snapshot.clone());
    preset.locale_snapshot = normalize_optional_api_string(preset.locale_snapshot.clone());
    preset.tuning.tempo_rate = preset.tuning.tempo_rate.clamp(0.5, 2.0);
    preset.tuning.expressiveness = preset.tuning.expressiveness.clamp(0.0, 1.0);
    preset.tuning.exaggeration = preset.tuning.exaggeration.clamp(0.0, 2.0);
    preset.tuning.randomness = preset.tuning.randomness.clamp(0.0, 1.0);
    preset.tuning.guidance = preset.tuning.guidance.clamp(0.0, 1.0);
    preset.tuning.stability = preset.tuning.stability.clamp(0.0, 1.0);
    preset.tuning.repetition_penalty = preset.tuning.repetition_penalty.clamp(0.5, 3.0);
    preset.tuning.style_instructions =
        normalize_optional_api_string(preset.tuning.style_instructions.clone());
}

pub(crate) fn require_api_token(
    app: &AppHandle,
    headers: &HeaderMap,
) -> Result<(), Box<axum::response::Response>> {
    // Fast path: the token is stable for the session, so avoid re-reading
    // settings and hitting the OS credential store on every request.
    let expected = match crate::secret_store::cached_http_api_token() {
        Some(token) => token,
        None => resolve_api_token_uncached(app),
    };
    if api_token_authorized(&expected, headers) {
        return Ok(());
    }

    Err(Box::new(
        (
            StatusCode::UNAUTHORIZED,
            Json(ErrorResponse {
                error: format!("missing or invalid {API_TOKEN_HEADER}"),
            }),
        )
            .into_response(),
    ))
}

/// Cold path: read the credential store and migrate a token that still lives in
/// settings from an older build. Runs once per session (and after rotation).
fn resolve_api_token_uncached(app: &AppHandle) -> String {
    commands::http_api::resolve_http_api_token(app).unwrap_or_else(|err| {
        warn!("Local API token unavailable: {err}");
        String::new()
    })
}

fn api_token_authorized(expected: &str, headers: &HeaderMap) -> bool {
    let expected = expected.trim();
    if expected.is_empty() {
        return false;
    }

    provided_api_tokens(headers).any(|provided| tokens_match(provided, expected))
}

/// Compare in time independent of how many leading bytes match, so a caller
/// cannot recover the token byte-by-byte from response timing. Length is not
/// secret here (tokens are fixed-width), so an early length check is fine.
fn tokens_match(provided: &str, expected: &str) -> bool {
    let (provided, expected) = (provided.as_bytes(), expected.as_bytes());
    if provided.len() != expected.len() {
        return false;
    }
    provided
        .iter()
        .zip(expected.iter())
        .fold(0u8, |acc, (a, b)| acc | (a ^ b))
        == 0
}

fn provided_api_tokens(headers: &HeaderMap) -> impl Iterator<Item = &str> {
    let header_tokens = headers
        .get_all(API_TOKEN_HEADER)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .map(str::trim);

    let bearer_tokens = headers
        .get_all(axum::http::header::AUTHORIZATION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .filter_map(extract_bearer_token);

    header_tokens.chain(bearer_tokens)
}

fn extract_bearer_token(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    let (scheme, token) = trimmed.split_once(char::is_whitespace)?;
    if scheme.eq_ignore_ascii_case("Bearer") {
        let token = token.trim();
        if !token.is_empty() {
            return Some(token);
        }
    }
    None
}

pub(crate) fn decode_wav_bytes(bytes: &[u8]) -> Result<Vec<f32>, String> {
    let (mono, sample_rate) = crate::audio_toolkit::decode_wav_bytes_as_mono_f32(bytes)?;
    if sample_rate == 16_000 {
        return Ok(mono);
    }
    Ok(crate::commands::transcription::resample_linear(
        &mono,
        sample_rate,
        16_000,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn reader_synthesis_requires_the_opened_generation_string_and_rejects_legacy_ids() {
        let handle = uuid::Uuid::new_v4().to_string();
        let unit = serde_json::json!({"id":"unit", "text":"Hello", "preset_id":null});
        let request: ReaderSynthesizeUnitApiRequest =
            serde_json::from_value(serde_json::json!({"document":handle,"unit":unit})).unwrap();
        assert_eq!(request.document, handle);
        assert!(serde_json::from_value::<ReaderSynthesizeUnitApiRequest>(
            serde_json::json!({"document_id":"abc","unit":unit})
        )
        .is_err());
        assert!(serde_json::from_value::<ReaderSynthesizeUnitApiRequest>(
            serde_json::json!({"document":{"id":"abc","generation":handle},"unit":unit})
        )
        .is_err());
    }

    fn headers(values: &[(&'static str, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in values {
            headers.append(*name, HeaderValue::from_str(value).unwrap());
        }
        headers
    }

    #[test]
    fn api_token_rejects_empty_expected_token() {
        let headers = headers(&[(API_TOKEN_HEADER, "secret")]);

        assert!(!api_token_authorized("", &headers));
        assert!(!api_token_authorized("   ", &headers));
    }

    #[test]
    fn api_token_accepts_custom_header_with_trimmed_value() {
        let headers = headers(&[(API_TOKEN_HEADER, "  secret  ")]);

        assert!(api_token_authorized("secret", &headers));
    }

    #[test]
    fn api_token_accepts_authorization_bearer_case_insensitively() {
        let headers = headers(&[(axum::http::header::AUTHORIZATION.as_str(), "bearer secret")]);

        assert!(api_token_authorized("secret", &headers));
    }

    #[test]
    fn api_token_checks_authorization_when_custom_header_is_wrong() {
        let headers = headers(&[
            (API_TOKEN_HEADER, "wrong"),
            (axum::http::header::AUTHORIZATION.as_str(), "Bearer secret"),
        ]);

        assert!(api_token_authorized("secret", &headers));
    }

    #[test]
    fn api_token_rejects_missing_or_wrong_token() {
        assert!(!api_token_authorized("secret", &HeaderMap::new()));
        assert!(!api_token_authorized(
            "secret",
            &headers(&[(API_TOKEN_HEADER, "wrong")])
        ));
        assert!(!api_token_authorized(
            "secret",
            &headers(&[(axum::http::header::AUTHORIZATION.as_str(), "Basic secret")])
        ));
    }

    #[test]
    fn token_comparison_matches_only_on_exact_equality() {
        assert!(tokens_match("secret", "secret"));
        // Length mismatch and prefix matches must both fail: the fold-based
        // compare has to keep behaving like a normal equality check.
        assert!(!tokens_match("secre", "secret"));
        assert!(!tokens_match("secrett", "secret"));
        assert!(!tokens_match("Secret", "secret"));
        assert!(!tokens_match("", "secret"));
        assert!(tokens_match("", ""));
    }

    #[test]
    fn api_dictation_binding_defaults_and_rejects_unknown_values() {
        assert_eq!(
            normalize_api_binding_id(None).unwrap(),
            "transcribe".to_string()
        );
        assert_eq!(
            normalize_api_binding_id(Some(" transcribe_with_post_process ")).unwrap(),
            "transcribe_with_post_process".to_string()
        );
        assert!(normalize_api_binding_id(Some("delete_history")).is_err());
    }

    #[test]
    fn api_settings_patch_accepts_raw_or_wrapped_update_objects() {
        let raw = parse_setting_updates(serde_json::json!({ "audio_feedback": true })).unwrap();
        assert!(matches!(&raw[..], [SettingUpdate::AudioFeedback(true)]));
        let wrapped =
            parse_setting_updates(serde_json::json!({ "updates": { "push_to_talk": false } }))
                .unwrap();
        assert!(matches!(&wrapped[..], [SettingUpdate::PushToTalk(false)]));
        assert!(parse_setting_updates(serde_json::json!(["audio_feedback"])).is_err());
        assert!(parse_setting_updates(serde_json::json!({ "updates": [] })).is_err());
        assert!(parse_setting_updates(serde_json::json!({})).is_err());
        assert!(parse_setting_updates(serde_json::json!({ "paste_method": "telepathy" })).is_err());
        assert!(parse_setting_updates(serde_json::json!({ "audio_feedback": "loud" })).is_err());
    }

    #[test]
    fn api_settings_patch_keeps_protected_routes_and_rejects_unknown_keys() {
        for (key, route) in [
            ("bindings", "/v1/settings/shortcut"),
            ("keyboard_implementation", "/v1/settings/command"),
            ("selected_model", "/v1/models/stt/select"),
            ("translation_model_ids", "/v1/settings/command"),
            ("post_process_models", "/v1/settings/command"),
            ("post_process_api_key_status", "protected"),
            ("write_rules", "/v1/write-rules"),
        ] {
            let body = serde_json::Map::from_iter([(key.to_string(), Value::Null)]);
            let error = parse_setting_updates(Value::Object(body)).unwrap_err();
            assert!(error.contains(route), "{key}: {error}");
        }
        let error =
            parse_setting_updates(serde_json::json!({ "not_a_setting": true })).unwrap_err();
        assert!(error.contains("Unknown setting field"), "{error}");
    }

    #[test]
    fn api_settings_preserves_every_published_patchable_field() {
        let contract: Value =
            serde_json::from_str(include_str!("../../../tests/contracts/http-api.v1.json"))
                .unwrap();
        let defaults = serde_json::to_value(crate::settings::get_default_settings()).unwrap();
        let actual: Vec<_> = defaults
            .as_object()
            .unwrap()
            .keys()
            .filter(|key| protected_settings_route(key).is_none())
            .cloned()
            .collect();
        let expected: Vec<String> = serde_json::from_value(contract["patchable"].clone()).unwrap();
        assert_eq!(actual, expected);
        for key in actual {
            let updates = parse_setting_updates(serde_json::json!({ key.clone(): defaults[&key] }))
                .unwrap_or_else(|error| panic!("{key}: {error}"));
            assert_eq!(updates[0].key(), key);
        }
        let empty_prompt =
            parse_setting_updates(serde_json::json!({ "post_process_selected_prompt_id": null }))
                .unwrap();
        assert!(matches!(
            &empty_prompt[..],
            [SettingUpdate::PostProcessSelectedPromptId(None)]
        ));
    }

    #[test]
    fn published_settings_and_audio_request_shapes_are_accepted() {
        let command: SettingsCommandApiRequest =
            serde_json::from_value(serde_json::json!({ "key": "app_theme", "value": "dark" }))
                .unwrap();
        assert_eq!(command.key, "app_theme");
        let audio: AudioDeviceSelectionApiRequest =
            serde_json::from_value(serde_json::json!({ "device_name": "default" })).unwrap();
        assert_eq!(audio.device_name, "default");
    }

    #[test]
    fn tts_download_accepts_only_a_canonical_model_request() {
        let request: TtsDownloadApiRequest = serde_json::from_value(
            serde_json::json!({"provider_id":"supertonic","model_id":"supertonic-3"}),
        )
        .unwrap();
        assert_eq!(request.model_id, "supertonic-3");
        for value in [
            serde_json::json!({"repo_id":"Supertone/supertonic-3"}),
            serde_json::json!({"provider_id":"supertonic","model_id":"supertonic-3", "repo_id":"other/model"}),
            serde_json::json!({"model_id":"supertonic-3"}),
            serde_json::json!({}),
            serde_json::json!({"model_id":null}),
        ] {
            assert!(serde_json::from_value::<TtsDownloadApiRequest>(value).is_err());
        }
    }

    #[test]
    fn api_navigation_normalizes_aliases_and_sections() {
        let request = AppNavigateApiRequest {
            view: "story_studio".to_string(),
            section: None,
        };
        let event = normalize_navigation_request(request).unwrap();
        assert_eq!(event.view, "listen");
        assert_eq!(event.section.as_deref(), Some("story-studio"));

        let request = AppNavigateApiRequest {
            view: "listen".to_string(),
            section: Some("create-voices".to_string()),
        };
        let event = normalize_navigation_request(request).unwrap();
        assert_eq!(event.view, "listen");
        assert_eq!(event.section.as_deref(), Some("voice-design"));

        let request = AppNavigateApiRequest {
            view: "unknown".to_string(),
            section: None,
        };
        assert!(normalize_navigation_request(request).is_err());
    }

    #[test]
    fn api_phrase_key_validation_trims_and_rejects_empty_fields() {
        let snippet = normalize_phrase_key(
            Some(" custom ".to_string()),
            " trigger ".to_string(),
            " expansion ".to_string(),
            Some(false),
        )
        .unwrap();
        assert_eq!(snippet.id, "custom");
        assert_eq!(snippet.trigger, "trigger");
        assert_eq!(snippet.expansion, "expansion");
        assert!(!snippet.enabled);

        assert!(normalize_phrase_key(
            Some("id".to_string()),
            " ".to_string(),
            "expansion".to_string(),
            None,
        )
        .is_err());
    }

    #[test]
    fn reader_api_builds_section_chapters_with_voice_overrides() {
        let document = commands::reader::ReaderDocument {
            id: "doc-1".to_string(),
            path: "/tmp/example.pdf".to_string(),
            name: "example.pdf".to_string(),
            kind: commands::reader::ReaderDocumentKind::Pdf,
            size_bytes: 42,
            source_modified_ms: None,
            word_count: 10,
            page_count: 1,
            extraction_engine: "test".to_string(),
            thumbnail_data_url: None,
            text: String::new(),
            pages: Vec::new(),
            sections: vec![
                commands::reader::ReaderDocumentSection {
                    index: 0,
                    title: "Narrator".to_string(),
                    text: "First sentence. Second sentence.".to_string(),
                },
                commands::reader::ReaderDocumentSection {
                    index: 1,
                    title: "Skipped".to_string(),
                    text: "This should not be included.".to_string(),
                },
            ],
        };
        let request = ReaderExportAudioApiRequest {
            source_path: document.path.clone(),
            output_path: None,
            format: Some("mp3".to_string()),
            playback_rate: None,
            language: None,
            title: None,
            author: None,
            default_preset_id: Some("default-preset".to_string()),
            section_voices: Some(vec![
                ReaderSectionVoiceApiRequest {
                    section_index: 0,
                    preset_id: Some("narrator-preset".to_string()),
                    enabled: None,
                },
                ReaderSectionVoiceApiRequest {
                    section_index: 1,
                    preset_id: None,
                    enabled: Some(false),
                },
            ]),
            max_units: None,
        };

        let chapters = build_reader_api_chapters(&document, &request).unwrap();

        assert_eq!(chapters.len(), 1);
        assert_eq!(chapters[0].title, "Narrator");
        assert_eq!(chapters[0].units.len(), 1);
        assert_eq!(
            chapters[0].units[0].preset_id.as_deref(),
            Some("narrator-preset")
        );
        assert_eq!(chapters[0].units[0].id, "s0-p0-c0");
    }

    #[test]
    fn reader_api_chunks_long_text_to_bounded_units() {
        let text = format!("{}.", "word ".repeat(140));
        let chunks = reader_chunk_text(&text, READER_API_MAX_UNIT_CHARS);

        assert!(chunks.len() > 1);
        assert!(chunks
            .iter()
            .all(|chunk| chunk.chars().count() <= READER_API_MAX_UNIT_CHARS));
    }
}
