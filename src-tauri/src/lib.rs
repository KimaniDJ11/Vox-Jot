#![allow(
    clippy::items_after_test_module,
    clippy::manual_c_str_literals,
    clippy::needless_update,
    clippy::redundant_locals,
    clippy::too_many_arguments,
    clippy::type_complexity,
    clippy::wrong_self_convention
)]

mod actions;
mod app_shutdown;
mod apple_intelligence;
mod artifact_download;
mod artifact_install;
#[cfg(all(target_os = "macos", not(dev)))]
mod asset_server;
mod audio_feedback;
mod audio_playback;
mod audio_policy;
pub mod audio_toolkit;
mod background;
mod browser_url;
mod cancellation;
pub mod cli;
pub mod cli_client;
mod clipboard;
pub mod commands;
pub mod context_hints;
mod correction_tracker;
mod detail_view;
mod emotion_runtime;
mod external_model_storage;
mod gemma_runtime;
mod github_release;
mod helpers;
mod higgs_runtime;
mod http_api;
mod http_transport;
mod inference_admission;
mod input;
mod lfm_audio_gguf;
mod llm_client;
mod local_llm;
#[cfg(target_os = "macos")]
mod loopback_capability;
mod managers;
pub mod markdown_export;
mod mcp;
mod media_runtime;
mod media_runtime_manifest;
mod meeting_capture;
mod mlx_diarization_runtime;
mod mlx_runtime;
mod mlx_tts_runtime;
mod model_platform;
#[cfg(any(test, not(feature = "ci-mock-transcription")))]
mod model_preparation;
mod ocr_backend;
mod ocr_models;
mod ocr_runtime;
mod ollama;
pub mod overlay;
#[cfg(any(
    not(feature = "ci-mock-transcription"),
    all(test, target_os = "macos", target_arch = "aarch64")
))]
mod owned_pcm;
mod owned_python_environment;
mod owned_speech_runtime;
mod pinned_target;
mod polyvoice_models;
mod polyvoice_runtime;
pub mod portable;
mod post_processing;
#[cfg(windows)]
mod process_tree;
mod product_architecture;
mod pyannote_runtime;
mod settings_coach;
mod text_output;
mod voice_sample;

/// Private managed helper entry, before CLI parsing/Tauri initialization.
#[cfg(target_os = "linux")]
pub fn run_private_clipboard_helper_if_requested() -> Option<i32> {
    let mut arguments = std::env::args_os().skip(1);
    (arguments.next().as_deref()
        == Some(std::ffi::OsStr::new(
            text_output::wayland_clipboard::HELPER_ARGUMENT,
        ))
        && arguments.next().is_none())
    .then(text_output::wayland_clipboard::run_helper)
}
pub use polyvoice_runtime::diagnostic_main as polyvoice_diagnostic_main;
mod refine_models;
#[cfg(not(feature = "ci-mock-transcription"))]
mod regression;
mod resilient_io;
mod screen_context;
#[cfg(target_os = "linux")]
mod screen_context_linux;
mod screen_context_ocr_backup;
#[cfg(target_os = "windows")]
mod screen_context_windows;
mod secret_store;
mod settings;
mod settings_runtime;
mod shared_model_assets;
mod shortcut;
mod sidecar;
mod signal_handle;
pub mod snippets;
pub mod speech_analysis;
pub mod spoken_edits;
mod storage_paths;
mod telemetry;
mod transcription_coordinator;
mod transcription_resources;
mod transformers_asr_runtime;
mod translation;
mod tray;
mod tray_i18n;
mod tts;
mod tts_profiles;
pub mod utils;
mod vibevoice;
mod whisperx_runtime;
mod write_rules;

/// Main settings window default / minimum size (logical pixels).
const MAIN_WINDOW_DEFAULT_W: f64 = 1200.0;
const MAIN_WINDOW_DEFAULT_H: f64 = 1020.0;
const MAIN_WINDOW_MIN_W: f64 = 940.0;
const MAIN_WINDOW_MIN_H: f64 = 760.0;
#[cfg(all(target_os = "macos", dev))]
const DEV_ASSET_ORIGIN: &str = "http://localhost:1420";
#[cfg(all(target_os = "macos", not(dev)))]
pub(crate) const MACOS_FORCE_POSTMESSAGE_IPC_SCRIPT: &str = r#"
(() => {
  const originalFetch = window.fetch;
  if (!originalFetch || originalFetch.__voxJotPostMessageIpcOnly) {
    return;
  }

  const isIpcUrl = (input) => {
    const rawUrl =
      typeof input === "string"
        ? input
        : input && typeof input === "object" && "url" in input
          ? input.url
          : "";

    return String(rawUrl).toLowerCase().startsWith("ipc:");
  };

  const patchedFetch = function patchedFetch(input, init) {
    if (isIpcUrl(input)) {
      return Promise.reject(
        new TypeError("Tauri custom-protocol IPC disabled for macOS production"),
      );
    }

    return originalFetch.apply(this, arguments);
  };

  Object.defineProperty(patchedFetch, "__voxJotPostMessageIpcOnly", {
    value: true,
  });
  Object.defineProperty(window, "fetch", {
    value: patchedFetch,
    configurable: true,
    writable: true,
  });
})();
"#;

pub use cli::CliArgs;
use specta_typescript::Typescript;
use tauri_specta::{collect_commands, Builder};

use correction_tracker::recent_input::RecentInputTracker;
use correction_tracker::store::CorrectionStore;
use correction_tracker::InsertedSpanTracker;
use env_filter::Builder as EnvFilterBuilder;
use http_api::HttpApiManager;
use managers::audio::AudioRecordingManager;
use managers::continuous_cloning::ContinuousCloningManager;
use managers::history::HistoryManager;
use managers::model::ModelManager;
use managers::transcription::TranscriptionManager;
use managers::watch_folders::WatchFolderManager;
#[cfg(target_os = "macos")]
use objc::runtime::Object;
#[cfg(target_os = "macos")]
use objc::{class, msg_send, sel, sel_impl};
use post_processing::PreviewManager;
#[cfg(unix)]
use signal_hook::consts::{SIGUSR1, SIGUSR2};
#[cfg(unix)]
use signal_hook::iterator::Signals;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
pub use transcription_coordinator::TranscriptionCoordinator;

use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Listener, Manager};
#[cfg(not(vox_jot_app_store))]
use tauri_plugin_autostart::MacosLauncher;
use tauri_plugin_log::{Builder as LogBuilder, RotationStrategy, Target, TargetKind};

use crate::detail_view::DetailViewRoutingState;
use crate::screen_context::ContextCaptureManager;
use crate::settings::get_settings;
use crate::sidecar::SidecarManager;
use crate::tts::TtsManager;

// Global atomic to store the file log level filter
// We use u8 to store the log::LevelFilter as a number
pub static FILE_LOG_LEVEL: AtomicU8 = AtomicU8::new(log::LevelFilter::Debug as u8);
static APP_SHUTDOWN: app_shutdown::AppShutdown = app_shutdown::AppShutdown::new();

/// Whether app shutdown has begun.
///
/// Long blocking waits (sidecar readiness polls, for example) check this so quit
/// isn't held up by a loop that would otherwise run to its full timeout.
pub fn app_shutdown_started() -> bool {
    APP_SHUTDOWN.is_started()
}

#[derive(Default)]
struct MainWindowVisibilityIntent {
    visible: AtomicBool,
}

fn set_main_window_visibility_intent(app: &AppHandle, visible: bool) {
    if let Some(intent) = app.try_state::<MainWindowVisibilityIntent>() {
        intent.visible.store(visible, Ordering::SeqCst);
    }
}

#[cfg(target_os = "macos")]
fn main_window_visibility_intended(app: &AppHandle) -> bool {
    app.try_state::<MainWindowVisibilityIntent>()
        .map(|intent| intent.visible.load(Ordering::SeqCst))
        .unwrap_or(false)
}

#[cfg(target_os = "macos")]
fn activate_macos_application() {
    unsafe {
        let app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
        if app.is_null() {
            log::error!("Failed to get NSApplication while showing main window");
            return;
        }

        let _: () = msg_send![app, unhide: std::ptr::null_mut::<Object>()];
        let _: () = msg_send![app, activateIgnoringOtherApps: true];

        let running_app: *mut Object = msg_send![class!(NSRunningApplication), currentApplication];
        if running_app.is_null() {
            log::error!("Failed to get NSRunningApplication while showing main window");
            return;
        }

        let _: bool = msg_send![running_app, unhide];
        let activated: bool = msg_send![running_app, activateWithOptions: 3usize];
        if !activated {
            log::debug!("NSRunningApplication did not activate while showing main window");
        }
    }
}

#[cfg(target_os = "macos")]
fn order_macos_window_front(window: &tauri::WebviewWindow) {
    match window.ns_window() {
        Ok(ns_window) if !ns_window.is_null() => unsafe {
            let ns_window = ns_window as *mut Object;
            let _: () = msg_send![ns_window, makeKeyAndOrderFront: std::ptr::null_mut::<Object>()];
            let _: () = msg_send![ns_window, orderFrontRegardless];
        },
        Ok(_) => {
            log::error!("Failed to get NSWindow while showing main window: null pointer");
        }
        Err(error) => {
            log::error!("Failed to get NSWindow while showing main window: {error}");
        }
    }
}

#[cfg(target_os = "macos")]
fn show_main_window_if_intended_after(app: &AppHandle, delay: std::time::Duration) {
    let app_handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(delay);
        let app_for_main = app_handle.clone();
        if let Err(error) = app_handle.run_on_main_thread(move || {
            if main_window_visibility_intended(&app_for_main) {
                // Already on the main thread here; call the worker directly to
                // avoid a redundant re-dispatch through show_main_window.
                show_main_window_on_main_thread(&app_for_main);
            }
        }) {
            log::error!("Failed to schedule main window show on main thread: {error}");
        }
    });
}

