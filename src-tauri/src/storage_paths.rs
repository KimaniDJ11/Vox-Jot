use std::fs;
use std::path::{Path, PathBuf};
use tauri::AppHandle;

use crate::portable;

const MODEL_ROOT_DIR: &str = "models";
const STT_MODELS_DIR: &str = "stt";
const TTS_MODELS_DIR: &str = "tts";
const TTS_STORE_DIR: &str = "store";
const TTS_PACKS_DIR: &str = "packs";
const TTS_RUNTIME_DIR: &str = "runtime";
const TTS_DOWNLOADS_DIR: &str = "downloads";
const LLM_MODELS_DIR: &str = "llm";
const OCR_MODELS_DIR: &str = "ocr";
const OCR_RUNTIME_DIR: &str = "ocr-runtime";
const READER_DIR: &str = "reader";
const READER_RUNTIME_DIR: &str = "reader-runtime";
const DENOISE_RUNTIME_DIR: &str = "denoise-runtime";
const SPEECH_ANALYSIS_MODELS_DIR: &str = "speech-analysis";
const CREATIVE_AUDIO_MODELS_DIR: &str = "creative-audio";
const AUDIO_CLEANUP_MODELS_DIR: &str = "audio-cleanup";
const CREATIVE_AUDIO_RUNTIME_DIR: &str = "runtime";
const CREATIVE_AUDIO_DOWNLOADS_DIR: &str = "downloads";
const STABLE_AUDIO3_MLX_DIR: &str = "stable-audio-3-mlx";
const ACE_STEP_RUNTIME_DIR: &str = "ace-step-runtime";
const ACE_STEP_MODEL_DIR: &str = "ace-step-1.5";
const DIFFRHYTHM_RUNTIME_DIR: &str = "diffrhythm-runtime";
const DIFFRHYTHM_MODEL_DIR: &str = "diffrhythm-1.2-full";
const YUE_RUNTIME_DIR: &str = "yue-runtime";
const YUE_MODEL_DIR: &str = "yue-full-song";
const FIGARO_RUNTIME_DIR: &str = "figaro-runtime";
const FIGARO_MODEL_DIR: &str = "figaro-symbolic";

fn ensure_dir(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|err| format!("Failed to create '{}': {err}", path.display()))
}

pub fn model_root_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(portable::app_data_dir(app)?.join(MODEL_ROOT_DIR))
}

pub fn stt_models_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(model_root_dir(app)?.join(STT_MODELS_DIR))
}

pub fn tts_models_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(model_root_dir(app)?.join(TTS_MODELS_DIR))
}

pub fn tts_model_store_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(tts_models_dir(app)?.join(TTS_STORE_DIR))
}

pub fn tts_packs_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(tts_models_dir(app)?.join(TTS_PACKS_DIR))
}

pub fn tts_runtime_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(tts_models_dir(app)?.join(TTS_RUNTIME_DIR))
}

pub fn tts_downloads_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(tts_models_dir(app)?.join(TTS_DOWNLOADS_DIR))
}

pub fn llm_models_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(model_root_dir(app)?.join(LLM_MODELS_DIR))
}

/// Root for OCR-model assets managed by the app. Each registry entry installs
/// to `<this>/<catalog_id>/`; the app never reads from the user's staging
/// directory at runtime.
pub fn ocr_models_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(model_root_dir(app)?.join(OCR_MODELS_DIR))
}

/// Root for OCR runtime dependency bundles managed by the app.
/// Platform-specific archives install to `<this>/<platform_id>/`.
pub fn ocr_runtime_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(model_root_dir(app)?.join(OCR_RUNTIME_DIR))
}

/// Root for Reader library metadata, extracted document cache, and thumbnails.
pub fn reader_data_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(portable::app_data_dir(app)?.join(READER_DIR))
}

/// Root for Reader Python extraction dependencies managed by the app.
pub fn reader_runtime_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(model_root_dir(app)?.join(READER_RUNTIME_DIR))
}

