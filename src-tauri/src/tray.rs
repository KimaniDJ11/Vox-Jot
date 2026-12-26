use crate::managers::history::{HistoryEntry, HistoryManager};
use crate::settings;
use crate::tray_i18n::get_tray_translations;
use log::{error, info, warn};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIcon;
use tauri::{AppHandle, Manager, Theme};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TrayIconState {
    Idle,
    Recording,
    Transcribing,
}

static CURRENT_TRAY_STATE: AtomicU8 = AtomicU8::new(0);

fn current_tray_state() -> TrayIconState {
    match CURRENT_TRAY_STATE.load(Ordering::Acquire) {
        1 => TrayIconState::Recording,
        2 => TrayIconState::Transcribing,
        _ => TrayIconState::Idle,
    }
}

pub fn refresh_current_menu(app: &AppHandle) {
    update_tray_menu(app, &current_tray_state(), None);
}

pub fn refresh_current_menu_with_locale(app: &AppHandle, locale: &str) {
    update_tray_menu(app, &current_tray_state(), Some(locale));
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AppTheme {
    Dark,
    Light,
    Colored, // Pink/colored theme for Linux
}

/// Gets the current app theme, with Linux defaulting to Colored theme
pub fn get_current_theme(app: &AppHandle) -> AppTheme {
    if cfg!(target_os = "linux") {
        // On Linux, always use the colored theme
        AppTheme::Colored
    } else {
        // On other platforms, map system theme to our app theme
        if let Some(main_window) = app.get_webview_window("main") {
            match main_window.theme().unwrap_or(Theme::Dark) {
                Theme::Light => AppTheme::Light,
                Theme::Dark => AppTheme::Dark,
                _ => AppTheme::Dark, // Default fallback
            }
        } else {
            AppTheme::Dark
        }
    }
}

/// Gets the appropriate icon path for the given theme and state
pub fn get_icon_path(theme: AppTheme, state: TrayIconState) -> &'static str {
    match (theme, state) {
        // Dark theme uses light icons
        (AppTheme::Dark, TrayIconState::Idle) => "resources/tray_idle.png",
        (AppTheme::Dark, TrayIconState::Recording) => "resources/tray_recording.png",
        (AppTheme::Dark, TrayIconState::Transcribing) => "resources/tray_transcribing.png",
        // Light theme uses dark icons
        (AppTheme::Light, TrayIconState::Idle) => "resources/tray_idle_dark.png",
        (AppTheme::Light, TrayIconState::Recording) => "resources/tray_recording_dark.png",
        (AppTheme::Light, TrayIconState::Transcribing) => "resources/tray_transcribing_dark.png",
        // Colored theme uses pink icons (for Linux)
        (AppTheme::Colored, TrayIconState::Idle) => "resources/handy.png",
        (AppTheme::Colored, TrayIconState::Recording) => "resources/recording.png",
        (AppTheme::Colored, TrayIconState::Transcribing) => "resources/transcribing.png",
    }
}

fn load_icon_from_path(app: &AppHandle, icon_path: &str) -> Result<Image<'static>, String> {
    let resolved = crate::portable::resolve_resource(app, icon_path)
        .map_err(|error| format!("failed to resolve {icon_path}: {error}"))?;
    Image::from_path(resolved).map_err(|error| format!("failed to load {icon_path}: {error}"))
}

pub fn load_tray_icon(
    app: &AppHandle,
    theme: AppTheme,
    state: TrayIconState,
) -> Option<Image<'static>> {
    let primary_path = get_icon_path(theme, state);
    let fallback_paths = [
        "resources/tray_idle.png",
        "resources/tray_idle_dark.png",
        "icons/32x32.png",
    ];

    for candidate in std::iter::once(primary_path).chain(
        fallback_paths
            .into_iter()
            .filter(|fallback| *fallback != primary_path),
    ) {
        match load_icon_from_path(app, candidate) {
            Ok(icon) => return Some(icon),
            Err(error) => warn!("Tray icon candidate '{candidate}' unavailable: {error}"),
        }
    }

    warn!("Unable to load any tray icon asset; continuing without changing the tray image");
    None
}