fn level_filter_from_u8(value: u8) -> log::LevelFilter {
    match value {
        0 => log::LevelFilter::Off,
        1 => log::LevelFilter::Error,
        2 => log::LevelFilter::Warn,
        3 => log::LevelFilter::Info,
        4 => log::LevelFilter::Debug,
        5 => log::LevelFilter::Trace,
        _ => log::LevelFilter::Trace,
    }
}

fn build_console_filter() -> env_filter::Filter {
    let mut builder = EnvFilterBuilder::new();

    match std::env::var("RUST_LOG") {
        Ok(spec) if !spec.trim().is_empty() => {
            if let Err(err) = builder.try_parse(&spec) {
                log::warn!(
                    "Ignoring invalid RUST_LOG value '{}': {}. Falling back to info-level console logging",
                    spec,
                    err
                );
                builder.filter_level(log::LevelFilter::Info);
            }
        }
        _ => {
            builder.filter_level(log::LevelFilter::Info);
        }
    }

    builder.build()
}

pub(crate) fn show_main_window(app: &AppHandle) {
    set_main_window_visibility_intent(app, true);

    // AppKit window operations (activation policy, NSApp activation, window
    // show/focus) must run on the main thread. show_main_window is called from
    // many contexts — the macOS run loop, tray handlers, single-instance, and
    // the loopback HTTP API handlers (Tokio worker threads) — so always marshal
    // the work onto the main thread. run_on_main_thread is safe to call from the
    // main thread too: it schedules the closure on the next event-loop tick.
    let app_handle = app.clone();
    if let Err(error) = app.run_on_main_thread(move || {
        show_main_window_on_main_thread(&app_handle);
    }) {
        log::error!("Failed to dispatch show_main_window to the main thread: {error}");
    }
}

fn show_main_window_on_main_thread(app: &AppHandle) {
    if let Some(main_window) = app.get_webview_window("main") {
        log::info!("Showing main window");

        #[cfg(target_os = "macos")]
        {
            if let Err(e) = app.set_activation_policy(tauri::ActivationPolicy::Regular) {
                log::error!("Failed to set activation policy to Regular: {}", e);
            }
            if let Err(e) = app.show() {
                log::error!("Failed to show application: {}", e);
            }
            activate_macos_application();
        }
        if let Err(e) = main_window.unminimize() {
            log::error!("Failed to unminimize webview window: {}", e);
        }
        if let Err(e) = main_window.show() {
            log::error!("Failed to show webview window: {}", e);
        }
        #[cfg(target_os = "macos")]
        {
            order_macos_window_front(&main_window);
        }
        if let Err(e) = main_window.set_focus() {
            log::error!("Failed to focus webview window: {}", e);
        }
        #[cfg(target_os = "macos")]
        {
            activate_macos_application();
        }
        return;
    }

    let webview_labels = app.webview_windows().keys().cloned().collect::<Vec<_>>();
    log::error!(
        "Main window not found. Webview labels: {:?}",
        webview_labels
    );
}

pub(crate) fn app_webview_url(path: impl Into<String>) -> tauri::WebviewUrl {
    let path = path.into();

    #[cfg(all(target_os = "macos", dev))]
    {
        // macOS 26 WebKit can terminate the shared web content process when a
        // new custom-scheme WebView is created during a hotkey flow. In dev,
        // load windows from Vite's localhost origin so first-use overlay
        // creation does not bounce the main app WebView.
        let asset_path = path.trim_start_matches('/');
        let url = if asset_path.is_empty() {
            DEV_ASSET_ORIGIN.to_string()
        } else {
            format!("{DEV_ASSET_ORIGIN}/{asset_path}")
        };
        tauri::WebviewUrl::External(
            url.parse()
                .expect("macOS dev localhost asset URL must be valid"),
        )
    }

    #[cfg(all(target_os = "macos", not(dev)))]
    {
        // macOS 26 WebKit can crash in WKURLSchemeHandler when Tauri's custom asset
        // scheme races resource loading, so release builds serve bundled assets locally.
        let asset_port = crate::asset_server::active_port();
        let asset_path = path.trim_start_matches('/');
        let url = if asset_path.is_empty() {
            format!("http://127.0.0.1:{asset_port}")
        } else {
            format!("http://127.0.0.1:{asset_port}/{asset_path}")
        };
        tauri::WebviewUrl::External(
            url.parse()
                .expect("production localhost asset URL must be valid"),
        )
    }

    #[cfg(not(target_os = "macos"))]
    {
        tauri::WebviewUrl::App(path.into())
    }
}

pub(crate) fn apply_webview_workarounds<'a, M>(
    builder: tauri::WebviewWindowBuilder<'a, tauri::Wry, M>,
) -> tauri::WebviewWindowBuilder<'a, tauri::Wry, M>
where
    M: tauri::Manager<tauri::Wry>,
{
    #[cfg(all(target_os = "macos", not(dev)))]
    {
        builder.initialization_script(MACOS_FORCE_POSTMESSAGE_IPC_SCRIPT)
    }

    #[cfg(not(all(target_os = "macos", not(dev))))]
    {
        builder
    }
}

fn navigate_main_window(app: &AppHandle, view: &str) {
    show_main_window(app);

    if let Err(err) = app.emit("navigate", view.to_string()) {
        log::error!("Failed to emit navigate event for '{view}': {err}");
    }
}

fn should_force_show_permissions_window(app: &AppHandle) -> bool {
    #[cfg(target_os = "windows")]
    {
        let model_manager = app.state::<Arc<ModelManager>>();
        let has_downloaded_models = model_manager
            .get_available_models()
            .iter()
            .any(managers::model::model_is_available);

        if !has_downloaded_models {
            return false;
        }

        let status = commands::audio::get_windows_microphone_permission_status();
        if status.supported && status.overall_access == commands::audio::PermissionAccess::Denied {
            log::info!(
                "Windows microphone permissions are denied; forcing main window visible for onboarding"
            );
            return true;
        }
    }

    #[cfg(not(target_os = "windows"))]
    let _ = app;

    false
}

fn warm_selected_stt_engine(
    app_handle: &AppHandle,
    model_manager: &Arc<ModelManager>,
    transcription_manager: &Arc<TranscriptionManager>,
) {
    let settings = settings::get_settings(app_handle);
    let selected_model = settings.selected_model.trim();
    if selected_model.is_empty() {
        return;
    }

    match model_manager.get_model_info(selected_model) {
        Some(model_info) if managers::model::model_is_available(&model_info) => {
            transcription_manager.preload_model(selected_model, None);
        }
        Some(_) => {
            log::debug!(
                "Skipping startup STT pre-warm because selected model '{}' is blocked or unavailable",
                selected_model
            );
        }
        None => {
            log::debug!(
                "Skipping startup STT pre-warm because selected model '{}' is unknown",
                selected_model
            );
        }
    }
}

fn replace_unavailable_startup_ollama_model(
    settings: &mut settings::AppSettings,
    expected_model: &str,
    replacement_model: &str,
) -> bool {
    if !settings.post_process_enabled
        || settings.post_process_provider_id != settings::OLLAMA_PROVIDER_ID
        || settings
            .post_process_models
            .get(settings::OLLAMA_PROVIDER_ID)
            .map(String::as_str)
            != Some(expected_model)
    {
        return false;
    }

    settings.post_process_models.insert(
        settings::OLLAMA_PROVIDER_ID.to_string(),
        replacement_model.to_string(),
    );
    if settings.selected_llm_provider_id == settings::OLLAMA_PROVIDER_ID
        && settings.selected_llm_model_id == expected_model
    {
        settings.selected_llm_model_id = replacement_model.to_string();
    }
    settings.enforce_local_privacy_mode();
    true
}

async fn maybe_warm_selected_ollama_model(app_handle: AppHandle, settings: settings::AppSettings) {
    if !settings.post_process_enabled
        || settings.post_process_provider_id != settings::OLLAMA_PROVIDER_ID
    {
        return;
    }

    let Some(provider) = settings.active_post_process_provider().cloned() else {
        return;
    };
    let Some(model) = settings
        .post_process_models
        .get(&provider.id)
        .cloned()
        .filter(|model| !model.trim().is_empty())
    else {
        return;
    };
    let mut status = ollama::get_ollama_status().await;
    if !status.installed {
        return;
    }

    if !status.running {
        log::info!("Auto-starting Ollama serve (configured as post-process provider)");
        if let Err(e) = ollama::start_ollama_serve().await {
            log::warn!("Failed to auto-start Ollama: {}", e);
            return;
        }

        for _ in 0..10 {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            status = ollama::get_ollama_status().await;
            if status.running {
                break;
            }
        }

        if !status.running {
            log::warn!("Ollama did not report ready in time for startup warm-up");
            return;
        }
    }

    let model_is_installed = status.models.iter().any(|candidate| {
        let candidate = candidate.trim();
        let model = model.trim();
        candidate.eq_ignore_ascii_case(model)
            || candidate.eq_ignore_ascii_case(&format!("{model}:latest"))
            || model.eq_ignore_ascii_case(&format!("{candidate}:latest"))
    });

    if !model_is_installed {
        let replacement_model = status.models.first().cloned().unwrap_or_default();
        let replacement_model_for_log = replacement_model.clone();
        // Startup probing awaits external I/O, so the repair applies only if
        // the user has not changed the selection in the meantime.
        let repaired = settings::update(&app_handle, |current_settings| {
            replace_unavailable_startup_ollama_model(current_settings, &model, &replacement_model)
        });
        if !repaired {
            log::debug!(
                "Skipping stale Ollama startup repair for '{}' because settings changed",
                model
            );
            return;
        }

        if status.models.is_empty() {
            log::info!(
                "Cleared unavailable Ollama model '{}' during startup warm-up because no Ollama models are installed locally",
                model
            );
        } else {
            log::info!(
                "Replaced unavailable Ollama model '{}' with installed model '{}' during startup warm-up",
                model,
                replacement_model_for_log
            );
        }
        return;
    }

    let api_key = crate::secret_store::get_post_process_api_key(&provider.id)
        .unwrap_or_else(|error| {
            log::warn!(
                "Failed to load secure warm-up API key for provider '{}': {}",
                provider.id,
                error
            );
            None
        })
        .unwrap_or_default();

    if let Err(e) = llm_client::warm_ollama_model(
        &provider,
        crate::http_transport::Access::from_privacy(settings.local_privacy_mode),
        api_key,
        &model,
    )
    .await
    {
        log::warn!("Failed to warm Ollama model '{}': {}", model, e);
    }
}