/// Root for the neural denoiser (DeepFilterNet) Python runtime managed by the app.
pub fn denoise_runtime_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(model_root_dir(app)?.join(DENOISE_RUNTIME_DIR))
}

/// Root for file-ASR and speaker-isolation assets managed by the app.
/// Each catalog entry installs to `<this>/<model_id>/`.
pub fn speech_analysis_models_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(model_root_dir(app)?.join(SPEECH_ANALYSIS_MODELS_DIR))
}

/// Root for creative-audio generation assets managed by the app.
/// These runtimes must stay off the dictation hot path.
pub fn creative_audio_models_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(model_root_dir(app)?.join(CREATIVE_AUDIO_MODELS_DIR))
}

/// Root for Enhance Audio cleanup/separation assets managed by the app
/// (e.g. the Demucs MLX weights at `<this>/MLX/mlx-community/demucs-mlx-fp16`).
pub fn audio_cleanup_models_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(model_root_dir(app)?.join(AUDIO_CLEANUP_MODELS_DIR))
}

/// Root for creative-audio runtime bundles managed by the app.
pub fn creative_audio_runtime_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(creative_audio_models_dir(app)?.join(CREATIVE_AUDIO_RUNTIME_DIR))
}

/// Root for resumable creative-audio runtime/model downloads.
pub fn creative_audio_downloads_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(creative_audio_models_dir(app)?.join(CREATIVE_AUDIO_DOWNLOADS_DIR))
}

/// Official Stable Audio 3 MLX runtime checkout.
pub fn stable_audio3_mlx_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(creative_audio_runtime_dir(app)?.join(STABLE_AUDIO3_MLX_DIR))
}

/// Managed ACE-Step runtime checkout.
pub fn ace_step_runtime_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(creative_audio_runtime_dir(app)?.join(ACE_STEP_RUNTIME_DIR))
}

/// ACE-Step model snapshot managed by the app.
pub fn ace_step_model_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(creative_audio_models_dir(app)?.join(ACE_STEP_MODEL_DIR))
}

pub fn diffrhythm_runtime_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(creative_audio_runtime_dir(app)?.join(DIFFRHYTHM_RUNTIME_DIR))
}

pub fn diffrhythm_model_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(creative_audio_models_dir(app)?.join(DIFFRHYTHM_MODEL_DIR))
}

pub fn yue_runtime_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(creative_audio_runtime_dir(app)?.join(YUE_RUNTIME_DIR))
}

pub fn yue_model_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(creative_audio_models_dir(app)?.join(YUE_MODEL_DIR))
}

pub fn figaro_runtime_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(creative_audio_runtime_dir(app)?.join(FIGARO_RUNTIME_DIR))
}

pub fn figaro_model_dir(app: &AppHandle) -> Result<PathBuf, tauri::Error> {
    Ok(creative_audio_models_dir(app)?.join(FIGARO_MODEL_DIR))
}

/// Initialization only creates the declared layout. Existing payloads are
/// inputs to the domain installers; they must never be copied, moved or adopted
/// by startup outside a verified installation transaction.
pub fn ensure_model_storage_layout(app: &AppHandle) -> Result<(), String> {
    let root = model_root_dir(app).map_err(|err| format!("Failed to resolve model root: {err}"))?;
    create_model_directories(&root)
}

