use crate::background::run_background;
use crate::commands::reader::{DocumentUse, ReaderDocumentHandle, ReaderRepositories};
use crate::settings::{
    default_tts_preset, get_settings, normalize_optional_string, AppSettings, TtsStyleControlValue,
    TtsVoicePreset, TtsVoicePresetInput, TtsVoiceTuningSettings,
};
use crate::tts::{
    default_preview_request, RenderedAudioFiles, SpeakRequest, TtsManager, TtsPackInfo, VoiceInfo,
};
use crate::tts::{
    preset_from_input, speak_request, PreparedCatalogVoice, TtsCatalogVoiceSelection,
};
use crate::tts_profiles::{
    clear_collected_data, create_voice_profile, delete_voice_profile, get_profile_progress,
    import_profile_reference_audio, list_voice_profiles, maybe_backfill_profile_transcript,
    read_wav_as_mono_16k, resolve_voice_profile, set_continuous_improvement,
    TtsVoiceProfileDescriptor,
};
use hound::{WavSpec, WavWriter};
use log::warn;
use rodio::Source;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use specta::Type;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Manager};
use uuid::Uuid;

// Reader synthesis/export input caps so a hostile or runaway request can't
// exhaust memory/disk/time.
const READER_MAX_UNITS: usize = 20_000;
const READER_MAX_UNIT_CHARS: usize = 8_000;
const READER_MAX_TOTAL_CHARS: usize = 12_000_000;
const READER_MAX_COVER_BYTES: usize = 8 * 1024 * 1024;
const READER_EXPORT_SAMPLE_RATE: u32 = 24_000;
const READER_EXPORT_UNIT_GAP_SECONDS: f32 = 0.12;
const READER_AUDIO_CACHE_VERSION: &str = "reader-audio-cache-v2";

fn normalize_reader_playback_rate(value: Option<f32>) -> Result<Option<f32>, String> {
    match value {
        Some(rate) if !rate.is_finite() => {
            Err("Reader playback speed must be a finite number.".to_string())
        }
        Some(rate) => Ok(Some(rate.clamp(0.5, 2.0))),
        None => Ok(None),
    }
}