pub fn change_tray_icon(app: &AppHandle, icon: TrayIconState) {
    CURRENT_TRAY_STATE.store(
        match icon {
            TrayIconState::Idle => 0,
            TrayIconState::Recording => 1,
            TrayIconState::Transcribing => 2,
        },
        Ordering::Release,
    );
    let Some(tray) = app.try_state::<TrayIcon>() else {
        warn!("Skipping tray icon update because no tray icon is registered");
        return;
    };
    let theme = get_current_theme(app);

    if let Some(image) = load_tray_icon(app, theme, icon) {
        if let Err(error) = tray.set_icon(Some(image)) {
            warn!("Failed to update tray icon: {error}");
        }
    }

    // Update menu based on state
    update_tray_menu(app, &icon, None);
}

pub fn update_tray_menu(app: &AppHandle, state: &TrayIconState, locale: Option<&str>) {
    let Some(tray) = app.try_state::<TrayIcon>() else {
        warn!("Skipping tray menu update because no tray icon is registered");
        return;
    };

    let settings = settings::get_settings(app);

    let locale = locale.unwrap_or(&settings.app_language);
    let strings = get_tray_translations(Some(locale.to_string()));

    // Platform-specific accelerators
    #[cfg(target_os = "macos")]
    let (settings_accelerator, quit_accelerator) = (Some("Cmd+,"), Some("Cmd+Q"));
    #[cfg(not(target_os = "macos"))]
    let (settings_accelerator, quit_accelerator) = (Some("Ctrl+,"), Some("Ctrl+Q"));

    // Build and apply the menu inside a fallible closure so an item/menu
    // creation failure (OS resource exhaustion, shutdown race) logs and keeps
    // the previous menu instead of panicking on the UI thread.
    let result: tauri::Result<()> = (|| {
        // Create common menu items
        let navigate_settings_i = MenuItem::with_id(
            app,
            "navigate_settings",
            &strings.settings,
            true,
            settings_accelerator,
        )?;
        let copy_last_transcript_i = MenuItem::with_id(
            app,
            "copy_last_transcript",
            &strings.copy_last_transcript,
            true,
            None::<&str>,
        )?;
        let speak_selected_i = MenuItem::with_id(
            app,
            "speak_selected",
            &strings.speak_selected,
            true,
            None::<&str>,
        )?;
        let navigate_dictate_i = MenuItem::with_id(
            app,
            "navigate_dictate",
            &strings.dictate_mode,
            true,
            None::<&str>,
        )?;
        let navigate_refine_i = MenuItem::with_id(
            app,
            "navigate_refine",
            &strings.refine_mode,
            true,
            None::<&str>,
        )?;
        let navigate_listen_i = MenuItem::with_id(
            app,
            "navigate_listen",
            &strings.listen_mode,
            true,
            None::<&str>,
        )?;
        let quit_i = MenuItem::with_id(app, "quit", &strings.quit, true, quit_accelerator)?;
        let separator = || PredefinedMenuItem::separator(app);

        let start_recording_i = MenuItem::with_id(
            app,
            "start_recording",
            &strings.start_recording,
            true,
            None::<&str>,
        )?;
        let stop_meeting_i = MenuItem::with_id(
            app,
            "stop_meeting",
            "Stop meeting recording",
            crate::meeting_capture::is_active(app),
            None::<&str>,
        )?;
        let menu = match state {
            TrayIconState::Recording | TrayIconState::Transcribing => {
                let cancel_i =
                    MenuItem::with_id(app, "cancel", &strings.cancel, true, None::<&str>)?;
                Menu::with_items(
                    app,
                    &[
                        &cancel_i,
                        &stop_meeting_i,
                        &separator()?,
                        &copy_last_transcript_i,
                        &navigate_settings_i,
                        &separator()?,
                        &quit_i,
                    ],
                )?
            }
            TrayIconState::Idle => Menu::with_items(
                app,
                &[
                    &start_recording_i,
                    &stop_meeting_i,
                    &copy_last_transcript_i,
                    &speak_selected_i,
                    &separator()?,
                    &navigate_dictate_i,
                    &navigate_refine_i,
                    &navigate_listen_i,
                    &separator()?,
                    &navigate_settings_i,
                    &separator()?,
                    &quit_i,
                ],
            )?,
        };

        if let Some(manager) = app.try_state::<Arc<crate::pinned_target::PinManager>>() {
            let pin = manager.snapshot();
            if let Some(target) = pin.target {
                let label = MenuItem::with_id(
                    app,
                    "pinned_destination",
                    format!("Pinned: {} · {}", target.app_name, target.locator.label),
                    false,
                    None::<&str>,
                )?;
                let clear = MenuItem::with_id(
                    app,
                    "clear_pin",
                    "Clear pinned destination",
                    true,
                    None::<&str>,
                )?;
                menu.prepend(&label)?;
                menu.insert(&clear, 1)?;
            }
        }
        tray.set_menu(Some(menu))?;
        tray.set_icon_as_template(true)?;
        Ok(())
    })();

    if let Err(error) = result {
        warn!("Failed to build tray menu; keeping previous menu: {error}");
    }
}