async fn maybe_warm_selected_vox_jot_local_model(app_handle: AppHandle) {
    let settings = settings::get_settings(&app_handle);
    if !settings.post_process_enabled
        || settings.post_process_provider_id != settings::VOX_JOT_LOCAL_PROVIDER_ID
        || !crate::local_llm::runtime_installed(&app_handle)
    {
        return;
    }

    // Keep startup non-blocking and let the main window settle before touching
    // external storage or loading model weights.
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    if let Err(error) = crate::local_llm::warm_selected_model(&app_handle).await {
        log::warn!("Failed to pre-warm the selected Vox Jot Local model: {error}");
    }
}

fn initialize_core_logic(app_handle: &AppHandle) -> anyhow::Result<()> {
    // Note: Enigo (keyboard/mouse simulation) is NOT initialized here.
    // The frontend is responsible for calling the `initialize_enigo` command
    // after onboarding completes. This avoids triggering permission dialogs
    // on macOS before the user is ready.

    // Initialize the managers
    let recording_manager =
        Arc::new(AudioRecordingManager::new(app_handle).map_err(|error| {
            anyhow::anyhow!("Failed to initialize recording manager: {error:#}")
        })?);
    let model_manager = Arc::new(
        ModelManager::new(app_handle)
            .map_err(|error| anyhow::anyhow!("Failed to initialize model manager: {error:#}"))?,
    );
    let transcription_manager = Arc::new(
        TranscriptionManager::new(app_handle, model_manager.clone()).map_err(|error| {
            anyhow::anyhow!("Failed to initialize transcription manager: {error:#}")
        })?,
    );
    // Background work shares each singleton adapter's owner, while native
    // file inference uses an independent engine. All views use one cached
    // routing table and idle watcher; creating a view loads no models.
    let background_transcription = Arc::new(transcription_manager.background());
    let history_manager = Arc::new(
        HistoryManager::new(app_handle)
            .map_err(|error| anyhow::anyhow!("Failed to initialize history manager: {error:#}"))?,
    );
    let tts_manager = Arc::new(TtsManager::new(app_handle));
    let continuous_cloning_manager = Arc::new(ContinuousCloningManager::new(app_handle));
    let sidecar_manager = Arc::new(SidecarManager::new(app_handle));
    let settings_coach = Arc::new(settings_coach::SettingsCoach::default());
    let voice_samples = Arc::new(voice_sample::VoiceSampleRecorder::default());
    let context_capture_manager = Arc::new(ContextCaptureManager::new(app_handle));
    let watch_folder_manager = WatchFolderManager::new(app_handle);
    let http_api_manager = HttpApiManager::new(app_handle);

    // Pre-warm the system voice cache in a background thread so the first
    // UI request returns instantly instead of spawning a subprocess.
    {
        let tts = tts_manager.clone();
        std::thread::spawn(move || {
            let _ = tts.warm_system_voice_cache();
        });
    }

    // Add managers to Tauri's managed state
    app_handle.manage(recording_manager.clone());
    app_handle.manage(model_manager.clone());
    app_handle.manage(transcription_manager.clone());
    app_handle.manage(crate::managers::BackgroundTranscription(
        background_transcription.clone(),
    ));
    app_handle.manage(history_manager.clone());
    app_handle.manage(Arc::new(pinned_target::PinManager::default()));
    app_handle.manage(tts_manager.clone());
    app_handle.manage(continuous_cloning_manager.clone());
    app_handle.manage(sidecar_manager.clone());
    app_handle.manage(settings_coach);
    app_handle.manage(voice_samples);
    app_handle.manage(context_capture_manager.clone());
    app_handle.manage(watch_folder_manager.clone());
    app_handle.manage(http_api_manager.clone());
    app_handle.manage(DetailViewRoutingState::default());
    app_handle.manage(meeting_capture::MeetingCaptureManager::default());
    {
        let app = app_handle.clone();
        // Recovery is independent of recording startup and window creation.
        std::thread::spawn(move || {
            if let Err(error) = meeting_capture::recover(&app) {
                log::warn!("Meeting recovery needs attention: {error}");
            }
        });
    }

    // The watch-folders supervisor reads `settings.watch_folders` lazily
    // when its config_version bumps. We bump it once at startup so it
    // picks up any folders persisted from a previous session, and again
    // on every `settings-changed` event so the UI's Add/Remove
    // operations take effect without needing a restart.
    watch_folder_manager.reload_from_settings();
    {
        let watch_clone = watch_folder_manager.clone();
        let http_api_clone = http_api_manager.clone();
        let app_for_listener = app_handle.clone();
        app_handle.listen("settings-changed", move |_| {
            watch_clone.reload_from_settings();
            // The HTTP API toggle lives in settings; sync the running
            // server with the current setting whenever the user flips it.
            let http_api = http_api_clone.clone();
            let app = app_for_listener.clone();
            tauri::async_runtime::spawn(async move {
                let s = settings::get_settings(&app);
                if s.http_api_enabled {
                    http_api.start(s.http_api_port).await;
                } else {
                    http_api.stop().await;
                }
            });
        });
    }

    // Honor the saved http_api_enabled preference at boot.
    {
        let http_api = http_api_manager.clone();
        let startup_settings = settings::get_settings(app_handle);
        if startup_settings.http_api_enabled {
            tauri::async_runtime::spawn(async move {
                http_api.start(startup_settings.http_api_port).await;
            });
        }
    }

    warm_selected_stt_engine(app_handle, &model_manager, &transcription_manager);

    crate::external_model_storage::start_watcher(app_handle);

    // Note: Shortcuts are NOT initialized here.
    // The frontend is responsible for calling the `initialize_shortcuts` command
    // after permissions are confirmed (on macOS) or after onboarding completes.
    // This matches the pattern used for Enigo initialization.

    // Set up signal handlers for toggling transcription. These power optional
    // CLI remote-control (SIGUSR1/SIGUSR2); if registration fails (e.g. a
    // restrictive sandbox) we degrade gracefully rather than crash on launch.
    #[cfg(unix)]
    match Signals::new([SIGUSR1, SIGUSR2]) {
        Ok(signals) => {
            let signal_handler = signal_handle::setup_signal_handler(app_handle.clone(), signals);
            app_handle.manage(signal_handler);
        }
        Err(error) => {
            log::warn!(
                "Failed to register SIGUSR1/SIGUSR2 handlers; CLI signal remote control disabled: {error}"
            );
        }
    }

    // Apply macOS Accessory policy if starting hidden and tray is available.
    // If the tray icon is disabled, keep the dock icon so the user can reopen.
    #[cfg(target_os = "macos")]
    {
        let settings = settings::get_settings(app_handle);
        if settings.start_hidden && settings.show_tray_icon {
            let _ = app_handle.set_activation_policy(tauri::ActivationPolicy::Accessory);
        }
    }
    // Get the current theme to set the appropriate initial icon
    let initial_theme = tray::get_current_theme(app_handle);

    // Choose the appropriate initial icon based on theme
    let initial_icon_path = tray::get_icon_path(initial_theme, tray::TrayIconState::Idle);

    let tray_builder = TrayIconBuilder::new()
        .show_menu_on_left_click(true)
        .icon_as_template(true);
    let tray_builder = if let Some(initial_icon) =
        tray::load_tray_icon(app_handle, initial_theme, tray::TrayIconState::Idle)
    {
        tray_builder.icon(initial_icon)
    } else {
        log::warn!(
            "Failed to load initial tray icon '{}'; building tray without a custom icon",
            initial_icon_path
        );
        tray_builder
    };

    match tray_builder
        .on_menu_event(|app, event| match event.id.as_ref() {
            "settings" => {
                navigate_main_window(app, "settings");
            }
            "navigate_settings" => {
                navigate_main_window(app, "settings");
            }
            "check_updates" => {
                #[cfg(not(vox_jot_app_store))]
                {
                    let settings = settings::get_settings(app);
                    if settings.update_checks_enabled {
                        show_main_window(app);
                        let _ = app.emit("check-for-updates", ());
                    }
                }
            }
            "copy_last_transcript" => {
                tray::copy_last_transcript(app);
            }
            "speak_selected" => {
                tauri::async_runtime::spawn(crate::actions::run_speak_selection(app.clone()));
            }
            "unload_model" => {
                let transcription_manager = app.state::<Arc<TranscriptionManager>>();
                if !transcription_manager.is_model_loaded() {
                    log::warn!("No model is currently loaded.");
                    return;
                }
                let manager = transcription_manager.inner().clone();
                tauri::async_runtime::spawn(async move {
                    match managers::mutate_transcription_model(
                        manager,
                        managers::TranscriptionModelMutation::Unload,
                        None,
                    )
                    .await
                    {
                        Ok(()) => log::info!("Model unloaded via tray."),
                        Err(error) => log::error!("Failed to unload model via tray: {error}"),
                    }
                });
            }
            "navigate_dictate" => {
                navigate_main_window(app, "dictate");
            }
            "navigate_refine" => {
                navigate_main_window(app, "refine");
            }
            "navigate_listen" => {
                navigate_main_window(app, "listen");
            }
            "start_recording" => {
                signal_handle::send_transcription_input(app, "transcribe", "Tray");
            }
            "stop_meeting" => {
                meeting_capture::stop_active(app);
            }
            "clear_pin" => {
                app.state::<Arc<pinned_target::PinManager>>().clear(app);
            }
            "cancel" => {
                use crate::utils::cancel_current_operation;

                // Use centralized cancellation that handles all operations
                cancel_current_operation(app);
            }
            "quit" => {
                app.exit(0);
            }
            _ => {}
        })
        .build(app_handle)
    {
        Ok(tray) => {
            app_handle.manage(tray);
        }
        Err(error) => {
            log::warn!("Failed to create tray icon; continuing without tray: {error}");
        }
    }

    // Initialize tray menu with idle state
    utils::update_tray_menu(app_handle, &utils::TrayIconState::Idle, None);

    // Apply show_tray_icon setting
    let settings = settings::get_settings(app_handle);
    if !settings.show_tray_icon {
        tray::set_tray_visibility(app_handle, false);
    }

    // Refresh tray menu when model state changes
    let app_handle_for_listener = app_handle.clone();
    app_handle.listen("model-state-changed", move |_| {
        tray::refresh_current_menu(&app_handle_for_listener);
    });

    let settings = settings::get_settings(app_handle);

    if let Err(error) = settings_runtime::apply_autostart(app_handle, settings.autostart_enabled) {
        log::warn!("{error}");
    }

    // Auto-start and preload Ollama if it's the configured post-process provider.
    tauri::async_runtime::spawn(maybe_warm_selected_ollama_model(
        app_handle.clone(),
        settings,
    ));
    tauri::async_runtime::spawn(maybe_warm_selected_vox_jot_local_model(app_handle.clone()));

    Ok(())
}