fn reader_preset_for_request(
    settings: &AppSettings,
    preset_id: Option<&str>,
    playback_rate: Option<f32>,
) -> Result<TtsVoicePreset, String> {
    let mut preset = if let Some(preset_id) = preset_id.filter(|value| !value.trim().is_empty()) {
        settings
            .tts_preset(preset_id)
            .cloned()
            .ok_or_else(|| format!("Unknown Reader voice preset '{}'.", preset_id))?
    } else {
        settings
            .active_tts_preset()
            .cloned()
            .unwrap_or_else(|| default_tts_preset(settings, None))
    };

    if let Some(rate) = playback_rate {
        preset.tuning.tempo_rate = rate.clamp(0.5, 2.0);
    }

    Ok(preset)
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct VoiceChangerResult {
    pub source_path: String,
    pub output_path: String,
    pub target_profile_label: String,
    pub provider_id: String,
    pub model_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ReaderAudioCacheUnit {
    pub id: String,
    pub text: String,
    pub preset_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ReaderAudioCacheStatus {
    pub total_count: usize,
    pub ready_count: usize,
    pub missing_count: usize,
    pub cache_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ReaderAudioCachePrepareResult {
    pub total_count: usize,
    pub reused_count: usize,
    pub generated_count: usize,
    pub cache_bytes: u64,
    pub alignment: ReaderAlignmentOutcome,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ReaderAlignmentOutcome {
    Skipped,
    Succeeded {
        aligned_count: usize,
    },
    Fallback {
        aligned_count: usize,
        pending_count: usize,
        reason: String,
    },
}

/// One spoken word (whitespace token) with its time span inside a unit's audio.
/// `words` always has one entry per whitespace token of the unit text and is
/// index-aligned with the on-screen word spans, so the frontend highlights the
/// active word by `currentTime`.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ReaderWordTiming {
    pub text: String,
    pub start_ms: u32,
    pub end_ms: u32,
}

/// Result of ensuring a reader unit is synthesized: the on-disk cache WAV path
/// (read by the frontend `<audio>` via `readFile` → blob URL), its duration,
/// and per-word timings for word-by-word highlighting.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ReaderAudioUnitRender {
    pub path: String,
    pub duration_ms: u32,
    pub words: Vec<ReaderWordTiming>,
    pub cache_hit: bool,
    /// True when the timings came from precise (Whisper) forced alignment,
    /// false when from the deterministic proportional fallback.
    pub aligned: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ReaderAudiobookChapter {
    pub title: String,
    /// Reading units belonging to this chapter, in order. Carry unit ids so the
    /// export reuses the per-unit audio cache instead of re-synthesizing.
    pub units: Vec<ReaderAudioCacheUnit>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ReaderAudiobookResult {
    pub output_path: String,
    pub chapter_count: usize,
    pub unit_count: usize,
    pub duration_ms: u32,
    pub format: String,
}

#[derive(Serialize)]
struct ReaderAudioCacheKey<'a> {
    version: &'static str,
    document_id: &'a str,
    unit_id: &'a str,
    text: &'a str,
    provider_id: &'a str,
    model_id: &'a str,
    voice_id: &'a Option<String>,
    voice_profile_id: &'a Option<String>,
    locale_snapshot: &'a Option<String>,
    /// Per-document language override (gap: per-document language selection),
    /// keyed so switching the document language re-synthesizes in the new voice.
    language: Option<&'a str>,
    playback_rate: Option<f32>,
    tuning: ReaderAudioCacheTuningKey<'a>,
}

#[derive(Serialize)]
struct ReaderAudioCacheTuningKey<'a> {
    tempo_rate: f32,
    expressiveness: f32,
    exaggeration: f32,
    randomness: f32,
    guidance: f32,
    stability: f32,
    repetition_penalty: f32,
    style_instructions: &'a Option<String>,
    advanced_overrides: BTreeMap<&'a str, &'a TtsStyleControlValue>,
}

#[derive(Serialize, Type)]
pub struct ReaderScopedAudioUnitRender {
    pub render: ReaderAudioUnitRender,
    pub session: crate::audio_policy::WebPlaybackSession,
}

#[tauri::command]
#[specta::specta]
pub async fn tts_speak(
    app: AppHandle,
    text: String,
    locale: Option<String>,
    preferred_voice_id: Option<String>,
    trigger: Option<String>,
    remember_last_output: Option<bool>,
) -> Result<(), String> {
    let manager = Arc::clone(&*app.state::<Arc<TtsManager>>());
    speak_request(
        manager,
        SpeakRequest {
            text,
            locale,
            preferred_voice_id,
            preset_id: None,
            inline_preset: None,
            trigger,
            remember_last_output: remember_last_output.unwrap_or(false),
        },
        "tts-command-speak",
    )
    .await
    .map(|_| ())
}

#[tauri::command]
#[specta::specta]
pub async fn tts_speak_reader(
    app: AppHandle,
    text: String,
    locale: Option<String>,
    preset_id: Option<String>,
    playback_rate: Option<f32>,
    trigger: Option<String>,
    remember_last_output: Option<bool>,
) -> Result<(), String> {
    let normalized_rate = normalize_reader_playback_rate(playback_rate)?;
    ensure_reader_units_within_limits(std::iter::once(text.as_str()), 1)?;
    let settings = get_settings(&app);
    let preset = reader_preset_for_request(&settings, preset_id.as_deref(), normalized_rate)?;
    let manager = Arc::clone(&*app.state::<Arc<TtsManager>>());
    speak_request(
        manager,
        SpeakRequest {
            text,
            locale,
            preferred_voice_id: None,
            preset_id: None,
            inline_preset: Some(preset),
            trigger,
            remember_last_output: remember_last_output.unwrap_or(false),
        },
        "tts-command-reader-speak",
    )
    .await
    .map(|_| ())
}

/// Reader's transformed result retains its document through native worker drain
/// and shares one flag with the audible playback owner. File readback remains
/// an independent request through `tts_speak_reader`.
#[tauri::command]
#[specta::specta]
pub async fn tts_speak_reader_document(
    app: AppHandle,
    window: tauri::Window,
    work: crate::commands::reader::ReaderWorkIntent,
    document: ReaderDocumentHandle,
    text: String,
    preset_id: Option<String>,
    playback_rate: Option<f32>,
    locale: Option<String>,
) -> Result<(), String> {
    let normalized_rate = normalize_reader_playback_rate(playback_rate)?;
    ensure_reader_units_within_limits(std::iter::once(text.as_str()), 1)?;
    let cancellation = crate::tts::TtsRenderCancellation::for_app(&app);
    let claim = crate::commands::reader::ReaderVisits::get(&app).admit(
        ReaderRepositories::get(&app)?.as_ref(),
        window.label(),
        &work,
        crate::commands::reader::ReaderWorkKind::Listen,
        &document,
        cancellation.flag.clone(),
    )?;
    let settings = get_settings(&app);
    let preset = reader_preset_for_request(&settings, preset_id.as_deref(), normalized_rate)?;
    let manager = Arc::clone(&*app.state::<Arc<TtsManager>>());
    crate::tts::speak_reader_request(
        manager,
        SpeakRequest {
            text,
            locale,
            preferred_voice_id: None,
            preset_id: None,
            inline_preset: Some(preset),
            trigger: Some("reader_document".into()),
            remember_last_output: false,
        },
        cancellation.flag.clone(),
        claim,
    )
    .await
    .map(|_| ())
}

#[derive(Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ReaderAudiobookRequest {
    pub work: crate::commands::reader::ReaderWorkIntent,
    pub document: ReaderDocumentHandle,
    pub chapters: Vec<ReaderAudiobookChapter>,
    pub output_path: String,
    pub format: String,
    pub playback_rate: Option<f32>,
    pub language: Option<String>,
    pub title: Option<String>,
    pub author: Option<String>,
    pub cover_data_url: Option<String>,
}

/// Export a full audiobook (chaptered) from the document's reading units. WAV is
/// written directly; `mp3` and `m4b` are encoded via ffmpeg with embedded
/// chapter markers (and cover art when provided). Reuses the per-unit audio
/// cache so a prepared document exports without re-synthesizing.
#[tauri::command]
#[specta::specta]
#[allow(clippy::too_many_arguments)]
pub async fn export_reader_audiobook(
    app: AppHandle,
    window: tauri::Window,
    request: ReaderAudiobookRequest,
) -> Result<ReaderAudiobookResult, String> {
    let ReaderAudiobookRequest {
        work,
        document,
        chapters,
        output_path,
        format,
        playback_rate,
        language,
        title,
        author,
        cover_data_url,
    } = request;
    let cancellation = crate::tts::TtsRenderCancellation::for_app(&app);
    let document = crate::commands::reader::ReaderVisits::get(&app).admit(
        ReaderRepositories::get(&app)?.as_ref(),
        window.label(),
        &work,
        crate::commands::reader::ReaderWorkKind::Export,
        &document,
        cancellation.flag.clone(),
    )?;
    reader_audiobook_job(
        app,
        document,
        chapters,
        output_path,
        format,
        playback_rate,
        language,
        title,
        author,
        cover_data_url,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn export_reader_audiobook_for_document(
    app: AppHandle,
    document: ReaderDocumentHandle,
    chapters: Vec<ReaderAudiobookChapter>,
    output_path: String,
    format: String,
    playback_rate: Option<f32>,
    language: Option<String>,
    title: Option<String>,
    author: Option<String>,
    cover_data_url: Option<String>,
) -> Result<ReaderAudiobookResult, String> {
    let cancellation = crate::tts::TtsRenderCancellation::for_app(&app);
    let document =
        ReaderRepositories::get(&app)?.use_audio(&document, cancellation.flag.clone())?;
    reader_audiobook_job(
        app,
        document,
        chapters,
        output_path,
        format,
        playback_rate,
        language,
        title,
        author,
        cover_data_url,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn reader_audiobook_job(
    app: AppHandle,
    document: Arc<DocumentUse>,
    chapters: Vec<ReaderAudiobookChapter>,
    output_path: String,
    format: String,
    playback_rate: Option<f32>,
    language: Option<String>,
    title: Option<String>,
    author: Option<String>,
    cover_data_url: Option<String>,
) -> Result<ReaderAudiobookResult, String> {
    let normalized_rate = normalize_reader_playback_rate(playback_rate)?;
    let manager = Arc::clone(&*app.state::<Arc<TtsManager>>());
    run_background("tts-command-reader-audiobook", move || async move {
        export_reader_audiobook_inner(
            app,
            manager,
            document,
            chapters,
            output_path,
            format,
            normalized_rate,
            language,
            title,
            author,
            cover_data_url,
        )
        .await
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn get_reader_audio_cache_status(
    app: AppHandle,
    document: ReaderDocumentHandle,
    units: Vec<ReaderAudioCacheUnit>,
    playback_rate: Option<f32>,
    language: Option<String>,
) -> Result<ReaderAudioCacheStatus, String> {
    let normalized_rate = normalize_reader_playback_rate(playback_rate)?;
    ensure_reader_units_within_limits(units.iter().map(|unit| unit.text.as_str()), units.len())?;
    let document =
        ReaderRepositories::get(&app)?.use_audio(&document, Arc::new(AtomicBool::new(false)))?;
    run_background("tts-command-reader-cache-status", move || async move {
        let settings = get_settings(&app);
        reader_audio_cache_status(
            &settings,
            &document,
            &units,
            normalized_rate,
            language.as_deref(),
        )
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn prepare_reader_audio_cache(
    app: AppHandle,
    window: tauri::Window,
    work: crate::commands::reader::ReaderWorkIntent,
    document: ReaderDocumentHandle,
    units: Vec<ReaderAudioCacheUnit>,
    playback_rate: Option<f32>,
    language: Option<String>,
) -> Result<ReaderAudioCachePrepareResult, String> {
    let normalized_rate = normalize_reader_playback_rate(playback_rate)?;
    let cancellation = crate::tts::TtsRenderCancellation::for_app(&app);
    let document = crate::commands::reader::ReaderVisits::get(&app).admit(
        ReaderRepositories::get(&app)?.as_ref(),
        window.label(),
        &work,
        crate::commands::reader::ReaderWorkKind::Prepare,
        &document,
        cancellation.flag.clone(),
    )?;
    let manager = Arc::clone(&*app.state::<Arc<TtsManager>>());
    run_background("tts-command-reader-cache-prepare", move || async move {
        prepare_reader_audio_cache_inner(app, manager, document, units, normalized_rate, language)
            .await
    })
    .await
}

/// Ensure a reader unit is synthesized to its cache WAV and return the on-disk
/// path plus per-word timings, WITHOUT playing it. The frontend `<audio>`
/// element plays the file (read via `readFile` → blob URL), which gives a
/// precise timeline for word-by-word highlighting, gapless preloading, and
/// resume. Timings are precise (Whisper forced alignment) when a `.words.json`
/// sidecar exists (produced by `prepare_reader_audio_cache`), otherwise a
/// deterministic proportional fallback derived from the audio duration.
#[tauri::command]
#[specta::specta]
pub async fn synthesize_reader_audio_unit(
    app: AppHandle,
    window: tauri::Window,
    intent: crate::audio_policy::WebPlaybackIntent,
    document: ReaderDocumentHandle,
    unit: ReaderAudioCacheUnit,
    playback_rate: Option<f32>,
    language: Option<String>,
) -> Result<ReaderScopedAudioUnitRender, String> {
    let normalized_rate = normalize_reader_playback_rate(playback_rate)?;
    ensure_reader_units_within_limits(std::iter::once(unit.text.as_str()), 1)?;
    ReaderRepositories::get(&app)?.check_audio(&document)?;
    let policy = Arc::clone(&*app.state::<Arc<crate::audio_policy::AudioPolicy>>());
    let session_id = policy.begin_web(window.label(), &intent)?;
    let stop_flag = policy.web_cancellation(window.label(), session_id)?;
    let render = render_reader_audio_unit_validated(
        app,
        document,
        unit,
        normalized_rate,
        language,
        stop_flag,
    )
    .await?;
    Ok(ReaderScopedAudioUnitRender {
        render,
        session: crate::audio_policy::WebPlaybackSession {
            session_id,
            policy: policy.snapshot(),
        },
    })
}

/// Shared rendering boundary. Authenticated HTTP rendering is background work;
/// the web player supplies its owned session flag, never a new private flag.
pub(crate) async fn render_reader_audio_unit(
    app: AppHandle,
    document: ReaderDocumentHandle,
    unit: ReaderAudioCacheUnit,
    playback_rate: Option<f32>,
    language: Option<String>,
    stop_flag: Arc<AtomicBool>,
) -> Result<ReaderAudioUnitRender, String> {
    let normalized_rate = normalize_reader_playback_rate(playback_rate)?;
    ensure_reader_units_within_limits(std::iter::once(unit.text.as_str()), 1)?;
    render_reader_audio_unit_validated(app, document, unit, normalized_rate, language, stop_flag)
        .await
}

async fn render_reader_audio_unit_validated(
    app: AppHandle,
    document: ReaderDocumentHandle,
    unit: ReaderAudioCacheUnit,
    normalized_rate: Option<f32>,
    language: Option<String>,
    stop_flag: Arc<AtomicBool>,
) -> Result<ReaderAudioUnitRender, String> {
    let document = ReaderRepositories::get(&app)?.use_audio(&document, stop_flag)?;
    let manager = Arc::clone(&*app.state::<Arc<TtsManager>>());
    run_background("tts-command-reader-cache-synth", move || async move {
        let settings = get_settings(&app);
        let (cache_path, cache_hit) = ensure_reader_audio_cache_unit(
            &ReaderAudioRenderContext {
                manager: Arc::clone(&manager),
                settings: &settings,
                document: document.clone(),
            },
            &unit,
            normalized_rate,
            language.as_deref(),
        )
        .await?;
        let duration_ms = reader_audio_wav_duration_ms(&cache_path).unwrap_or(0);
        let (words, aligned) = reader_word_timings(&cache_path, &unit.text, duration_ms);
        document.check()?;
        Ok(ReaderAudioUnitRender {
            path: cache_path.to_string_lossy().to_string(),
            duration_ms,
            words,
            cache_hit,
            aligned,
        })
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub fn tts_stop(app: AppHandle) -> Result<(), String> {
    let manager = app.state::<Arc<TtsManager>>();
    manager.stop();
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn get_available_tts_voices(app: AppHandle) -> Result<Vec<VoiceInfo>, String> {
    let manager = Arc::clone(&*app.state::<Arc<TtsManager>>());
    manager.get_available_voices().await
}

#[tauri::command]
#[specta::specta]
pub async fn get_tts_voices_for_selection(
    app: AppHandle,
    provider_id: String,
    model_id: Option<String>,
    refresh: bool,
) -> Result<Vec<VoiceInfo>, String> {
    let manager = Arc::clone(&*app.state::<Arc<TtsManager>>());
    if refresh && provider_id == crate::settings::TTS_PROVIDER_SYSTEM_BUILTIN_ID {
        manager.invalidate_voice_cache();
    }
    manager
        .get_available_voices_for_selection(&provider_id, model_id.as_deref())
        .await
}

#[tauri::command]
#[specta::specta]
pub async fn preview_tts_voice_preset(
    app: AppHandle,
    preset_id: String,
    preview_text: Option<String>,
) -> Result<(), String> {
    let manager = Arc::clone(&*app.state::<Arc<TtsManager>>());
    let mut request = default_preview_request(None, normalize_optional_string(preview_text));
    request.trigger = Some("preview_tts_voice_preset".to_string());
    request.preset_id = Some(preset_id);
    speak_request(manager, request, "tts-command-preview-preset")
        .await
        .map(|_| ())
}

#[tauri::command]
#[specta::specta]
pub async fn preview_tts_voice_preset_draft(
    app: AppHandle,
    input: TtsVoicePresetInput,
    preview_text: Option<String>,
) -> Result<(), String> {
    let manager = Arc::clone(&*app.state::<Arc<TtsManager>>());
    let mut request = default_preview_request(None, normalize_optional_string(preview_text));
    request.trigger = Some("preview_tts_voice_preset_draft".to_string());
    request.inline_preset = Some(preset_from_input(input, None)?);
    speak_request(manager, request, "tts-command-preview-draft")
        .await
        .map(|_| ())
}

/// Validate Reader unit input against the synthesis caps (count, per-unit
/// length, total length) before doing any work.
fn ensure_reader_units_within_limits<'a>(
    texts: impl Iterator<Item = &'a str>,
    count: usize,
) -> Result<(), String> {
    if count > READER_MAX_UNITS {
        return Err(format!(
            "This document has too many parts to synthesize ({count}); the limit is {READER_MAX_UNITS}."
        ));
    }
    let mut total = 0usize;
    for text in texts {
        let chars = text.chars().count();
        if chars > READER_MAX_UNIT_CHARS {
            return Err(format!(
                "A reading part is too long to synthesize ({chars} characters); the limit is {READER_MAX_UNIT_CHARS}."
            ));
        }
        total = total.saturating_add(chars);
        if total > READER_MAX_TOTAL_CHARS {
            return Err(format!(
                "This document is too large to synthesize; the limit is {READER_MAX_TOTAL_CHARS} characters."
            ));
        }
    }
    Ok(())
}

fn hex_digest(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn reader_audio_tuning_cache_key(tuning: &TtsVoiceTuningSettings) -> ReaderAudioCacheTuningKey<'_> {
    ReaderAudioCacheTuningKey {
        tempo_rate: tuning.tempo_rate,
        expressiveness: tuning.expressiveness,
        exaggeration: tuning.exaggeration,
        randomness: tuning.randomness,
        guidance: tuning.guidance,
        stability: tuning.stability,
        repetition_penalty: tuning.repetition_penalty,
        style_instructions: &tuning.style_instructions,
        advanced_overrides: tuning
            .advanced_overrides
            .iter()
            .map(|(key, value)| (key.as_str(), value))
            .collect(),
    }
}

fn normalize_reader_language(language: Option<&str>) -> Option<String> {
    language.and_then(|value| {
        let trimmed = value.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

fn reader_audio_cache_path(
    settings: &AppSettings,
    document: &DocumentUse,
    unit: &ReaderAudioCacheUnit,
    playback_rate: Option<f32>,
    language: Option<&str>,
) -> Result<(PathBuf, TtsVoicePreset), String> {
    let document_dir = document.cache_dir()?;
    let preset = reader_preset_for_request(settings, unit.preset_id.as_deref(), playback_rate)?;
    let normalized_language = normalize_reader_language(language);
    let key = ReaderAudioCacheKey {
        version: READER_AUDIO_CACHE_VERSION,
        document_id: document.document_id(),
        unit_id: unit.id.trim(),
        text: unit.text.trim(),
        provider_id: &preset.provider_id,
        model_id: &preset.model_id,
        voice_id: &preset.voice_id,
        voice_profile_id: &preset.voice_profile_id,
        locale_snapshot: &preset.locale_snapshot,
        language: normalized_language.as_deref(),
        playback_rate,
        tuning: reader_audio_tuning_cache_key(&preset.tuning),
    };
    let key_bytes = serde_json::to_vec(&key)
        .map_err(|err| format!("Failed to encode Reader audio cache key: {err}"))?;
    let digest = Sha256::digest(&key_bytes);
    Ok((
        document_dir.join(format!("{}.wav", hex_digest(&digest))),
        preset,
    ))
}

fn reader_audio_cache_bytes(document: &DocumentUse) -> Result<u64, String> {
    let dir = document.cache_dir()?;
    if !dir.is_dir() {
        return Ok(0);
    }
    let mut total = 0u64;
    for entry in fs::read_dir(dir).map_err(|err| {
        format!(
            "Failed to read Reader audio cache '{}': {err}",
            dir.display()
        )
    })? {
        let entry =
            entry.map_err(|err| format!("Failed to read Reader audio cache entry: {err}"))?;
        let path = entry.path();
        if path.is_file() {
            total =
                total.saturating_add(entry.metadata().map(|metadata| metadata.len()).unwrap_or(0));
        }
    }
    Ok(total)
}

fn reader_audio_cache_status(
    settings: &AppSettings,
    document: &DocumentUse,
    units: &[ReaderAudioCacheUnit],
    playback_rate: Option<f32>,
    language: Option<&str>,
) -> Result<ReaderAudioCacheStatus, String> {
    let mut total_count = 0usize;
    let mut ready_count = 0usize;
    for unit in units {
        if unit.text.trim().is_empty() {
            continue;
        }
        total_count += 1;
        let (path, _) = reader_audio_cache_path(settings, document, unit, playback_rate, language)?;
        if path.is_file() {
            ready_count += 1;
        }
    }
    let cache_bytes = reader_audio_cache_bytes(document)?;
    Ok(ReaderAudioCacheStatus {
        total_count,
        ready_count,
        missing_count: total_count.saturating_sub(ready_count),
        cache_bytes,
    })
}

async fn prepare_reader_audio_cache_inner(
    app: AppHandle,
    manager: Arc<TtsManager>,
    document: Arc<DocumentUse>,
    units: Vec<ReaderAudioCacheUnit>,
    playback_rate: Option<f32>,
    language: Option<String>,
) -> Result<ReaderAudioCachePrepareResult, String> {
    ensure_reader_units_within_limits(units.iter().map(|unit| unit.text.as_str()), units.len())?;
    let settings = get_settings(&app);
    let mut total_count = 0usize;
    let mut reused_count = 0usize;
    let mut generated_count = 0usize;
    // Collect (wav, text) pairs that still need precise word alignment so we can
    // align them all in a single aligner process (one model load).
    let mut alignment_jobs: Vec<(PathBuf, String)> = Vec::new();
    let mut aligned_count = 0usize;

    for unit in &units {
        if unit.text.trim().is_empty() {
            continue;
        }
        total_count += 1;
        let (cache_path, cache_hit) = ensure_reader_audio_cache_unit(
            &ReaderAudioRenderContext {
                manager: Arc::clone(&manager),
                settings: &settings,
                document: document.clone(),
            },
            unit,
            playback_rate,
            language.as_deref(),
        )
        .await?;
        if cache_hit {
            reused_count += 1;
        } else {
            generated_count += 1;
        }
        if load_reader_word_timings(&cache_path, unit.text.trim()).is_none() {
            alignment_jobs.push((cache_path, unit.text.trim().to_string()));
        } else {
            aligned_count += 1;
        }
    }

    // This explicit preparation action owns optional precise timing setup.
    // Failure retains usable audio and reports the retryable fallback to callers.
    let alignment = if total_count == 0 {
        ReaderAlignmentOutcome::Skipped
    } else if alignment_jobs.is_empty() {
        ReaderAlignmentOutcome::Succeeded { aligned_count }
    } else {
        let result =
            run_reader_alignment(&app, &alignment_jobs, language.as_deref(), document.clone())
                .await;
        document.check()?;
        let (completed, error) = match result {
            Ok(count) => (count, None),
            Err(error) => {
                let count = alignment_jobs
                    .iter()
                    .filter(|(path, text)| load_reader_word_timings(path, text).is_some())
                    .count();
                (count, Some(error))
            }
        };
        aligned_count += completed;
        alignment_outcome(total_count, aligned_count, error)
    };

    document.check()?;
    Ok(ReaderAudioCachePrepareResult {
        total_count,
        reused_count,
        generated_count,
        cache_bytes: reader_audio_cache_bytes(&document)?,
        alignment,
    })
}

struct ReaderAudioRenderContext<'a> {
    manager: Arc<TtsManager>,
    settings: &'a AppSettings,
    document: Arc<DocumentUse>,
}

impl ReaderAudioRenderContext<'_> {
    fn check_cancelled(&self) -> Result<(), String> {
        self.document.check()
    }
}

async fn ensure_reader_audio_cache_unit(
    context: &ReaderAudioRenderContext<'_>,
    unit: &ReaderAudioCacheUnit,
    playback_rate: Option<f32>,
    language: Option<&str>,
) -> Result<(PathBuf, bool), String> {
    context.check_cancelled()?;
    let text = unit.text.trim().to_string();
    if text.is_empty() {
        return Err("There is no readable text for this Reader part.".to_string());
    }
    let (cache_path, preset) = reader_audio_cache_path(
        context.settings,
        &context.document,
        unit,
        playback_rate,
        language,
    )?;
    if cache_path.is_file() {
        return Ok((cache_path, true));
    }
    context.check_cancelled()?;
    let temp_paths = context
        .manager
        .synthesize_to_temp_files(
            SpeakRequest {
                text,
                locale: normalize_reader_language(language),
                preferred_voice_id: None,
                preset_id: None,
                inline_preset: Some(preset),
                trigger: Some("reader_audio_cache".to_string()),
                remember_last_output: false,
            },
            context.document.cancelled.clone(),
            Some(context.document.clone()),
        )
        .await?;
    store_reader_unit_audio(temp_paths, &cache_path, &context.document.cancelled)?;
    Ok((cache_path, false))
}

fn check_reader_render_cancellation(stop_flag: &AtomicBool) -> Result<(), String> {
    if stop_flag.load(Ordering::Acquire) {
        Err("Reader playback was cancelled or replaced.".into())
    } else {
        Ok(())
    }
}

fn store_reader_unit_audio(
    temp_paths: RenderedAudioFiles,
    cache_path: &Path,
    stop_flag: &AtomicBool,
) -> Result<(), String> {
    // The render result owns its files throughout decoding and atomic commit.
    check_reader_render_cancellation(stop_flag)?;
    let mut unit_samples = Vec::new();
    for temp_path in temp_paths.as_ref() {
        check_reader_render_cancellation(stop_flag)?;
        unit_samples.extend(decode_rendered_audio_file_mono(
            temp_path,
            READER_EXPORT_SAMPLE_RATE,
        )?);
    }
    if unit_samples.is_empty() {
        return Err("Reader audio generation produced no audio.".to_string());
    }
    check_reader_render_cancellation(stop_flag)?;
    let cache_dir = cache_path
        .parent()
        .ok_or("Missing Reader audio cache folder.")?;
    let staged = tempfile::NamedTempFile::new_in(cache_dir)
        .map_err(|err| format!("Failed to stage Reader audio: {err}"))?
        .into_temp_path();
    write_reader_export_wav(&unit_samples, READER_EXPORT_SAMPLE_RATE, &staged)?;
    check_reader_render_cancellation(stop_flag)?;
    staged.persist(cache_path).map_err(|err| {
        format!(
            "Failed to store Reader audio cache '{}': {err}",
            cache_path.display()
        )
    })?;
    Ok(())
}

/// Path of the precise word-timing sidecar next to a unit's cache WAV.
fn reader_word_timings_path(wav_path: &Path) -> PathBuf {
    wav_path.with_extension("words.json")
}

/// Duration of a cache WAV in milliseconds (read from its header).
fn reader_audio_wav_duration_ms(path: &Path) -> Option<u32> {
    let reader = hound::WavReader::open(path).ok()?;
    let spec = reader.spec();
    let frames = reader.len() as u64 / u64::from(spec.channels.max(1));
    let ms = frames.saturating_mul(1000) / u64::from(spec.sample_rate.max(1));
    Some(ms as u32)
}

#[derive(Deserialize)]
struct AlignedWordRecord {
    start_ms: u32,
    end_ms: u32,
}

/// Whitespace tokens of a unit, matching the frontend's per-word `<span>` split
/// exactly so word timings are index-aligned with what's on screen.
fn reader_word_tokens(text: &str) -> Vec<&str> {
    text.split_whitespace().collect()
}

/// Word timings for a unit: precise (Whisper forced alignment, cached as a
/// `.words.json` sidecar) when available, else a deterministic proportional
/// fallback so word-by-word highlighting always works. Returns `(words,
/// aligned)`.
fn reader_word_timings(
    wav_path: &Path,
    text: &str,
    duration_ms: u32,
) -> (Vec<ReaderWordTiming>, bool) {
    if let Some(words) = load_reader_word_timings(wav_path, text) {
        return (words, true);
    }
    (proportional_reader_word_timings(text, duration_ms), false)
}

fn load_reader_word_timings(wav_path: &Path, text: &str) -> Option<Vec<ReaderWordTiming>> {
    let bytes = fs::read(reader_word_timings_path(wav_path)).ok()?;
    let parsed: Vec<AlignedWordRecord> = serde_json::from_slice(&bytes).ok()?;
    let tokens = reader_word_tokens(text);
    // The aligner writes one record per whitespace token, in order. If the count
    // drifted (e.g. text changed), discard and fall back to proportional.
    if parsed.is_empty() || parsed.len() != tokens.len() {
        return None;
    }
    let mut last_end = 0u32;
    Some(
        parsed
            .into_iter()
            .zip(tokens)
            .map(|(record, token)| {
                let start_ms = record.start_ms.max(last_end);
                let end_ms = record.end_ms.max(start_ms);
                last_end = end_ms;
                ReaderWordTiming {
                    text: token.to_string(),
                    start_ms,
                    end_ms,
                }
            })
            .collect(),
    )
}

/// Distribute a unit's known audio duration across its words, weighting by
/// character count plus a pause after sentence/clause punctuation. Short units
/// re-sync at every boundary, so the visual drift within a unit stays small.
fn proportional_reader_word_timings(text: &str, duration_ms: u32) -> Vec<ReaderWordTiming> {
    let tokens = reader_word_tokens(text);
    if tokens.is_empty() {
        return Vec::new();
    }
    let weights: Vec<f64> = tokens
        .iter()
        .map(|token| {
            let chars = token.chars().count().max(1) as f64;
            let pause = if token.ends_with(['.', '!', '?', '…', '。', '！', '？']) {
                4.0
            } else if token.ends_with([',', ';', ':', '—', '–', '、', '，']) {
                2.0
            } else {
                0.0
            };
            chars + pause + 1.0
        })
        .collect();
    let total: f64 = weights.iter().sum::<f64>().max(1.0);
    let duration = f64::from(duration_ms.max(1));
    let mut acc = 0.0f64;
    let mut out = Vec::with_capacity(tokens.len());
    for (index, token) in tokens.iter().enumerate() {
        let start = (acc / total) * duration;
        acc += weights[index];
        let end = (acc / total) * duration;
        out.push(ReaderWordTiming {
            text: (*token).to_string(),
            start_ms: start.round() as u32,
            end_ms: end.round() as u32,
        });
    }
    if let Some(last) = out.last_mut() {
        last.end_ms = duration_ms;
    }
    out
}

/// Run precise word alignment over a batch of (wav, text) jobs in a single
/// aligner process (one model load). Writes a `.words.json` sidecar next to each
/// WAV. Best-effort: errors are returned to the caller, which logs and continues
/// with proportional timings.
async fn run_reader_alignment(
    app: &AppHandle,
    jobs: &[(PathBuf, String)],
    language: Option<&str>,
    document: Arc<DocumentUse>,
) -> Result<usize, String> {
    document.check()?;
    if jobs.is_empty() {
        return Ok(0);
    }
    let setup_document = document.clone();
    let setup_app = app.clone();
    let (python, script) = tokio::task::spawn_blocking(move || {
        setup_document.check()?;
        let python = crate::commands::reader::ReaderRuntimes::ensure(
            &setup_app,
            crate::commands::reader::ReaderRuntimeProfile::Align,
            setup_document.cancelled.clone(),
        )?;
        setup_document.check()?;
        let script = crate::commands::reader::resolve_reader_script(&setup_app, "reader_align.py")?;
        Ok::<_, String>((python, script))
    })
    .await
    .map_err(|err| format!("Reader alignment setup task failed: {err}"))??;
    document.check()?;

    let items: Vec<serde_json::Value> = jobs
        .iter()
        .map(|(wav, text)| {
            serde_json::json!({
                "wav": wav.to_string_lossy(),
                "text": text,
                "out": reader_word_timings_path(wav).to_string_lossy(),
            })
        })
        .collect();
    let manifest = serde_json::json!({
        "language": normalize_reader_language(language),
        "items": items,
    });
    let manifest_bytes = serde_json::to_vec(&manifest)
        .map_err(|err| format!("Failed to encode alignment manifest: {err}"))?;
    let manifest = stage_reader_alignment_manifest(&manifest_bytes)?;
    let manifest_for_task = manifest.path().to_path_buf();
    let output = tokio::task::spawn_blocking(move || {
        // Keep the private input alive through actual child drain, even if its
        // awaiting future is dropped or cancelled.
        let _manifest = manifest;
        document.check()?;
        let model = python.alignment_model();
        let mut command = python.command();
        command
            .arg(&script)
            .arg("--manifest")
            .arg(&manifest_for_task)
            .arg("--model-dir")
            .arg(model)
            .env("HF_HUB_OFFLINE", "1")
            .env("TRANSFORMERS_OFFLINE", "1")
            .env("PYTHONUNBUFFERED", "1");
        // Alignment is best effort, with the existing unbounded batch duration.
        // Its document/caller flag now stops and reaps the exact helper tree.
        let output = crate::owned_command::run(
            command,
            &document.cancelled,
            None,
            crate::owned_command::Stdout::Tail,
        )
        .map_err(|error| error.to_string())?;
        document.check()?;
        Ok::<_, String>(output)
    })
    .await
    .map_err(|err| format!("Reader alignment task failed to join: {err}"))??;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("Reader aligner exited with status {}", output.status)
        } else {
            stderr
        });
    }
    verify_reader_alignment_result(&output.stdout, jobs)
}

fn stage_reader_alignment_manifest(bytes: &[u8]) -> Result<tempfile::NamedTempFile, String> {
    let mut file = tempfile::Builder::new()
        .prefix("voxjot-reader-align-")
        .suffix(".json")
        .tempfile()
        .map_err(|e| format!("Cannot create private Reader alignment input: {e}"))?;
    std::io::Write::write_all(file.as_file_mut(), bytes)
        .map_err(|e| format!("Cannot write Reader alignment input: {e}"))?;
    Ok(file)
}

fn alignment_outcome(
    total: usize,
    aligned: usize,
    error: Option<String>,
) -> ReaderAlignmentOutcome {
    if aligned == total && error.is_none() {
        ReaderAlignmentOutcome::Succeeded {
            aligned_count: aligned,
        }
    } else {
        ReaderAlignmentOutcome::Fallback {
            aligned_count: aligned,
            pending_count: total.saturating_sub(aligned),
            reason: error.unwrap_or_else(|| "Some parts could not receive precise word timings. Audio remains usable; retry preparation to try again.".into()),
        }
    }
}

fn verify_reader_alignment_result(
    stdout: &[u8],
    jobs: &[(PathBuf, String)],
) -> Result<usize, String> {
    #[derive(Deserialize)]
    struct Summary {
        aligned: usize,
        total: usize,
    }
    let output = String::from_utf8_lossy(stdout);
    let summary: Summary = serde_json::from_str(
        output
            .lines()
            .rev()
            .find(|s| !s.trim().is_empty())
            .unwrap_or_default(),
    )
    .map_err(|_| "Reader alignment returned an invalid completion report.")?;
    let count = jobs
        .iter()
        .filter(|(path, text)| load_reader_word_timings(path, text).is_some())
        .count();
    if summary.total != jobs.len() || summary.aligned != count {
        return Err("Reader alignment did not produce its reported word timings. Audio remains usable; retry preparation.".into());
    }
    Ok(count)
}

fn reader_samples_to_ms(sample_count: usize) -> u32 {
    ((sample_count as f64 / f64::from(READER_EXPORT_SAMPLE_RATE)) * 1000.0).round() as u32
}

/// Escape a value for the ffmetadata (FFMETADATA1) format.
fn escape_ffmetadata(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(ch, '=' | ';' | '#' | '\\' | '\n') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn build_ffmetadata(
    title: Option<&str>,
    author: Option<&str>,
    chapters: &[(String, u32, u32)],
) -> String {
    let mut out = String::from(";FFMETADATA1\n");
    if let Some(title) = title.filter(|value| !value.trim().is_empty()) {
        out.push_str(&format!("title={}\n", escape_ffmetadata(title.trim())));
        out.push_str(&format!("album={}\n", escape_ffmetadata(title.trim())));
    }
    if let Some(author) = author.filter(|value| !value.trim().is_empty()) {
        out.push_str(&format!("artist={}\n", escape_ffmetadata(author.trim())));
        out.push_str(&format!(
            "album_artist={}\n",
            escape_ffmetadata(author.trim())
        ));
    }
    for (chapter_title, start_ms, end_ms) in chapters {
        out.push_str("[CHAPTER]\nTIMEBASE=1/1000\n");
        out.push_str(&format!("START={start_ms}\n"));
        out.push_str(&format!("END={end_ms}\n"));
        out.push_str(&format!("title={}\n", escape_ffmetadata(chapter_title)));
    }
    out
}

/// Decode an optional `data:image/...;base64,...` cover into a temp file.
fn write_cover_temp(cover_data_url: Option<&str>) -> Option<PathBuf> {
    use base64::Engine as _;
    let data_url = cover_data_url?.trim();
    let comma = data_url.find(',')?;
    let header = &data_url[..comma];
    if !header.contains("base64") {
        return None;
    }
    let extension = if header.contains("jpeg") || header.contains("jpg") {
        "jpg"
    } else {
        "png"
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data_url[comma + 1..].trim().as_bytes())
        .ok()?;
    // Skip an empty or oversized cover rather than embedding unbounded bytes;
    // the audiobook still exports without art.
    if bytes.is_empty() || bytes.len() > READER_MAX_COVER_BYTES {
        return None;
    }
    let path = std::env::temp_dir().join(format!(
        "voxjot-reader-cover-{}.{extension}",
        Uuid::new_v4()
    ));
    fs::write(&path, bytes).ok()?;
    Some(path)
}

fn reader_temp_sibling_path(target: &Path, suffix: &str) -> PathBuf {
    let stem = target
        .file_stem()
        .and_then(|value| value.to_str())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("reader-export");
    let file_name = format!("{stem}.voxjot-{}.{}", Uuid::new_v4(), suffix);
    target
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(|parent| parent.join(&file_name))
        .unwrap_or_else(|| PathBuf::from(file_name))
}

fn replace_with_completed_output(source: &Path, target: &Path) -> Result<(), String> {
    let result = crate::atomic_file::replace_file(source, target);
    result.map_err(|error| {
        format!(
            "Could not activate the completed audiobook; the previous export is retained: {error}"
        )
    })
}

#[derive(Default)]
pub(crate) struct ReaderExportArtifacts(Vec<PathBuf>);
impl ReaderExportArtifacts {
    pub(crate) fn own(&mut self, path: PathBuf) -> PathBuf {
        self.0.push(path.clone());
        path
    }
}
impl Drop for ReaderExportArtifacts {
    fn drop(&mut self) {
        for path in &self.0 {
            if let Err(error) = fs::remove_file(path) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    log::warn!("Failed to remove Reader export staging file: {error}");
                }
            }
        }
    }
}

fn reader_audiobook_codec_args(
    temp_wav: &Path,
    meta_path: &Path,
    cover_path: Option<&Path>,
    format: &str,
    encoded_path: &Path,
) -> Vec<String> {
    let mut args: Vec<String> = vec!["-y".into(), "-i".into()];
    args.push(temp_wav.to_string_lossy().to_string());
    args.push("-i".into());
    args.push(meta_path.to_string_lossy().to_string());
    if let Some(cover) = cover_path.as_ref() {
        args.push("-i".into());
        args.push(cover.to_string_lossy().to_string());
    }
    args.push("-map".into());
    args.push("0:a".into());
    if cover_path.is_some() {
        args.push("-map".into());
        args.push("2:v".into());
    }
    args.push("-map_metadata".into());
    args.push("1".into());
    match format {
        "m4b" => {
            args.extend(["-c:a".into(), "aac".into(), "-b:a".into(), "96k".into()]);
            if cover_path.is_some() {
                args.extend([
                    "-c:v".into(),
                    "mjpeg".into(),
                    "-disposition:v".into(),
                    "attached_pic".into(),
                ]);
            }
            args.extend(["-f".into(), "ipod".into()]);
        }
        "mp3" => {
            args.extend([
                "-c:a".into(),
                "libmp3lame".into(),
                "-b:a".into(),
                "128k".into(),
                "-id3v2_version".into(),
                "4".into(),
            ]);
            if cover_path.is_some() {
                args.extend(["-c:v".into(), "mjpeg".into()]);
            }
        }
        _ => unreachable!(),
    }
    args.push(encoded_path.to_string_lossy().to_string());
    args
}

#[allow(clippy::too_many_arguments)]
async fn export_reader_audiobook_inner(
    app: AppHandle,
    manager: Arc<TtsManager>,
    document: Arc<DocumentUse>,
    chapters: Vec<ReaderAudiobookChapter>,
    output_path: String,
    format: String,
    playback_rate: Option<f32>,
    language: Option<String>,
    title: Option<String>,
    author: Option<String>,
    cover_data_url: Option<String>,
) -> Result<ReaderAudiobookResult, String> {
    let format = format.trim().to_lowercase();
    if !matches!(format.as_str(), "m4b" | "mp3" | "wav") {
        return Err(format!("Unsupported audiobook format '{format}'."));
    }
    let media = if format != "wav" {
        let owner = app
            .try_state::<Arc<crate::media_runtime::MediaRuntime>>()
            .map(|owner| owner.inner().clone())
            .ok_or("The app-managed media runtime is unavailable.")?;
        owner.require_configured()?;
        Some(owner)
    } else {
        None
    };
    let target = PathBuf::from(output_path.trim());
    if target.as_os_str().is_empty() {
        return Err("Choose where to save the audiobook.".to_string());
    }
    if let Some(parent) = target
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)
            .map_err(|err| format!("Failed to create audiobook export folder: {err}"))?;
    }

    // Cap total input before synthesizing anything.
    let total_units: usize = chapters.iter().map(|chapter| chapter.units.len()).sum();
    ensure_reader_units_within_limits(
        chapters
            .iter()
            .flat_map(|chapter| chapter.units.iter())
            .map(|unit| unit.text.as_str()),
        total_units,
    )?;

    let settings = get_settings(&app);
    let gap_samples =
        (READER_EXPORT_SAMPLE_RATE as f32 * READER_EXPORT_UNIT_GAP_SECONDS).round() as usize;

    // Stream samples straight to a WAV on disk (the final target for `wav`, or a
    // temp staging file for ffmpeg) so the whole book never sits in memory.
    let mut artifacts = ReaderExportArtifacts::default();
    let wav_path = artifacts.own(reader_temp_sibling_path(&target, "tmp.wav"));
    let wav_spec = WavSpec {
        channels: 1,
        sample_rate: READER_EXPORT_SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer =
        WavWriter::create(&wav_path, wav_spec).map_err(|err| format!("WAV write error: {err}"))?;
    let mut total_samples = 0usize;
    let mut chapter_marks: Vec<(String, u32, u32)> = Vec::new();
    let mut unit_count = 0usize;

    for (chapter_index, chapter) in chapters.iter().enumerate() {
        let chapter_start = total_samples;
        for unit in &chapter.units {
            if unit.text.trim().is_empty() {
                continue;
            }
            let (cache_path, _) = ensure_reader_audio_cache_unit(
                &ReaderAudioRenderContext {
                    manager: Arc::clone(&manager),
                    settings: &settings,
                    document: document.clone(),
                },
                unit,
                playback_rate,
                language.as_deref(),
            )
            .await?;
            let decoded = decode_rendered_audio_file_mono(&cache_path, READER_EXPORT_SAMPLE_RATE)?;
            if decoded.is_empty() {
                continue;
            }
            if total_samples > 0 && gap_samples > 0 {
                write_reader_wav_silence(&mut writer, gap_samples)?;
                total_samples += gap_samples;
            }
            write_reader_wav_samples(&mut writer, &decoded)?;
            total_samples += decoded.len();
            unit_count += 1;
        }
        if total_samples > chapter_start {
            let chapter_title = if chapter.title.trim().is_empty() {
                format!("Chapter {}", chapter_index + 1)
            } else {
                chapter.title.trim().to_string()
            };
            chapter_marks.push((
                chapter_title,
                reader_samples_to_ms(chapter_start),
                reader_samples_to_ms(total_samples),
            ));
        }
    }

    writer
        .finalize()
        .map_err(|err| format!("WAV finalize error: {err}"))?;

    if unit_count == 0 || total_samples == 0 {
        return Err("There is no readable text to export.".to_string());
    }
    let duration_ms = reader_samples_to_ms(total_samples);

    document.check()?;
    if format == "wav" {
        replace_with_completed_output(&wav_path, &target)?;
        return Ok(ReaderAudiobookResult {
            output_path: target.to_string_lossy().to_string(),
            chapter_count: chapter_marks.len(),
            unit_count,
            duration_ms,
            format,
        });
    }

    let media = media.expect("encoded formats require the configured media runtime");
    // The streamed WAV is the ffmpeg input; chapter metadata goes beside it.
    let temp_wav = wav_path;
    let meta_path = artifacts.own(reader_temp_sibling_path(&target, "ffmeta"));
    let metadata = build_ffmetadata(title.as_deref(), author.as_deref(), &chapter_marks);
    if let Err(err) = fs::write(&meta_path, metadata) {
        return Err(format!("Failed to write audiobook chapter metadata: {err}"));
    }
    let cover_path = write_cover_temp(cover_data_url.as_deref());
    if let Some(cover) = &cover_path {
        artifacts.own(cover.clone());
    }
    let encoded_path = artifacts.own(reader_temp_sibling_path(&target, &format!("tmp.{format}")));

    let args = reader_audiobook_codec_args(
        &temp_wav,
        &meta_path,
        cover_path.as_deref(),
        &format,
        &encoded_path,
    );

    encode_reader_output(
        media,
        args,
        document,
        artifacts,
        encoded_path,
        target.clone(),
    )
    .await?;

    Ok(ReaderAudiobookResult {
        output_path: target.to_string_lossy().to_string(),
        chapter_count: chapter_marks.len(),
        unit_count,
        duration_ms,
        format,
    })
}

/// The actual worker retains both its document and staging until media reap,
/// even when its async waiter is abandoned. Only a current successful result
/// can atomically replace the user's previous export.
pub(crate) async fn encode_reader_output(
    media: Arc<crate::media_runtime::MediaRuntime>,
    args: Vec<String>,
    document: Arc<DocumentUse>,
    artifacts: ReaderExportArtifacts,
    encoded_path: PathBuf,
    target: PathBuf,
) -> Result<(), String> {
    // The worker owns staging until its exact child is reaped, even when the
    // waiting HTTP/UI future is dropped. Windows must not unlink an open file.
    let encoder_document = document.clone();
    let (run, _artifacts) = tokio::task::spawn_blocking(move || {
        let result = (|| {
            encoder_document.check()?;
            let cancellation =
                crate::cancellation::FlagCancellation::new(encoder_document.cancelled.clone());
            let output = media.run_ffmpeg(&args, &cancellation.token())?;
            encoder_document.check()?;
            Ok::<_, String>(output)
        })();
        drop(encoder_document);
        (result, artifacts)
    })
    .await
    .map_err(|error| format!("Audiobook encode task failed to join: {error}"))?;
    let output = run?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let tail = stderr.trim().lines().last().unwrap_or("").to_string();
        return Err(format!(
            "ffmpeg failed to encode the audiobook ({}): {}",
            output.status, tail
        ));
    }

    document.check()?;
    replace_with_completed_output(&encoded_path, &target)?;

    Ok(())
}

fn decode_rendered_audio_file_mono(
    path: &Path,
    target_sample_rate: u32,
) -> Result<Vec<f32>, String> {
    let file = File::open(path).map_err(|err| {
        format!(
            "Failed to open rendered Reader audio '{}': {err}",
            path.display()
        )
    })?;
    let decoder = rodio::Decoder::try_from(file).map_err(|err| {
        format!(
            "Failed to decode rendered Reader audio '{}': {err}",
            path.display()
        )
    })?;
    let channels = usize::from(decoder.channels()).max(1);
    let sample_rate = decoder.sample_rate();
    let interleaved = decoder.collect::<Vec<f32>>();
    let mono = if channels == 1 {
        interleaved
    } else {
        interleaved
            .chunks(channels)
            .map(|frame| frame.iter().sum::<f32>() / frame.len() as f32)
            .collect::<Vec<_>>()
    };
    Ok(resample_reader_audio_linear(
        &mono,
        sample_rate,
        target_sample_rate,
    ))
}

fn resample_reader_audio_linear(samples: &[f32], source_rate: u32, target_rate: u32) -> Vec<f32> {
    if samples.is_empty() || source_rate == target_rate {
        return samples.to_vec();
    }

    let output_len =
        ((samples.len() as f64 * target_rate as f64) / source_rate as f64).round() as usize;
    if output_len == 0 {
        return Vec::new();
    }
    if samples.len() == 1 {
        return vec![samples[0]; output_len];
    }

    let ratio = source_rate as f64 / target_rate as f64;
    (0..output_len)
        .map(|index| {
            let source_pos = index as f64 * ratio;
            let left = source_pos.floor() as usize;
            let right = (left + 1).min(samples.len() - 1);
            let frac = (source_pos - left as f64) as f32;
            samples[left] * (1.0 - frac) + samples[right] * frac
        })
        .collect()
}

/// Append f32 samples to an open WAV writer as clamped i16 (shared by the
/// streaming audiobook export and the flat WAV export).
fn write_reader_wav_samples<W: std::io::Write + std::io::Seek>(
    writer: &mut WavWriter<W>,
    samples: &[f32],
) -> Result<(), String> {
    for sample in samples {
        let sample_i16 = (sample * i16::MAX as f32).clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        writer
            .write_sample(sample_i16)
            .map_err(|err| format!("WAV sample write error: {err}"))?;
    }
    Ok(())
}

/// Append `count` silent samples to an open WAV writer (inter-unit gaps).
fn write_reader_wav_silence<W: std::io::Write + std::io::Seek>(
    writer: &mut WavWriter<W>,
    count: usize,
) -> Result<(), String> {
    for _ in 0..count {
        writer
            .write_sample(0i16)
            .map_err(|err| format!("WAV sample write error: {err}"))?;
    }
    Ok(())
}

fn write_reader_export_wav(
    samples: &[f32],
    sample_rate: u32,
    output_path: &Path,
) -> Result<(), String> {
    let spec = WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer =
        WavWriter::create(output_path, spec).map_err(|err| format!("WAV write error: {err}"))?;
    write_reader_wav_samples(&mut writer, samples)?;
    writer
        .finalize()
        .map_err(|err| format!("WAV finalize error: {err}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    #[test]
    fn reader_unit_cancel_cleans_all_intermediates_and_keeps_prior_cache() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("unit.wav");
        fs::write(&target, b"prior cache").unwrap();
        let files: Vec<_> = (0..2)
            .map(|i| {
                let path = root.path().join(format!("render-{i}.wav"));
                write_reader_export_wav(&vec![0.2; 2400], READER_EXPORT_SAMPLE_RATE, &path)
                    .unwrap();
                path
            })
            .collect();
        let error = store_reader_unit_audio(files.clone().into(), &target, &AtomicBool::new(true))
            .unwrap_err();
        assert!(error.contains("cancelled"));
        assert_eq!(fs::read(&target).unwrap(), b"prior cache");
        assert!(files.iter().all(|path| !path.exists()));
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn reader_unit_decode_failure_cleans_every_file_and_preserves_prior_cache() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("unit.wav");
        fs::write(&target, b"prior cache").unwrap();
        let first = root.path().join("valid.wav");
        write_reader_export_wav(&vec![0.2; 2400], READER_EXPORT_SAMPLE_RATE, &first).unwrap();
        let corrupt = root.path().join("corrupt.wav");
        fs::write(&corrupt, b"not audio").unwrap();
        let third = root.path().join("unvisited.wav");
        fs::write(&third, b"also owned").unwrap();
        assert!(store_reader_unit_audio(
            vec![first, corrupt, third].into(),
            &target,
            &AtomicBool::new(false)
        )
        .is_err());
        assert_eq!(fs::read(&target).unwrap(), b"prior cache");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn concurrent_reader_unit_commits_are_complete_decodable_files_without_shared_staging() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("unit.wav");
        write_reader_export_wav(&vec![0.1; 1200], READER_EXPORT_SAMPLE_RATE, &target).unwrap();
        let barrier = Arc::new(std::sync::Barrier::new(3));
        let workers: Vec<_> = [2400usize, 4800]
            .into_iter()
            .map(|length| {
                let source = root.path().join(format!("source-{length}.wav"));
                write_reader_export_wav(&vec![0.2; length], READER_EXPORT_SAMPLE_RATE, &source)
                    .unwrap();
                let target = target.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    store_reader_unit_audio(vec![source].into(), &target, &AtomicBool::new(false))
                        .unwrap();
                })
            })
            .collect();
        barrier.wait();
        for _ in 0..100 {
            let wav = hound::WavReader::open(&target).unwrap();
            assert!([1200, 2400, 4800].contains(&wav.len()));
        }
        for worker in workers {
            worker.join().unwrap();
        }
        let mut wav = hound::WavReader::open(&target).unwrap();
        assert!([2400, 4800].contains(&wav.len()));
        assert!(wav.samples::<i16>().all(|sample| sample.unwrap() > 0));
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn reader_http_disconnect_cancels_its_render_without_touching_audible_playback() {
        let policy = Arc::new(crate::audio_policy::AudioPolicy::default());
        let audible = policy.begin_playback().unwrap();
        let scope = crate::tts::TtsRenderCancellation::for_policy(&policy);
        let render_flag = scope.flag.clone();
        drop(scope);
        assert!(render_flag.load(Ordering::Acquire));
        assert!(!audible.cancellation().load(Ordering::Acquire));
    }

    #[test]
    fn reader_unit_limits_reject_too_many_units() {
        let err = ensure_reader_units_within_limits(
            std::iter::repeat_n("ok", READER_MAX_UNITS + 1),
            READER_MAX_UNITS + 1,
        )
        .unwrap_err();

        assert!(err.contains("too many parts"));
    }

    #[test]
    fn reader_unit_limits_reject_oversized_unit() {
        let text = "x".repeat(READER_MAX_UNIT_CHARS + 1);
        let err = ensure_reader_units_within_limits(std::iter::once(text.as_str()), 1).unwrap_err();

        assert!(err.contains("too long"));
    }

    #[test]
    fn reader_unit_limits_reject_total_text_over_limit() {
        let unit = "x".repeat(READER_MAX_UNIT_CHARS);
        let count = (READER_MAX_TOTAL_CHARS / READER_MAX_UNIT_CHARS) + 1;
        let err =
            ensure_reader_units_within_limits(std::iter::repeat_n(unit.as_str(), count), count)
                .unwrap_err();

        assert!(err.contains("too large"));
    }

    #[test]
    fn reader_cover_temp_skips_oversized_cover() {
        let data = vec![0u8; READER_MAX_COVER_BYTES + 1];
        let encoded = base64::engine::general_purpose::STANDARD.encode(data);
        let data_url = format!("data:image/png;base64,{encoded}");

        assert!(write_cover_temp(Some(&data_url)).is_none());
    }

    #[test]
    fn completed_export_replaces_atomically_and_failed_activation_keeps_prior_output() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("book.wav");
        let staged = reader_temp_sibling_path(&target, "tmp.wav");
        fs::write(&target, b"prior usable output").unwrap();
        assert!(replace_with_completed_output(&staged, &target).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"prior usable output");
        fs::write(&staged, b"completed replacement").unwrap();
        replace_with_completed_output(&staged, &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"completed replacement");
        assert!(!staged.exists());
    }

    #[test]
    fn export_artifacts_remove_only_their_owned_temporary_files() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("book.mp3");
        fs::write(&target, b"keep").unwrap();
        let temporary = reader_temp_sibling_path(&target, "tmp.mp3");
        {
            let mut artifacts = ReaderExportArtifacts::default();
            artifacts.own(temporary.clone());
            fs::write(&temporary, b"partial").unwrap();
        }
        assert!(!temporary.exists());
        assert_eq!(fs::read(&target).unwrap(), b"keep");
    }

    #[test]
    #[ignore = "requires the real speech fixture; validates MP3/M4B chapters, cover and decodable output"]
    fn bundled_audiobook_encoder_preserves_chapters_cover_and_audio() {
        let directory = tempfile::tempdir().unwrap();
        let input =
            PathBuf::from(std::env::var("VOX_JOT_TEST_FFMPEG_AUDIO").expect("speech fixture"));
        let cover = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("icons/128x128.png");
        let metadata = directory.path().join("chapters.ffmeta");
        fs::write(
            &metadata,
            build_ffmetadata(
                Some("Two chapters"),
                Some("Vox Jot"),
                &[("First".into(), 0, 4000), ("Second".into(), 4000, 23000)],
            ),
        )
        .unwrap();
        let media = crate::media_runtime::MediaRuntime::default();
        media
            .configure_bundle(
                &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/media-runtime"),
            )
            .unwrap();
        for format in ["mp3", "m4b"] {
            let target = directory.path().join(format!("book.{format}"));
            fs::write(&target, b"previous export").unwrap();
            let staged = reader_temp_sibling_path(&target, &format!("tmp.{format}"));
            let args =
                reader_audiobook_codec_args(&input, &metadata, Some(&cover), format, &staged);
            let output = media
                .run_ffmpeg(&args, &crate::cancellation::Cancellation::default())
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(fs::read(&target).unwrap(), b"previous export");
            let (samples, rate) = media
                .read_file(
                    staged.to_str().unwrap(),
                    16000,
                    &crate::cancellation::Cancellation::default(),
                )
                .unwrap();
            assert_eq!(rate, 16000);
            assert!(samples.len() > 320000 && samples.iter().all(|sample| sample.is_finite()));
            let tags = media
                .run_ffmpeg(
                    &[
                        "-i".into(),
                        staged.to_string_lossy().into(),
                        "-f".into(),
                        "ffmetadata".into(),
                        "pipe:1".into(),
                    ],
                    &crate::cancellation::Cancellation::default(),
                )
                .unwrap();
            assert!(tags.status.success());
            let text = String::from_utf8_lossy(&tags.stdout);
            assert!(
                text.contains("title=Two chapters")
                    && text.matches("[CHAPTER]").count() == 2
                    && text.contains("title=First")
                    && text.contains("title=Second")
            );
            let image = media
                .run_ffmpeg(
                    &[
                        "-i".into(),
                        staged.to_string_lossy().into(),
                        "-map".into(),
                        "0:v:0".into(),
                        "-c:v".into(),
                        "copy".into(),
                        "-f".into(),
                        "image2pipe".into(),
                        "pipe:1".into(),
                    ],
                    &crate::cancellation::Cancellation::default(),
                )
                .unwrap();
            assert!(image.status.success() && image.stdout.starts_with(&[0xff, 0xd8]));
            replace_with_completed_output(&staged, &target).unwrap();
            assert!(fs::metadata(&target).unwrap().len() > 1000 && !staged.exists());
        }
        media.shutdown().unwrap();
    }
}

#[tauri::command]
#[specta::specta]
pub fn get_available_tts_packs(app: AppHandle) -> Result<Vec<TtsPackInfo>, String> {
    let manager = app.state::<Arc<TtsManager>>();
    Ok(manager.get_available_packs())
}

#[tauri::command]
#[specta::specta]
pub fn install_tts_model(
    app: AppHandle,
    provider_id: String,
    model_id: String,
) -> Result<(), String> {
    let installation = crate::tts::Installation::begin(&provider_id, &model_id)?;
    let manager = app.state::<Arc<TtsManager>>().inner().clone();
    tauri::async_runtime::spawn(async move {
        if let Err(error) = manager.install_model(installation).await {
            warn!("TTS model installation failed for {provider_id}/{model_id}: {error}");
        }
    });
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn remove_tts_model(
    app: AppHandle,
    provider_id: String,
    model_id: String,
) -> Result<(), String> {
    let manager = app.state::<Arc<TtsManager>>().inner().clone();
    run_background("tts-remove-pack", move || async move {
        manager.remove_model(&provider_id, &model_id)
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub fn list_tts_voice_presets(app: AppHandle) -> Result<Vec<TtsVoicePreset>, String> {
    let profiles = list_voice_profiles(&app)?;
    Ok(crate::settings::update(&app, |settings| {
        settings.delete_tts_presets_for_missing_profiles(
            profiles.iter().map(|profile| profile.id.as_str()),
        );
        settings.delete_tts_presets_for_models(crate::tts::retired_tts_model_ids().iter().copied());
        settings.tts_voice_presets.clone()
    }))
}

#[tauri::command]
#[specta::specta]
pub async fn materialize_tts_catalog_voice(
    app: AppHandle,
    selection: TtsCatalogVoiceSelection,
) -> Result<TtsVoicePreset, String> {
    run_background("tts-materialize-catalog-voice", move || async move {
        let prepared = PreparedCatalogVoice::new(selection)?;
        Ok(crate::settings::update(&app, |settings| {
            prepared.commit(settings)
        }))
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn update_default_tts_voice(
    app: AppHandle,
    expected: crate::settings::TtsVoiceSnapshot,
    input: TtsVoicePresetInput,
) -> Result<crate::settings::TtsVoiceSnapshot, String> {
    run_background("tts-update-default-voice", move || async move {
        crate::settings::try_update(&app, |settings| {
            settings.update_default_tts_voice(expected, input)
        })
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub fn create_tts_voice_preset(
    app: AppHandle,
    input: TtsVoicePresetInput,
) -> Result<TtsVoicePreset, String> {
    let preset = preset_from_input(input, None)?;
    crate::settings::update(&app, |settings| {
        settings.upsert_tts_preset(preset.clone());
        settings.set_active_tts_preset_id(Some(preset.id.clone()));
    });
    Ok(preset)
}

#[tauri::command]
#[specta::specta]
pub fn update_tts_voice_preset(
    app: AppHandle,
    preset_id: String,
    input: TtsVoicePresetInput,
) -> Result<TtsVoicePreset, String> {
    let preset = preset_from_input(input, Some(preset_id.clone()))?;
    crate::settings::try_update(&app, |settings| {
        if settings.tts_preset(&preset_id).is_none() {
            return Err(format!("Unknown voice preset '{}'.", preset_id));
        }
        settings.upsert_tts_preset(preset.clone());
        Ok(())
    })?;
    Ok(preset)
}

#[tauri::command]
#[specta::specta]
pub fn delete_tts_voice_preset(app: AppHandle, preset_id: String) -> Result<(), String> {
    crate::settings::try_update(&app, |settings| {
        if !settings.delete_tts_preset(&preset_id) {
            return Err(format!("Unknown voice preset '{}'.", preset_id));
        }
        Ok(())
    })
}

#[tauri::command]
#[specta::specta]
pub fn set_active_tts_voice_preset(
    app: AppHandle,
    preset_id: String,
) -> Result<TtsVoicePreset, String> {
    crate::settings::try_update(&app, |settings| {
        let preset = settings
            .tts_preset(&preset_id)
            .cloned()
            .ok_or_else(|| format!("Unknown voice preset '{}'.", preset_id))?;
        settings.set_active_tts_preset_id(Some(preset_id));
        Ok(preset)
    })
}

#[tauri::command]
#[specta::specta]
pub fn list_tts_voice_profiles(app: AppHandle) -> Result<Vec<TtsVoiceProfileDescriptor>, String> {
    list_voice_profiles(&app)
}

#[tauri::command]
#[specta::specta]
pub fn create_tts_voice_profile(
    app: AppHandle,
    label: String,
    description: Option<String>,
    transcript: Option<String>,
) -> Result<TtsVoiceProfileDescriptor, String> {
    create_voice_profile(&app, label, description, transcript)
}

#[tauri::command]
#[specta::specta]
pub async fn import_tts_voice_profile_sample(
    app: AppHandle,
    profile_id: String,
    source_path: String,
    transcript: Option<String>,
) -> Result<TtsVoiceProfileDescriptor, String> {
    import_tts_voice_profile_sample_impl(app, profile_id, source_path, transcript).await
}

pub(crate) async fn import_tts_voice_profile_sample_impl(
    app: AppHandle,
    profile_id: String,
    source_path: String,
    transcript: Option<String>,
) -> Result<TtsVoiceProfileDescriptor, String> {
    let scope = crate::cancellation::CancellationScope::default();
    let cancellation = scope.token();
    let settings = crate::settings::get_settings(&app);
    tokio::task::spawn_blocking(move || {
        let descriptor =
            import_profile_reference_audio(&app, &profile_id, &source_path, transcript)?;
        let has_transcript = descriptor
            .transcript
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty());
        if has_transcript {
            return Ok(descriptor);
        }

        match maybe_backfill_profile_transcript(&app, &profile_id, |reference_audio_path| {
            if cancellation.is_cancelled() {
                return Err("Transcription cancelled.".into());
            }
            let transcription_manager = crate::managers::background_transcription(&app)
                .ok_or_else(|| {
                    "Selected background transcription engine is unavailable.".to_string()
                })?;
            let audio_16k = read_wav_as_mono_16k(reference_audio_path)?;
            if audio_16k.is_empty() {
                return Ok(None);
            }
            let (transcript, _) = transcription_manager
                .transcribe_with_segments_and_settings(
                    Arc::new(audio_16k),
                    settings.clone(),
                    crate::managers::TranscriptionTextPolicy::Dictation,
                    &cancellation,
                )
                .map_err(|err| format!("Failed to auto-transcribe voice reference audio: {err}"))?;
            if cancellation.is_cancelled() {
                return Err("Transcription cancelled.".into());
            }
            let trimmed = transcript.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            Ok(Some(trimmed.to_string()))
        }) {
            Ok(updated) => Ok(updated),
            Err(err) => {
                warn!(
                    "Could not auto-transcribe reference audio for profile '{}': {}",
                    profile_id, err
                );
                Ok(descriptor)
            }
        }
    })
    .await
    .map_err(|error| format!("Voice reference import task failed: {error}"))?
}

#[tauri::command]
#[specta::specta]
pub fn delete_tts_voice_profile(app: AppHandle, profile_id: String) -> Result<(), String> {
    delete_voice_profile(&app, &profile_id)
}

#[tauri::command]
#[specta::specta]
pub fn set_active_improvement_profile(
    app: AppHandle,
    profile_id: String,
    enabled: bool,
) -> Result<TtsVoiceProfileDescriptor, String> {
    set_continuous_improvement(&app, &profile_id, enabled)
}

#[tauri::command]
#[specta::specta]
pub fn clear_profile_collected_data(
    app: AppHandle,
    profile_id: String,
) -> Result<TtsVoiceProfileDescriptor, String> {
    clear_collected_data(&app, &profile_id)
}

#[tauri::command]
#[specta::specta]
pub async fn convert_voice_sample(
    app: AppHandle,
    source_path: String,
    profile_id: String,
    tau: Option<f32>,
    provider_id: Option<String>,
    model_id: Option<String>,
) -> Result<VoiceChangerResult, String> {
    let source = PathBuf::from(source_path.trim());
    convert_voice_source(app, source, profile_id, tau, provider_id, model_id).await
}

#[tauri::command]
#[specta::specta]
pub async fn convert_voice_recording(
    app: AppHandle,
    wav_bytes: Vec<u8>,
    profile_id: String,
    tau: Option<f32>,
    provider_id: Option<String>,
    model_id: Option<String>,
) -> Result<VoiceChangerResult, String> {
    if wav_bytes.is_empty() {
        return Err("No microphone audio was captured.".to_string());
    }

    let app_data_dir = crate::portable::app_data_dir(&app)
        .map_err(|err| format!("Failed to resolve app data directory: {err}"))?;
    let source_dir = app_data_dir.join("voice-changer").join("sources");
    std::fs::create_dir_all(&source_dir)
        .map_err(|err| format!("Failed to create Voice Changer source directory: {err}"))?;
    let source = source_dir.join(format!(
        "voice-changer-source-{}-{}.wav",
        chrono::Utc::now().format("%Y%m%d-%H%M%S"),
        Uuid::new_v4()
    ));
    std::fs::write(&source, wav_bytes)
        .map_err(|err| format!("Failed to save microphone recording: {err}"))?;

    convert_voice_source(app, source, profile_id, tau, provider_id, model_id).await
}

fn resolve_voice_changer_model(
    provider_id: Option<String>,
    model_id: Option<String>,
) -> Result<(String, String), String> {
    let requested_model_id = model_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let provider_id = provider_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or({
            if matches!(
                requested_model_id,
                Some("chatterbox" | "chatterbox-turbo" | "chatterbox-multilingual")
            ) {
                "chatterbox"
            } else {
                "openvoice"
            }
        });
    let model_id = requested_model_id.unwrap_or(provider_id);

    let supported = matches!(
        (provider_id, model_id),
        ("openvoice", "openvoice")
            | ("chatterbox", "chatterbox")
            | ("chatterbox", "chatterbox-turbo")
            | ("chatterbox", "chatterbox-multilingual")
    );
    if !supported {
        return Err(format!(
            "{provider_id}/{model_id} does not support Voice Changer audio conversion."
        ));
    }

    Ok((provider_id.to_string(), model_id.to_string()))
}

async fn convert_voice_source(
    app: AppHandle,
    source: PathBuf,
    profile_id: String,
    tau: Option<f32>,
    provider_id: Option<String>,
    model_id: Option<String>,
) -> Result<VoiceChangerResult, String> {
    if !source.exists() {
        return Err(format!("Source audio file not found: {}", source.display()));
    }

    if source
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.eq_ignore_ascii_case("wav"))
        != Some(true)
    {
        return Err("Voice Changer currently accepts WAV source audio.".to_string());
    }

    let (provider_id, model_id) = resolve_voice_changer_model(provider_id, model_id)?;
    let profile = resolve_voice_profile(&app, &profile_id)?;
    let tts = app
        .try_state::<Arc<TtsManager>>()
        .ok_or_else(|| "Speech output manager is not available.".to_string())?;
    let model = tts.acquire_managed_model(&provider_id, Some(&model_id))?;
    tts.ensure_managed_speech_runtime_available(&provider_id)
        .await?;
    let sidecar = app
        .try_state::<Arc<crate::sidecar::SidecarManager>>()
        .ok_or_else(|| "Speech runtime manager is not available.".to_string())?;
    let sidecar = Arc::clone(&*sidecar);
    let session = tokio::task::spawn_blocking(move || sidecar.ensure_speech_runtime())
        .await
        .map_err(|err| format!("Failed to start Speech runtime: {err}"))??;

    let job = tts.managed_speech_job(session.clone(), model.clone(), None)?;
    let request_payload = serde_json::json!({
        "job_revision": job.revision(),
        "source_audio_path": source.to_string_lossy(),
        "model_binding": model.binding(),
        "provider_id": provider_id.clone(),
        "model": model_id.clone(),
        "profile_id": profile_id,
        "tau": tau.unwrap_or(0.3).clamp(0.0, 1.0),
    });
    let response = session
        .request(
            crate::owned_speech_runtime::SpeechOperation::VoiceConversion,
            std::time::Duration::from_secs(300),
        )?
        .json(&request_payload)
        .send()
        .await
        .map_err(|err| format!("Voice Changer request failed: {err}"))?;

    if !response.status().is_success() {
        let status = response.status();
        let detail = response
            .text()
            .await
            .unwrap_or_else(|_| "No error detail returned.".to_string());
        return Err(format!("Voice Changer failed ({status}): {detail}"));
    }

    let proof = job.drain_proof(response.headers());
    let bytes = response
        .bytes()
        .await
        .map_err(|err| format!("Failed to read converted voice audio: {err}"))?;
    job.confirm_drained(proof);
    if bytes.is_empty() {
        return Err("Voice Changer returned empty audio.".to_string());
    }

    let app_data_dir = crate::portable::app_data_dir(&app)
        .map_err(|err| format!("Failed to resolve app data directory: {err}"))?;
    let output_dir = app_data_dir.join("voice-changer");
    std::fs::create_dir_all(&output_dir)
        .map_err(|err| format!("Failed to create Voice Changer output directory: {err}"))?;
    let output_path = output_dir.join(format!(
        "voice-changer-{}-{}.wav",
        chrono::Utc::now().format("%Y%m%d-%H%M%S"),
        Uuid::new_v4()
    ));
    std::fs::write(&output_path, bytes)
        .map_err(|err| format!("Failed to save converted voice audio: {err}"))?;

    Ok(VoiceChangerResult {
        source_path: source.to_string_lossy().to_string(),
        output_path: output_path.to_string_lossy().to_string(),
        target_profile_label: profile.label,
        provider_id,
        model_id,
    })
}

#[tauri::command]
#[specta::specta]
pub async fn tts_speak_with_preset(
    app: AppHandle,
    text: String,
    locale: Option<String>,
    preset_id: String,
    trigger: Option<String>,
    remember_last_output: Option<bool>,
) -> Result<(), String> {
    let normalized_preset_id = preset_id.trim().to_string();
    if normalized_preset_id.is_empty() {
        return Err("A voice preset is required for Reader playback.".to_string());
    }

    let manager = Arc::clone(&*app.state::<Arc<TtsManager>>());
    speak_request(
        manager,
        SpeakRequest {
            text,
            locale,
            preferred_voice_id: None,
            preset_id: Some(normalized_preset_id),
            inline_preset: None,
            trigger,
            remember_last_output: remember_last_output.unwrap_or(false),
        },
        "tts-command-speak-preset",
    )
    .await
    .map(|_| ())
}

#[tauri::command]
#[specta::specta]
pub async fn preview_tts_voice(
    app: AppHandle,
    voice_id: Option<String>,
    preview_text: Option<String>,
) -> Result<(), String> {
    let manager = Arc::clone(&*app.state::<Arc<TtsManager>>());
    speak_request(
        manager,
        default_preview_request(voice_id, normalize_optional_string(preview_text)),
        "tts-command-preview-voice",
    )
    .await
    .map(|_| ())
}

#[tauri::command]
#[specta::specta]
pub fn get_voice_profile_progress(
    app: AppHandle,
    profile_id: String,
) -> Result<TtsVoiceProfileDescriptor, String> {
    get_profile_progress(&app, &profile_id)
}

#[cfg(test)]
mod reader_alignment_tests {
    use super::*;
    #[test]
    fn audio_completion_distinguishes_precise_partial_failed_and_skipped_outcomes() {
        assert!(matches!(
            alignment_outcome(2, 2, None),
            ReaderAlignmentOutcome::Succeeded { aligned_count: 2 }
        ));
        assert!(matches!(
            alignment_outcome(2, 1, None),
            ReaderAlignmentOutcome::Fallback {
                aligned_count: 1,
                pending_count: 1,
                ..
            }
        ));
        assert!(matches!(
            alignment_outcome(2, 0, Some("model setup failed".into())),
            ReaderAlignmentOutcome::Fallback {
                aligned_count: 0,
                pending_count: 2,
                ..
            }
        ));
        assert!(matches!(
            alignment_outcome(2, 2, Some("unverified completion".into())),
            ReaderAlignmentOutcome::Fallback {
                pending_count: 0,
                ..
            }
        ));
        assert_eq!(
            serde_json::to_value(ReaderAlignmentOutcome::Skipped).unwrap()["status"],
            "skipped"
        );
    }
    #[test]
    fn process_success_requires_matching_real_word_timing_files() {
        let root = tempfile::tempdir().unwrap();
        let audio = root.path().join("unit.wav");
        let jobs = vec![(audio.clone(), "Two words.".into())];
        assert!(verify_reader_alignment_result(br#"{"aligned":1,"total":1}"#, &jobs).is_err());
        fs::write(
            reader_word_timings_path(&audio),
            br#"[{"start_ms":0,"end_ms":100},{"start_ms":100,"end_ms":200}]"#,
        )
        .unwrap();
        assert_eq!(
            verify_reader_alignment_result(br#"{"aligned":1,"total":1}"#, &jobs).unwrap(),
            1
        );
        assert!(verify_reader_alignment_result(br#"{"aligned":0,"total":1}"#, &jobs).is_err());
        assert!(verify_reader_alignment_result(br#"{"aligned":1,"total":2}"#, &jobs).is_err());
        assert!(verify_reader_alignment_result(b"not a report", &jobs).is_err());
    }
    #[test]
    fn incomplete_alignment_remains_an_explicit_retryable_fallback() {
        let root = tempfile::tempdir().unwrap();
        let jobs = vec![
            (root.path().join("one.wav"), "One.".into()),
            (root.path().join("two.wav"), "Two.".into()),
        ];
        fs::write(
            reader_word_timings_path(&jobs[0].0),
            br#"[{"start_ms":0,"end_ms":100}]"#,
        )
        .unwrap();
        let count = verify_reader_alignment_result(br#"{"aligned":1,"total":2}"#, &jobs).unwrap();
        assert!(matches!(
            alignment_outcome(2, count, None),
            ReaderAlignmentOutcome::Fallback {
                aligned_count: 1,
                pending_count: 1,
                ..
            }
        ));
    }
    #[test]
    fn present_but_invalid_precise_sidecars_are_retryable() {
        let root = tempfile::tempdir().unwrap();
        let audio = root.path().join("unit.wav");
        fs::write(
            reader_word_timings_path(&audio),
            br#"[{"start_ms":0,"end_ms":100}]"#,
        )
        .unwrap();
        assert!(load_reader_word_timings(&audio, "Two words.").is_none());
        assert_eq!(reader_word_timings(&audio, "Two words.", 300).0.len(), 2);
        assert!(!reader_word_timings(&audio, "Two words.", 300).1);
    }
    #[test]
    fn alignment_input_has_private_permissions_and_is_deleted_with_its_owner() {
        let file = stage_reader_alignment_manifest(b"private reader fixture input").unwrap();
        let path = file.path().to_path_buf();
        assert_eq!(fs::read(&path).unwrap(), b"private reader fixture input");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        }
        drop(file);
        assert!(!path.exists());
    }
}
