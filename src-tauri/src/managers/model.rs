use crate::artifact_download::{self, emit_artifact_progress, ArtifactProgress};
use crate::external_model_storage::{self, ModelStorageLocation};
use crate::settings::get_settings;
use anyhow::Result;
use log::{info, warn};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter};

pub(crate) mod installation;

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub enum EngineType {
    Whisper,
    Parakeet,
    Moonshine,
    MoonshineStreaming,
    SenseVoice,
    GigaAM,
    MlxAudioStt,
    GemmaAudioStt,
    HiggsAudioStt,
    AppleSpeech,
    AppleSpeechStreaming,
}

pub fn engine_uses_remote_runtime(engine_type: &EngineType) -> bool {
    matches!(
        engine_type,
        EngineType::MlxAudioStt
            | EngineType::GemmaAudioStt
            | EngineType::HiggsAudioStt
            | EngineType::AppleSpeech
            | EngineType::AppleSpeechStreaming
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectedModelDisconnectOutcome {
    StillAvailable,
    FellBack(String),
    Unavailable,
}

pub fn model_is_available(model: &ModelInfo) -> bool {
    if matches!(
        model.engine_type,
        EngineType::AppleSpeech | EngineType::AppleSpeechStreaming
    ) {
        return crate::apple_intelligence::check_apple_speech_analyzer_availability();
    }

    model.is_downloaded || (engine_uses_remote_runtime(&model.engine_type) && model.url.is_none())
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub filename: String,
    pub url: Option<String>,
    #[serde(default)]
    pub sha256: Option<String>,
    pub size_mb: u64,
    pub is_downloaded: bool,
    pub is_downloading: bool,
    pub is_directory: bool,
    pub engine_type: EngineType,
    pub accuracy_score: f32,        // 0.0 to 1.0, higher is more accurate
    pub speed_score: f32,           // 0.0 to 1.0, higher is faster
    pub supports_translation: bool, // Whether the model supports translating to English
    pub is_recommended: bool,       // Whether this is the recommended model for new users
    pub supported_languages: Vec<String>, // Languages this model can transcribe
    pub is_custom: bool,            // Whether this is a user-provided custom model
    #[serde(default)]
    pub storage_location: Option<ModelStorageLocation>,
    #[serde(skip)]
    #[specta(skip)]
    resolved_artifact: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DownloadProgress {
    pub model_id: String,
    pub downloaded: u64,
    pub total: u64,
    pub percentage: f64,
}

pub struct ModelManager {
    app_handle: AppHandle,
    models_dir: PathBuf,
    available_models: Mutex<HashMap<String, ModelInfo>>,
    availability_revision: AtomicU64,
}

impl ModelManager {
    fn stt_provider_id_for_engine(engine_type: &EngineType) -> &'static str {
        match engine_type {
            EngineType::Whisper => "stt_whisper",
            EngineType::Parakeet => "stt_parakeet",
            EngineType::Moonshine => "stt_moonshine",
            EngineType::MoonshineStreaming => "stt_moonshine_streaming",
            EngineType::SenseVoice => "stt_sensevoice",
            EngineType::GigaAM => "stt_gigaam",
            EngineType::MlxAudioStt => "stt_mlx_audio",
            EngineType::GemmaAudioStt => "stt_gemma_audio",
            EngineType::HiggsAudioStt => "stt_higgs_audio",
            EngineType::AppleSpeech | EngineType::AppleSpeechStreaming => "stt_apple_speech",
        }
    }

    fn whisper_models_base_url() -> String {
        std::env::var("VOX_JOT_WHISPER_MODELS_BASE_URL").unwrap_or_else(|_| {
            "https://huggingface.co/ggerganov/whisper.cpp/resolve/main".to_string()
        })
    }

    fn model_source_base_url() -> String {
        std::env::var("VOX_JOT_STT_MODELS_BASE_URL").unwrap_or_else(|_| {
            "https://huggingface.co/IrieDinamik/vox-jot-models/resolve/main".to_string()
        })
    }

    fn model_url_for(model_id: &str, filename: &str, use_hf_base: bool) -> String {
        let override_key = format!(
            "VOX_JOT_STT_MODEL_URL_{}",
            model_id.replace('-', "_").to_uppercase()
        );

        if let Ok(override_url) = std::env::var(override_key) {
            let trimmed = override_url.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }

        let base_url = if use_hf_base {
            Self::whisper_models_base_url()
        } else {
            Self::model_source_base_url()
        };

        format!("{}/{}", base_url.trim_end_matches('/'), filename)
    }

    fn whisper_cpp_resolve_url(filename: &str) -> String {
        format!(
            "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/{}",
            filename
        )
    }

    fn vox_jot_models_resolve_url(path: &str) -> String {
        format!(
            "{}/{}",
            Self::model_source_base_url().trim_end_matches('/'),
            path
        )
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    fn hf_snapshot_url(repo_id: &str) -> String {
        format!("hf-snapshot://{repo_id}")
    }

    pub(crate) fn catalog() -> HashMap<String, ModelInfo> {
        let mut available_models = HashMap::new();

        // Whisper supported languages (99 languages from tokenizer)
        // Including zh-Hans and zh-Hant variants to match frontend language codes
        let whisper_languages: Vec<String> = vec![
            "en", "zh", "zh-Hans", "zh-Hant", "de", "es", "ru", "ko", "fr", "ja", "pt", "tr", "pl",
            "ca", "nl", "ar", "sv", "it", "id", "hi", "fi", "vi", "he", "uk", "el", "ms", "cs",
            "ro", "da", "hu", "ta", "no", "th", "ur", "hr", "bg", "lt", "la", "mi", "ml", "cy",
            "sk", "te", "fa", "lv", "bn", "sr", "az", "sl", "kn", "et", "mk", "br", "eu", "is",
            "hy", "ne", "mn", "bs", "kk", "sq", "sw", "gl", "mr", "pa", "si", "km", "sn", "yo",
            "so", "af", "oc", "ka", "be", "tg", "sd", "gu", "am", "yi", "lo", "uz", "fo", "ht",
            "ps", "tk", "nn", "mt", "sa", "lb", "my", "bo", "tl", "mg", "as", "tt", "haw", "ln",
            "ha", "ba", "jw", "su", "yue",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        let apple_speech_available =
            crate::apple_intelligence::check_apple_speech_analyzer_availability();

        available_models.insert(
            "apple-speech-analyzer".to_string(),
            ModelInfo {
                id: "apple-speech-analyzer".to_string(),
                name: "Apple Speech".to_string(),
                description:
                    "Built-in Apple SpeechAnalyzer engine. Requires macOS 26 and no Vox Jot model download."
                        .to_string(),
                filename: "apple-speech-analyzer".to_string(),
                url: None,
                sha256: None,
                size_mb: 0,
                is_downloaded: apple_speech_available,
                is_downloading: false,
                is_directory: false,
                engine_type: EngineType::AppleSpeech,
                accuracy_score: 0.78,
                speed_score: 0.85,
                supports_translation: false,
                is_recommended: false,
                supported_languages: whisper_languages.clone(),
                is_custom: false,
                storage_location: None,
                resolved_artifact: None,
            },
        );

        available_models.insert(
            "apple-speech-progressive".to_string(),
            ModelInfo {
                id: "apple-speech-progressive".to_string(),
                name: "Apple Speech (Progressive)".to_string(),
                description:
                    "Built-in Apple SpeechAnalyzer progressive preset for faster partial-style results. Requires macOS 26."
                        .to_string(),
                filename: "apple-speech-progressive".to_string(),
                url: None,
                sha256: None,
                size_mb: 0,
                is_downloaded: apple_speech_available,
                is_downloading: false,
                is_directory: false,
                engine_type: EngineType::AppleSpeechStreaming,
                accuracy_score: 0.76,
                speed_score: 0.90,
                supports_translation: false,
                is_recommended: false,
                supported_languages: whisper_languages.clone(),
                is_custom: false,
                storage_location: None,
                resolved_artifact: None,
            },
        );

        // Static built-in catalog. Keep custom/imported models in persisted settings.
        available_models.insert(
            "tiny".to_string(),
            ModelInfo {
                id: "tiny".to_string(),
                name: "Whisper Tiny".to_string(),
                description: "Fastest multilingual Whisper model.".to_string(),
                filename: "ggml-tiny.bin".to_string(),
                url: Some(Self::whisper_cpp_resolve_url("ggml-tiny.bin")),
                sha256: None,
                size_mb: 75,
                is_downloaded: false,
                is_downloading: false,
                is_directory: false,
                engine_type: EngineType::Whisper,
                accuracy_score: 0.45,
                speed_score: 0.98,
                supports_translation: true,
                is_recommended: false,
                supported_languages: whisper_languages.clone(),
                is_custom: false,
                storage_location: None,
                resolved_artifact: None,
            },
        );

        available_models.insert(
            "tiny.en".to_string(),
            ModelInfo {
                id: "tiny.en".to_string(),
                name: "Whisper Tiny (English)".to_string(),
                description: "Fastest English-only Whisper model.".to_string(),
                filename: "ggml-tiny.en.bin".to_string(),
                url: Some(Self::whisper_cpp_resolve_url("ggml-tiny.en.bin")),
                sha256: None,
                size_mb: 75,
                is_downloaded: false,
                is_downloading: false,
                is_directory: false,
                engine_type: EngineType::Whisper,
                accuracy_score: 0.47,
                speed_score: 0.99,
                supports_translation: false,
                is_recommended: false,
                supported_languages: vec!["en".to_string()],
                is_custom: false,
                storage_location: None,
                resolved_artifact: None,
            },
        );

        available_models.insert(
            "base".to_string(),
            ModelInfo {
                id: "base".to_string(),
                name: "Whisper Base".to_string(),
                description: "Fast multilingual Whisper model.".to_string(),
                filename: "ggml-base.bin".to_string(),
                url: Some(Self::whisper_cpp_resolve_url("ggml-base.bin")),
                sha256: None,
                size_mb: 142,
                is_downloaded: false,
                is_downloading: false,
                is_directory: false,
                engine_type: EngineType::Whisper,
                accuracy_score: 0.52,
                speed_score: 0.94,
                supports_translation: true,
                is_recommended: false,
                supported_languages: whisper_languages.clone(),
                is_custom: false,
                storage_location: None,
                resolved_artifact: None,
            },
        );

        available_models.insert(
            "base.en".to_string(),
            ModelInfo {
                id: "base.en".to_string(),
                name: "Whisper Base (English)".to_string(),
                description: "Fast English-only Whisper model.".to_string(),
                filename: "ggml-base.en.bin".to_string(),
                url: Some(Self::whisper_cpp_resolve_url("ggml-base.en.bin")),
                sha256: None,
                size_mb: 142,
                is_downloaded: false,
                is_downloading: false,
                is_directory: false,
                engine_type: EngineType::Whisper,
                accuracy_score: 0.55,
                speed_score: 0.95,
                supports_translation: false,
                is_recommended: false,
                supported_languages: vec!["en".to_string()],
                is_custom: false,
                storage_location: None,
                resolved_artifact: None,
            },
        );

        available_models.insert(
            "small".to_string(),
            ModelInfo {
                id: "small".to_string(),
                name: "Whisper Small".to_string(),
                description: "Fast and fairly accurate.".to_string(),
                filename: "ggml-small.bin".to_string(),
                url: Some(Self::model_url_for("small", "ggml-small.bin", true)),
                sha256: None,
                size_mb: 487,
                is_downloaded: false,
                is_downloading: false,
                is_directory: false,
                engine_type: EngineType::Whisper,
                accuracy_score: 0.60,
                speed_score: 0.85,
                supports_translation: true,
                is_recommended: false,
                supported_languages: whisper_languages.clone(),
                is_custom: false,
                storage_location: None,
                resolved_artifact: None,
            },
        );

        available_models.insert(
            "small.en".to_string(),
            ModelInfo {
                id: "small.en".to_string(),
                name: "Whisper Small (English)".to_string(),
                description: "Balanced English-only model with strong speed and quality."
                    .to_string(),
                filename: "ggml-small.en.bin".to_string(),
                url: Some(Self::whisper_cpp_resolve_url("ggml-small.en.bin")),
                sha256: None,
                size_mb: 487,
                is_downloaded: false,
                is_downloading: false,
                is_directory: false,
                engine_type: EngineType::Whisper,
                accuracy_score: 0.64,
                speed_score: 0.86,
                supports_translation: false,
                is_recommended: false,
                supported_languages: vec!["en".to_string()],
                is_custom: false,
                storage_location: None,
                resolved_artifact: None,
            },
        );

        // Add downloadable models
        available_models.insert(
            "medium".to_string(),
            ModelInfo {
                id: "medium".to_string(),
                name: "Whisper Medium".to_string(),
                description: "Good accuracy, medium speed".to_string(),
                filename: "ggml-medium.bin".to_string(),
                url: Some(Self::model_url_for("medium", "ggml-medium.bin", true)),
                sha256: None,
                size_mb: 1500, // Approximate size
                is_downloaded: false,
                is_downloading: false,
                is_directory: false,
                engine_type: EngineType::Whisper,
                accuracy_score: 0.75,
                speed_score: 0.60,
                supports_translation: true,
                is_recommended: false,
                supported_languages: whisper_languages.clone(),
                is_custom: false,
                storage_location: None,
                resolved_artifact: None,
            },
        );

        available_models.insert(
            "medium.en".to_string(),
            ModelInfo {
                id: "medium.en".to_string(),
                name: "Whisper Medium (English)".to_string(),
                description: "High-quality English-only Whisper model.".to_string(),
                filename: "ggml-medium.en.bin".to_string(),
                url: Some(Self::whisper_cpp_resolve_url("ggml-medium.en.bin")),
                sha256: None,
                size_mb: 1500,
                is_downloaded: false,
                is_downloading: false,
                is_directory: false,
                engine_type: EngineType::Whisper,
                accuracy_score: 0.78,
                speed_score: 0.62,
                supports_translation: false,
                is_recommended: false,
                supported_languages: vec!["en".to_string()],
                is_custom: false,
                storage_location: None,
                resolved_artifact: None,
            },
        );

        available_models.insert(
            "whisper-medium-q4_1".to_string(),
            ModelInfo {
                id: "whisper-medium-q4_1".to_string(),
                name: "Whisper Medium Q4_1".to_string(),
                description: "Preserved local Whisper Medium Q4_1 model, mirrored to Hugging Face for recovery.".to_string(),
                filename: "whisper-medium-q4_1.bin".to_string(),
                url: Some(
                    "https://huggingface.co/IrieDinamik/vox-jot-stt-whisper-medium-q4_1/resolve/main/whisper-medium-q4_1.bin"
                        .to_string(),
                ),
                sha256: None,
                size_mb: 469,
                is_downloaded: false,
                is_downloading: false,
                is_directory: false,
                engine_type: EngineType::Whisper,
                accuracy_score: 0.74,
                speed_score: 0.68,
                supports_translation: true,
                is_recommended: false,
                supported_languages: whisper_languages.clone(),
                is_custom: false,
                storage_location: None,
                resolved_artifact: None,
            },
        );

        available_models.insert(
            "turbo".to_string(),
            ModelInfo {
                id: "turbo".to_string(),
                name: "Whisper Turbo".to_string(),
                description: "Balanced accuracy and speed.".to_string(),
                filename: "ggml-large-v3-turbo.bin".to_string(),
                url: Some(Self::model_url_for(
                    "turbo",
                    "ggml-large-v3-turbo.bin",
                    true,
                )),
                sha256: None,
                size_mb: 1600, // Approximate size
                is_downloaded: false,
                is_downloading: false,
                is_directory: false,
                engine_type: EngineType::Whisper,
                accuracy_score: 0.80,
                speed_score: 0.40,
                supports_translation: false, // Turbo doesn't support translation
                is_recommended: false,
                supported_languages: whisper_languages.clone(),
                is_custom: false,
                storage_location: None,
                resolved_artifact: None,
            },
        );

        available_models.insert(
            "large".to_string(),
            ModelInfo {
                id: "large".to_string(),
                name: "Whisper Large".to_string(),
                description: "Good accuracy, but slow.".to_string(),
                filename: "ggml-large-v3-q5_0.bin".to_string(),
                url: Some(Self::model_url_for("large", "ggml-large-v3-q5_0.bin", true)),
                sha256: None,
                size_mb: 1100, // Approximate size
                is_downloaded: false,
                is_downloading: false,
                is_directory: false,
                engine_type: EngineType::Whisper,
                accuracy_score: 0.85,
                speed_score: 0.30,
                supports_translation: true,
                is_recommended: false,
                supported_languages: whisper_languages.clone(),
                is_custom: false,
                storage_location: None,
                resolved_artifact: None,
            },
        );

        available_models.insert(
            "breeze-asr".to_string(),
            ModelInfo {
                id: "breeze-asr".to_string(),
                name: "Breeze ASR".to_string(),
                description: "Optimized for Taiwanese Mandarin. Code-switching support."
                    .to_string(),
                filename: "breeze-asr-q5_k.bin".to_string(),
                url: Some(Self::vox_jot_models_resolve_url(
                    "stt/breeze/breeze-asr-q5_k.bin",
                )),
                sha256: Some(
                    "8efbf0ce8a3f50fe332b7617da787fb81354b358c288b008d3bdef8359df64c6".to_string(),
                ),
                size_mb: 1080,
                is_downloaded: false,
                is_downloading: false,
                is_directory: false,
                engine_type: EngineType::Whisper,
                accuracy_score: 0.85,
                speed_score: 0.35,
                supports_translation: false,
                is_recommended: false,
                supported_languages: whisper_languages.clone(),
                is_custom: false,
                storage_location: None,
                resolved_artifact: None,
            },
        );

        // Add NVIDIA Parakeet models (directory-based)
        available_models.insert(
            "parakeet-tdt-0.6b-v2".to_string(),
            ModelInfo {
                id: "parakeet-tdt-0.6b-v2".to_string(),
                name: "Parakeet V2".to_string(),
                description: "English only. The best model for English speakers.".to_string(),
                filename: "parakeet-tdt-0.6b-v2-int8".to_string(), // Directory name
                url: Some(Self::vox_jot_models_resolve_url(
                    "stt/parakeet/parakeet-v2-int8.tar.gz",
                )),
                sha256: Some(
                    "0cfb21f242e32b08e029fdd2936da44ff1ed404aa0a64266720d3bb7e8805ae3".to_string(),
                ),
                size_mb: 473, // Approximate size for int8 quantized model
                is_downloaded: false,
                is_downloading: false,
                is_directory: true,
                engine_type: EngineType::Parakeet,
                accuracy_score: 0.85,
                speed_score: 0.85,
                supports_translation: false,
                is_recommended: false,
                supported_languages: vec!["en".to_string()],
                is_custom: false,
                storage_location: None,
                resolved_artifact: None,
            },
        );

        // Parakeet V3 supported languages (25 EU languages + Russian/Ukrainian):
        // bg, hr, cs, da, nl, en, et, fi, fr, de, el, hu, it, lv, lt, mt, pl, pt, ro, sk, sl, es, sv, ru, uk
        let parakeet_v3_languages: Vec<String> = vec![
            "bg", "hr", "cs", "da", "nl", "en", "et", "fi", "fr", "de", "el", "hu", "it", "lv",
            "lt", "mt", "pl", "pt", "ro", "sk", "sl", "es", "sv", "ru", "uk",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        available_models.insert(
            "parakeet-tdt-0.6b-v3".to_string(),
            ModelInfo {
                id: "parakeet-tdt-0.6b-v3".to_string(),
                name: "Parakeet V3".to_string(),
                description: "Fast and accurate. Supports 25 European languages.".to_string(),
                filename: "parakeet-tdt-0.6b-v3-int8".to_string(), // Directory name
                url: Some(Self::vox_jot_models_resolve_url(
                    "stt/parakeet/parakeet-v3-int8.tar.gz",
                )),
                sha256: Some(
                    "d5c1089f9f73666adfea5d62e15d4e078b911cc9cb1db557c3637fd4b80218cb".to_string(),
                ),
                size_mb: 478, // Approximate size for int8 quantized model
                is_downloaded: false,
                is_downloading: false,
                is_directory: true,
                engine_type: EngineType::Parakeet,
                accuracy_score: 0.80,
                speed_score: 0.85,
                supports_translation: false,
                is_recommended: true,
                supported_languages: parakeet_v3_languages,
                is_custom: false,
                storage_location: None,
                resolved_artifact: None,
            },
        );

        available_models.insert(
            "moonshine-base".to_string(),
            ModelInfo {
                id: "moonshine-base".to_string(),
                name: "Moonshine Base".to_string(),
                description: "Very fast, English only. Handles accents well.".to_string(),
                filename: "moonshine-base".to_string(),
                url: Some(Self::vox_jot_models_resolve_url(
                    "stt/moonshine/moonshine-base.tar.gz",
                )),
                sha256: Some(
                    "40dfa1a3a345612d4e52fefddaad06ebd4683e5224e8d6a9708121e2c36928cf".to_string(),
                ),
                size_mb: 58,
                is_downloaded: false,
                is_downloading: false,
                is_directory: true,
                engine_type: EngineType::Moonshine,
                accuracy_score: 0.70,
                speed_score: 0.90,
                supports_translation: false,
                is_recommended: false,
                supported_languages: vec!["en".to_string()],
                is_custom: false,
                storage_location: None,
                resolved_artifact: None,
            },
        );

        available_models.insert(
            "moonshine-tiny-streaming-en".to_string(),
            ModelInfo {
                id: "moonshine-tiny-streaming-en".to_string(),
                name: "Moonshine V2 Tiny".to_string(),
                description: "Ultra-fast, English only".to_string(),
                filename: "moonshine-tiny-streaming-en".to_string(),
                url: Some(Self::vox_jot_models_resolve_url(
                    "stt/moonshine/moonshine-tiny-streaming-en.tar.gz",
                )),
                sha256: Some(
                    "1ccd0e672a664acd268b100342c997bc680de71354474a489fe6ebf28a770760".to_string(),
                ),
                size_mb: 113, // Verified seven-file FP32/ORT payload: 118,014,636 bytes.
                is_downloaded: false,
                is_downloading: false,
                is_directory: true,
                engine_type: EngineType::MoonshineStreaming,
                accuracy_score: 0.55,
                speed_score: 0.95,
                supports_translation: false,
                is_recommended: false,
                supported_languages: vec!["en".to_string()],
                is_custom: false,
                storage_location: None,
                resolved_artifact: None,
            },
        );

        available_models.insert(
            "moonshine-small-streaming-en".to_string(),
            ModelInfo {
                id: "moonshine-small-streaming-en".to_string(),
                name: "Moonshine V2 Small".to_string(),
                description: "Fast, English only. Good balance of speed and accuracy.".to_string(),
                filename: "moonshine-small-streaming-en".to_string(),
                url: Some(Self::vox_jot_models_resolve_url(
                    "stt/moonshine/moonshine-small-streaming-en.tar.gz",
                )),
                sha256: Some(
                    "f6548b1215e7f9837cf2df2c041c1b43d9e0bbcf826b9670d04d011b452a3048".to_string(),
                ),
                size_mb: 100,
                is_downloaded: false,
                is_downloading: false,
                is_directory: true,
                engine_type: EngineType::MoonshineStreaming,
                accuracy_score: 0.65,
                speed_score: 0.90,
                supports_translation: false,
                is_recommended: false,
                supported_languages: vec!["en".to_string()],
                is_custom: false,
                storage_location: None,
                resolved_artifact: None,
            },
        );

        available_models.insert(
            "moonshine-medium-streaming-en".to_string(),
            ModelInfo {
                id: "moonshine-medium-streaming-en".to_string(),
                name: "Moonshine V2 Medium".to_string(),
                description: "English only. High quality.".to_string(),
                filename: "moonshine-medium-streaming-en".to_string(),
                url: Some(Self::vox_jot_models_resolve_url(
                    "stt/moonshine/moonshine-medium-streaming-en.tar.gz",
                )),
                sha256: Some(
                    "301cb6a0eda5d0b608cd70d09435e78af960059f8e1c6a779f8428d27ede82a9".to_string(),
                ),
                size_mb: 192,
                is_downloaded: false,
                is_downloading: false,
                is_directory: true,
                engine_type: EngineType::MoonshineStreaming,
                accuracy_score: 0.75,
                speed_score: 0.80,
                supports_translation: false,
                is_recommended: false,
                supported_languages: vec!["en".to_string()],
                is_custom: false,
                storage_location: None,
                resolved_artifact: None,
            },
        );

        // SenseVoice supported languages
        let sense_voice_languages: Vec<String> =
            vec!["zh", "zh-Hans", "zh-Hant", "en", "yue", "ja", "ko"]
                .into_iter()
                .map(String::from)
                .collect();

        available_models.insert(
            "sense-voice-int8".to_string(),
            ModelInfo {
                id: "sense-voice-int8".to_string(),
                name: "SenseVoice".to_string(),
                description: "Very fast. Chinese, English, Japanese, Korean, Cantonese."
                    .to_string(),
                filename: "sense-voice-int8".to_string(),
                url: Some(Self::vox_jot_models_resolve_url(
                    "stt/sensevoice/sense-voice-int8.tar.gz",
                )),
                sha256: Some(
                    "0d70ff6378fc516f7d4aae04b4daca8a4f7644dd00e17833b3c009e97c32ed3b".to_string(),
                ),
                size_mb: 160,
                is_downloaded: false,
                is_downloading: false,
                is_directory: true,
                engine_type: EngineType::SenseVoice,
                accuracy_score: 0.65,
                speed_score: 0.95,
                supports_translation: false,
                is_recommended: false,
                supported_languages: sense_voice_languages,
                is_custom: false,
                storage_location: None,
                resolved_artifact: None,
            },
        );

        // GigaAM v3 supported languages
        let gigaam_languages: Vec<String> = vec!["ru"].into_iter().map(String::from).collect();

        available_models.insert(
            "gigaam-v3-e2e-ctc".to_string(),
            ModelInfo {
                id: "gigaam-v3-e2e-ctc".to_string(),
                name: "GigaAM v3".to_string(),
                description: "Russian speech recognition. Fast and accurate.".to_string(),
                filename: "gigaam-v3-e2e-ctc".to_string(),
                url: Some(Self::vox_jot_models_resolve_url(
                    "stt/gigaam/giga-am-v3.tar.gz",
                )),
                sha256: Some(
                    "61095c8fd66a0f107baaa851ab037b637254a5baa552b0fd1bc224b1c6a6dbe4".to_string(),
                ),
                size_mb: 225,
                is_downloaded: false,
                is_downloading: false,
                is_directory: true,
                engine_type: EngineType::GigaAM,
                accuracy_score: 0.85,
                speed_score: 0.75,
                supports_translation: false,
                is_recommended: false,
                supported_languages: gigaam_languages,
                is_custom: false,
                storage_location: None,
                resolved_artifact: None,
            },
        );

        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            available_models.insert(
                "mlx-whisper-large-v3-turbo".to_string(),
                ModelInfo {
                    id: "mlx-whisper-large-v3-turbo".to_string(),
                    name: "Whisper Large V3 Turbo (MLX)".to_string(),
                    description:
                        "MLX-accelerated Whisper served through the shared mlx-audio sidecar."
                            .to_string(),
                    filename: "MLX/mlx-community/whisper-large-v3-turbo-asr-fp16".to_string(),
                    url: Some(Self::hf_snapshot_url(
                        "mlx-community/whisper-large-v3-turbo-asr-fp16",
                    )),
                    sha256: None,
                    size_mb: 3200,
                    is_downloaded: false,
                    is_downloading: false,
                    is_directory: true,
                    engine_type: EngineType::MlxAudioStt,
                    accuracy_score: 0.90,
                    speed_score: 0.80,
                    supports_translation: false,
                    is_recommended: true,
                    supported_languages: whisper_languages.clone(),
                    is_custom: false,
                    storage_location: None,
                    resolved_artifact: None,
                },
            );

            available_models.insert(
                "mlx-distil-whisper-large-v3".to_string(),
                ModelInfo {
                    id: "mlx-distil-whisper-large-v3".to_string(),
                    name: "Distil-Whisper Large V3 (MLX)".to_string(),
                    description: "Fast MLX Distil-Whisper transcription via mlx-audio.".to_string(),
                    filename: "MLX/distil-whisper/distil-large-v3".to_string(),
                    url: Some(Self::hf_snapshot_url("distil-whisper/distil-large-v3")),
                    sha256: None,
                    size_mb: 3000,
                    is_downloaded: false,
                    is_downloading: false,
                    is_directory: true,
                    engine_type: EngineType::MlxAudioStt,
                    accuracy_score: 0.84,
                    speed_score: 0.92,
                    supports_translation: false,
                    is_recommended: false,
                    supported_languages: vec!["en".to_string()],
                    is_custom: false,
                    storage_location: None,
                    resolved_artifact: None,
                },
            );

            available_models.insert(
                "mlx-qwen3-asr".to_string(),
                ModelInfo {
                    id: "mlx-qwen3-asr".to_string(),
                    name: "Qwen3 ASR (MLX)".to_string(),
                    description:
                        "Qwen3 ASR running inside mlx-audio for multilingual Apple Silicon STT."
                            .to_string(),
                    filename: "MLX/mlx-community/Qwen3-ASR-1.7B-8bit".to_string(),
                    url: Some(Self::hf_snapshot_url("mlx-community/Qwen3-ASR-1.7B-8bit")),
                    sha256: None,
                    size_mb: 2000,
                    is_downloaded: false,
                    is_downloading: false,
                    is_directory: true,
                    engine_type: EngineType::MlxAudioStt,
                    accuracy_score: 0.90,
                    speed_score: 0.78,
                    supports_translation: false,
                    is_recommended: false,
                    supported_languages: vec![
                        "zh".to_string(),
                        "en".to_string(),
                        "ja".to_string(),
                        "ko".to_string(),
                        "mul".to_string(),
                    ],
                    is_custom: false,
                    storage_location: None,
                    resolved_artifact: None,
                },
            );

            available_models.insert(
                "mlx-parakeet-v3".to_string(),
                ModelInfo {
                    id: "mlx-parakeet-v3".to_string(),
                    name: "Parakeet V3 (MLX)".to_string(),
                    description: "MLX Parakeet served over the shared mlx-audio transcription API."
                        .to_string(),
                    filename: "MLX/mlx-community/parakeet-tdt-0.6b-v3".to_string(),
                    url: Some(Self::hf_snapshot_url("mlx-community/parakeet-tdt-0.6b-v3")),
                    sha256: None,
                    size_mb: 1300,
                    is_downloaded: false,
                    is_downloading: false,
                    is_directory: true,
                    engine_type: EngineType::MlxAudioStt,
                    accuracy_score: 0.88,
                    speed_score: 0.82,
                    supports_translation: false,
                    is_recommended: false,
                    supported_languages: vec![
                        "bg".to_string(),
                        "hr".to_string(),
                        "cs".to_string(),
                        "da".to_string(),
                        "nl".to_string(),
                        "en".to_string(),
                        "et".to_string(),
                        "fi".to_string(),
                        "fr".to_string(),
                        "de".to_string(),
                        "el".to_string(),
                        "hu".to_string(),
                        "it".to_string(),
                        "lv".to_string(),
                        "lt".to_string(),
                        "mt".to_string(),
                        "pl".to_string(),
                        "pt".to_string(),
                        "ro".to_string(),
                        "sk".to_string(),
                        "sl".to_string(),
                        "es".to_string(),
                        "sv".to_string(),
                        "ru".to_string(),
                        "uk".to_string(),
                    ],
                    is_custom: false,
                    storage_location: None,
                    resolved_artifact: None,
                },
            );

            available_models.insert(
                "mlx-voxtral-mini-3b".to_string(),
                ModelInfo {
                    id: "mlx-voxtral-mini-3b".to_string(),
                    name: "Voxtral Mini 3B (MLX)".to_string(),
                    description:
                        "Local Voxtral Mini 3B transcription from the shared mlx-audio runtime."
                            .to_string(),
                    filename: "MLX/mlx-community/Voxtral-Mini-3B-2507-bf16".to_string(),
                    url: Some(Self::hf_snapshot_url(
                        "mlx-community/Voxtral-Mini-3B-2507-bf16",
                    )),
                    sha256: None,
                    size_mb: 6000,
                    is_downloaded: false,
                    is_downloading: false,
                    is_directory: true,
                    engine_type: EngineType::MlxAudioStt,
                    accuracy_score: 0.90,
                    speed_score: 0.70,
                    supports_translation: false,
                    is_recommended: false,
                    supported_languages: vec![
                        "en".to_string(),
                        "fr".to_string(),
                        "de".to_string(),
                        "es".to_string(),
                        "it".to_string(),
                        "pt".to_string(),
                        "nl".to_string(),
                        "hi".to_string(),
                    ],
                    is_custom: false,
                    storage_location: None,
                    resolved_artifact: None,
                },
            );

            available_models.insert(
                "mlx-voxtral-mini-4b-realtime".to_string(),
                ModelInfo {
                    id: "mlx-voxtral-mini-4b-realtime".to_string(),
                    name: "Voxtral Mini 4B Realtime (MLX)".to_string(),
                    description:
                        "Streaming Voxtral realtime transcription through the shared mlx-audio runtime."
                            .to_string(),
                    filename: "MLX/mlx-community/Voxtral-Mini-4B-Realtime-2602-4bit"
                        .to_string(),
                    url: Some(Self::hf_snapshot_url(
                        "mlx-community/Voxtral-Mini-4B-Realtime-2602-4bit",
                    )),
                    sha256: None,
                    size_mb: 3000,
                    is_downloaded: false,
                    is_downloading: false,
                    is_directory: true,
                    engine_type: EngineType::MlxAudioStt,
                    accuracy_score: 0.92,
                    speed_score: 0.88,
                    supports_translation: false,
                    is_recommended: false,
                    supported_languages: vec![
                        "ar".to_string(),
                        "de".to_string(),
                        "en".to_string(),
                        "es".to_string(),
                        "fr".to_string(),
                        "hi".to_string(),
                        "it".to_string(),
                        "nl".to_string(),
                        "pt".to_string(),
                        "zh".to_string(),
                        "ja".to_string(),
                        "ko".to_string(),
                        "ru".to_string(),
                    ],
                    is_custom: false,
                    storage_location: None,
                    resolved_artifact: None,
                },
            );

            let mut insert_mlx_audio_stt =
                |id: &str,
                 name: &str,
                 description: &str,
                 repo_id: &str,
                 size_mb: u64,
                 accuracy_score: f32,
                 speed_score: f32,
                 supported_languages: &[&str]| {
                    available_models.insert(
                        id.to_string(),
                        ModelInfo {
                            id: id.to_string(),
                            name: name.to_string(),
                            description: description.to_string(),
                            filename: format!("MLX/{repo_id}"),
                            url: Some(Self::hf_snapshot_url(repo_id)),
                            sha256: None,
                            size_mb,
                            is_downloaded: false,
                            is_downloading: false,
                            is_directory: true,
                            engine_type: EngineType::MlxAudioStt,
                            accuracy_score,
                            speed_score,
                            supports_translation: false,
                            is_recommended: false,
                            supported_languages: supported_languages
                                .iter()
                                .map(|language| (*language).to_string())
                                .collect(),
                            is_custom: false,
                            storage_location: None,
                            resolved_artifact: None,
                        },
                    );
                };

            insert_mlx_audio_stt(
                "mlx-qwen3-asr-0.6b",
                "Qwen3 ASR 0.6B (MLX)",
                "Smaller Qwen3 ASR checkpoint for multilingual Apple Silicon transcription.",
                "mlx-community/Qwen3-ASR-0.6B-8bit",
                900,
                0.86,
                0.88,
                &["zh", "en", "ja", "ko", "mul"],
            );
            insert_mlx_audio_stt(
                "mlx-fireredasr2-aed",
                "FireRedASR2 AED (MLX)",
                "Chinese and English conformer-decoder ASR through the shared mlx-audio runtime.",
                "mlx-community/FireRedASR2-AED-mlx",
                2600,
                0.87,
                0.62,
                &["zh", "en"],
            );
            insert_mlx_audio_stt(
                "mlx-vibevoice-asr-bf16",
                "VibeVoice ASR 9B (MLX)",
                "Large ASR model with timestamp and diarization-oriented outputs; best for longer files, not low-latency dictation.",
                "mlx-community/VibeVoice-ASR-bf16",
                18000,
                0.90,
                0.35,
                &["en", "zh"],
            );
            insert_mlx_audio_stt(
                "mlx-nemotron-asr-streaming-0.6b",
                "Nemotron 3.5 ASR Streaming 0.6B (MLX)",
                "Streaming FastConformer-RNNT multilingual ASR (33 languages) for low-latency Apple Silicon dictation.",
                "mlx-community/nemotron-3.5-asr-streaming-0.6b",
                800,
                0.89,
                0.92,
                &[
                    "en", "es", "de", "fr", "it", "ar", "ja", "ko", "pt", "ru", "hi", "zh", "vi",
                    "he", "nl", "cs", "da", "pl", "no", "sv", "th", "tr", "bg", "el", "et", "fi",
                    "hr", "hu", "lt", "lv", "ro", "sk", "uk", "mt",
                ],
            );
            insert_mlx_audio_stt(
                "mlx-mega-asr",
                "Mega-ASR 8-bit (MLX)",
                "Quantized Mega-ASR for English and Mandarin transcription through the shared mlx-audio runtime.",
                "mlx-community/Mega-ASR-8bit",
                1100,
                0.88,
                0.74,
                &["en", "zh"],
            );
            insert_mlx_audio_stt(
                "mlx-parakeet-tdt-ctc-110m",
                "Parakeet TDT/CTC 110M (MLX)",
                "Lightweight English Parakeet checkpoint for low-footprint Apple Silicon transcription.",
                "mlx-community/parakeet-tdt_ctc-110m",
                440,
                0.0,
                0.0,
                &["en"],
            );
            insert_mlx_audio_stt(
                "mlx-parakeet-tdt-1.1b",
                "Parakeet TDT 1.1B (MLX)",
                "Larger English Parakeet checkpoint for accuracy-oriented Apple Silicon transcription.",
                "mlx-community/parakeet-tdt-1.1b",
                4100,
                0.0,
                0.0,
                &["en"],
            );
            insert_mlx_audio_stt(
                "mlx-parakeet-tdt-ctc-0.6b-ja",
                "Parakeet TDT/CTC 0.6B Japanese (MLX)",
                "Japanese Parakeet checkpoint served through the shared mlx-audio runtime.",
                "mlx-community/parakeet-tdt_ctc-0.6b-ja",
                2400,
                0.0,
                0.0,
                &["ja"],
            );
            insert_mlx_audio_stt(
                "mlx-granite-4.0-1b-speech-8bit",
                "IBM Granite 4.0 1B Speech (8-bit MLX)",
                "Ranked #1 in Vox Jot's 35-clip Live STT benchmark with 0.9% weighted WER.",
                "mlx-community/granite-4.0-1b-speech-8bit",
                2772,
                0.99,
                0.90,
                &["en", "fr", "de", "es", "pt", "ja"],
            );
            insert_mlx_audio_stt(
                "mlx-granite-speech-4.1-2b-nar",
                "IBM Granite Speech 4.1 2B NAR (MLX)",
                "Non-autoregressive Granite Speech 4.1 model for English, French, German, Spanish, and Portuguese on Apple Silicon.",
                "mlx-community/granite-speech-4.1-2b-nar-mlx",
                4303,
                0.0,
                0.0,
                &["en", "fr", "de", "es", "pt"],
            );
            let mut insert_gemma_audio_stt =
                |id: &str,
                 name: &str,
                 description: &str,
                 repo_id: &str,
                 storage_prefix: &str,
                 size_mb: u64,
                 accuracy_score: f32,
                 speed_score: f32| {
                    available_models.insert(
                        id.to_string(),
                        ModelInfo {
                            id: id.to_string(),
                            name: name.to_string(),
                            description: description.to_string(),
                            filename: format!("{storage_prefix}/{repo_id}"),
                            url: Some(Self::hf_snapshot_url(repo_id)),
                            sha256: None,
                            size_mb,
                            is_downloaded: false,
                            is_downloading: false,
                            is_directory: true,
                            engine_type: EngineType::GemmaAudioStt,
                            accuracy_score,
                            speed_score,
                            supports_translation: false,
                            is_recommended: false,
                            supported_languages: vec!["mul".to_string()],
                            is_custom: false,
                            storage_location: None,
                            resolved_artifact: None,
                        },
                    );
                };

            insert_gemma_audio_stt(
                "gemma4-e2b-audio-mlx",
                "Gemma 4 E2B Audio 4-bit (MLX)",
                "Quantized Gemma 4 E2B multimodal ASR through cached mlx-vlm.",
                "mlx-community/gemma-4-e2b-it-4bit",
                "GemmaMLX",
                2620,
                0.87,
                0.62,
            );
            insert_gemma_audio_stt(
                "gemma4-e2b-audio",
                "Gemma 4 E2B Audio",
                "Google Gemma 4 E2B multimodal ASR through a cached Transformers sidecar.",
                "google/gemma-4-E2B-it",
                "Gemma",
                5100,
                0.88,
                0.35,
            );
            insert_gemma_audio_stt(
                "gemma4-e4b-audio",
                "Gemma 4 E4B Audio",
                "Google Gemma 4 E4B multimodal ASR through a cached Transformers sidecar.",
                "google/gemma-4-E4B-it",
                "Gemma",
                8000,
                0.90,
                0.25,
            );

            available_models.insert(
                "higgs-audio-v3-stt".to_string(),
                ModelInfo {
                    id: "higgs-audio-v3-stt".to_string(),
                    name: "Higgs Audio v3 STT".to_string(),
                    description:
                        "Whisper-Large-v3 encoder plus Qwen3 decoder ASR served from a cached Transformers sidecar. Shares its download with File ASR."
                            .to_string(),
                    filename: "Higgs/bosonai/higgs-audio-v3-stt".to_string(),
                    url: Some(Self::hf_snapshot_url("bosonai/higgs-audio-v3-stt")),
                    sha256: None,
                    size_mb: 5100,
                    is_downloaded: false,
                    is_downloading: false,
                    is_directory: true,
                    engine_type: EngineType::HiggsAudioStt,
                    accuracy_score: 0.82,
                    speed_score: 0.25,
                    supports_translation: false,
                    is_recommended: false,
                    supported_languages: vec!["en".to_string()],
                    is_custom: false,
                    storage_location: None,
                    resolved_artifact: None,
                },
            );
        }

        available_models
    }

    pub(crate) fn catalog_with_imports(models_dir: &Path) -> HashMap<String, ModelInfo> {
        let mut available_models = Self::catalog();

        // Auto-discover custom Whisper models (.bin files) in the models directory
        if let Err(e) = Self::discover_custom_whisper_models(
            models_dir,
            &mut available_models,
            ModelStorageLocation::Local,
        ) {
            warn!("Failed to discover custom models: {}", e);
        }
        if let Some(external_stt) =
            external_model_storage::cached_external_root().map(|root| root.join("stt"))
        {
            if let Err(e) = Self::discover_custom_whisper_models(
                &external_stt,
                &mut available_models,
                ModelStorageLocation::External,
            ) {
                warn!(
                    "Failed to discover custom models on external storage: {}",
                    e
                );
            }
        }

        available_models
    }

    pub fn new(app_handle: &AppHandle) -> Result<Self> {
        // Create models directory in app data
        let models_dir = crate::storage_paths::stt_models_dir(app_handle)
            .map_err(|e| anyhow::anyhow!("Failed to get STT model dir: {}", e))?;

        if !models_dir.exists() {
            fs::create_dir_all(&models_dir)?;
        }

        let available_models = Self::catalog_with_imports(&models_dir);

        let manager = Self {
            app_handle: app_handle.clone(),
            models_dir,
            available_models: Mutex::new(available_models),
            availability_revision: AtomicU64::new(0),
        };

        // Check which models are already downloaded
        manager.update_download_status()?;

        // Auto-select a model if none is currently selected
        manager.auto_select_model_if_needed()?;

        Ok(manager)
    }

    pub fn get_available_models(&self) -> Vec<ModelInfo> {
        if let Err(err) = self.update_download_status() {
            warn!("Failed to refresh model download status: {}", err);
        }

        let models = self
            .available_models
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        models.values().cloned().collect()
    }

    pub fn get_model_info(&self, model_id: &str) -> Option<ModelInfo> {
        let models = self
            .available_models
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        models.get(model_id).cloned()
    }

    /// Immutable routing metadata for the execution owner, captured at startup.
    /// This does not scan artifacts or refresh installation status. Later custom
    /// model imports are native Whisper and use the native resource by default.
    pub(crate) fn cached_engine_types(&self) -> HashMap<String, EngineType> {
        self.available_models
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(id, model)| (id.clone(), model.engine_type.clone()))
            .collect()
    }

    pub fn refresh_external_storage_availability(&self) -> Result<()> {
        self.invalidate_availability();
        let mut models = self
            .available_models
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        models.retain(|_, model| {
            !(model.is_custom && model.storage_location == Some(ModelStorageLocation::External))
        });
        if let Some(external_stt) =
            external_model_storage::cached_external_root().map(|root| root.join("stt"))
        {
            Self::discover_custom_whisper_models(
                &external_stt,
                &mut models,
                ModelStorageLocation::External,
            )?;
        }
        drop(models);
        self.update_download_status()
    }

    /// If the selected STT model disappeared with the external volume, switch
    /// to a local/built-in model.
    pub fn fallback_selected_model_if_unavailable(&self) -> Result<SelectedModelDisconnectOutcome> {
        self.update_download_status()?;
        let selected = get_settings(&self.app_handle).selected_model;

        let models = self
            .available_models
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(model) = models.get(&selected) {
            if model_is_available(model) {
                return Ok(SelectedModelDisconnectOutcome::StillAvailable);
            }
        }

        let fallback = models
            .values()
            .find(|model| {
                matches!(model.engine_type, EngineType::AppleSpeech) && model_is_available(model)
            })
            .or_else(|| {
                models.values().find(|model| {
                    model.storage_location != Some(ModelStorageLocation::External)
                        && model_is_available(model)
                })
            })
            .cloned();
        drop(models);

        let Some(fallback) = fallback else {
            if !selected.is_empty() {
                self.select_stt_model_if_unchanged(&selected, None);
            }
            return Ok(SelectedModelDisconnectOutcome::Unavailable);
        };

        if self.select_stt_model_if_unchanged(&selected, Some(&fallback)) {
            Ok(SelectedModelDisconnectOutcome::FellBack(fallback.id))
        } else {
            Ok(SelectedModelDisconnectOutcome::StillAvailable)
        }
    }

    /// Replace the selected STT model with `model` (or clear it), unless the
    /// selection has changed since it was observed as `expected`.
    fn select_stt_model_if_unchanged(&self, expected: &str, model: Option<&ModelInfo>) -> bool {
        crate::settings::update(&self.app_handle, |settings| {
            if settings.selected_model != expected {
                return false;
            }
            let (id, provider_id) = match model {
                Some(model) => (
                    model.id.clone(),
                    Self::stt_provider_id_for_engine(&model.engine_type).to_string(),
                ),
                None => (String::new(), String::new()),
            };
            settings.selected_model = id.clone();
            settings.selected_stt_model_id = id;
            settings.selected_stt_provider_id = provider_id;
            true
        })
    }

    fn invalidate_availability(&self) {
        let _models = self
            .available_models
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.availability_revision.fetch_add(1, Ordering::Relaxed);
    }

    fn finish_model_job(&self, model_id: &str, job: artifact_download::DownloadJob) {
        let mut models = self
            .available_models
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // Release admission and publish idle under the existing metadata lock.
        // A newly admitted job publishes busy after this lock is released.
        drop(job);
        self.availability_revision.fetch_add(1, Ordering::Relaxed);
        if let Some(model) = models.get_mut(model_id) {
            model.is_downloading = false;
        }
    }

    fn update_download_status(&self) -> Result<()> {
        // Filesystem inspection is preparation work. Resolve outside the metadata
        // lock so recording/inference only clones the cached path below.
        let (revision, snapshot) = {
            let models = self
                .available_models
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            (
                self.availability_revision.load(Ordering::Relaxed),
                models.values().cloned().collect::<Vec<_>>(),
            )
        };
        let mut statuses = Vec::with_capacity(snapshot.len());
        for model in snapshot {
            let system = matches!(
                model.engine_type,
                EngineType::AppleSpeech | EngineType::AppleSpeechStreaming
            );
            let resolved = if system {
                None
            } else {
                installation::resolved(&self.models_dir, &model).or_else(|| {
                    crate::shared_model_assets::installed_shared_model_dir(
                        &self.app_handle,
                        &model.id,
                    )
                    .ok()
                    .flatten()
                })
            };
            let installed = if system {
                crate::apple_intelligence::check_apple_speech_analyzer_availability()
            } else {
                resolved.is_some()
                    || (engine_uses_remote_runtime(&model.engine_type)
                        && model.url.is_none()
                        && model.size_mb == 0)
            };
            let location = resolved.as_deref().and_then(|path| {
                external_model_storage::location_of_path(
                    path,
                    external_model_storage::cached_local_root().as_deref(),
                    external_model_storage::cached_external_root().as_deref(),
                )
            });
            statuses.push((model.id, installed, resolved, location));
        }
        let active: HashSet<_> = artifact_download::active_download_jobs("stt")
            .into_iter()
            .collect();
        let mut models = self
            .available_models
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.availability_revision.load(Ordering::Relaxed) != revision {
            return Ok(());
        }
        for (id, installed, resolved, location) in statuses {
            if let Some(model) = models.get_mut(&id) {
                model.is_downloaded = installed;
                model.resolved_artifact = resolved;
                model.storage_location = location;
                model.is_downloading = active.contains(&id);
            }
        }
        Ok(())
    }

    fn auto_select_model_if_needed(&self) -> Result<()> {
        let mut selected = get_settings(&self.app_handle).selected_model;

        // Clear stale selection: selected model is set but doesn't exist
        // in available_models (e.g. deleted custom model file)
        if !selected.is_empty() {
            let exists = self
                .available_models
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&selected);

            if !exists {
                info!(
                    "Selected model '{}' not found in available models, clearing selection",
                    selected
                );
                if self.select_stt_model_if_unchanged(&selected, None) {
                    selected.clear();
                }
            }
        }

        // If no model is selected, pick the first available one
        if selected.is_empty() {
            let available_model = self
                .available_models
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values()
                .find(|model| model_is_available(model))
                .cloned();
            if let Some(available_model) = available_model {
                info!(
                    "Auto-selecting model: {} ({})",
                    available_model.id, available_model.name
                );
                if self.select_stt_model_if_unchanged("", Some(&available_model)) {
                    info!("Successfully auto-selected model: {}", available_model.id);
                }
            }
        }

        Ok(())
    }

    /// Discover custom Whisper models (.bin files) in the models directory.
    /// Skips files that match predefined model filenames.
    fn discover_custom_whisper_models(
        models_dir: &Path,
        available_models: &mut HashMap<String, ModelInfo>,
        storage_location: ModelStorageLocation,
    ) -> Result<()> {
        if !models_dir.exists() {
            return Ok(());
        }

        // Collect filenames of predefined Whisper file-based models to skip
        let predefined_filenames: HashSet<String> = available_models
            .values()
            .filter(|m| matches!(m.engine_type, EngineType::Whisper) && !m.is_directory)
            .map(|m| m.filename.clone())
            .collect();

        // Scan models directory for .bin files
        for entry in fs::read_dir(models_dir)? {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    warn!("Failed to read directory entry: {}", e);
                    continue;
                }
            };

            let path = entry.path();

            // Only process .bin files (not directories)
            if !path.is_file() {
                continue;
            }

            let filename = match path.file_name().and_then(|s| s.to_str()) {
                Some(name) => name.to_string(),
                None => continue,
            };

            // Skip hidden files
            if filename.starts_with('.') {
                continue;
            }

            // Only process .bin files (Whisper GGML format).
            // This also excludes .partial downloads (e.g., "model.bin.partial").
            // If we add discovery for other formats, add a .partial check before this filter.
            if !filename.ends_with(".bin") {
                continue;
            }

            // Skip predefined model files
            if predefined_filenames.contains(&filename) {
                continue;
            }

            // Generate model ID from filename (remove .bin extension)
            let model_id = filename.trim_end_matches(".bin").to_string();

            // Skip if model ID already exists (shouldn't happen, but be safe)
            if available_models.contains_key(&model_id) {
                continue;
            }

            // Generate display name: replace - and _ with space, capitalize words
            let display_name = model_id
                .replace(['-', '_'], " ")
                .split_whitespace()
                .map(|word| {
                    let mut chars = word.chars();
                    match chars.next() {
                        None => String::new(),
                        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                    }
                })
                .collect::<Vec<_>>()
                .join(" ");

            // Get file size — skip models with unknown or zero size
            let file_len = match path.metadata() {
                Ok(meta) => meta.len(),
                Err(e) => {
                    warn!(
                        "Skipping custom model {} — failed to get metadata: {}",
                        filename, e
                    );
                    continue;
                }
            };

            if file_len == 0 {
                warn!("Skipping custom model {} — file size is 0 bytes", filename);
                continue;
            }

            let size_mb = file_len / (1024 * 1024);

            info!(
                "Discovered custom Whisper model: {} ({}, {} MB)",
                model_id, filename, size_mb
            );

            available_models.insert(
                model_id.clone(),
                ModelInfo {
                    id: model_id,
                    name: display_name,
                    description: "Not officially supported".to_string(),
                    filename,
                    url: None, // Custom models have no download URL
                    sha256: None,
                    size_mb,
                    is_downloaded: true, // Already present on disk
                    is_downloading: false,
                    is_directory: false,
                    engine_type: EngineType::Whisper,
                    accuracy_score: 0.0, // Sentinel: UI hides score bars when both are 0
                    speed_score: 0.0,
                    supports_translation: false,
                    is_recommended: false,
                    supported_languages: vec![],
                    is_custom: true,
                    storage_location: Some(storage_location),
                    resolved_artifact: None,
                },
            );
        }

        Ok(())
    }

    pub async fn download_model(&self, model_id: &str) -> Result<()> {
        let model = self
            .get_model_info(model_id)
            .ok_or_else(|| anyhow::anyhow!("Model not found: {model_id}"))?;
        let job =
            artifact_download::begin_download_job("stt", model_id).map_err(anyhow::Error::msg)?;
        self.invalidate_availability();
        let flag = job.flag();
        if let Some(model) = self
            .available_models
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(model_id)
        {
            model.is_downloading = true;
        }
        let app = self.app_handle.clone();
        let id = model_id.to_string();
        let progress = Arc::new(move |mut event: ArtifactProgress| {
            // Only the owner emits completion, after status/path publication.
            if event.phase == "complete" {
                event.phase = "installing".into();
            }
            let percentage = event.percentage.min(99.0);
            emit_artifact_progress(&app, event.clone());
            let _ = app.emit(
                "model-download-progress",
                DownloadProgress {
                    model_id: id.clone(),
                    downloaded: event.downloaded_bytes,
                    total: event.total_bytes,
                    percentage,
                },
            );
        });
        let result = installation::install(
            &self.models_dir,
            model,
            crate::speech_analysis::hugging_face_token_for_runtime(),
            flag.clone(),
            progress,
        )
        .await;
        // A cancelled transfer remains admitted until every preparation worker
        // has drained. Never clear admission in the cancellation acknowledgement.
        self.invalidate_availability();
        self.update_download_status()?;
        let result = if job.close_for_completion() && result.is_ok() {
            // Activation is durable and remains installed. The requested
            // operation is cancelled, so its callers must not select/use it.
            Err(artifact_download::DOWNLOAD_CANCELLED_MESSAGE.to_string())
        } else {
            result
        };
        let phase = match &result {
            Ok(()) => "complete",
            Err(error) if artifact_download::is_cancelled_error(error) => "cancelled",
            Err(_) => "failed",
        };
        emit_artifact_progress(
            &self.app_handle,
            artifact_download::progress(
                "stt",
                model_id,
                phase,
                None,
                None,
                None,
                0,
                0,
                result.as_ref().err().map(String::as_str),
            ),
        );
        match &result {
            Ok(()) => {
                let _ = self.app_handle.emit("model-download-complete", model_id);
            }
            Err(_) if phase == "cancelled" => {
                let _ = self.app_handle.emit("model-download-cancelled", model_id);
            }
            Err(_) => {}
        }
        self.finish_model_job(model_id, job);
        result.map_err(anyhow::Error::msg)
    }

    pub fn delete_model(&self, model_id: &str) -> Result<()> {
        let model = self
            .get_model_info(model_id)
            .ok_or_else(|| anyhow::anyhow!("Model not found: {model_id}"))?;
        if matches!(
            model.engine_type,
            EngineType::AppleSpeech | EngineType::AppleSpeechStreaming
        ) {
            return Err(anyhow::anyhow!("System speech models cannot be deleted."));
        }
        let job =
            artifact_download::begin_mutation_job("stt", model_id).map_err(anyhow::Error::msg)?;
        self.invalidate_availability();
        let result = (|| -> Result<()> {
            let mut deleted = false;
            if crate::shared_model_assets::is_shared_model_asset(model_id) {
                deleted |= crate::shared_model_assets::delete_shared_model_assets(
                    &self.app_handle,
                    model_id,
                )
                .map_err(anyhow::Error::msg)?;
            } else {
                let mut targets =
                    external_model_storage::expand_candidate(self.models_dir.join(&model.filename));
                if !model.is_directory && !model.is_custom {
                    targets.extend(external_model_storage::expand_candidate(
                        installation::target(&self.models_dir, &model)
                            .map_err(anyhow::Error::msg)?,
                    ));
                }
                for target in targets {
                    if target.is_dir() {
                        fs::remove_dir_all(&target)?;
                        deleted = true;
                    } else if target.is_file() {
                        fs::remove_file(&target)?;
                        deleted = true;
                    }
                }
            }
            if !deleted {
                return Err(anyhow::anyhow!("No model files found to delete."));
            }
            if model.is_custom {
                self.available_models
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(model_id);
            }
            Ok(())
        })();
        // Refresh even after a partial filesystem failure. Never republish a
        // removed file from an older concurrent status request.
        self.invalidate_availability();
        self.update_download_status()?;
        let _ = self.app_handle.emit("model-state-changed", ());
        self.finish_model_job(model_id, job);
        result?;
        let _ = self.app_handle.emit("model-deleted", model_id);
        Ok(())
    }

    #[cfg(not(feature = "ci-mock-transcription"))]
    pub fn get_model_path(&self, model_id: &str) -> Result<PathBuf> {
        self.available_models
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(model_id)
            .and_then(|model| model.resolved_artifact.clone())
            .ok_or_else(|| anyhow::anyhow!("Complete model is not available: {model_id}"))
    }

    pub fn cancel_download(&self, model_id: &str) -> Result<()> {
        artifact_download::cancel_download_job("stt", model_id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs::File, io::Write};
    use tempfile::TempDir;

    #[test]
    fn test_discover_custom_whisper_models() {
        let temp_dir = TempDir::new().unwrap();
        let models_dir = temp_dir.path().to_path_buf();

        // Create test .bin files
        let mut custom_file = File::create(models_dir.join("my-custom-model.bin")).unwrap();
        custom_file.write_all(b"fake model data").unwrap();

        let mut another_file = File::create(models_dir.join("whisper_medical_v2.bin")).unwrap();
        another_file.write_all(b"another fake model").unwrap();

        // Create files that should be ignored
        File::create(models_dir.join(".hidden-model.bin")).unwrap(); // Hidden file
        File::create(models_dir.join("readme.txt")).unwrap(); // Non-.bin file
        File::create(models_dir.join("ggml-small.bin")).unwrap(); // Predefined filename
        fs::create_dir(models_dir.join("some-directory.bin")).unwrap(); // Directory

        // Set up available_models with a predefined Whisper model
        let mut models = HashMap::new();
        models.insert(
            "small".to_string(),
            ModelInfo {
                id: "small".to_string(),
                name: "Whisper Small".to_string(),
                description: "Test".to_string(),
                filename: "ggml-small.bin".to_string(),
                url: Some("https://example.com".to_string()),
                sha256: None,
                size_mb: 100,
                is_downloaded: false,
                is_downloading: false,
                is_directory: false,
                engine_type: EngineType::Whisper,
                accuracy_score: 0.5,
                speed_score: 0.5,
                supports_translation: true,
                is_recommended: false,
                supported_languages: vec!["en".to_string()],
                is_custom: false,
                storage_location: None,
                resolved_artifact: None,
            },
        );

        // Discover custom models
        ModelManager::discover_custom_whisper_models(
            &models_dir,
            &mut models,
            ModelStorageLocation::Local,
        )
        .unwrap();

        // Should have discovered 2 custom models (my-custom-model and whisper_medical_v2)
        assert!(models.contains_key("my-custom-model"));
        assert!(models.contains_key("whisper_medical_v2"));

        // Verify custom model properties
        let custom = models.get("my-custom-model").unwrap();
        assert_eq!(custom.name, "My Custom Model");
        assert_eq!(custom.filename, "my-custom-model.bin");
        assert!(custom.url.is_none()); // Custom models have no URL
        assert!(custom.is_downloaded);
        assert!(custom.is_custom);
        assert_eq!(custom.accuracy_score, 0.0);
        assert_eq!(custom.speed_score, 0.0);
        assert!(custom.supported_languages.is_empty());

        // Verify underscore handling
        let medical = models.get("whisper_medical_v2").unwrap();
        assert_eq!(medical.name, "Whisper Medical V2");

        // Should NOT have discovered hidden, non-.bin, predefined, or directories
        assert!(!models.contains_key(".hidden-model"));
        assert!(!models.contains_key("readme"));
        assert!(!models.contains_key("some-directory"));
    }

    #[test]
    fn test_discover_custom_models_empty_dir() {
        let temp_dir = TempDir::new().unwrap();
        let models_dir = temp_dir.path().to_path_buf();

        let mut models = HashMap::new();
        let count_before = models.len();

        ModelManager::discover_custom_whisper_models(
            &models_dir,
            &mut models,
            ModelStorageLocation::Local,
        )
        .unwrap();

        // No new models should be added
        assert_eq!(models.len(), count_before);
    }

    #[test]
    fn test_discover_custom_models_nonexistent_dir() {
        let models_dir = PathBuf::from("/nonexistent/path/that/does/not/exist");

        let mut models = HashMap::new();
        let count_before = models.len();

        // Should not error, just return Ok
        let result = ModelManager::discover_custom_whisper_models(
            &models_dir,
            &mut models,
            ModelStorageLocation::Local,
        );
        assert!(result.is_ok());
        assert_eq!(models.len(), count_before);
    }
}