fn shutdown_core_logic(app: &AppHandle) -> Result<(), String> {
    log::info!("Starting Vox Jot shutdown");
    if let Some(coach) = app.try_state::<Arc<settings_coach::SettingsCoach>>() {
        coach.shutdown();
    }
    if let Some(samples) = app.try_state::<Arc<voice_sample::VoiceSampleRecorder>>() {
        samples.close();
    }
    if let Some(tts) = app.try_state::<Arc<TtsManager>>() {
        tts.close_execution();
    }
    if let Some(policy) = app.try_state::<Arc<audio_policy::AudioPolicy>>() {
        policy.close();
    }
    if let Some(output) = app.try_state::<text_output::OutputService>() {
        output.shutdown(app);
    }
    crate::utils::cancel_current_operation(app);
    if let Some(transcription) = app.try_state::<Arc<TranscriptionManager>>() {
        transcription.close();
    }
    if let Some(file_engine) = app.try_state::<crate::managers::BackgroundTranscription>() {
        file_engine.0.close();
    }
    let media_cleanup = app
        .try_state::<Arc<media_runtime::MediaRuntime>>()
        .map_or(Ok(()), |media| media.shutdown());

    if let Some(watch_folders) = app.try_state::<Arc<WatchFolderManager>>() {
        watch_folders.shutdown();
    }

    if let Some(http_api) = app.try_state::<Arc<HttpApiManager>>() {
        let http_api = http_api.inner().clone();
        // The shutdown worker owns this wait; native UI dispatch never waits
        // for the HTTP task lock or the engine drain.
        tauri::async_runtime::block_on(async move {
            if tokio::time::timeout(std::time::Duration::from_secs(2), http_api.stop())
                .await
                .is_err()
            {
                log::warn!("http_api: stop timed out during shutdown; continuing exit");
            }
        });
    }

    if let Some(transcription) = app.try_state::<Arc<TranscriptionManager>>() {
        transcription.shutdown();
    }

    if let Some(file_engine) = app.try_state::<crate::managers::BackgroundTranscription>() {
        file_engine.0.shutdown();
    }

    if let Some(sidecar) = app.try_state::<Arc<SidecarManager>>() {
        sidecar.stop();
    }

    crate::ocr_runtime::shared().shutdown();
    crate::local_llm::shutdown();
    let voice_cleanup = app
        .try_state::<Arc<voice_sample::VoiceSampleRecorder>>()
        .map_or(Ok(()), |samples| {
            samples.shutdown_and_drain(std::time::Duration::from_secs(5))
        });
    let coach_cleanup = app
        .try_state::<Arc<settings_coach::SettingsCoach>>()
        .map_or(Ok(()), |coach| {
            coach.shutdown_and_drain(std::time::Duration::from_secs(5))
        });
    media_cleanup?;
    voice_cleanup?;
    coach_cleanup?;
    log::info!("Finished Vox Jot shutdown");
    Ok(())
}

async fn finish_app_shutdown(app: AppHandle, attempt: app_shutdown::ShutdownAttempt<'static>) {
    use futures_util::FutureExt;

    let outcome = std::panic::AssertUnwindSafe(async {
        if meeting_capture::prepare_exit(&app) {
            for _ in 0..80 {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                if !meeting_capture::stop_active(&app) {
                    break;
                }
            }
            // Retain the existing recoverable partial-WAV policy.
        }
        let shutdown_app = app.clone();
        tauri::async_runtime::spawn_blocking(move || shutdown_core_logic(&shutdown_app))
            .await
            .map_err(|error| format!("Shutdown worker failed: {error}"))?
    })
    .catch_unwind()
    .await;

    match outcome {
        Ok(Ok(())) => {
            attempt.finish();
            let _ = app.emit("app-shutdown-changed", ());
            app.exit(0);
        }
        failure => {
            drop(attempt);
            let _ = app.emit("app-shutdown-changed", ());
            match failure {
                Ok(Err(error)) => log::error!("{error}; quit remains retryable"),
                Err(_) => log::error!("Shutdown task panicked; quit remains retryable"),
                Ok(Ok(())) => unreachable!(),
            }
            use tauri_plugin_dialog::DialogExt;
            app.dialog()
                .message("Vox Jot could not finish shutting down. Try Quit again.")
                .title("Shutdown could not finish")
                .kind(tauri_plugin_dialog::MessageDialogKind::Error)
                .show(|_| {});
        }
    }
}

#[tauri::command]
#[specta::specta]
fn get_app_shutdown_status() -> app_shutdown::ShutdownPhase {
    APP_SHUTDOWN.phase()
}

#[tauri::command]
#[specta::specta]
fn show_main_window_command(app: AppHandle) -> Result<(), String> {
    show_main_window(&app);
    Ok(())
}

