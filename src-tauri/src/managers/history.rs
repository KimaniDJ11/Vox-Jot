use anyhow::Result;
use chrono::{DateTime, Local, Utc};
use log::{debug, error, info, warn};
use rusqlite::{params, Connection, OptionalExtension};
use rusqlite_migration::{Migrations, M};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::{AppHandle, Emitter};
use uuid::Uuid;

use crate::audio_toolkit::save_wav_file;
use crate::pinned_target::{DeliveryRecord, DeliverySource};
use crate::screen_context::ContextCaptureStatus;
use crate::tts::TtsHistoryContext;
mod delivery;

/// Database migrations for transcription history.
/// Each migration is applied in order. The library tracks which migrations
/// have been applied using SQLite's user_version pragma.
///
/// Note: For users upgrading from tauri-plugin-sql, migrate_from_tauri_plugin_sql()
/// converts the old _sqlx_migrations table tracking to the user_version pragma,
/// ensuring migrations don't re-run on existing databases.
static MIGRATIONS: &[M] = &[
    M::up(
        "CREATE TABLE IF NOT EXISTS transcription_history (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            file_name TEXT NOT NULL,
            timestamp INTEGER NOT NULL,
            saved BOOLEAN NOT NULL DEFAULT 0,
            title TEXT NOT NULL,
            transcription_text TEXT NOT NULL
        );",
    ),
    M::up("ALTER TABLE transcription_history ADD COLUMN post_processed_text TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN post_process_prompt TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN dictionary_hits TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN pasted_text TEXT;"),
    // Field snapshot captured ~30s after paste
    M::up("ALTER TABLE transcription_history ADD COLUMN field_snapshot_text TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN field_snapshot_at INTEGER;"),
    M::up(
        "ALTER TABLE transcription_history ADD COLUMN field_snapshot_status TEXT NOT NULL DEFAULT 'not_requested';",
    ),
    M::up("ALTER TABLE transcription_history ADD COLUMN field_snapshot_error TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN source_language_detected TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN translation_target_language TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN translated_text TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN translation_route TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN translation_provider_id TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN translation_model_id TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN translation_origin TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN translation_destination TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN tts_requested BOOLEAN;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN tts_engine TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN tts_voice_id TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN tts_locale TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN tts_trigger TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN tts_status TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN screen_context_metadata TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN duration_ms INTEGER;"),
    M::up(
        "ALTER TABLE transcription_history ADD COLUMN display_title TEXT NOT NULL DEFAULT '';",
    ),
    M::up(
        "ALTER TABLE transcription_history ADD COLUMN display_title_source TEXT NOT NULL DEFAULT 'timestamp';",
    ),
    M::up("ALTER TABLE transcription_history ADD COLUMN summary TEXT;"),
    M::up(
        "ALTER TABLE transcription_history ADD COLUMN speaker_status TEXT NOT NULL DEFAULT 'not_analyzed';",
    ),
    M::up("ALTER TABLE transcription_history ADD COLUMN speaker_error TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN speaker_model_id TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN speaker_analyzed_at INTEGER;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN speaker_count INTEGER;"),
    M::up(
        "ALTER TABLE transcription_history ADD COLUMN speaker_labels_visible BOOLEAN NOT NULL DEFAULT 1;",
    ),
    M::up("ALTER TABLE transcription_history ADD COLUMN speaker_segments_json TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN speaker_transcript_text TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN speaker_display_names_json TEXT;"),
    M::up(
        "ALTER TABLE transcription_history ADD COLUMN markdown_export_status TEXT NOT NULL DEFAULT 'not_requested';",
    ),
    M::up("ALTER TABLE transcription_history ADD COLUMN markdown_export_path TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN markdown_export_error TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN markdown_exported_at INTEGER;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN markdown_export_settings_json TEXT;"),
    M::up(delivery::SCHEMA),
    M::up(delivery::CLEANUP_SCHEMA),
    M::up("ALTER TABLE transcription_history ADD COLUMN output_report TEXT;"),
    M::up("ALTER TABLE transcription_history RENAME COLUMN pasted_text TO output_text;"),
];

const HISTORY_SELECT_COLUMNS: &str = "id, file_name, timestamp, saved, title, transcription_text, post_processed_text, post_process_prompt, dictionary_hits, output_text, field_snapshot_text, field_snapshot_at, field_snapshot_status, field_snapshot_error, source_language_detected, translation_target_language, translated_text, translation_route, translation_provider_id, translation_model_id, translation_origin, translation_destination, tts_requested, tts_engine, tts_voice_id, tts_locale, tts_trigger, tts_status, screen_context_metadata, duration_ms, display_title, display_title_source, summary, speaker_status, speaker_error, speaker_model_id, speaker_analyzed_at, speaker_count, speaker_labels_visible, speaker_segments_json, speaker_transcript_text, speaker_display_names_json, markdown_export_status, markdown_export_path, markdown_export_error, markdown_exported_at, output_report, (SELECT record_json FROM pinned_deliveries WHERE source = 'history' AND source_id = CAST(transcription_history.id AS TEXT)) AS pinned_delivery";

fn history_audio_file_name(timestamp: i64) -> String {
    format!("vox-jot-{timestamp}-{}.wav", Uuid::new_v4())
}

const HISTORY_INSERT_SQL: &str = "INSERT INTO transcription_history (
                file_name,
                timestamp,
                saved,
                title,
                transcription_text,
                post_processed_text,
                post_process_prompt,
                dictionary_hits,
                output_text,
                source_language_detected,
                translation_target_language,
                translated_text,
                translation_route,
                translation_provider_id,
                translation_model_id,
                translation_origin,
                translation_destination,
                tts_requested,
                tts_engine,
                tts_voice_id,
                tts_locale,
                tts_trigger,
                tts_status,
                screen_context_metadata,
                duration_ms,
                display_title,
                display_title_source,
                speaker_status,
                speaker_labels_visible,
                output_report
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30)";

#[derive(Clone, Debug, Serialize, Deserialize, Type, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum FieldSnapshotStatus {
    #[default]
    NotRequested,
    Pending,
    Captured,
    Skipped,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum MarkdownExportStatus {
    #[default]
    NotRequested,
    Pending,
    Complete,
    Skipped,
    Failed,
}