fn last_transcript_text(entry: &HistoryEntry) -> &str {
    if let Some(delivery) = &entry.pinned_delivery {
        return &delivery.text;
    }
    entry
        .output_text
        .as_deref()
        .or(entry.post_processed_text.as_deref())
        .unwrap_or(&entry.transcription_text)
}

pub fn set_tray_visibility(app: &AppHandle, visible: bool) {
    let Some(tray) = app.try_state::<TrayIcon>() else {
        warn!("Skipping tray visibility change because no tray icon is registered");
        return;
    };

    if let Err(e) = tray.set_visible(visible) {
        error!("Failed to set tray visibility: {}", e);
    } else {
        info!("Tray visibility set to: {}", visible);
    }
}

pub fn copy_last_transcript(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let history = app.state::<Arc<HistoryManager>>().inner().clone();
        match tauri::async_runtime::spawn_blocking(move || history.get_latest_entry()).await {
            Ok(Ok(Some(entry))) => {
                if let Err(error) =
                    crate::text_output::copy(&app, last_transcript_text(&entry).to_owned()).await
                {
                    error!("Failed to copy last transcript: {error}");
                }
            }
            Ok(Ok(None)) => warn!("No transcription history entries available for tray copy."),
            error => error!("Failed to fetch last transcription: {error:?}"),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::last_transcript_text;
    use crate::managers::history::HistoryEntry;

    fn build_entry(transcription: &str, post_processed: Option<&str>) -> HistoryEntry {
        HistoryEntry {
            id: 1,
            file_name: "vox-jot-1.wav".to_string(),
            timestamp: 0,
            saved: false,
            title: "Recording".to_string(),
            transcription_text: transcription.to_string(),
            post_processed_text: post_processed.map(|text| text.to_string()),
            post_process_prompt: None,
            dictionary_hits: Vec::new(),
            output_text: post_processed.map(|text| text.to_string()),
            output_report: None,
            pinned_delivery: None,
            field_snapshot_text: None,
            field_snapshot_at: None,
            field_snapshot_status: crate::managers::history::FieldSnapshotStatus::NotRequested,
            field_snapshot_error: None,
            source_language_detected: None,
            translation_target_language: None,
            translated_text: None,
            translation_route: None,
            translation_provider_id: None,
            translation_model_id: None,
            translation_origin: None,
            translation_destination: None,
            tts_requested: None,
            tts_engine: None,
            tts_voice_id: None,
            tts_locale: None,
            tts_trigger: None,
            tts_status: None,
            screen_context_metadata: None,
            duration_ms: None,
            display_title: "Recording".to_string(),
            display_title_source: crate::managers::history::DisplayTitleSource::Timestamp,
            summary: None,
            speaker_status: crate::managers::history::SpeakerAnalysisStatus::NotAnalyzed,
            speaker_error: None,
            speaker_model_id: None,
            speaker_analyzed_at: None,
            speaker_count: None,
            speaker_labels_visible: true,
            speaker_segments_json: None,
            speaker_transcript_text: None,
            speaker_display_names_json: None,
            markdown_export_status: crate::managers::history::MarkdownExportStatus::NotRequested,
            markdown_export_path: None,
            markdown_export_error: None,
            markdown_exported_at: None,
        }
    }

    #[test]
    fn uses_post_processed_text_when_available() {
        let entry = build_entry("raw", Some("processed"));
        assert_eq!(last_transcript_text(&entry), "processed");
    }

    #[test]
    fn falls_back_to_raw_transcription() {
        let entry = build_entry("raw", None);
        assert_eq!(last_transcript_text(&entry), "raw");
    }
}