pub fn create_specta_builder() -> Builder<tauri::Wry> {
    let specta_builder = Builder::<tauri::Wry>::new().commands(collect_commands![
        shortcut::change_binding,
        shortcut::reset_binding,
        shortcut::suspend_binding,
        shortcut::resume_binding,
        shortcut::change_keyboard_implementation,
        shortcut::handy_keys::start_handy_keys_recording,
        shortcut::handy_keys::stop_handy_keys_recording,
        commands::settings::get_app_settings,
        commands::settings::get_settings_snapshot,
        commands::settings::get_default_settings,
        commands::settings::update_setting,
        commands::settings::get_available_typing_tools,
        commands::settings::test_markdown_export_write,
        commands::post_process::set_post_process_base_url,
        commands::post_process::set_post_process_api_key,
        commands::post_process::set_post_process_model,
        commands::post_process::set_translation_model,
        commands::post_process::fetch_post_process_models,
        commands::post_process::add_post_process_prompt,
        commands::post_process::update_post_process_prompt,
        commands::post_process::delete_post_process_prompt,
        commands::snippets::import_snippets,
        commands::snippets::export_snippets,
        show_main_window_command,
        get_app_shutdown_status,
        commands::cancel_operation,
        commands::pinned_target::get_pin_state,
        commands::pinned_target::pin_field,
        commands::pinned_target::clear_pin,
        commands::pinned_target::copy_pinned_delivery,
        commands::text_output::copy_text_output,
        commands::pinned_target::get_pinned_delivery,
        commands::pinned_target::get_unsaved_pinned_deliveries,
        commands::pinned_target::get_unresolved_pinned_deliveries,
        commands::pinned_target::retry_delivery,
        commands::pinned_target::deliver_via_paste,
        commands::pinned_target::open_pinned_delivery_target,
        commands::get_app_dir_path,
        commands::get_external_model_storage_status,
        commands::pick_external_model_storage_dir,
        commands::open_external_model_storage_dir,
        commands::get_log_dir_path,
        commands::open_recordings_folder,
        commands::open_log_dir,
        commands::open_app_data_dir,
        commands::check_apple_intelligence_available,
        commands::preview_post_process_text,
        commands::resolve_post_process_preview,
        commands::debug_analyze_post_process_route,
        commands::get_screen_context_diagnostics,
        commands::get_frontmost_app_for_exclusion,
        commands::prepare_macos_permission_relaunch,
        commands::open_screen_recording_settings,
        commands::tts::tts_speak,
        commands::tts::tts_speak_reader,
        commands::tts::export_reader_audio,
        commands::tts::export_reader_audiobook,
        commands::tts::get_reader_audio_cache_status,
        commands::tts::prepare_reader_audio_cache,
        commands::tts::synthesize_reader_audio_unit,
        commands::tts::tts_stop,
        audio_policy::get_audio_policy,
        audio_policy::begin_audio_playback,
        audio_policy::end_audio_playback,
        commands::tts::get_available_tts_voices,
        commands::tts::get_tts_voices_for_selection,
        commands::tts::refresh_tts_voices,
        commands::tts::preview_tts_voice_preset,
        commands::tts::preview_tts_voice_preset_draft,
        commands::tts::prepare_sidecar_engine,
        commands::tts::get_available_tts_packs,
        commands::tts::download_tts_pack,
        commands::tts::remove_tts_pack,
        commands::tts::list_tts_voice_presets,
        commands::tts::create_tts_voice_preset,
        commands::tts::update_tts_voice_preset,
        commands::tts::delete_tts_voice_preset,
        commands::tts::set_active_tts_voice_preset,
        commands::tts::list_tts_voice_profiles,
        commands::tts::create_tts_voice_profile,
        commands::tts::import_tts_voice_profile_sample,
        commands::tts::delete_tts_voice_profile,
        commands::tts::set_active_improvement_profile,
        commands::tts::clear_profile_collected_data,
        commands::tts::convert_voice_sample,
        commands::tts::convert_voice_recording,
        commands::initialize_enigo,
        commands::initialize_shortcuts,
        commands::models::get_available_models,
        commands::models::get_model_info,
        commands::models::get_model_platform_overview,
        commands::models::download_model,
        commands::models::delete_model,
        commands::models::cancel_download,
        commands::models::set_tts_platform_selection,
        commands::models::download_tts_hf_model,
        commands::models::cancel_artifact_download,
        commands::models::set_active_model,
        commands::models::get_current_model,
        commands::models::get_transcription_model_status,
        commands::models::has_any_models_available,
        commands::audio::start_microphone_level_preview,
        commands::audio::stop_microphone_level_preview,
        commands::audio::get_windows_microphone_permission_status,
        commands::audio::open_microphone_privacy_settings,
        commands::audio::get_available_microphones,
        commands::audio::get_available_output_devices,
        commands::audio::play_test_sound,
        commands::audio::check_custom_sounds,
        commands::audio::is_recording,
        commands::transcription::get_runtime_memory_status,
        commands::transcription::clean_audio_file,
        commands::transcription::enhance_audio_file,
        commands::transcription::demucs_runtime_status,
        commands::transcription::prepare_demucs_runtime,
        commands::transcription::reveal_enhanced_audio,
        commands::denoise::denoise_runtime_status,
        commands::denoise::prepare_denoise_runtime,
        commands::denoise::cancel_denoise_runtime_setup,
        commands::transcription::transcribe_file,
        meeting_capture::get_meeting_capabilities,
        meeting_capture::request_meeting_permissions,
        meeting_capture::list_meetings,
        meeting_capture::start_meeting,
        meeting_capture::stop_meeting,
        meeting_capture::read_meeting,
        meeting_capture::transcribe_meeting,
        meeting_capture::enhance_meeting,
        meeting_capture::update_meeting_speakers,
        meeting_capture::get_meeting_templates,
        meeting_capture::summarize_meeting,
        meeting_capture::reveal_meeting,
        meeting_capture::delete_meeting,
        meeting_capture::cancel_meeting_analysis,
        commands::transcription::export_subtitles_srt,
        commands::transcription::export_subtitles_vtt,
        commands::transcription::list_watch_folders,
        commands::transcription::add_watch_folder,
        commands::transcription::list_watch_folder_files,
        commands::transcription::transcribe_watch_folder_files,
        commands::transcription::remove_watch_folder,
        commands::transcription::update_watch_folder_format,
        commands::reader::list_reader_documents,
        commands::reader::read_reader_document,
        commands::reader::remove_reader_document,
        commands::reader::reader_transform_text,
        commands::reader::render_reader_page,
        commands::speech_analysis::get_speech_analysis_catalog,
        commands::speech_analysis::set_speech_analysis_selection,
        commands::speech_analysis::download_speech_analysis_model,
        commands::speech_analysis::cancel_speech_analysis_download,
        commands::speech_analysis::delete_speech_analysis_model,
        commands::speech_analysis::get_active_speech_analysis_downloads,
        commands::speech_analysis::get_hugging_face_token_status,
        commands::speech_analysis::set_hugging_face_token,
        commands::speech_analysis::clear_hugging_face_token,
        commands::speech_analysis::open_speech_analysis_model_access_page,
        commands::write_rules::list_write_rules,
        commands::write_rules::upsert_write_rule,
        commands::write_rules::delete_write_rule,
        commands::write_rules::preview_write_rule_text,
        commands::write_rules::reorder_write_rules,
        commands::write_rules::test_resolve_write_rule,
        commands::write_rules::get_frontmost_url_for_write_rules,
        commands::http_api::set_http_api_enabled,
        commands::http_api::set_http_api_port,
        commands::http_api::get_http_api_status,
        commands::http_api::reveal_http_api_token,
        commands::http_api::rotate_http_api_token,
        commands::http_api::check_local_api_health,
        commands::history::get_history_entries,
        commands::history::get_history_entries_page,
        commands::history::get_latest_history_entry,
        commands::history::toggle_history_entry_saved,
        commands::history::get_audio_file_path,
        commands::history::reveal_history_recording_in_folder,
        commands::history::retry_history_markdown_export,
        commands::history::reveal_history_markdown_export,
        commands::history::delete_history_entry,
        commands::history::update_field_snapshot,
        commands::history::update_history_entry_transcription,
        commands::history::update_history_entry_display_title,
        commands::history::update_history_entry_speaker_display_names,
        commands::history::analyze_history_entry_speakers,
        helpers::clamshell::is_laptop,
        ollama::check_ollama_status,
        ollama::install_ollama,
        ollama::pull_ollama_model,
        ollama::delete_ollama_model,
        ollama::get_recommended_ollama_models,
        ollama::start_ollama_serve,
        refine_models::get_refine_model_catalog,
        refine_models::set_refine_model_selection,
        refine_models::install_refine_model,
        refine_models::delete_refine_model,
        refine_models::get_active_refine_installs,
        refine_models::cancel_refine_model_install,
        ocr_models::get_ocr_model_catalog,
        ocr_models::import_ocr_model_from_disk,
        ocr_models::prepare_ocr_runtime,
        ocr_models::delete_ocr_model,
        ocr_models::set_ocr_model_selection,
        ocr_models::download_ocr_model,
        ocr_models::get_active_ocr_downloads,
        commands::corrections::get_corrections,
        commands::corrections::delete_correction,
        commands::corrections::update_correction,
        commands::corrections::toggle_correction,
        commands::corrections::set_correction_disabled_apps,
        commands::corrections::clear_all_corrections,
        commands::corrections::export_corrections,
        commands::corrections::import_corrections,
        commands::corrections::import_dictionary_file,
        commands::corrections::add_manual_correction,
        commands::corrections::add_transcript_word_correction,
        commands::stats::get_dictation_stats,
        commands::story_studio::render_story_audio,
        commands::story_studio::get_creative_audio_model_catalog,
        commands::story_studio::set_creative_audio_model_selection,
        commands::story_studio::download_creative_audio_model,
        commands::story_studio::cancel_creative_audio_model_download,
        commands::story_studio::delete_creative_audio_model,
        commands::story_studio::get_active_creative_audio_downloads,
        commands::story_studio::generate_story_sound,
        commands::story_studio::cancel_story_sound_generation,
        commands::story_studio::cancel_story_render,
        commands::story_studio::list_story_render_jobs,
        commands::story_studio::play_story_audio,
        commands::story_studio::reveal_story_audio,
        commands::story_studio::list_story_audio,
        commands::story_studio::toggle_story_audio_starred,
        commands::story_studio::rename_story_audio,
        commands::story_studio::delete_story_audio,
        commands::story_studio::create_processed_story_audio,
        commands::show_detail_view,
        commands::get_detail_target_section,
        commands::set_model_hub_native_dialog_active,
        commands::list_installed_apps,
        commands::get_app_icon,
        commands::get_file_icon,
        commands::settings_coach::settings_coach_open,
        commands::settings_coach::settings_coach_ask,
        commands::settings_coach::settings_coach_close,
        commands::voice_sample::voice_sample_start,
        commands::voice_sample::voice_sample_stop,
        commands::voice_sample::voice_sample_cancel,
        commands::voice_sample::voice_sample_save,
            commands::settings::preferences::change_ptt_setting,
        commands::settings::preferences::change_audio_feedback_setting,
        commands::settings::preferences::change_audio_feedback_volume_setting,
        commands::settings::preferences::change_sound_theme_setting,
        commands::settings::preferences::change_app_theme_setting,
        commands::settings::preferences::change_app_font_scale_setting,
        commands::settings::preferences::change_start_hidden_setting,
        commands::settings::preferences::change_autostart_setting,
        commands::settings::preferences::change_translate_to_english_setting,
        commands::settings::preferences::change_selected_language_setting,
        commands::settings::preferences::change_translation_output_mode_setting,
        commands::settings::preferences::change_translation_target_language_setting,
        commands::settings::preferences::change_translation_route_preference_setting,
        commands::settings::preferences::change_translation_bilingual_layout_setting,
        commands::settings::preferences::change_translation_translate_snippets_setting,
        commands::settings::preferences::change_translation_destination_mode_setting,
        commands::settings::preferences::change_selection_translation_destination_mode_setting,
        commands::settings::preferences::change_tts_enabled_setting,
        commands::settings::preferences::change_tts_engine_preference_setting,
        commands::settings::preferences::change_tts_auto_readback_mode_setting,
        commands::settings::preferences::change_tts_auto_readback_scope_setting,
        commands::settings::preferences::change_tts_readback_text_mode_setting,
        commands::settings::preferences::change_tts_default_voice_id_setting,
        commands::settings::preferences::change_tts_rate_setting,
        commands::settings::preferences::change_tts_volume_setting,
        commands::settings::preferences::change_tts_stop_on_record_setting,
        commands::settings::preferences::change_audio_enhancement_enabled_setting,
        commands::settings::preferences::change_audio_enhancement_model_setting,
        commands::settings::preferences::change_acoustic_profile_setting,
        commands::settings::preferences::change_tts_model_store_path_setting,
        commands::settings::preferences::change_external_model_storage_enabled_setting,
        commands::settings::preferences::change_external_model_storage_auto_detect_setting,
        commands::settings::preferences::change_external_model_storage_path_setting,
        commands::settings::preferences::change_speech_runtime_path_setting,
        commands::settings::preferences::change_overlay_position_setting,
        commands::settings::preferences::change_recording_overlay_style_setting,
        commands::settings::preferences::change_debug_mode_setting,
        commands::settings::preferences::change_show_technical_features_setting,
        commands::settings::preferences::change_word_correction_threshold_setting,
        commands::settings::preferences::change_paste_method_setting,
        commands::settings::preferences::change_typing_tool_setting,
        commands::settings::preferences::change_external_script_path_setting,
        commands::settings::preferences::change_clipboard_handling_setting,
        commands::settings::preferences::change_auto_submit_setting,
        commands::settings::preferences::change_auto_submit_key_setting,
        commands::settings::preferences::change_post_process_enabled_setting,
        commands::settings::preferences::change_adaptive_selection_rewrite_enabled_setting,
        commands::settings::preferences::change_cloud_selection_rewrite_allowed_setting,
        commands::settings::preferences::change_markdown_export_enabled_setting,
        commands::settings::preferences::change_markdown_export_dir_setting,
        commands::settings::preferences::change_markdown_export_min_words_setting,
        commands::settings::preferences::change_markdown_export_content_source_setting,
        commands::settings::preferences::change_markdown_export_frontmatter_setting,
        commands::settings::preferences::change_markdown_export_include_rewrite_selection_setting,
        commands::settings::preferences::change_markdown_export_include_failed_paste_setting,
        commands::settings::preferences::change_suggest_meeting_apps_setting,
        commands::settings::preferences::change_show_live_partials_setting,
        commands::settings::preferences::change_local_privacy_mode_setting,
        commands::settings::preferences::set_onboarding_completed,
        commands::settings::preferences::change_screen_context_enabled_setting,
        commands::settings::preferences::change_screen_context_excluded_bundle_ids_setting,
        commands::settings::preferences::change_screen_context_pause_on_idle_setting,
        commands::settings::preferences::change_screen_context_idle_threshold_ms_setting,
        commands::settings::preferences::change_context_capture_mode_setting,
        commands::settings::preferences::change_screen_context_ocr_quality_setting,
        commands::settings::preferences::change_screen_context_ocr_engine_setting,
        commands::settings::preferences::change_screen_context_ocr_timeout_ms_setting,
        commands::settings::preferences::change_screen_context_token_budget_setting,
        commands::settings::preferences::change_screen_context_stale_threshold_ms_setting,
        commands::settings::preferences::change_post_process_mode_setting,
        commands::settings::preferences::change_post_process_cleanup_level_setting,
        commands::settings::preferences::change_experimental_enabled_setting,
        commands::settings::aliases::change_post_process_base_url_setting,
        commands::settings::aliases::change_post_process_api_key_setting,
        commands::settings::aliases::change_post_process_model_setting,
        commands::settings::aliases::change_translation_model_setting,
        commands::settings::aliases::change_translation_model_ids_setting,
        commands::settings::preferences::set_post_process_provider,
        commands::settings::preferences::set_translation_provider,
        commands::settings::preferences::set_post_process_selected_prompt,
        commands::settings::preferences::update_custom_words,
        commands::settings::preferences::change_custom_filler_words_setting,
        commands::settings::preferences::update_personal_dictionary,
        commands::settings::preferences::change_max_rewrite_strength_setting,
        commands::settings::preferences::change_show_preview_before_paste_setting,
        commands::settings::preferences::change_fallback_to_raw_on_failure_setting,
        commands::settings::preferences::change_app_aware_tone_enabled_setting,
        commands::settings::preferences::change_write_rules_enabled_setting,
        commands::settings::preferences::update_tone_definitions,
        commands::settings::preferences::change_mute_while_recording_setting,
        commands::settings::preferences::change_audio_ducking_setting,
        commands::settings::preferences::change_append_trailing_space_setting,
        commands::settings::preferences::change_app_language_setting,
        commands::settings::preferences::change_global_language_sync_enabled_setting,
        commands::settings::preferences::change_update_checks_setting,
        commands::settings::preferences::change_crash_reporting_setting,
        commands::settings::preferences::change_usage_analytics_setting,
        commands::settings::aliases::change_keyboard_implementation_setting,
        commands::settings::aliases::get_keyboard_implementation,
        commands::settings::preferences::change_show_tray_icon_setting,
        commands::settings::preferences::change_correction_tracking_enabled_setting,
        commands::settings::preferences::change_file_transcription_apply_dictionary_setting,
        commands::settings::preferences::change_snippets_enabled_setting,
        commands::settings::preferences::update_snippets,
        trigger_update_check,
        commands::get_external_model_storage_disconnect_event,
        commands::refresh_external_model_storage,
        commands::settings::preferences::set_log_level,
        commands::tts::tts_speak_with_preset,
        commands::tts::preview_tts_voice,
        commands::tts::get_voice_profile_progress,
        commands::models::set_stt_platform_selection,
        commands::models::delete_tts_hf_model,
        commands::models::is_model_loading,
        commands::models::has_any_models_or_downloads,
        commands::settings::preferences::update_microphone_mode,
        commands::audio::get_microphone_mode,
        commands::settings::preferences::set_selected_microphone,
        commands::audio::get_selected_microphone,
        commands::settings::preferences::set_selected_output_device,
        commands::audio::get_selected_output_device,
        commands::settings::preferences::set_clamshell_microphone,
        commands::audio::get_clamshell_microphone,
        commands::settings::preferences::set_model_unload_timeout,
        commands::transcription::get_model_load_status,
        commands::transcription::unload_model_manually,
        commands::transcription::set_watch_folder_enabled,
        commands::speech_analysis::get_speech_analysis_model,
        commands::speech_analysis::get_speech_analysis_selection,
        commands::settings::preferences::change_write_rules_url_capture_enabled_setting,
        commands::settings::preferences::update_history_limit,
        commands::settings::preferences::update_history_auto_analyze_speakers_long_recordings_enabled,
        commands::settings::preferences::update_history_auto_analyze_speakers_min_duration_ms,
        commands::settings::preferences::update_recording_retention_period,
        commands::history::update_history_entry_speaker_labels_visible,
        commands::story_studio::generate_create_speech_audio,
        commands::story_studio::get_stable_audio3_status,
        commands::story_studio::prepare_stable_audio3,
        commands::story_studio::update_story_audio_title,
    ]);
    specta_builder
        .typ::<external_model_storage::ExternalModelStorageDisconnectEvent>()
        .typ::<post_processing::PostProcessPreviewPayload>()
        .typ::<artifact_download::ArtifactProgress>()
        .typ::<ocr_models::OcrPreparationProgress>()
        .dangerously_cast_bigints_to_number()
}