impl MarkdownExportStatus {
    pub(crate) fn as_db_str(&self) -> &'static str {
        match self {
            Self::NotRequested => "not_requested",
            Self::Pending => "pending",
            Self::Complete => "complete",
            Self::Skipped => "skipped",
            Self::Failed => "failed",
        }
    }

    fn from_db_str(value: Option<&str>) -> Self {
        match value {
            Some("pending") => Self::Pending,
            Some("complete") => Self::Complete,
            Some("skipped") => Self::Skipped,
            Some("failed") => Self::Failed,
            _ => Self::NotRequested,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Type, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum DisplayTitleSource {
    #[default]
    Timestamp,
    Heuristic,
    Llm,
    User,
}

impl DisplayTitleSource {
    fn as_db_str(&self) -> &'static str {
        match self {
            Self::Timestamp => "timestamp",
            Self::Heuristic => "heuristic",
            Self::Llm => "llm",
            Self::User => "user",
        }
    }

    fn from_db_str(value: Option<&str>) -> Self {
        match value {
            Some("heuristic") => Self::Heuristic,
            Some("llm") => Self::Llm,
            Some("user") => Self::User,
            _ => Self::Timestamp,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Type, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SpeakerAnalysisStatus {
    #[default]
    NotAnalyzed,
    Running,
    Complete,
    Failed,
}

impl SpeakerAnalysisStatus {
    fn as_db_str(&self) -> &'static str {
        match self {
            Self::NotAnalyzed => "not_analyzed",
            Self::Running => "running",
            Self::Complete => "complete",
            Self::Failed => "failed",
        }
    }

    fn from_db_str(value: Option<&str>) -> Self {
        match value {
            Some("running") => Self::Running,
            Some("complete") | Some("stale") => Self::Complete,
            Some("failed") => Self::Failed,
            _ => Self::NotAnalyzed,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct HistoryEntry {
    pub id: i64,
    pub file_name: String,
    pub timestamp: i64,
    pub saved: bool,
    pub title: String,
    pub transcription_text: String,
    pub post_processed_text: Option<String>,
    pub post_process_prompt: Option<String>,
    pub dictionary_hits: Vec<String>,
    pub output_text: Option<String>,
    pub output_report: Option<crate::text_output::OutputReport>,
    pub pinned_delivery: Option<DeliveryRecord>,
    pub field_snapshot_text: Option<String>,
    pub field_snapshot_at: Option<i64>,
    pub field_snapshot_status: FieldSnapshotStatus,
    pub field_snapshot_error: Option<String>,
    pub source_language_detected: Option<String>,
    pub translation_target_language: Option<String>,
    pub translated_text: Option<String>,
    pub translation_route: Option<String>,
    pub translation_provider_id: Option<String>,
    pub translation_model_id: Option<String>,
    pub translation_origin: Option<String>,
    pub translation_destination: Option<String>,
    pub tts_requested: Option<bool>,
    pub tts_engine: Option<String>,
    pub tts_voice_id: Option<String>,
    pub tts_locale: Option<String>,
    pub tts_trigger: Option<String>,
    pub tts_status: Option<String>,
    pub screen_context_metadata: Option<ScreenContextHistoryMetadata>,
    pub duration_ms: Option<i64>,
    pub display_title: String,
    pub display_title_source: DisplayTitleSource,
    pub summary: Option<String>,
    pub speaker_status: SpeakerAnalysisStatus,
    pub speaker_error: Option<String>,
    pub speaker_model_id: Option<String>,
    pub speaker_analyzed_at: Option<i64>,
    pub speaker_count: Option<i64>,
    pub speaker_labels_visible: bool,
    pub speaker_segments_json: Option<String>,
    pub speaker_transcript_text: Option<String>,
    pub speaker_display_names_json: Option<String>,
    pub markdown_export_status: MarkdownExportStatus,
    pub markdown_export_path: Option<String>,
    pub markdown_export_error: Option<String>,
    pub markdown_exported_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct HistoryEntriesPage {
    pub entries: Vec<HistoryEntry>,
    pub total: usize,
    pub has_more: bool,
}

#[derive(Clone, Debug, Default)]
pub struct TranslationHistoryContext {
    pub source_language_detected: Option<String>,
    pub translation_target_language: Option<String>,
    pub translated_text: Option<String>,
    pub translation_route: Option<String>,
    pub translation_provider_id: Option<String>,
    pub translation_model_id: Option<String>,
    pub translation_origin: Option<String>,
    pub translation_destination: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, Type)]
pub struct SpokenRetractionHistoryMetadata {
    pub outcome: String,
    pub cue_count: usize,
    pub removed_character_count: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, Type)]
pub struct ScreenContextHistoryMetadata {
    pub source: Option<String>,
    pub capture_status: ContextCaptureStatus,
    pub cache_age_ms: Option<u64>,
    pub summary: Option<String>,
    pub active_app_bundle_id: Option<String>,
    pub active_app_name: Option<String>,
    pub sent_externally: bool,
    pub changed_output: bool,
    #[serde(default)]
    pub asr_prompt_biasing_used: bool,
    #[serde(default)]
    pub dictation_intent: Option<String>,
    #[serde(default)]
    pub spoken_retraction: Option<SpokenRetractionHistoryMetadata>,
}

/// Parse a database row into a HistoryEntry, deserializing the dictionary_hits JSON column.
fn row_to_history_entry(row: &rusqlite::Row) -> HistoryEntry {
    let hits_json: Option<String> = row.get("dictionary_hits").unwrap_or(None);
    let dictionary_hits = match hits_json.as_deref() {
        Some("") | None => vec![],
        Some(json) => match serde_json::from_str::<Vec<String>>(json) {
            Ok(hits) => hits,
            Err(e) => {
                log::error!("Failed to parse dictionary_hits JSON '{}': {}", json, e);
                vec![]
            }
        },
    };
    let field_snapshot_text: Option<String> = row.get("field_snapshot_text").unwrap_or(None);
    let field_snapshot_at: Option<i64> = row.get("field_snapshot_at").unwrap_or(None);
    let field_snapshot_error: Option<String> = row.get("field_snapshot_error").unwrap_or(None);
    let field_snapshot_status_raw: Option<String> =
        row.get("field_snapshot_status").unwrap_or(None);
    let field_snapshot_status = match field_snapshot_status_raw.as_deref() {
        Some("pending") => FieldSnapshotStatus::Pending,
        Some("captured") => FieldSnapshotStatus::Captured,
        Some("skipped") => FieldSnapshotStatus::Skipped,
        Some("failed") => FieldSnapshotStatus::Failed,
        Some("not_requested") => FieldSnapshotStatus::NotRequested,
        _ if field_snapshot_error.is_some() => FieldSnapshotStatus::Failed,
        _ if field_snapshot_text.is_some() || field_snapshot_at.is_some() => {
            FieldSnapshotStatus::Captured
        }
        _ => FieldSnapshotStatus::NotRequested,
    };
    let screen_context_metadata = row
        .get::<_, Option<String>>("screen_context_metadata")
        .unwrap_or(None)
        .and_then(|json| serde_json::from_str::<ScreenContextHistoryMetadata>(&json).ok());

    let pinned_delivery: Option<DeliveryRecord> = row
        .get::<_, Option<String>>("pinned_delivery")
        .unwrap_or(None)
        .and_then(|json| serde_json::from_str(&json).ok());
    let output_report = if let Some(record) = pinned_delivery.as_ref() {
        // The durable pinned record is the sole acknowledgement authority.
        (!matches!(
            record.state,
            crate::pinned_target::DeliveryState::Pending
                | crate::pinned_target::DeliveryState::Delivering
        ))
        .then(|| record.output_report())
    } else {
        row.get::<_, Option<String>>("output_report")
            .unwrap_or(None)
            .and_then(|json| serde_json::from_str(&json).ok())
    };

    HistoryEntry {
        id: row.get("id").unwrap_or_default(),
        file_name: row.get("file_name").unwrap_or_default(),
        timestamp: row.get("timestamp").unwrap_or_default(),
        saved: row.get("saved").unwrap_or_default(),
        title: row.get("title").unwrap_or_default(),
        transcription_text: row.get("transcription_text").unwrap_or_default(),
        post_processed_text: row.get("post_processed_text").unwrap_or(None),
        post_process_prompt: row.get("post_process_prompt").unwrap_or(None),
        dictionary_hits,
        output_text: pinned_delivery
            .as_ref()
            .map(|record| record.text.clone())
            .or_else(|| row.get("output_text").unwrap_or(None)),
        output_report,
        pinned_delivery,
        field_snapshot_text,
        field_snapshot_at,
        field_snapshot_status,
        field_snapshot_error,
        source_language_detected: row.get("source_language_detected").unwrap_or(None),
        translation_target_language: row.get("translation_target_language").unwrap_or(None),
        translated_text: row.get("translated_text").unwrap_or(None),
        translation_route: row.get("translation_route").unwrap_or(None),
        translation_provider_id: row.get("translation_provider_id").unwrap_or(None),
        translation_model_id: row.get("translation_model_id").unwrap_or(None),
        translation_origin: row.get("translation_origin").unwrap_or(None),
        translation_destination: row.get("translation_destination").unwrap_or(None),
        tts_requested: row.get("tts_requested").unwrap_or(None),
        tts_engine: row.get("tts_engine").unwrap_or(None),
        tts_voice_id: row.get("tts_voice_id").unwrap_or(None),
        tts_locale: row.get("tts_locale").unwrap_or(None),
        tts_trigger: row.get("tts_trigger").unwrap_or(None),
        tts_status: row.get("tts_status").unwrap_or(None),
        screen_context_metadata,
        duration_ms: row.get("duration_ms").unwrap_or(None),
        display_title: row.get("display_title").unwrap_or_default(),
        display_title_source: DisplayTitleSource::from_db_str(
            row.get::<_, Option<String>>("display_title_source")
                .unwrap_or(None)
                .as_deref(),
        ),
        summary: row.get("summary").unwrap_or(None),
        speaker_status: SpeakerAnalysisStatus::from_db_str(
            row.get::<_, Option<String>>("speaker_status")
                .unwrap_or(None)
                .as_deref(),
        ),
        speaker_error: row.get("speaker_error").unwrap_or(None),
        speaker_model_id: row.get("speaker_model_id").unwrap_or(None),
        speaker_analyzed_at: row.get("speaker_analyzed_at").unwrap_or(None),
        speaker_count: row.get("speaker_count").unwrap_or(None),
        speaker_labels_visible: row.get("speaker_labels_visible").unwrap_or(true),
        speaker_segments_json: row.get("speaker_segments_json").unwrap_or(None),
        speaker_transcript_text: row.get("speaker_transcript_text").unwrap_or(None),
        speaker_display_names_json: row.get("speaker_display_names_json").unwrap_or(None),
        markdown_export_status: MarkdownExportStatus::from_db_str(
            row.get::<_, Option<String>>("markdown_export_status")
                .unwrap_or(None)
                .as_deref(),
        ),
        markdown_export_path: row.get("markdown_export_path").unwrap_or(None),
        markdown_export_error: row.get("markdown_export_error").unwrap_or(None),
        markdown_exported_at: row.get("markdown_exported_at").unwrap_or(None),
    }
}

const DISPLAY_TITLE_MAX_CHARS: usize = 72;

fn is_meaningful_title_text(text: &str) -> bool {
    let trimmed = text.trim();
    !trimmed.is_empty() && trimmed.chars().any(|ch| ch.is_alphanumeric())
}

fn first_meaningful_sentence(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if !is_meaningful_title_text(trimmed) {
        return None;
    }

    let end = trimmed
        .find(['.', '!', '?', '\n'])
        .map(|idx| idx + 1)
        .unwrap_or(trimmed.len());
    let sentence = trimmed[..end]
        .trim()
        .trim_end_matches(['.', '!', '?'])
        .trim();
    if !is_meaningful_title_text(sentence) {
        return None;
    }
    Some(sentence.to_string())
}

fn truncate_title_at_word_boundary(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }

    let mut end = 0;
    let mut last_space = None;
    for (char_count, (idx, ch)) in trimmed.char_indices().enumerate() {
        if char_count >= max_chars {
            break;
        }
        end = idx + ch.len_utf8();
        if ch.is_whitespace() {
            last_space = Some(idx);
        }
    }

    let cut = last_space.filter(|&idx| idx > 0).unwrap_or(end);
    format!("{}…", trimmed[..cut].trim_end())
}

fn format_timestamp_title_value(timestamp: i64) -> String {
    if let Some(utc_datetime) = DateTime::from_timestamp(timestamp, 0) {
        let local_datetime = utc_datetime.with_timezone(&Local);
        local_datetime.format("%B %e, %Y - %l:%M%p").to_string()
    } else {
        format!("Recording {}", timestamp)
    }
}

fn format_duration_aware_title(
    duration_ms: Option<i64>,
    timestamp: i64,
) -> (String, DisplayTitleSource) {
    let Some(duration_ms) = duration_ms.filter(|value| *value > 0) else {
        return (
            format_timestamp_title_value(timestamp),
            DisplayTitleSource::Timestamp,
        );
    };

    let time_label = DateTime::from_timestamp(timestamp, 0)
        .map(|dt| dt.with_timezone(&Local).format("%-l:%M %p").to_string())
        .unwrap_or_else(|| "unknown time".to_string());

    let total_seconds = (duration_ms + 500) / 1000;
    let title = if total_seconds >= 60 {
        let minutes = (total_seconds + 30) / 60;
        format!("{minutes} min recording at {time_label}")
    } else {
        let seconds = total_seconds.max(1);
        format!("{seconds} sec recording at {time_label}")
    };

    (title, DisplayTitleSource::Timestamp)
}

fn humanize_speaker_id(speaker_id: &str) -> String {
    let trimmed = speaker_id.trim();
    if trimmed.is_empty() {
        return "Speaker".to_string();
    }

    let upper = trimmed.to_ascii_uppercase();
    if let Some(rest) = upper.strip_prefix("SPEAKER_") {
        if let Ok(index) = rest.parse::<i64>() {
            return format!("Speaker {}", index + 1);
        }
    }
    if let Some(rest) = upper.strip_prefix("SPEAKER") {
        let digits = rest.trim_start_matches(|ch: char| !ch.is_ascii_digit());
        if let Ok(index) = digits.parse::<i64>() {
            return format!("Speaker {}", index + 1);
        }
    }
    // Sortformer and similar models emit bare 0-based indices ("0", "1").
    if trimmed.chars().all(|ch| ch.is_ascii_digit()) {
        if let Ok(index) = trimmed.parse::<i64>() {
            return format!("Speaker {}", index + 1);
        }
    }

    trimmed.to_string()
}

/// Prefer the first meaningful sentence from pasted → post-processed → transcription.
/// Falls back to a duration-aware timestamp title. Never returns an empty string.
pub fn compute_display_title(
    pasted: Option<&str>,
    post_processed: Option<&str>,
    transcription: &str,
    duration_ms: Option<i64>,
    timestamp: i64,
) -> (String, DisplayTitleSource) {
    for candidate in [pasted, post_processed, Some(transcription)]
        .into_iter()
        .flatten()
    {
        if let Some(sentence) = first_meaningful_sentence(candidate) {
            let title = truncate_title_at_word_boundary(&sentence, DISPLAY_TITLE_MAX_CHARS);
            if !title.trim().is_empty() {
                return (title, DisplayTitleSource::Heuristic);
            }
        }
    }

    format_duration_aware_title(duration_ms, timestamp)
}

/// Format speaker-labeled transcript text and return unique speaker count.
/// Single-speaker (or empty) results omit speaker prefixes.
pub fn format_speaker_transcript(
    segments: &[crate::speech_analysis::SpeakerLabeledSegment],
    display_names: &std::collections::HashMap<String, String>,
) -> (String, i64) {
    let mut unique_speakers = std::collections::BTreeSet::new();
    for segment in segments {
        let speaker = segment.speaker_id.trim();
        if !speaker.is_empty() {
            unique_speakers.insert(speaker.to_string());
        }
    }
    let unique_count = unique_speakers.len() as i64;

    let texts: Vec<&str> = segments
        .iter()
        .map(|segment| segment.text.trim())
        .filter(|text| !text.is_empty())
        .collect();

    if unique_count <= 1 {
        return (texts.join(" "), unique_count);
    }

    let mut turns: Vec<(String, String)> = Vec::new();
    for segment in segments {
        let text = segment.text.trim();
        if text.is_empty() {
            continue;
        }
        let speaker_id = segment.speaker_id.trim().to_string();
        if let Some((previous_id, previous_text)) = turns.last_mut() {
            if previous_id == &speaker_id {
                previous_text.push(' ');
                previous_text.push_str(text);
                continue;
            }
        }
        turns.push((speaker_id, text.to_string()));
    }

    let formatted = turns
        .iter()
        .map(|(speaker_id, text)| {
            let name = display_names
                .get(speaker_id)
                .map(|value| value.trim())
                .filter(|value| !value.is_empty())
                .map(|value| value.to_string())
                .unwrap_or_else(|| humanize_speaker_id(speaker_id));
            format!("{name}: {text}")
        })
        .collect::<Vec<_>>()
        .join("\n");

    (formatted, unique_count)
}

fn read_wav_duration_ms(path: &Path) -> Option<i64> {
    let reader = hound::WavReader::open(path).ok()?;
    let spec = reader.spec();
    if spec.sample_rate == 0 {
        return None;
    }

    let channels = u32::from(spec.channels).max(1);
    let frame_count = reader.duration() / channels;
    let duration_ms = (u64::from(frame_count) * 1000) / u64::from(spec.sample_rate);

    i64::try_from(duration_ms)
        .ok()
        .filter(|duration| *duration > 0)
}

#[derive(Clone)]
pub struct HistoryManager {
    app_handle: AppHandle,
    recordings_dir: PathBuf,
    db_path: PathBuf,
}

impl HistoryManager {
    pub fn new(app_handle: &AppHandle) -> Result<Self> {
        // Create recordings directory in app data dir
        let app_data_dir = crate::portable::app_data_dir(app_handle)?;
        let recordings_dir = app_data_dir.join("recordings");
        let db_path = app_data_dir.join("history.db");

        // Ensure recordings directory exists
        if !recordings_dir.exists() {
            fs::create_dir_all(&recordings_dir)?;
            debug!("Created recordings directory: {:?}", recordings_dir);
        }

        let manager = Self {
            app_handle: app_handle.clone(),
            recordings_dir,
            db_path,
        };

        // Initialize database and run migrations synchronously. If SQLite reports
        // a corruption-style error, preserve the damaged file and start clean so
        // users are not trapped in a launch crash loop.
        if let Err(error) = manager.init_database() {
            manager.recover_corrupt_database(error)?;
        }

        Ok(manager)
    }

    fn is_recoverable_database_error(error: &anyhow::Error) -> bool {
        let message = format!("{error:#}").to_ascii_lowercase();
        [
            "database disk image is malformed",
            "file is not a database",
            "file is encrypted",
            "unsupported file format",
            "malformed database schema",
            "database corruption",
            "not an sqlite database",
        ]
        .iter()
        .any(|needle| message.contains(needle))
    }

    fn corrupt_backup_path(&self) -> PathBuf {
        let timestamp = Utc::now().format("%Y%m%d%H%M%S");
        self.db_path
            .with_file_name(format!("history.db.corrupt-{timestamp}"))
    }

    fn recover_corrupt_database(&self, error: anyhow::Error) -> Result<()> {
        if !Self::is_recoverable_database_error(&error) {
            return Err(error);
        }

        let backup_path = self.corrupt_backup_path();
        warn!(
            "History database appears corrupt; moving {:?} to {:?}: {:#}",
            self.db_path, backup_path, error
        );

        if self.db_path.exists() {
            fs::rename(&self.db_path, &backup_path)?;
        }

        self.init_database().map_err(|retry_error| {
            anyhow::anyhow!(
                "Recovered corrupt history database to {:?}, but creating a clean database failed: {:#}",
                backup_path,
                retry_error
            )
        })
    }

    fn init_database(&self) -> Result<()> {
        info!("Initializing database at {:?}", self.db_path);

        let mut conn = Connection::open(&self.db_path)?;

        // Handle migration from tauri-plugin-sql to rusqlite_migration
        // tauri-plugin-sql used _sqlx_migrations table, rusqlite_migration uses user_version pragma
        self.migrate_from_tauri_plugin_sql(&conn)?;

        // Create migrations object and run to latest version
        let migrations = Migrations::new(MIGRATIONS.to_vec());

        // Validate migrations in debug builds
        #[cfg(debug_assertions)]
        migrations.validate().expect("Invalid migrations");

        // Get current version before migration
        let version_before: i32 =
            conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        debug!("Database version before migration: {}", version_before);

        // Apply any pending migrations
        migrations.to_latest(&mut conn)?;
        delivery::recover(&mut conn)?;

        // Get version after migration
        let version_after: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;

        if version_after > version_before {
            info!(
                "Database migrated from version {} to {}",
                version_before, version_after
            );
        } else {
            debug!("Database already at latest version {}", version_after);
        }

        self.ensure_history_columns(&conn)?;
        let interrupted_exports = Self::reset_interrupted_markdown_exports_with_conn(&conn)?;
        if interrupted_exports > 0 {
            warn!(
                "Marked {} interrupted Markdown export job(s) as failed so they can be retried",
                interrupted_exports
            );
        }
        let recovered = Self::reset_interrupted_speaker_analyses_with_conn(&conn)?;
        if recovered > 0 {
            warn!(
                "Reset {} interrupted speaker analysis job(s) so they can be retried",
                recovered
            );
        }

        Ok(())
    }

    fn reset_interrupted_speaker_analyses_with_conn(conn: &Connection) -> Result<usize> {
        Ok(conn.execute(
            "UPDATE transcription_history
             SET speaker_status = ?1, speaker_error = NULL
             WHERE speaker_status = ?2",
            params![
                SpeakerAnalysisStatus::NotAnalyzed.as_db_str(),
                SpeakerAnalysisStatus::Running.as_db_str()
            ],
        )?)
    }

    fn reset_interrupted_markdown_exports_with_conn(conn: &Connection) -> Result<usize> {
        Ok(conn.execute(
            "UPDATE transcription_history
             SET markdown_export_status = ?1,
                 markdown_export_error = ?2,
                 markdown_exported_at = NULL
             WHERE markdown_export_status = ?3",
            params![
                MarkdownExportStatus::Failed.as_db_str(),
                "Export was interrupted before completion. Retry it from History.",
                MarkdownExportStatus::Pending.as_db_str()
            ],
        )?)
    }

    fn ensure_history_columns(&self, conn: &Connection) -> Result<()> {
        let mut stmt = conn.prepare("PRAGMA table_info(transcription_history)")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;

        let mut existing_columns = std::collections::HashSet::new();
        for row in rows {
            existing_columns.insert(row?);
        }

        let required_columns = [
            ("post_processed_text", "ALTER TABLE transcription_history ADD COLUMN post_processed_text TEXT"),
            ("post_process_prompt", "ALTER TABLE transcription_history ADD COLUMN post_process_prompt TEXT"),
            ("dictionary_hits", "ALTER TABLE transcription_history ADD COLUMN dictionary_hits TEXT"),
            ("output_text", "ALTER TABLE transcription_history ADD COLUMN output_text TEXT"),
            ("output_report", "ALTER TABLE transcription_history ADD COLUMN output_report TEXT"),
            ("field_snapshot_text", "ALTER TABLE transcription_history ADD COLUMN field_snapshot_text TEXT"),
            ("field_snapshot_at", "ALTER TABLE transcription_history ADD COLUMN field_snapshot_at INTEGER"),
            (
                "field_snapshot_status",
                "ALTER TABLE transcription_history ADD COLUMN field_snapshot_status TEXT NOT NULL DEFAULT 'not_requested'",
            ),
            ("field_snapshot_error", "ALTER TABLE transcription_history ADD COLUMN field_snapshot_error TEXT"),
            ("screen_context_metadata", "ALTER TABLE transcription_history ADD COLUMN screen_context_metadata TEXT"),
            ("source_language_detected", "ALTER TABLE transcription_history ADD COLUMN source_language_detected TEXT"),
            ("translation_target_language", "ALTER TABLE transcription_history ADD COLUMN translation_target_language TEXT"),
            ("translated_text", "ALTER TABLE transcription_history ADD COLUMN translated_text TEXT"),
            ("translation_route", "ALTER TABLE transcription_history ADD COLUMN translation_route TEXT"),
            ("translation_provider_id", "ALTER TABLE transcription_history ADD COLUMN translation_provider_id TEXT"),
            ("translation_model_id", "ALTER TABLE transcription_history ADD COLUMN translation_model_id TEXT"),
            ("translation_origin", "ALTER TABLE transcription_history ADD COLUMN translation_origin TEXT"),
            ("translation_destination", "ALTER TABLE transcription_history ADD COLUMN translation_destination TEXT"),
            ("tts_requested", "ALTER TABLE transcription_history ADD COLUMN tts_requested BOOLEAN"),
            ("tts_engine", "ALTER TABLE transcription_history ADD COLUMN tts_engine TEXT"),
            ("tts_voice_id", "ALTER TABLE transcription_history ADD COLUMN tts_voice_id TEXT"),
            ("tts_locale", "ALTER TABLE transcription_history ADD COLUMN tts_locale TEXT"),
            ("tts_trigger", "ALTER TABLE transcription_history ADD COLUMN tts_trigger TEXT"),
            ("tts_status", "ALTER TABLE transcription_history ADD COLUMN tts_status TEXT"),
            ("duration_ms", "ALTER TABLE transcription_history ADD COLUMN duration_ms INTEGER"),
            (
                "display_title",
                "ALTER TABLE transcription_history ADD COLUMN display_title TEXT NOT NULL DEFAULT ''",
            ),
            (
                "display_title_source",
                "ALTER TABLE transcription_history ADD COLUMN display_title_source TEXT NOT NULL DEFAULT 'timestamp'",
            ),
            ("summary", "ALTER TABLE transcription_history ADD COLUMN summary TEXT"),
            (
                "speaker_status",
                "ALTER TABLE transcription_history ADD COLUMN speaker_status TEXT NOT NULL DEFAULT 'not_analyzed'",
            ),
            ("speaker_error", "ALTER TABLE transcription_history ADD COLUMN speaker_error TEXT"),
            ("speaker_model_id", "ALTER TABLE transcription_history ADD COLUMN speaker_model_id TEXT"),
            (
                "speaker_analyzed_at",
                "ALTER TABLE transcription_history ADD COLUMN speaker_analyzed_at INTEGER",
            ),
            ("speaker_count", "ALTER TABLE transcription_history ADD COLUMN speaker_count INTEGER"),
            (
                "speaker_labels_visible",
                "ALTER TABLE transcription_history ADD COLUMN speaker_labels_visible BOOLEAN NOT NULL DEFAULT 1",
            ),
            (
                "speaker_segments_json",
                "ALTER TABLE transcription_history ADD COLUMN speaker_segments_json TEXT",
            ),
            (
                "speaker_transcript_text",
                "ALTER TABLE transcription_history ADD COLUMN speaker_transcript_text TEXT",
            ),
            (
                "speaker_display_names_json",
                "ALTER TABLE transcription_history ADD COLUMN speaker_display_names_json TEXT",
            ),
            (
                "markdown_export_status",
                "ALTER TABLE transcription_history ADD COLUMN markdown_export_status TEXT NOT NULL DEFAULT 'not_requested'",
            ),
            (
                "markdown_export_path",
                "ALTER TABLE transcription_history ADD COLUMN markdown_export_path TEXT",
            ),
            (
                "markdown_export_error",
                "ALTER TABLE transcription_history ADD COLUMN markdown_export_error TEXT",
            ),
            (
                "markdown_exported_at",
                "ALTER TABLE transcription_history ADD COLUMN markdown_exported_at INTEGER",
            ),
            (
                "markdown_export_settings_json",
                "ALTER TABLE transcription_history ADD COLUMN markdown_export_settings_json TEXT",
            ),
        ];

        for (column_name, sql) in required_columns {
            if existing_columns.contains(column_name) {
                continue;
            }

            info!(
                "History schema drift detected; adding missing column '{}'",
                column_name
            );
            conn.execute(sql, [])?;
        }

        Ok(())
    }

    /// Migrate from tauri-plugin-sql's migration tracking to rusqlite_migration's.
    /// tauri-plugin-sql used a _sqlx_migrations table, while rusqlite_migration uses
    /// SQLite's user_version pragma. This function checks if the old system was in use
    /// and sets the user_version accordingly so migrations don't re-run.
    fn migrate_from_tauri_plugin_sql(&self, conn: &Connection) -> Result<()> {
        // Check if the old _sqlx_migrations table exists
        let has_sqlx_migrations: bool = conn
            .query_row(
                "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type='table' AND name='_sqlx_migrations'",
                [],
                |row| row.get(0),
            )
            .unwrap_or(false);

        if !has_sqlx_migrations {
            return Ok(());
        }

        // Check current user_version
        let current_version: i32 =
            conn.pragma_query_value(None, "user_version", |row| row.get(0))?;

        if current_version > 0 {
            // Already migrated to rusqlite_migration system
            return Ok(());
        }

        // Get the highest version from the old migrations table
        let old_version: i32 = conn
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM _sqlx_migrations WHERE success = 1",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);

        if old_version > 0 {
            info!(
                "Migrating from tauri-plugin-sql (version {}) to rusqlite_migration",
                old_version
            );

            // Set user_version to match the old migration state
            conn.pragma_update(None, "user_version", old_version)?;

            // Optionally drop the old migrations table (keeping it doesn't hurt)
            // conn.execute("DROP TABLE IF EXISTS _sqlx_migrations", [])?;

            info!(
                "Migration tracking converted: user_version set to {}",
                old_version
            );
        }

        Ok(())
    }

    fn get_connection(&self) -> Result<Connection> {
        Ok(Connection::open(&self.db_path)?)
    }

    /// Save a transcription to history (both database and WAV file).
    /// Returns the database row ID of the new entry.
    pub async fn save_transcription(
        &self,
        audio_samples: Arc<Vec<f32>>,
        transcription_text: String,
        post_processed_text: Option<String>,
        post_process_prompt: Option<String>,
        dictionary_hits: Vec<String>,
        output_text: Option<String>,
        translation_context: TranslationHistoryContext,
        tts_context: TtsHistoryContext,
        screen_context_metadata: Option<ScreenContextHistoryMetadata>,
        duration_ms: Option<i64>,
        delivery: Option<DeliveryRecord>,
        output_report: Option<crate::text_output::OutputReport>,
    ) -> Result<i64> {
        let output_succeeded = output_report
            .as_ref()
            .is_some_and(|report| report.succeeded());
        let timestamp = Utc::now().timestamp();
        // Multiple transcriptions can finish in the same second. A timestamp-only
        // name lets one save overwrite another and leaves two database rows sharing
        // one file, so cleanup of either row can break the other.
        let file_name = history_audio_file_name(timestamp);
        let title = format_timestamp_title_value(timestamp);
        let (display_title, display_title_source) = compute_display_title(
            output_text.as_deref(),
            post_processed_text.as_deref(),
            &transcription_text,
            duration_ms,
            timestamp,
        );
        let is_rewrite_selection = screen_context_metadata
            .as_ref()
            .and_then(|metadata| metadata.dictation_intent.as_deref())
            == Some("rewrite_selection")
            || translation_context.translation_origin.as_deref() == Some("selection");

        // Save WAV file
        let file_path = self.recordings_dir.join(&file_name);
        save_wav_file(&file_path, audio_samples.as_slice()).await?;

        let title_for_export = display_title.clone();
        let transcription_for_export = transcription_text.clone();

        // Save to database
        let id = match self.save_to_database(
            file_name.clone(),
            timestamp,
            title,
            transcription_text,
            post_processed_text.clone(),
            post_process_prompt,
            dictionary_hits,
            output_text.clone(),
            translation_context,
            tts_context,
            screen_context_metadata,
            duration_ms,
            display_title,
            display_title_source,
            delivery,
            output_report,
        ) {
            Ok(id) => id,
            Err(error) => {
                if let Err(cleanup_error) = fs::remove_file(&file_path) {
                    warn!(
                        "Failed to remove orphaned history WAV '{}' after database error: {}",
                        file_path.display(),
                        cleanup_error
                    );
                }
                return Err(error);
            }
        };

        // Retention is best-effort housekeeping after the new row and WAV are
        // durable. Reporting the whole save as failed here can make callers
        // retry and create a duplicate even though the transcription was saved.
        if let Err(error) = self.cleanup_old_entries() {
            warn!("History entry {id} was saved, but retention cleanup failed: {error}");
        }

        // Emit history updated event
        if let Err(e) = self.app_handle.emit("history-updated", ()) {
            error!("Failed to emit history-updated event: {}", e);
        }

        crate::commands::history::maybe_queue_auto_speaker_analysis(
            &self.app_handle,
            id,
            duration_ms,
        );

        crate::markdown_export::maybe_export_markdown(
            &self.app_handle,
            self.clone(),
            id,
            timestamp,
            &transcription_for_export,
            post_processed_text.as_deref(),
            output_text.as_deref(),
            output_succeeded,
            duration_ms,
            &title_for_export,
            is_rewrite_selection,
        );

        Ok(id)
    }

    fn save_to_database(
        &self,
        file_name: String,
        timestamp: i64,
        title: String,
        transcription_text: String,
        post_processed_text: Option<String>,
        post_process_prompt: Option<String>,
        dictionary_hits: Vec<String>,
        output_text: Option<String>,
        translation_context: TranslationHistoryContext,
        tts_context: TtsHistoryContext,
        screen_context_metadata: Option<ScreenContextHistoryMetadata>,
        duration_ms: Option<i64>,
        display_title: String,
        display_title_source: DisplayTitleSource,
        mut pinned_delivery: Option<DeliveryRecord>,
        output_report: Option<crate::text_output::OutputReport>,
    ) -> Result<i64> {
        let mut connection = self.get_connection()?;
        let conn = connection.transaction()?;
        let dictionary_hits_json = if dictionary_hits.is_empty() {
            None
        } else {
            Some(serde_json::to_string(&dictionary_hits).unwrap_or_default())
        };
        let screen_context_metadata_json = screen_context_metadata
            .as_ref()
            .map(|metadata| serde_json::to_string(metadata).unwrap_or_default());
        conn.execute(
            HISTORY_INSERT_SQL,
            params![
                file_name,
                timestamp,
                false,
                title,
                transcription_text,
                post_processed_text,
                post_process_prompt,
                dictionary_hits_json,
                output_text,
                translation_context.source_language_detected,
                translation_context.translation_target_language,
                translation_context.translated_text,
                translation_context.translation_route,
                translation_context.translation_provider_id,
                translation_context.translation_model_id,
                translation_context.translation_origin,
                translation_context.translation_destination,
                tts_context.tts_requested,
                tts_context.tts_engine,
                tts_context.tts_voice_id,
                tts_context.tts_locale,
                tts_context.tts_trigger,
                tts_context.tts_status,
                screen_context_metadata_json,
                duration_ms,
                display_title,
                display_title_source.as_db_str(),
                SpeakerAnalysisStatus::NotAnalyzed.as_db_str(),
                true,
                output_report
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?
            ],
        )?;

        let id = conn.last_insert_rowid();
        if let Some(record) = pinned_delivery.as_mut() {
            record.source = DeliverySource::History;
            record.source_id = id.to_string();
            delivery::insert(&conn, record)?;
        }
        conn.commit()?;
        debug!("Saved transcription to database with id {}", id);
        Ok(id)
    }

    /// Write the field snapshot back to a history entry by ID.
    /// Called ~30s after paste once the field monitor has read the text.
    pub fn update_field_snapshot(&self, id: i64, snapshot_text: String) -> Result<()> {
        let conn = self.get_connection()?;
        let now = Utc::now().timestamp();
        conn.execute(
            "UPDATE transcription_history SET field_snapshot_text = ?1, field_snapshot_at = ?2, field_snapshot_status = ?3, field_snapshot_error = NULL WHERE id = ?4",
            params![snapshot_text, now, "captured", id],
        )?;
        debug!("Updated field snapshot for history entry {}", id);

        if let Err(e) = self.app_handle.emit("history-updated", ()) {
            error!(
                "Failed to emit history-updated after snapshot update: {}",
                e
            );
        }

        Ok(())
    }

    pub fn mark_field_snapshot_pending(&self, id: i64) -> Result<()> {
        let conn = self.get_connection()?;
        conn.execute(
            "UPDATE transcription_history SET field_snapshot_status = ?1, field_snapshot_error = NULL WHERE id = ?2",
            params!["pending", id],
        )?;
        debug!("Marked field snapshot pending for history entry {}", id);

        if let Err(e) = self.app_handle.emit("history-updated", ()) {
            error!(
                "Failed to emit history-updated after snapshot pending: {}",
                e
            );
        }

        Ok(())
    }

    pub fn update_field_snapshot_failure(&self, id: i64, error_message: String) -> Result<()> {
        let conn = self.get_connection()?;
        let now = Utc::now().timestamp();
        conn.execute(
            "UPDATE transcription_history SET field_snapshot_at = ?1, field_snapshot_status = ?2, field_snapshot_error = ?3 WHERE id = ?4",
            params![now, "failed", error_message, id],
        )?;
        debug!("Updated field snapshot failure for history entry {}", id);

        if let Err(e) = self.app_handle.emit("history-updated", ()) {
            error!(
                "Failed to emit history-updated after snapshot failure: {}",
                e
            );
        }

        Ok(())
    }

    pub fn update_field_snapshot_skipped(
        &self,
        id: i64,
        snapshot_text: Option<String>,
    ) -> Result<()> {
        let conn = self.get_connection()?;
        let now = Utc::now().timestamp();
        conn.execute(
            "UPDATE transcription_history SET field_snapshot_text = ?1, field_snapshot_at = ?2, field_snapshot_status = ?3, field_snapshot_error = NULL WHERE id = ?4",
            params![snapshot_text, now, "skipped", id],
        )?;
        debug!("Updated field snapshot skipped for history entry {}", id);

        if let Err(e) = self.app_handle.emit("history-updated", ()) {
            error!(
                "Failed to emit history-updated after snapshot skipped: {}",
                e
            );
        }

        Ok(())
    }

    pub fn update_tts_status(&self, id: i64, status: &str) -> Result<()> {
        let conn = self.get_connection()?;
        conn.execute(
            "UPDATE transcription_history SET tts_status = ?1 WHERE id = ?2",
            params![status, id],
        )?;
        if let Err(e) = self.app_handle.emit("history-updated", ()) {
            error!(
                "Failed to emit history-updated after TTS status update: {}",
                e
            );
        }
        Ok(())
    }

    /// Overwrite the stored transcription text for a history entry.
    /// Used when the user edits a dictation transcript in the Transcript view.
    /// Does not emit `history-updated`; the editing view keeps its own state in
    /// sync to avoid reloading the whole list mid-edit.
    pub fn update_transcription_text(&self, id: i64, text: &str) -> Result<()> {
        let conn = self.get_connection()?;
        conn.execute(
            "UPDATE transcription_history SET transcription_text = ?1 WHERE id = ?2",
            params![text, id],
        )?;
        debug!("Updated transcription text for history entry {}", id);
        Ok(())
    }

    pub fn update_display_title(&self, id: i64, title: String) -> Result<()> {
        let conn = self.get_connection()?;
        let trimmed = title.trim();
        let (title, title_source) = if trimmed.is_empty() {
            let entry = conn.query_row(
                &format!(
                    "SELECT {HISTORY_SELECT_COLUMNS} FROM transcription_history WHERE id = ?1"
                ),
                params![id],
                |row| Ok(row_to_history_entry(row)),
            )?;
            let (computed, source) = compute_display_title(
                entry.output_text.as_deref(),
                entry.post_processed_text.as_deref(),
                &entry.transcription_text,
                entry.duration_ms,
                entry.timestamp,
            );
            (computed, source)
        } else {
            (
                truncate_title_at_word_boundary(trimmed, 120),
                DisplayTitleSource::User,
            )
        };

        conn.execute(
            "UPDATE transcription_history SET display_title = ?1, display_title_source = ?2 WHERE id = ?3",
            params![title, title_source.as_db_str(), id],
        )?;

        if let Err(e) = self.app_handle.emit("history-updated", ()) {
            error!(
                "Failed to emit history-updated after display title update: {}",
                e
            );
        }
        Ok(())
    }

    pub fn update_speaker_labels_visible(&self, id: i64, visible: bool) -> Result<()> {
        let conn = self.get_connection()?;
        conn.execute(
            "UPDATE transcription_history SET speaker_labels_visible = ?1 WHERE id = ?2",
            params![visible, id],
        )?;
        if let Err(e) = self.app_handle.emit("history-updated", ()) {
            error!(
                "Failed to emit history-updated after speaker labels visibility update: {}",
                e
            );
        }
        Ok(())
    }

    pub fn update_speaker_display_names(&self, id: i64, names_json: String) -> Result<()> {
        let conn = self.get_connection()?;
        let display_names: std::collections::HashMap<String, String> =
            serde_json::from_str(&names_json).unwrap_or_default();
        let segments_json: Option<String> = conn
            .query_row(
                "SELECT speaker_segments_json FROM transcription_history WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?
            .flatten();

        let speaker_transcript_text = segments_json.as_deref().and_then(|json| {
            serde_json::from_str::<Vec<crate::speech_analysis::SpeakerLabeledSegment>>(json)
                .ok()
                .map(|segments| format_speaker_transcript(&segments, &display_names).0)
        });

        if let Some(transcript) = speaker_transcript_text {
            conn.execute(
                "UPDATE transcription_history SET speaker_display_names_json = ?1, speaker_transcript_text = ?2 WHERE id = ?3",
                params![names_json, transcript, id],
            )?;
        } else {
            conn.execute(
                "UPDATE transcription_history SET speaker_display_names_json = ?1 WHERE id = ?2",
                params![names_json, id],
            )?;
        }

        if let Err(e) = self.app_handle.emit("history-updated", ()) {
            error!(
                "Failed to emit history-updated after speaker display names update: {}",
                e
            );
        }
        Ok(())
    }

    pub fn try_set_speaker_running(&self, id: i64) -> Result<bool> {
        let conn = self.get_connection()?;
        let updated = conn.execute(
            "UPDATE transcription_history
             SET speaker_status = ?1, speaker_error = NULL
             WHERE id = ?2 AND speaker_status <> ?1",
            params![SpeakerAnalysisStatus::Running.as_db_str(), id],
        )?;
        if updated == 0 {
            return Ok(false);
        }
        if let Err(e) = self.app_handle.emit("history-updated", ()) {
            error!(
                "Failed to emit history-updated after speaker running update: {}",
                e
            );
        }
        Ok(true)
    }

    pub fn set_speaker_failed(&self, id: i64, error: String) -> Result<()> {
        let conn = self.get_connection()?;
        conn.execute(
            "UPDATE transcription_history SET speaker_status = ?1, speaker_error = ?2 WHERE id = ?3",
            params![SpeakerAnalysisStatus::Failed.as_db_str(), error, id],
        )?;
        if let Err(e) = self.app_handle.emit("history-updated", ()) {
            error!(
                "Failed to emit history-updated after speaker failed update: {}",
                e
            );
        }
        Ok(())
    }

    pub fn set_speaker_complete(
        &self,
        id: i64,
        model_id: String,
        segments: Vec<crate::speech_analysis::SpeakerLabeledSegment>,
        display_names: Option<std::collections::HashMap<String, String>>,
    ) -> Result<()> {
        let conn = self.get_connection()?;
        let existing_names_json: Option<String> = conn
            .query_row(
                "SELECT speaker_display_names_json FROM transcription_history WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        let names = display_names.unwrap_or_else(|| {
            existing_names_json
                .as_deref()
                .and_then(|json| serde_json::from_str(json).ok())
                .unwrap_or_default()
        });
        let names_json = serde_json::to_string(&names).unwrap_or_else(|_| "{}".to_string());
        let segments_json = serde_json::to_string(&segments).unwrap_or_else(|_| "[]".to_string());
        let (speaker_transcript_text, speaker_count) = format_speaker_transcript(&segments, &names);
        let analyzed_at = Utc::now().timestamp();

        conn.execute(
            "UPDATE transcription_history SET
                speaker_status = ?1,
                speaker_error = NULL,
                speaker_model_id = ?2,
                speaker_analyzed_at = ?3,
                speaker_count = ?4,
                speaker_segments_json = ?5,
                speaker_transcript_text = ?6,
                speaker_display_names_json = ?7
             WHERE id = ?8",
            params![
                SpeakerAnalysisStatus::Complete.as_db_str(),
                model_id,
                analyzed_at,
                speaker_count,
                segments_json,
                speaker_transcript_text,
                names_json,
                id
            ],
        )?;

        if let Err(e) = self.app_handle.emit("history-updated", ()) {
            error!(
                "Failed to emit history-updated after speaker complete update: {}",
                e
            );
        }
        Ok(())
    }

    pub fn cleanup_old_entries(&self) -> Result<()> {
        let retention_period = crate::settings::get_recording_retention_period(&self.app_handle);

        match retention_period {
            crate::settings::RecordingRetentionPeriod::Never => {
                // Don't delete anything
                Ok(())
            }
            crate::settings::RecordingRetentionPeriod::PreserveLimit => {
                // Use the old count-based logic with history_limit
                let limit = crate::settings::get_history_limit(&self.app_handle);
                self.cleanup_by_count(limit)
            }
            _ => {
                // Use time-based logic
                self.cleanup_by_time(retention_period)
            }
        }
    }

    fn delete_entries_and_files(&self, entries: &[(i64, String)]) -> Result<usize> {
        if entries.is_empty() {
            return Ok(0);
        }

        let conn = self.get_connection()?;
        let mut deleted_count = 0;

        for (id, file_name) in entries {
            // Delete database entry
            conn.execute(
                "DELETE FROM transcription_history WHERE id = ?1",
                params![id],
            )?;

            // Delete WAV file
            let file_path = self.recordings_dir.join(file_name);
            if file_path.exists() {
                if let Err(e) = fs::remove_file(&file_path) {
                    error!("Failed to delete WAV file {}: {}", file_name, e);
                } else {
                    debug!("Deleted old WAV file: {}", file_name);
                    deleted_count += 1;
                }
            }
        }

        Ok(deleted_count)
    }

    fn cleanup_by_count(&self, limit: usize) -> Result<()> {
        let conn = self.get_connection()?;

        // Get all entries that are not saved, ordered by timestamp desc
        let mut stmt = conn.prepare(
            "SELECT id, file_name FROM transcription_history WHERE saved = 0 AND NOT EXISTS (SELECT 1 FROM pinned_deliveries WHERE source='history' AND source_id=CAST(transcription_history.id AS TEXT) AND state != 'delivered') ORDER BY timestamp DESC"
        )?;

        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, i64>("id")?, row.get::<_, String>("file_name")?))
        })?;

        let mut entries: Vec<(i64, String)> = Vec::new();
        for row in rows {
            entries.push(row?);
        }

        if entries.len() > limit {
            let entries_to_delete = &entries[limit..];
            let deleted_count = self.delete_entries_and_files(entries_to_delete)?;

            if deleted_count > 0 {
                debug!("Cleaned up {} old history entries by count", deleted_count);
            }
        }

        Ok(())
    }

    fn cleanup_by_time(
        &self,
        retention_period: crate::settings::RecordingRetentionPeriod,
    ) -> Result<()> {
        let conn = self.get_connection()?;

        // Calculate cutoff timestamp (current time minus retention period)
        let now = Utc::now().timestamp();
        let cutoff_timestamp = match retention_period {
            crate::settings::RecordingRetentionPeriod::Days3 => now - (3 * 24 * 60 * 60), // 3 days in seconds
            crate::settings::RecordingRetentionPeriod::Weeks2 => now - (2 * 7 * 24 * 60 * 60), // 2 weeks in seconds
            crate::settings::RecordingRetentionPeriod::Months3 => now - (3 * 30 * 24 * 60 * 60), // 3 months in seconds (approximate)
            crate::settings::RecordingRetentionPeriod::Never
            | crate::settings::RecordingRetentionPeriod::PreserveLimit => {
                debug!(
                    "Skipping time-based cleanup for retention period {:?}",
                    retention_period
                );
                return Ok(());
            }
        };

        // Get all unsaved entries older than the cutoff timestamp
        let mut stmt = conn.prepare(
            "SELECT id, file_name FROM transcription_history WHERE saved = 0 AND NOT EXISTS (SELECT 1 FROM pinned_deliveries WHERE source='history' AND source_id=CAST(transcription_history.id AS TEXT) AND state != 'delivered') AND timestamp < ?1",
        )?;

        let rows = stmt.query_map(params![cutoff_timestamp], |row| {
            Ok((row.get::<_, i64>("id")?, row.get::<_, String>("file_name")?))
        })?;

        let mut entries_to_delete: Vec<(i64, String)> = Vec::new();
        for row in rows {
            entries_to_delete.push(row?);
        }

        let deleted_count = self.delete_entries_and_files(&entries_to_delete)?;

        if deleted_count > 0 {
            debug!(
                "Cleaned up {} old history entries based on retention period",
                deleted_count
            );
        }

        Ok(())
    }

    pub async fn get_history_entries(&self) -> Result<Vec<HistoryEntry>> {
        Ok(self
            .get_history_entries_page(0, i64::MAX as usize)
            .await?
            .entries)
    }

    pub async fn get_history_entries_page(
        &self,
        offset: usize,
        limit: usize,
    ) -> Result<HistoryEntriesPage> {
        let conn = self.get_connection()?;
        self.remove_missing_recording_entries_with_conn(&conn)?;
        let mut page = Self::get_history_entries_page_with_conn(&conn, offset, limit)?;
        self.hydrate_missing_durations_with_conn(&conn, &mut page.entries)?;
        Self::hydrate_display_titles_with_conn(&conn, &mut page.entries)?;
        Ok(page)
    }

    fn remove_missing_recording_entries_with_conn(&self, conn: &Connection) -> Result<usize> {
        Self::remove_missing_recording_entries_for_dir(conn, &self.recordings_dir)
    }

    fn remove_missing_recording_entries_for_dir(
        conn: &Connection,
        recordings_dir: &Path,
    ) -> Result<usize> {
        let mut stmt = conn.prepare("SELECT id, file_name FROM transcription_history WHERE NOT EXISTS (SELECT 1 FROM pinned_deliveries WHERE source='history' AND source_id=CAST(transcription_history.id AS TEXT))")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, i64>("id")?, row.get::<_, String>("file_name")?))
        })?;

        let mut missing_ids = Vec::new();
        for row in rows {
            let (id, file_name) = row?;
            if !recordings_dir.join(file_name).exists() {
                missing_ids.push(id);
            }
        }
        drop(stmt);

        for id in &missing_ids {
            conn.execute(
                "DELETE FROM transcription_history WHERE id = ?1",
                params![id],
            )?;
        }

        if !missing_ids.is_empty() {
            debug!(
                "Removed {} history entries with missing recording files",
                missing_ids.len()
            );
        }

        Ok(missing_ids.len())
    }

    fn get_history_entries_page_with_conn(
        conn: &Connection,
        offset: usize,
        limit: usize,
    ) -> Result<HistoryEntriesPage> {
        let offset = offset.min(i64::MAX as usize);
        let limit = limit.min(i64::MAX as usize);
        let total: i64 =
            conn.query_row("SELECT COUNT(*) FROM transcription_history", [], |row| {
                row.get(0)
            })?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {HISTORY_SELECT_COLUMNS} FROM transcription_history ORDER BY timestamp DESC LIMIT ?1 OFFSET ?2"
        ))?;

        let rows = stmt.query_map(params![limit as i64, offset as i64], |row| {
            Ok(row_to_history_entry(row))
        })?;

        let mut entries = Vec::new();
        for row in rows {
            entries.push(row?);
        }

        let next_offset = offset.saturating_add(entries.len());
        let total = total.max(0) as usize;

        Ok(HistoryEntriesPage {
            has_more: next_offset < total,
            entries,
            total,
        })
    }

    pub fn get_latest_entry(&self) -> Result<Option<HistoryEntry>> {
        let conn = self.get_connection()?;
        self.remove_missing_recording_entries_with_conn(&conn)?;
        let mut entry = Self::get_latest_entry_with_conn(&conn)?;
        if let Some(entry) = entry.as_mut() {
            self.hydrate_missing_duration_with_conn(&conn, entry)?;
            Self::hydrate_display_title_with_conn(&conn, entry)?;
        }
        Ok(entry)
    }

    fn get_latest_entry_with_conn(conn: &Connection) -> Result<Option<HistoryEntry>> {
        let mut stmt = conn.prepare(&format!(
            "SELECT {HISTORY_SELECT_COLUMNS}
             FROM transcription_history
             ORDER BY timestamp DESC
             LIMIT 1"
        ))?;

        let entry = stmt
            .query_row([], |row| Ok(row_to_history_entry(row)))
            .optional()?;

        Ok(entry)
    }

    pub async fn toggle_saved_status(&self, id: i64) -> Result<()> {
        let conn = self.get_connection()?;

        // Get current saved status
        let current_saved: bool = conn.query_row(
            "SELECT saved FROM transcription_history WHERE id = ?1",
            params![id],
            |row| row.get("saved"),
        )?;

        let new_saved = !current_saved;

        conn.execute(
            "UPDATE transcription_history SET saved = ?1 WHERE id = ?2",
            params![new_saved, id],
        )?;

        debug!("Toggled saved status for entry {}: {}", id, new_saved);

        // Emit history updated event
        if let Err(e) = self.app_handle.emit("history-updated", ()) {
            error!("Failed to emit history-updated event: {}", e);
        }

        Ok(())
    }

    pub fn get_audio_file_path(&self, file_name: &str) -> PathBuf {
        self.recordings_dir.join(file_name)
    }

    pub async fn get_entry_by_id(&self, id: i64) -> Result<Option<HistoryEntry>> {
        let conn = self.get_connection()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {HISTORY_SELECT_COLUMNS}
             FROM transcription_history WHERE id = ?1"
        ))?;

        let mut entry = stmt
            .query_row([id], |row| Ok(row_to_history_entry(row)))
            .optional()?;
        drop(stmt);

        if let Some(entry) = entry.as_mut() {
            self.hydrate_missing_duration_with_conn(&conn, entry)?;
            Self::hydrate_display_title_with_conn(&conn, entry)?;
        }

        Ok(entry)
    }

    pub(crate) fn set_markdown_export_state(
        &self,
        id: i64,
        status: MarkdownExportStatus,
        path: Option<&Path>,
        error_message: Option<&str>,
        exported_at: Option<i64>,
        settings_snapshot_json: Option<&str>,
    ) -> Result<()> {
        let conn = self.get_connection()?;
        let path = path.map(|value| value.to_string_lossy().into_owned());
        let updated = conn.execute(
            "UPDATE transcription_history
             SET markdown_export_status = ?1,
                 markdown_export_path = ?2,
                 markdown_export_error = ?3,
                 markdown_exported_at = ?4,
                 markdown_export_settings_json = COALESCE(?5, markdown_export_settings_json)
             WHERE id = ?6",
            params![
                status.as_db_str(),
                path,
                error_message,
                exported_at,
                settings_snapshot_json,
                id
            ],
        )?;
        if updated == 0 {
            anyhow::bail!("History entry not found: {id}");
        }

        if let Err(error) = self.app_handle.emit("history-updated", ()) {
            error!("Failed to emit history-updated after Markdown export: {error}");
        }
        Ok(())
    }

    fn claim_markdown_export_retry_with_conn(
        conn: &Connection,
        id: i64,
        path: &Path,
        settings_snapshot_json: &str,
    ) -> Result<bool> {
        let updated = conn.execute(
            "UPDATE transcription_history
             SET markdown_export_status = ?1,
                 markdown_export_path = ?2,
                 markdown_export_error = NULL,
                 markdown_exported_at = NULL,
                 markdown_export_settings_json = ?5
             WHERE id = ?3 AND markdown_export_status = ?4",
            params![
                MarkdownExportStatus::Pending.as_db_str(),
                path.to_string_lossy().into_owned(),
                id,
                MarkdownExportStatus::Failed.as_db_str(),
                settings_snapshot_json
            ],
        )?;
        Ok(updated == 1)
    }

    pub(crate) fn claim_markdown_export_retry(
        &self,
        id: i64,
        path: &Path,
        settings_snapshot_json: &str,
    ) -> Result<bool> {
        let conn = self.get_connection()?;
        let claimed =
            Self::claim_markdown_export_retry_with_conn(&conn, id, path, settings_snapshot_json)?;
        if claimed {
            if let Err(error) = self.app_handle.emit("history-updated", ()) {
                error!("Failed to emit history-updated after Markdown retry claim: {error}");
            }
        }
        Ok(claimed)
    }

    pub(crate) fn markdown_export_settings_snapshot(&self, id: i64) -> Result<Option<String>> {
        let conn = self.get_connection()?;
        conn.query_row(
            "SELECT markdown_export_settings_json FROM transcription_history WHERE id = ?1",
            [id],
            |row| row.get(0),
        )
        .optional()
        .map_err(Into::into)
        .map(|value| value.flatten())
    }

    fn hydrate_display_titles_with_conn(
        conn: &Connection,
        entries: &mut [HistoryEntry],
    ) -> Result<()> {
        for entry in entries {
            Self::hydrate_display_title_with_conn(conn, entry)?;
        }
        Ok(())
    }

    fn hydrate_display_title_with_conn(conn: &Connection, entry: &mut HistoryEntry) -> Result<()> {
        if !entry.display_title.trim().is_empty() {
            return Ok(());
        }

        let (display_title, display_title_source) = compute_display_title(
            entry.output_text.as_deref(),
            entry.post_processed_text.as_deref(),
            &entry.transcription_text,
            entry.duration_ms,
            entry.timestamp,
        );

        conn.execute(
            "UPDATE transcription_history SET display_title = ?1, display_title_source = ?2 WHERE id = ?3",
            params![display_title, display_title_source.as_db_str(), entry.id],
        )?;
        entry.display_title = display_title;
        entry.display_title_source = display_title_source;
        Ok(())
    }

    fn hydrate_missing_durations_with_conn(
        &self,
        conn: &Connection,
        entries: &mut [HistoryEntry],
    ) -> Result<()> {
        for entry in entries {
            self.hydrate_missing_duration_with_conn(conn, entry)?;
        }

        Ok(())
    }

    fn hydrate_missing_duration_with_conn(
        &self,
        conn: &Connection,
        entry: &mut HistoryEntry,
    ) -> Result<()> {
        if entry.duration_ms.is_some() {
            return Ok(());
        }

        let Some(duration_ms) = read_wav_duration_ms(&self.recordings_dir.join(&entry.file_name))
        else {
            return Ok(());
        };

        conn.execute(
            "UPDATE transcription_history SET duration_ms = ?1 WHERE id = ?2 AND duration_ms IS NULL",
            params![duration_ms, entry.id],
        )?;
        entry.duration_ms = Some(duration_ms);

        Ok(())
    }

    pub async fn delete_entry(&self, id: i64) -> Result<()> {
        // Claim/delete share the same database write lock. A retry cannot start
        // between this check and deleting the durable transcript.
        let file_name = self.get_entry_by_id(id).await?.map(|entry| entry.file_name);
        let mut connection = self.get_connection()?;
        let conn =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let active:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM pinned_deliveries WHERE source='history' AND source_id=?1 AND state IN ('pending','delivering'))",[id.to_string()],|r|r.get(0))?;
        anyhow::ensure!(!active,"Wait for pinned delivery to finish or clear the destination before deleting this recording.");

        // Get the entry to find the file name
        if let Some(file_name) = file_name {
            // Delete the audio file first
            let file_path = self.get_audio_file_path(&file_name);
            if file_path.exists() {
                if let Err(e) = fs::remove_file(&file_path) {
                    error!("Failed to delete audio file {}: {}", file_name, e);
                    // Continue with database deletion even if file deletion fails
                }
            }
        }

        // Delete from database
        conn.execute(
            "DELETE FROM transcription_history WHERE id = ?1",
            params![id],
        )?;
        conn.execute(
            "DELETE FROM pinned_deliveries WHERE source='history' AND source_id=?1",
            [id.to_string()],
        )?;
        conn.commit()?;

        debug!("Deleted history entry with id: {}", id);

        // Emit history updated event
        if let Err(e) = self.app_handle.emit("history-updated", ()) {
            error!("Failed to emit history-updated event: {}", e);
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{params, Connection};

    fn setup_conn() -> Connection {
        let mut conn = Connection::open_in_memory().expect("open in-memory db");
        Migrations::new(MIGRATIONS.to_vec())
            .to_latest(&mut conn)
            .expect("actual history migrations");
        conn
    }

    fn insert_entry(conn: &Connection, timestamp: i64, text: &str, post_processed: Option<&str>) {
        let (display_title, display_title_source) =
            compute_display_title(post_processed, post_processed, text, None, timestamp);
        conn.execute(
            "INSERT INTO transcription_history (
                file_name, timestamp, saved, title, transcription_text, post_processed_text,
                post_process_prompt, dictionary_hits, output_text, display_title, display_title_source
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                format!("vox-jot-{}.wav", timestamp),
                timestamp,
                false,
                format!("Recording {}", timestamp),
                text,
                post_processed,
                Option::<String>::None,
                Option::<String>::None,
                post_processed.map(|value| value.to_string()),
                display_title,
                display_title_source.as_db_str()
            ],
        )
        .expect("insert history entry");
    }

    #[test]
    fn history_audio_names_are_unique_within_the_same_second() {
        let first = history_audio_file_name(1_700_000_000);
        let second = history_audio_file_name(1_700_000_000);

        assert_ne!(first, second);
        assert!(first.starts_with("vox-jot-1700000000-"));
        assert!(first.ends_with(".wav"));
    }

    #[test]
    fn output_report_roundtrips_through_the_actual_history_insert_contract() {
        use crate::text_output::{OutputOutcome, OutputReport};
        let conn = setup_conn();
        let report = OutputReport::new(OutputOutcome::Dispatched);
        let mut values = vec![rusqlite::types::Value::Null; 30];
        for index in [0, 3, 4, 25, 26] {
            values[index] = "draft".to_string().into();
        }
        for index in [1, 2, 28] {
            values[index] = 0.into();
        }
        values[27] = "not_analyzed".to_string().into();
        values[29] = serde_json::to_string(&report).unwrap().into();
        conn.execute(HISTORY_INSERT_SQL, rusqlite::params_from_iter(values))
            .unwrap();
        let result = conn
            .query_row(
                &format!("SELECT {HISTORY_SELECT_COLUMNS} FROM transcription_history"),
                [],
                |row| Ok(row_to_history_entry(row)),
            )
            .unwrap();
        assert_eq!(result.output_report, Some(report));
        assert!(result.output_text.is_none());
    }

    #[test]
    fn output_contract_migration_preserves_candidate_and_removes_ambiguous_column() {
        let mut conn = Connection::open_in_memory().unwrap();
        Migrations::new(MIGRATIONS[..MIGRATIONS.len() - 2].to_vec())
            .to_latest(&mut conn)
            .unwrap();
        conn.execute("INSERT INTO transcription_history(file_name,timestamp,saved,title,transcription_text,pasted_text) VALUES('old.wav',1,0,'Old','raw words','final words')", []).unwrap();
        Migrations::new(MIGRATIONS.to_vec())
            .to_latest(&mut conn)
            .unwrap();
        let entry = conn
            .query_row(
                &format!("SELECT {HISTORY_SELECT_COLUMNS} FROM transcription_history"),
                [],
                |row| Ok(row_to_history_entry(row)),
            )
            .unwrap();
        assert_eq!(entry.output_text.as_deref(), Some("final words"));
        assert_eq!(entry.transcription_text, "raw words");
        assert!(entry.output_report.is_none()); // old data does not invent delivery proof
        let columns: Vec<String> = conn
            .prepare("PRAGMA table_info(transcription_history)")
            .unwrap()
            .query_map([], |row| row.get(1))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(!columns.iter().any(|name| name == "pasted_text"));
        assert!(columns.iter().any(|name| name == "output_text"));
    }

    #[test]
    fn pinned_record_is_the_only_history_text_and_acknowledgement_authority() {
        use crate::pinned_target::{DeliverySource, DeliveryState, FieldLocator, PinnedTarget};
        use crate::text_output::{OutputOutcome, OutputReport};
        let conn = setup_conn();
        insert_entry(&conn, 100, "raw", Some("stale candidate"));
        let id = conn.last_insert_rowid();
        conn.execute(
            "UPDATE transcription_history SET output_report=?1 WHERE id=?2",
            params![
                serde_json::to_string(&OutputReport::new(OutputOutcome::Confirmed)).unwrap(),
                id
            ],
        )
        .unwrap();
        let mut record = DeliveryRecord::pending(
            DeliverySource::History,
            id.to_string(),
            PinnedTarget {
                id: "target".into(),
                generation: 0,
                pid: 1,
                bundle_id: "test".into(),
                app_name: "Test".into(),
                pinned_at: 0,
                locator: FieldLocator {
                    role: "AXTextArea".into(),
                    subrole: None,
                    identifier: None,
                    label: "Text".into(),
                    document: None,
                    window_title: None,
                },
            },
            "exact pinned candidate 😀".into(),
        );
        delivery::insert(&conn, &record).unwrap();
        let read = || {
            conn.query_row(
                &format!("SELECT {HISTORY_SELECT_COLUMNS} FROM transcription_history WHERE id=?1"),
                [id],
                |row| Ok(row_to_history_entry(row)),
            )
            .unwrap()
        };
        let entry = read();
        assert_eq!(
            entry.output_text.as_deref(),
            Some("exact pinned candidate 😀")
        );
        assert!(entry.output_report.is_none());
        record.state = DeliveryState::Uncertain;
        record.may_have_written = true;
        record.copied = true;
        conn.execute(
            "UPDATE pinned_deliveries SET state='uncertain',record_json=?1 WHERE id=?2",
            params![serde_json::to_string(&record).unwrap(), record.id],
        )
        .unwrap();
        let entry = read();
        let receipt = entry.output_report.unwrap();
        assert_eq!(receipt.outcome, OutputOutcome::Uncertain);
        assert!(receipt.copied && !receipt.allows_readback());
        assert_eq!(
            entry.output_text.as_deref(),
            Some("exact pinned candidate 😀")
        );
        assert!(!entry.pinned_delivery.unwrap().retryable());
    }

    #[test]
    fn get_latest_entry_returns_none_when_empty() {
        let conn = setup_conn();
        let entry = HistoryManager::get_latest_entry_with_conn(&conn).expect("fetch latest entry");
        assert!(entry.is_none());
    }

    #[test]
    fn get_latest_entry_returns_newest_entry() {
        let conn = setup_conn();
        insert_entry(&conn, 100, "first", None);
        insert_entry(&conn, 200, "second", Some("processed"));

        let entry = HistoryManager::get_latest_entry_with_conn(&conn)
            .expect("fetch latest entry")
            .expect("entry exists");

        assert_eq!(entry.timestamp, 200);
        assert_eq!(entry.transcription_text, "second");
        assert_eq!(entry.post_processed_text.as_deref(), Some("processed"));
        assert_eq!(entry.output_text.as_deref(), Some("processed"));
        assert!(entry.field_snapshot_text.is_none());
        assert_eq!(
            entry.field_snapshot_status,
            FieldSnapshotStatus::NotRequested
        );
    }

    #[test]
    fn row_mapping_includes_tts_columns() {
        let conn = setup_conn();
        conn.execute(
            "INSERT INTO transcription_history (
                file_name, timestamp, saved, title, transcription_text, post_processed_text,
                post_process_prompt, dictionary_hits, output_text,
                tts_requested, tts_engine, tts_voice_id, tts_locale, tts_trigger, tts_status,
                duration_ms, display_title, display_title_source
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
            params![
                "tts.wav",
                300,
                false,
                "TTS Recording",
                "hello",
                Option::<String>::None,
                Option::<String>::None,
                Option::<String>::None,
                Some("hello".to_string()),
                Some(true),
                Some("system".to_string()),
                Some("Samantha".to_string()),
                Some("en-US".to_string()),
                Some("auto_readback_dictation".to_string()),
                Some("pending".to_string()),
                Some(1_250_i64),
                "hello",
                "heuristic"
            ],
        )
        .expect("insert history entry with tts metadata");

        let entry = HistoryManager::get_latest_entry_with_conn(&conn)
            .expect("fetch latest entry")
            .expect("entry exists");

        assert_eq!(entry.tts_requested, Some(true));
        assert_eq!(entry.tts_engine.as_deref(), Some("system"));
        assert_eq!(entry.tts_voice_id.as_deref(), Some("Samantha"));
        assert_eq!(entry.tts_locale.as_deref(), Some("en-US"));
        assert_eq!(
            entry.tts_trigger.as_deref(),
            Some("auto_readback_dictation")
        );
        assert_eq!(entry.tts_status.as_deref(), Some("pending"));
        assert_eq!(entry.duration_ms, Some(1_250));
    }

    #[test]
    fn get_history_entries_page_respects_limit_and_offset() {
        let conn = setup_conn();
        insert_entry(&conn, 100, "first", None);
        insert_entry(&conn, 200, "second", None);
        insert_entry(&conn, 300, "third", None);

        let page = HistoryManager::get_history_entries_page_with_conn(&conn, 0, 2)
            .expect("fetch first page");

        assert_eq!(page.total, 3);
        assert!(page.has_more);
        assert_eq!(page.entries.len(), 2);
        assert_eq!(page.entries[0].timestamp, 300);
        assert_eq!(page.entries[1].timestamp, 200);

        let next_page = HistoryManager::get_history_entries_page_with_conn(&conn, 2, 2)
            .expect("fetch second page");

        assert_eq!(next_page.total, 3);
        assert!(!next_page.has_more);
        assert_eq!(next_page.entries.len(), 1);
        assert_eq!(next_page.entries[0].timestamp, 100);
    }

    #[test]
    fn markdown_retry_claim_is_atomic() {
        let conn = setup_conn();
        insert_entry(&conn, 100, "retry me", None);
        let id = conn.last_insert_rowid();
        conn.execute(
            "UPDATE transcription_history
             SET markdown_export_status = ?1, markdown_export_error = ?2
             WHERE id = ?3",
            params![
                MarkdownExportStatus::Failed.as_db_str(),
                "temporary failure",
                id
            ],
        )
        .expect("mark export failed");

        let path = Path::new("/tmp/retry.md");
        assert!(HistoryManager::claim_markdown_export_retry_with_conn(
            &conn,
            id,
            path,
            "{\"renewed\":true}"
        )
        .expect("claim first retry"));
        assert!(
            !HistoryManager::claim_markdown_export_retry_with_conn(&conn, id, path, "{}")
                .expect("reject duplicate retry")
        );

        let (status, saved_path, error): (String, Option<String>, Option<String>) = conn
            .query_row(
                "SELECT markdown_export_status, markdown_export_path, markdown_export_error
                 FROM transcription_history WHERE id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("read claimed retry");
        assert_eq!(status, MarkdownExportStatus::Pending.as_db_str());
        assert_eq!(saved_path.as_deref(), Some("/tmp/retry.md"));
        assert!(error.is_none());
    }

    #[test]
    fn remove_missing_recording_entries_prunes_stale_rows() {
        let conn = setup_conn();
        let temp_dir = tempfile::tempdir().expect("create temp dir");

        insert_entry(&conn, 100, "missing", None);
        insert_entry(&conn, 200, "present", None);
        fs::write(temp_dir.path().join("vox-jot-200.wav"), []).expect("write wav placeholder");

        let removed =
            HistoryManager::remove_missing_recording_entries_for_dir(&conn, temp_dir.path())
                .expect("prune missing recordings");
        let page = HistoryManager::get_history_entries_page_with_conn(&conn, 0, 10)
            .expect("fetch entries");

        assert_eq!(removed, 1);
        assert_eq!(page.total, 1);
        assert_eq!(page.entries[0].timestamp, 200);
    }

    #[test]
    fn read_wav_duration_ms_reads_recording_header() {
        let temp_dir = tempfile::tempdir().expect("create temp dir");
        let wav_path = temp_dir.path().join("recording.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&wav_path, spec).expect("create wav");
        for _ in 0..8_000 {
            writer.write_sample(0_i16).expect("write sample");
        }
        writer.finalize().expect("finalize wav");

        assert_eq!(read_wav_duration_ms(&wav_path), Some(500));
    }

    #[test]
    fn database_recovery_only_accepts_corruption_errors() {
        assert!(HistoryManager::is_recoverable_database_error(
            &anyhow::anyhow!("database disk image is malformed")
        ));
        assert!(!HistoryManager::is_recoverable_database_error(
            &anyhow::anyhow!("permission denied")
        ));
    }

    #[test]
    fn compute_display_title_prefers_pasted_sentence() {
        let (title, source) = compute_display_title(
            Some("Hello world. Second sentence."),
            Some("Ignored post."),
            "Ignored transcription.",
            Some(45_000),
            1_700_000_000,
        );
        assert_eq!(title, "Hello world");
        assert_eq!(source, DisplayTitleSource::Heuristic);
    }

    #[test]
    fn compute_display_title_falls_back_to_duration() {
        let (title, source) =
            compute_display_title(None, None, "   ...   ", Some(1_320_000), 1_700_000_000);
        assert!(title.contains("22 min recording at"));
        assert_eq!(source, DisplayTitleSource::Timestamp);
    }

    #[test]
    fn compute_display_title_never_empty() {
        let (title, source) = compute_display_title(None, None, "", None, 1_700_000_000);
        assert!(!title.trim().is_empty());
        assert_eq!(source, DisplayTitleSource::Timestamp);
    }

    #[test]
    fn truncate_title_counts_unicode_characters_instead_of_bytes() {
        let title = "你好世界你好世界你好世界";
        assert_eq!(
            truncate_title_at_word_boundary(title, 8),
            "你好世界你好世界…"
        );
    }

    #[test]
    fn format_speaker_transcript_single_speaker_omits_prefix() {
        let segments = vec![
            crate::speech_analysis::SpeakerLabeledSegment {
                speaker_id: "SPEAKER_00".to_string(),
                start_ms: 0,
                end_ms: 1_000,
                text: "Hello".to_string(),
                confidence: None,
            },
            crate::speech_analysis::SpeakerLabeledSegment {
                speaker_id: "SPEAKER_00".to_string(),
                start_ms: 1_000,
                end_ms: 2_000,
                text: "there".to_string(),
                confidence: None,
            },
        ];
        let names = std::collections::HashMap::new();
        let (text, count) = format_speaker_transcript(&segments, &names);
        assert_eq!(text, "Hello there");
        assert_eq!(count, 1);
    }

    #[test]
    fn format_speaker_transcript_multi_speaker_uses_names() {
        let segments = vec![
            crate::speech_analysis::SpeakerLabeledSegment {
                speaker_id: "SPEAKER_00".to_string(),
                start_ms: 0,
                end_ms: 1_000,
                text: "Hello".to_string(),
                confidence: None,
            },
            crate::speech_analysis::SpeakerLabeledSegment {
                speaker_id: "SPEAKER_00".to_string(),
                start_ms: 1_000,
                end_ms: 1_500,
                text: "again".to_string(),
                confidence: None,
            },
            crate::speech_analysis::SpeakerLabeledSegment {
                speaker_id: "SPEAKER_01".to_string(),
                start_ms: 1_500,
                end_ms: 2_000,
                text: "Hi".to_string(),
                confidence: None,
            },
        ];
        let mut names = std::collections::HashMap::new();
        names.insert("SPEAKER_00".to_string(), "Alice".to_string());
        let (text, count) = format_speaker_transcript(&segments, &names);
        assert_eq!(text, "Alice: Hello again\nSpeaker 2: Hi");
        assert_eq!(count, 2);
    }

    #[test]
    fn humanize_speaker_id_handles_numeric_sortformer_ids() {
        assert_eq!(humanize_speaker_id("0"), "Speaker 1");
        assert_eq!(humanize_speaker_id("1"), "Speaker 2");
        assert_eq!(humanize_speaker_id("SPEAKER_00"), "Speaker 1");
    }

    #[test]
    fn interrupted_speaker_analysis_is_retryable_after_startup() {
        let conn = setup_conn();
        insert_entry(&conn, 100, "hello", None);
        conn.execute(
            "UPDATE transcription_history SET speaker_status = 'running'",
            [],
        )
        .expect("mark analysis running");

        assert_eq!(
            HistoryManager::reset_interrupted_speaker_analyses_with_conn(&conn)
                .expect("reset interrupted analysis"),
            1
        );
        let status: String = conn
            .query_row(
                "SELECT speaker_status FROM transcription_history",
                [],
                |row| row.get(0),
            )
            .expect("read status");
        assert_eq!(status, "not_analyzed");
    }
}