fn create_model_directories(root: &Path) -> Result<(), String> {
    for relative in [
        PathBuf::from(STT_MODELS_DIR),
        PathBuf::from(TTS_MODELS_DIR).join(TTS_STORE_DIR),
        PathBuf::from(TTS_MODELS_DIR).join(TTS_PACKS_DIR),
        PathBuf::from(TTS_MODELS_DIR).join(TTS_RUNTIME_DIR),
        PathBuf::from(TTS_MODELS_DIR).join(TTS_DOWNLOADS_DIR),
        PathBuf::from(LLM_MODELS_DIR),
        PathBuf::from(OCR_MODELS_DIR),
        PathBuf::from(SPEECH_ANALYSIS_MODELS_DIR),
        PathBuf::from(CREATIVE_AUDIO_MODELS_DIR).join(CREATIVE_AUDIO_RUNTIME_DIR),
        PathBuf::from(CREATIVE_AUDIO_MODELS_DIR).join(CREATIVE_AUDIO_DOWNLOADS_DIR),
    ] {
        ensure_dir(&root.join(relative))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let mut result = std::collections::BTreeMap::new();
        if root.is_dir() {
            for entry in fs::read_dir(root).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    result.extend(files(&path));
                } else {
                    let bytes = fs::read(&path).unwrap();
                    result.insert(path, bytes);
                }
            }
        }
        result
    }

    #[test]
    fn startup_preserves_legacy_and_managed_payloads_without_adopting_them() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("app/models");
        // Includes all former startup copy/move families, an unknown file and
        // a deliberately incomplete prior install. Startup cannot repair or
        // adopt any of them by creating a partially populated destination.
        for relative in [
            "app/models/whisper.gguf",
            "app/models/custom-model/config.json",
            "app/models/tts/store/chatterbox/config.json",
            "app/models/llm/qwen3-cache/prior.bin",
            "app/models/creative-audio/stable-audio-3-mlx/prior.bin",
            "Apps/Models/TTS/OpenVoice/model.pth",
            "Apps/Models/MLX/Kokoro-82M-bf16/model.safetensors",
            "Apps/Models/qwen3-cache/prior.bin",
            "Apps/Models/LiquidAI_LFM2.5-Audio-1.5B-GGUF/model.gguf",
            "Apps/Models/microsoft_VibeVoice-Realtime-0.5B/model.safetensors",
            "Apps/Models/LiquidAI_LFM2-1.2B-Tool-GGUF/model.gguf",
        ] {
            let path = fixture.path().join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, relative).unwrap();
        }
        let before = files(fixture.path());
        create_model_directories(&root).unwrap();
        create_model_directories(&root).unwrap();
        assert_eq!(files(fixture.path()), before);
        assert!(root.join("stt").is_dir());
        assert!(root.join("tts/store").is_dir());
        assert!(root.join("tts/packs").is_dir());
        assert!(root.join("tts/runtime").is_dir());
        assert!(root.join("tts/downloads").is_dir());
        assert!(root.join("llm").is_dir());
        assert!(root.join("ocr").is_dir());
        assert!(root.join("speech-analysis").is_dir());
        assert!(root.join("creative-audio/runtime").is_dir());
        assert!(root.join("creative-audio/downloads").is_dir());
        assert!(!root.join("tts/store/OpenVoice").exists());
        assert!(!root.join("tts/store/MLX").exists());
        assert!(!root.join("tts/store/lfm-audio-gguf").exists());
        assert!(!root.join("tts/store/vibevoice").exists());
        assert!(!root.join("llm/lfm2-tool").exists());
    }

    #[test]
    fn startup_reports_blocked_layout_and_retry_preserves_the_blocking_file() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("models");
        fs::create_dir(&root).unwrap();
        let blocked = root.join("tts");
        fs::write(&blocked, "retain this file").unwrap();
        for _ in 0..2 {
            assert!(create_model_directories(&root).is_err());
            assert_eq!(fs::read_to_string(&blocked).unwrap(), "retain this file");
        }
        // The owner of the conflicting file resolves it explicitly. Startup
        // must retry normally without requiring a migration marker/reset.
        fs::rename(&blocked, root.join("retained-file")).unwrap();
        create_model_directories(&root).unwrap();
        assert_eq!(
            fs::read_to_string(root.join("retained-file")).unwrap(),
            "retain this file"
        );
        assert!(root.join("tts/store").is_dir());
        assert!(!root.join("llm/qwen3-cache").exists());
    }
}