/// Generate fixtures from native declarations for cross-language behavior checks.
/// This is used by the binding generator, never by capture or synthesis.
pub fn generate_tts_control_contract() -> Result<String, String> {
    serde_json::to_string_pretty(&tts::control_contract_fixture())
        .map(|json| format!("{json}\n"))
        .map_err(|error| error.to_string())
}

pub fn generate_typescript_bindings() -> Result<String, String> {
    let specta_builder = create_specta_builder();
    let temp_file = tempfile::NamedTempFile::new()
        .map_err(|e| format!("Failed to create temporary file for bindings: {e}"))?;
    let temp_path = temp_file.path();
    specta_builder
        .export(Typescript::default(), temp_path)
        .map_err(|e| format!("Failed to generate typescript bindings: {e}"))?;
    let generated_raw = std::fs::read_to_string(temp_path)
        .map_err(|e| format!("Failed to read generated typescript bindings: {e}"))?;
    let mut generated = generated_raw
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim_end()
        .to_string();
    generated.push('\n');
    Ok(generated)
}

pub fn export_typescript_bindings(bindings_path: &std::path::Path) -> Result<String, String> {
    let generated = generate_typescript_bindings()?;
    let needs_write = match std::fs::read_to_string(bindings_path) {
        Ok(existing) => existing != generated,
        Err(_) => true,
    };
    if needs_write {
        std::fs::write(bindings_path, &generated)
            .map_err(|e| format!("Failed to write typescript bindings: {e}"))?;
    }
    Ok(generated)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run(cli_args: CliArgs) {
    // Detect portable mode before anything else
    portable::init();

    // Init Sentry as early as possible so any panic on the rest of `run()` is
    // captured. Events stay buffered until the loaded settings flip the
    // `enable_crash_reporting` gate inside `before_send`.
    telemetry::init();

    if cli_args.regression_manifest.is_some() {
        #[cfg(feature = "ci-mock-transcription")]
        {
            eprintln!("Regression runs are unavailable with the CI mock transcription feature.");
            std::process::exit(2);
        }

        #[cfg(not(feature = "ci-mock-transcription"))]
        {
            if let Err(err) = regression::run_cli(&cli_args) {
                eprintln!("Regression run failed: {err}");
                std::process::exit(1);
            }
            return;
        }
    }

    // Parse console logging directives from RUST_LOG, falling back to info-level logging
    // when the variable is unset
    let console_filter = build_console_filter();

    let specta_builder = create_specta_builder();

    // Dev-only: refresh TS bindings for the frontend. Skip writing when unchanged so Vite
    // does not full-reload on every native app start.
    #[cfg(debug_assertions)]
    {
        let bindings_path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/bindings.ts");
        if let Err(err) = export_typescript_bindings(&bindings_path) {
            log::warn!("Failed to export typescript bindings on launch: {err}");
        }
    }

    let mut builder = tauri::Builder::default()
        .device_event_filter(tauri::DeviceEventFilter::Always)
        .plugin(tauri_plugin_dialog::init())
        .plugin(
            LogBuilder::new()
                .level(log::LevelFilter::Trace) // Set to most verbose level globally
                .max_file_size(500_000)
                .rotation_strategy(RotationStrategy::KeepOne)
                .clear_targets()
                .targets([
                    // Console output respects RUST_LOG environment variable
                    Target::new(TargetKind::Dispatch(resilient_io::lossy_stdout_dispatch()))
                        .filter({
                            let console_filter = console_filter.clone();
                            move |metadata| console_filter.enabled(metadata)
                        }),
                    // File logs respect the user's settings (stored in FILE_LOG_LEVEL atomic)
                    Target::new(if let Some(data_dir) = portable::data_dir() {
                        TargetKind::Folder {
                            path: data_dir.join("logs"),
                            file_name: Some("vox_jot".into()),
                        }
                    } else {
                        TargetKind::LogDir {
                            file_name: Some("vox_jot".into()),
                        }
                    })
                    .filter(|metadata| {
                        let file_level = FILE_LOG_LEVEL.load(Ordering::Relaxed);
                        metadata.level() <= level_filter_from_u8(file_level)
                    }),
                ])
                .build(),
        );

    #[cfg(target_os = "macos")]
    {
        builder = builder.plugin(tauri_nspanel::init());
    }

    // Release only: dev/debug builds must not use single-instance, or `cargo run` exits
    // immediately when the App Store / installed build is already running (same app id).
    #[cfg(not(debug_assertions))]
    {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if args.iter().any(|a| a == "--toggle-transcription") {
                signal_handle::send_transcription_input(app, "transcribe", "CLI");
            } else if args.iter().any(|a| a == "--toggle-post-process") {
                signal_handle::send_transcription_input(app, "transcribe_with_post_process", "CLI");
            } else if args.iter().any(|a| a == "--cancel") {
                crate::utils::cancel_current_operation(app);
            } else {
                show_main_window(app);
            }
        }));
    }

    builder = builder
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_os::init());

    #[cfg(not(target_os = "linux"))]
    {
        builder = builder.plugin(tauri_plugin_clipboard_manager::init());
    }
    builder = builder
        .plugin(tauri_plugin_macos_permissions::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_store::Builder::default().build())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build());

    #[cfg(not(vox_jot_app_store))]
    {
        builder = builder
            .plugin(tauri_plugin_autostart::init(
                MacosLauncher::LaunchAgent,
                Some(vec![]),
            ))
            .plugin(tauri_plugin_updater::Builder::new().build());
    }

    #[cfg(target_os = "macos")]
    {
        builder = builder.on_web_content_process_terminate(|webview| {
            let label = webview.label().to_string();
            log::warn!("Web content process for webview '{label}' terminated; reloading");

            if let Err(error) = webview.reload() {
                log::error!(
                    "Failed to reload webview '{label}' after content process termination: {error}"
                );
                return;
            }

            if label != "main" {
                return;
            }

            let app_handle = webview.app_handle().clone();
            if !main_window_visibility_intended(&app_handle) {
                return;
            }

            show_main_window_if_intended_after(&app_handle, std::time::Duration::from_millis(250));
        });
    }

    builder = builder.manage(cli_args.clone());
    builder = builder.manage(Arc::new(media_runtime::MediaRuntime::default()));

    builder
        .setup(move |app| {
            app.manage(MainWindowVisibilityIntent::default());

            let media_bundle = app.path().resolve("resources/media-runtime", tauri::path::BaseDirectory::Resource)?;
            if let Err(error) = app.state::<Arc<media_runtime::MediaRuntime>>().configure_bundle(&media_bundle) {
                log::error!("Media decoding is blocked: {error}");
            }

            let mut settings = get_settings(app.handle());
            let app_handle = app.handle().clone();
            let should_hide = settings.start_hidden || cli_args.start_hidden;
            let tray_available = settings.show_tray_icon && !cli_args.no_tray;
            #[cfg(target_os = "macos")]
            let main_window_initially_visible = !should_hide || !tray_available;

            // Activate the crash-reporting gate now that settings are reachable.
            telemetry::set_crash_reporting_enabled(settings.enable_crash_reporting);
            telemetry::set_usage_analytics_enabled(settings.enable_usage_analytics);
            telemetry::track_usage_event("app_launch");

            // macOS release builds load every window from the loopback asset
            // server, so it must be running before any webview is created.
            #[cfg(all(target_os = "macos", not(dev)))]
            asset_server::start(app.handle()).map_err(|error| {
                log::error!("Failed to start localhost asset server: {error:#}");
                Box::<dyn std::error::Error>::from(error)
            })?;

            // Create main window programmatically so we can set data_directory
            // for portable mode (redirects WebView2 cache to portable Data dir)
            // Min size matches former default so the two-column shell always fits.
            // No max — zoom/full screen should use the full display (CSS uses minmax(0,1fr) and overflow).
            let mut win_builder = apply_webview_workarounds(tauri::WebviewWindowBuilder::new(
                app,
                "main",
                app_webview_url("/"),
            ));
            win_builder = win_builder
                .title("Vox Jot")
                .inner_size(MAIN_WINDOW_DEFAULT_W, MAIN_WINDOW_DEFAULT_H)
                .min_inner_size(MAIN_WINDOW_MIN_W, MAIN_WINDOW_MIN_H)
                .resizable(true)
                .maximizable(true)
                .focused({
                    #[cfg(target_os = "macos")]
                    {
                        main_window_initially_visible
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        false
                    }
                })
                .visible({
                    #[cfg(target_os = "macos")]
                    {
                        main_window_initially_visible
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        false
                    }
                });

            // macOS orders the transparent/overlay window out during launch
            // settling, so the early setup/Ready shows can make the window
            // "vanish" shortly after it first appears. Re-assert the intended
            // visibility once the webview finishes its first paint — the reliable
            // moment that the detail-view windows already rely on.
            #[cfg(target_os = "macos")]
            {
                win_builder = win_builder.on_page_load(|window, payload| {
                    if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished)
                        && main_window_visibility_intended(window.app_handle())
                    {
                        show_main_window_if_intended_after(
                            window.app_handle(),
                            std::time::Duration::from_millis(50),
                        );
                    }
                });
            }

            // Enable transparent + vibrancy-ready chrome on macOS and Windows.
            // Overlay lets the webview extend under the traffic lights so the in-app
            // header can host them seamlessly as part of the sidebar column.
            #[cfg(target_os = "macos")]
            {
                win_builder = win_builder
                    .transparent(true)
                    .title_bar_style(tauri::TitleBarStyle::Overlay)
                    .hidden_title(true)
                    .accept_first_mouse(true);
            }

            #[cfg(target_os = "windows")]
            {
                win_builder = win_builder.transparent(true).decorations(true);
            }

            if let Some(data_dir) = portable::data_dir() {
                win_builder = win_builder.data_directory(data_dir.join("webview"));
            }

            let main_window = win_builder.build()?;

            #[cfg(target_os = "macos")]
            if main_window_initially_visible {
                set_main_window_visibility_intent(&app_handle, true);
                if let Err(e) = app_handle.set_activation_policy(tauri::ActivationPolicy::Regular)
                {
                    log::error!("Failed to set activation policy to Regular: {}", e);
                }
                if let Err(e) = app_handle.show() {
                    log::error!("Failed to show application: {}", e);
                }
                activate_macos_application();
            }

            // Apply OS-level translucency. macOS uses NSVisualEffectView with the
            // Sidebar material; Windows 11 uses Mica. We pass the corner radius to
            // window-vibrancy directly — CSS border-radius does not clip the
            // vibrancy layer, so it must be configured here.
            #[cfg(target_os = "macos")]
            {
                use window_vibrancy::{
                    apply_vibrancy, NSVisualEffectMaterial, NSVisualEffectState,
                };
                if let Err(e) = apply_vibrancy(
                    &main_window,
                    NSVisualEffectMaterial::Sidebar,
                    Some(NSVisualEffectState::FollowsWindowActiveState),
                    Some(12.0),
                ) {
                    log::warn!("Failed to apply macOS vibrancy to main window: {}", e);
                }
            }

            #[cfg(target_os = "windows")]
            {
                use window_vibrancy::{apply_acrylic, apply_mica};
                if apply_mica(&main_window, Some(true)).is_err() {
                    // Mica requires Win11 22000+. Fall back to acrylic (Win10+).
                    if let Err(e) = apply_acrylic(&main_window, Some((18, 18, 22, 160))) {
                        log::warn!(
                            "Failed to apply Mica or Acrylic vibrancy to main window: {}",
                            e
                        );
                    }
                }
            }

            let _ = main_window;

            // CLI --debug flag overrides debug_mode and log level (runtime-only, not persisted)
            if cli_args.debug {
                settings.debug_mode = true;
                settings.log_level = settings::LogLevel::Trace;
            }

            settings_runtime::set_file_log_level(settings.log_level);
            app.manage(TranscriptionCoordinator::new(app_handle.clone()));
            app.manage(actions::session::DictationSessions::default());
            let audio_policy = Arc::new(audio_policy::AudioPolicy::default());
            app.manage(audio_policy.clone());
            audio_policy.observe(app_handle.clone());
            app.manage(text_output::OutputService::default());
            #[cfg(target_os = "linux")]
            app.state::<text_output::OutputService>().prepare_clipboard();
            app.manage(shortcut::CancelShortcutController::default());
            app.manage(PreviewManager::default());

            crate::storage_paths::ensure_model_storage_layout(&app_handle).map_err(|error| {
                log::error!("Failed to prepare model storage layout: {error:#}");
                Box::<dyn std::error::Error>::from(error)
            })?;
            crate::external_model_storage::refresh(&app_handle);

            // Initialize correction tracking system
            let app_data_dir = crate::portable::app_data_dir(&app_handle).map_err(|error| {
                log::error!("Failed to get app data directory for corrections: {error:#}");
                Box::<dyn std::error::Error>::from(error)
            })?;
            let correction_store =
                Arc::new(CorrectionStore::new(&app_data_dir).map_err(|error| {
                    log::error!("Failed to initialize correction store: {error:#}");
                    Box::<dyn std::error::Error>::from(error)
                })?);
            let recent_input_tracker = Arc::new(RecentInputTracker::new());
            recent_input_tracker.start_listener();
            app.manage(correction_store);
            app.manage(recent_input_tracker);
            app.manage(InsertedSpanTracker::new());

            initialize_core_logic(&app_handle).map_err(|error| {
                log::error!("Core initialization failed: {error:#}");
                Box::<dyn std::error::Error>::from(error)
            })?;

            // Hide tray icon if --no-tray was passed
            if cli_args.no_tray {
                tray::set_tray_visibility(&app_handle, false);
            }

            // Show main window only if not starting hidden.
            // CLI --start-hidden flag overrides the setting.
            // But if permission onboarding is required, always show the window.
            let should_force_show = should_force_show_permissions_window(&app_handle);

            // If start_hidden but tray is disabled, we must show the window
            // anyway. Without a tray icon, the dock is the only way back in.
            log::info!(
                "Startup main window decision: should_hide={}, should_force_show={}, tray_available={}, settings.start_hidden={}, cli.start_hidden={}, settings.show_tray_icon={}, cli.no_tray={}",
                should_hide,
                should_force_show,
                tray_available,
                settings.start_hidden,
                cli_args.start_hidden,
                settings.show_tray_icon,
                cli_args.no_tray
            );
            if should_force_show || !should_hide || !tray_available {
                #[cfg(target_os = "macos")]
                {
                    set_main_window_visibility_intent(&app_handle, true);
                }

                #[cfg(not(target_os = "macos"))]
                show_main_window(&app_handle);
            }

            let overlay_app_handle = app_handle.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(600));
                crate::overlay::warm_recording_overlay(&overlay_app_handle);
            });

            Ok(())
        })
        .on_page_load(|webview, payload| {
            if matches!(payload.event(), tauri::webview::PageLoadEvent::Started) {
                let app = webview.app_handle();
                if let Some(coach) = app.try_state::<Arc<settings_coach::SettingsCoach>>() { coach.end_window(webview.window().label()); }
                if let Some(samples) = app.try_state::<Arc<voice_sample::VoiceSampleRecorder>>() { samples.end_window(webview.window().label()); }
                if let Some(policy) = app.try_state::<Arc<audio_policy::AudioPolicy>>() {
                    policy.end_window(webview.window().label());
                }
            }
        })
        .on_window_event(|window, event| match event {
            tauri::WindowEvent::Destroyed => {
                let app = window.app_handle();
                if let Some(coach) = app.try_state::<Arc<settings_coach::SettingsCoach>>() { coach.end_window(window.label()); }
                if let Some(samples) = app.try_state::<Arc<voice_sample::VoiceSampleRecorder>>() { samples.end_window(window.label()); }
                if let Some(policy) = window.app_handle().try_state::<Arc<audio_policy::AudioPolicy>>() {
                    policy.end_window(window.label());
                }
            }
            tauri::WindowEvent::CloseRequested { api, .. } => {
                if window.label() != "main" {
                    return;
                }

                api.prevent_close();

                let settings = get_settings(window.app_handle());
                let tray_visible = settings.show_tray_icon
                    && !window.app_handle().state::<CliArgs>().no_tray
                    && window
                        .app_handle()
                        .try_state::<tauri::tray::TrayIcon>()
                        .is_some();

                if !tray_visible {
                    window.app_handle().exit(0);
                    return;
                }

                set_main_window_visibility_intent(window.app_handle(), false);
                let _res = window.hide();

                #[cfg(target_os = "macos")]
                {
                    // Tray is available: hide the dock icon, app lives in the tray
                    let res = window
                        .app_handle()
                        .set_activation_policy(tauri::ActivationPolicy::Accessory);
                    if let Err(e) = res {
                        log::error!("Failed to set activation policy: {}", e);
                    }
                }
            }
            tauri::WindowEvent::ThemeChanged(theme) => {
                log::info!("Theme changed to: {:?}", theme);
                // Update tray icon to match new theme, maintaining idle state
                utils::change_tray_icon(window.app_handle(), utils::TrayIconState::Idle);
            }
            tauri::WindowEvent::Focused(_) => {}
            _ => {}
        })
        .invoke_handler(specta_builder.invoke_handler())
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            if let tauri::RunEvent::ExitRequested { api, .. } = &event {
                match APP_SHUTDOWN.request() {
                    app_shutdown::ExitRequest::Allow => {}
                    app_shutdown::ExitRequest::Defer => api.prevent_exit(),
                    app_shutdown::ExitRequest::Start(attempt) => {
                        api.prevent_exit();
                        let _ = app.emit("app-shutdown-changed", ());
                        tauri::async_runtime::spawn(finish_app_shutdown(app.clone(), attempt));
                    }
                }
            }
            if let tauri::RunEvent::Exit = &event {
                if !APP_SHUTDOWN.is_ready() {
                    // Last-resort native Exit without a normal ExitRequested;
                    // no live UI event loop remains to defer in this case.
                    if let Some(output) = app.try_state::<text_output::OutputService>() {
                        output.native_loop_stopped(app);
                    }
                    if let Err(error) = shutdown_core_logic(app) { log::error!("{error}"); }
                }
            }
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Ready = &event {
                // Show the main window once the event loop is ready — the reliable
                // moment on macOS for a transparent/overlay window. We intentionally
                // do NOT relaunch the app via LaunchServices here: that spawned a
                // second single-instance process a couple seconds after launch, and
                // the boot/teardown churn fought the primary window and made it
                // disappear shortly after it first appeared.
                if main_window_visibility_intended(app) {
                    show_main_window(app);
                }
            }
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = &event {
                show_main_window(app);
            }
            let _ = (app, event); // suppress unused warnings on non-macOS
        });
}

