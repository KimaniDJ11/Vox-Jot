use super::SettingsCatalogEntry;
use crate::settings::AppSettings;

pub(super) fn catalog(settings: &AppSettings) -> Vec<SettingsCatalogEntry> {
    let mut catalog = Vec::new();

    macro_rules! entry {
        ($key:expr, $label:expr, $desc:expr, $val:expr, $cat:expr, $section:expr) => {
            catalog.push(SettingsCatalogEntry {
                key: $key.to_string(),
                label: $label.to_string(),
                description: $desc.to_string(),
                current_value: $val.to_string(),
                category: $cat.to_string(),
                setting_section: $section.to_string(),
            });
        };
    }

    entry!(
        "push_to_talk",
        "Push to Talk",
        "Hold the shortcut key to record instead of toggle.",
        settings.push_to_talk,
        "Dictation",
        "shortcuts"
    );
    entry!(
        "audio_feedback",
        "Audio Feedback",
        "Play sounds when recording starts and stops.",
        settings.audio_feedback,
        "Dictation",
        "general"
    );
    entry!(
        "paste_method",
        "Paste Method",
        "How transcribed text is inserted into the active application.",
        format!("{:?}", settings.paste_method),
        "Output",
        "output-paste"
    );
    entry!(
        "clipboard_handling",
        "Clipboard Handling",
        "Whether to copy transcription to clipboard.",
        format!("{:?}", settings.clipboard_handling),
        "Output",
        "output-paste"
    );
    entry!(
        "post_process_enabled",
        "Post-Processing",
        "Enable LLM-based text improvement after transcription.",
        settings.post_process_enabled,
        "AI",
        "ai-setup"
    );
    entry!(
        "post_process_provider_id",
        "Post-Process Provider",
        "The LLM provider used for post-processing.",
        settings.post_process_provider_id,
        "AI",
        "ai-setup"
    );
    entry!(
        "overlay_position",
        "Overlay Position",
        "Where the recording overlay appears on screen.",
        format!("{:?}", settings.overlay_position),
        "Appearance",
        "general"
    );
    entry!(
        "recording_overlay_style",
        "Recording Overlay Style",
        "Compact (minimal) or detailed (full level meters + partial text).",
        format!("{:?}", settings.recording_overlay_style),
        "Appearance",
        "general"
    );
    entry!(
        "translate_to_english",
        "Translate to English",
        "Automatically translate speech to English.",
        settings.translate_to_english,
        "Translation",
        "translation"
    );
    entry!(
        "tts_enabled",
        "Text-to-Speech",
        "Enable text-to-speech playback.",
        settings.tts_enabled,
        "Listen",
        "voice-design"
    );
    entry!(
        "tts_auto_readback_mode",
        "Auto-Readback Mode",
        "When to automatically read back transcriptions.",
        format!("{:?}", settings.tts_auto_readback_mode),
        "Listen",
        "voice-design"
    );
    entry!(
        "auto_submit",
        "Auto Submit",
        "Automatically press Enter after pasting transcription.",
        settings.auto_submit,
        "Output",
        "output-paste"
    );
    entry!(
        "mute_while_recording",
        "Mute While Recording",
        "Mute system audio during recording.",
        settings.mute_while_recording,
        "Recording",
        "recording-devices"
    );
    entry!(
        "audio_ducking_enabled",
        "Audio Ducking",
        "Lower other apps' volume while recording.",
        settings.audio_ducking_enabled,
        "Recording",
        "recording-devices"
    );
    entry!(
        "start_hidden",
        "Start Hidden",
        "Launch the app without showing the main window.",
        settings.start_hidden,
        "App",
        "general"
    );
    entry!(
        "autostart_enabled",
        "Launch at Login",
        "Automatically start Vox Jot when you log in.",
        settings.autostart_enabled,
        "App",
        "general"
    );
    entry!(
        "show_tray_icon",
        "Show Tray Icon",
        "Display the Vox Jot icon in the system tray.",
        settings.show_tray_icon,
        "App",
        "general"
    );
    entry!(
        "snippets_enabled",
        "Phrase Keys",
        "Enable text expansion with phrase key shortcuts.",
        settings.snippets_enabled,
        "Refine",
        "phrase-keys"
    );
    entry!(
        "correction_tracking_enabled",
        "Correction Tracking",
        "Track corrections you make to improve future transcriptions.",
        settings.correction_tracking_enabled,
        "Corrections",
        "corrections-settings"
    );
    entry!(
        "local_privacy_mode",
        "Local Privacy Mode",
        "Force all AI processing to use local-only providers.",
        settings.local_privacy_mode,
        "Privacy",
        "privacy"
    );
    entry!(
        "debug_mode",
        "Debug Mode",
        "Show additional diagnostic information.",
        settings.debug_mode,
        "Diagnostics",
        "diagnostics"
    );

    catalog
}