#[cfg(test)]
mod specta_tests {
    use super::*;

    #[test]
    fn test_typescript_bindings_are_current() {
        let bindings_path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/bindings.ts");
        let generated = generate_typescript_bindings()
            .expect("Failed to generate typescript bindings in memory");
        let existing = std::fs::read_to_string(&bindings_path)
            .expect("Failed to read existing src/bindings.ts");
        if existing != generated {
            let mismatch = existing
                .lines()
                .zip(generated.lines())
                .enumerate()
                .find_map(|(index, (existing, generated))| {
                    (existing != generated).then_some((index + 1, existing, generated))
                })
                .or_else(|| {
                    (existing.lines().count() != generated.lines().count()).then_some((
                        existing.lines().count().min(generated.lines().count()) + 1,
                        "<end of file>",
                        "<end of file>",
                    ))
                });

            panic!(
                "src/bindings.ts is out of date with Rust specta definitions. Run \
                 'bun run bindings:generate' to update it. First mismatch: {mismatch:?}"
            );
        }
    }

    #[test]
    fn test_stale_bindings_comparison_detects_mismatch_without_auto_repair() {
        let generated = generate_typescript_bindings()
            .expect("Failed to generate typescript bindings in memory");
        let stale = format!("{generated}\n// Controlled stale fixture comment\n");
        assert_ne!(
            stale, generated,
            "Freshness comparison must detect simulated stale bindings mismatch"
        );
    }

    #[test]
    fn ollama_startup_repair_only_mutates_the_current_selection() {
        let mut current = settings::get_default_settings();
        current.post_process_enabled = true;
        current.post_process_provider_id = settings::OLLAMA_PROVIDER_ID.to_string();
        current.post_process_models.insert(
            settings::OLLAMA_PROVIDER_ID.to_string(),
            "missing:latest".into(),
        );
        current.selected_llm_provider_id = settings::OLLAMA_PROVIDER_ID.to_string();
        current.selected_llm_model_id = "missing:latest".into();
        current.show_tray_icon = false;

        assert!(replace_unavailable_startup_ollama_model(
            &mut current,
            "missing:latest",
            "installed:latest"
        ));
        assert_eq!(
            current
                .post_process_models
                .get(settings::OLLAMA_PROVIDER_ID)
                .map(String::as_str),
            Some("installed:latest")
        );
        assert_eq!(current.selected_llm_model_id, "installed:latest");
        assert!(!current.show_tray_icon, "unrelated settings must survive");

        current.post_process_models.insert(
            settings::OLLAMA_PROVIDER_ID.to_string(),
            "user-selected:latest".into(),
        );
        assert!(!replace_unavailable_startup_ollama_model(
            &mut current,
            "missing:latest",
            "other:latest"
        ));
        assert_eq!(
            current
                .post_process_models
                .get(settings::OLLAMA_PROVIDER_ID)
                .map(String::as_str),
            Some("user-selected:latest")
        );
    }
}

#[tauri::command]
#[specta::specta]
fn trigger_update_check(app: AppHandle) -> Result<(), String> {
    #[cfg(vox_jot_app_store)]
    {
        let _ = app;
        Ok(())
    }

    #[cfg(not(vox_jot_app_store))]
    {
        let settings = settings::get_settings(&app);
        if !settings.update_checks_enabled {
            return Ok(());
        }
        app.emit("check-for-updates", ())
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}
