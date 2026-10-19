#[cfg(any(target_os = "macos", target_os = "windows"))]
use crate::portable;
use crate::settings::{TtsStyleControlValue, TtsVoiceTuningSettings, TTS_PROVIDER_QWEN3_NATIVE_ID};
use crate::tts_profiles::ResolvedTtsVoiceProfile;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::AppHandle;
use uuid::Uuid;

use super::catalog::{SherpaModelFamily, SherpaPackManifest};
use super::chunking::locale_language;
#[cfg(target_os = "windows")]
use super::voices::rate_to_windows_rate;
#[cfg(target_os = "macos")]
use super::voices::rate_to_words_per_minute;
use super::VoiceInfo;

#[derive(Debug, Clone)]
pub struct SherpaRuntimeDefinition {
    pub platform_id: &'static str,
    pub archive_name: &'static str,
    pub source_url: &'static str,
}

#[derive(Debug, Clone)]
pub struct SherpaContext {
    pub runtime_root: PathBuf,
    pub pack_root: PathBuf,
    pub manifest: SherpaPackManifest,
}

#[derive(Debug, Clone)]
pub struct ManagedSpeechRuntimeDefinition {
    pub platform_id: &'static str,
    pub archive_name: String,
}

pub struct Qwen3Context {
    pub runtime_root: PathBuf,
    pub model_root: PathBuf,
    pub clone_profile: Option<Qwen3CloneProfile>,
    pub language: String,
    pub supports_instruction_prompt: bool,
}

pub struct MlxAudioContext {
    pub provider_id: String,
    pub model_id: String,
    pub model_label: String,
    pub model: crate::mlx_tts_runtime::MlxTtsLease,
    pub supports_exaggeration: bool,
    pub clone_profile: Option<MlxAudioCloneProfile>,
    pub language: String,
    pub supports_instruction_prompt: bool,
}

#[derive(Debug, Clone)]
pub struct Qwen3CloneProfile {
    pub reference_audio_path: PathBuf,
    pub transcript: Option<String>,
}

#[derive(Debug, Clone)]
pub struct MlxAudioCloneProfile {
    pub reference_audio_path: PathBuf,
    pub transcript: Option<String>,
}

pub fn sherpa_runtime_definition() -> Option<SherpaRuntimeDefinition> {
    #[cfg(target_os = "macos")]
    {
        return Some(SherpaRuntimeDefinition {
            platform_id: "macos-universal2",
            archive_name: "tts-sherpa-runtime-macos-universal2.tar.gz",
            source_url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/v1.12.20/sherpa-onnx-v1.12.20-osx-universal2-shared.tar.bz2",
        });
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        return Some(SherpaRuntimeDefinition {
            platform_id: "linux-x64",
            archive_name: "tts-sherpa-runtime-linux-x64.tar.gz",
            source_url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/v1.12.20/sherpa-onnx-v1.12.20-linux-x64-shared.tar.bz2",
        });
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        return Some(SherpaRuntimeDefinition {
            platform_id: "windows-x64",
            archive_name: "tts-sherpa-runtime-win-x64.tar.gz",
            source_url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/v1.12.20/sherpa-onnx-v1.12.20-win-x64-shared.tar.bz2",
        });
    }
    #[allow(unreachable_code)]
    None
}

pub fn sherpa_runtime_binary_path(runtime_root: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        return runtime_root.join("bin").join("sherpa-onnx-offline-tts.exe");
    }
    #[cfg(not(target_os = "windows"))]
    {
        runtime_root.join("bin").join("sherpa-onnx-offline-tts")
    }
}

pub fn current_runtime_platform_id() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "darwin"
    }
    #[cfg(target_os = "linux")]
    {
        "linux"
    }
    #[cfg(target_os = "windows")]
    {
        "windows"
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        "unknown"
    }
}

pub fn managed_speech_runtime_definition() -> Option<ManagedSpeechRuntimeDefinition> {
    let platform_id = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "macos-aarch64",
        ("macos", "x86_64") => "macos-x64",
        ("linux", "x86_64") => "linux-x64",
        ("windows", "x86_64") => "windows-x64",
        _ => return None,
    };
    Some(ManagedSpeechRuntimeDefinition {
        platform_id,
        archive_name: format!(
            "speech-runtime-{}-{platform_id}.tar.gz",
            crate::owned_speech_runtime::speech_protocol().adapter_version
        ),
    })
}

pub fn managed_speech_runtime_entrypoint(runtime_root: &Path) -> Option<PathBuf> {
    [
        runtime_root.join("runtime").join("app.py"),
        runtime_root.join("app.py"),
    ]
    .into_iter()
    .find(|candidate| candidate.exists())
}

pub fn qwen3_runtime_definition() -> Option<(&'static str, &'static str, &'static str)> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        return Some((
            "macos-aarch64",
            "qwen3-tts-macos-aarch64.zip",
            "https://github.com/second-state/qwen3_tts_rs/releases/download/v0.1.5/qwen3-tts-macos-aarch64.zip",
        ));
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        return Some((
            "linux-x64",
            "qwen3-tts-linux-x86_64.zip",
            "https://github.com/second-state/qwen3_tts_rs/releases/download/v0.1.5/qwen3-tts-linux-x86_64.zip",
        ));
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        return Some((
            "windows-x64",
            "qwen3-tts-windows-x86_64.zip",
            "https://github.com/second-state/qwen3_tts_rs/releases/download/v0.1.5/qwen3-tts-windows-x86_64.zip",
        ));
    }
    #[allow(unreachable_code)]
    None
}

pub fn qwen3_runtime_binary_path(runtime_root: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        runtime_root.join("tts.exe")
    }
    #[cfg(not(target_os = "windows"))]
    {
        runtime_root.join("tts")
    }
}

pub fn qwen3_voice_clone_binary_path(runtime_root: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        runtime_root.join("voice_clone.exe")
    }
    #[cfg(not(target_os = "windows"))]
    {
        runtime_root.join("voice_clone")
    }
}

pub fn qwen3_language_for_locale(locale: Option<&str>) -> String {
    match locale.map(locale_language).as_deref() {
        Some("zh") => "chinese".to_string(),
        _ => "english".to_string(),
    }
}

pub fn mlx_audio_language_for_locale(locale: Option<&str>) -> String {
    locale
        .map(locale_language)
        .filter(|language| !language.trim().is_empty())
        .unwrap_or_else(|| "en".to_string())
}

pub fn ensure_profile_supports_qwen3_base(profile: &ResolvedTtsVoiceProfile) -> Result<(), String> {
    if !profile
        .compatible_provider_ids
        .iter()
        .any(|provider_id| provider_id == TTS_PROVIDER_QWEN3_NATIVE_ID)
    {
        return Err(format!(
            "Voice profile '{}' is not marked as compatible with Qwen3 Native.",
            profile.label
        ));
    }

    if !profile
        .compatible_model_ids
        .iter()
        .any(|model_id| model_id == "qwen3-0.6b-base")
    {
        return Err(format!(
            "Voice profile '{}' is not marked as compatible with Qwen3 0.6B Base.",
            profile.label
        ));
    }

    Ok(())
}

pub fn resolve_extracted_root(base_dir: &Path) -> Option<PathBuf> {
    if !base_dir.exists() {
        return None;
    }

    let mut current = base_dir.to_path_buf();
    loop {
        let entries = fs::read_dir(&current).ok()?;
        let mut child_dirs = Vec::new();
        let mut saw_file = false;

        for entry in entries.flatten() {
            let path = entry.path();
            if path
                .file_name()
                .and_then(|name| name.to_str())
                .map(|name| name.starts_with('.'))
                .unwrap_or(false)
            {
                continue;
            }

            if entry.file_type().ok()?.is_dir() {
                child_dirs.push(path);
            } else {
                saw_file = true;
            }
        }

        if !saw_file && child_dirs.len() == 1 {
            current = child_dirs.pop().unwrap();
            continue;
        }

        return Some(current);
    }
}

pub fn copy_directory_recursive(source_dir: &Path, destination_dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(destination_dir)?;

    for entry in fs::read_dir(source_dir)? {
        let entry = entry?;
        let source_path = entry.path();
        let destination_path = destination_dir.join(entry.file_name());

        if entry.file_type()?.is_dir() {
            copy_directory_recursive(&source_path, &destination_path)?;
        } else {
            if let Some(parent) = destination_path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&source_path, &destination_path)?;
        }
    }

    Ok(())
}

/// Repair a WAV file whose RIFF header size doesn't match the actual file size.
/// mlx-audio can produce files where the RIFF size field is short by a few bytes,
/// causing symphonia/rodio to truncate or silently skip audio data.
pub fn repair_wav_riff_header(path: &Path) {
    use std::io::{Read, Seek, SeekFrom, Write};
    let Ok(mut file) = fs::OpenOptions::new().read(true).write(true).open(path) else {
        return;
    };
    let Ok(file_size) = file.seek(SeekFrom::End(0)) else {
        return;
    };
    if file_size < 8 {
        return;
    }
    let mut header = [0u8; 4];
    let _ = file.seek(SeekFrom::Start(0));
    if file.read_exact(&mut header).is_err() || &header != b"RIFF" {
        return;
    }
    let mut size_buf = [0u8; 4];
    if file.read_exact(&mut size_buf).is_err() {
        return;
    }
    let declared = u32::from_le_bytes(size_buf);
    let expected = (file_size - 8) as u32;
    if declared != expected {
        let _ = file.seek(SeekFrom::Start(4));
        let _ = file.write_all(&expected.to_le_bytes());
    }
}

pub fn tuning_number_override(tuning: &TtsVoiceTuningSettings, key: &str) -> Option<f32> {
    match tuning.advanced_overrides.get(key) {
        Some(TtsStyleControlValue::Number(value)) => Some(*value),
        _ => None,
    }
}

pub struct SystemSpeechContext {
    pub(super) directory: PathBuf,
}

impl SystemSpeechContext {
    pub fn for_app(app: &AppHandle) -> Result<Self, String> {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            let directory = portable::app_data_dir(app)
                .map_err(|error| format!("Failed to resolve app data dir: {error}"))?
                .join("tts-cache");
            Ok(Self { directory })
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let _ = app;
            Err("System TTS is not supported on this platform.".into())
        }
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    fn temp_file(&self, extension: &str) -> Result<PathBuf, String> {
        fs::create_dir_all(&self.directory)
            .map_err(|error| format!("Failed to create TTS cache dir: {error}"))?;
        Ok(self
            .directory
            .join(format!("{}.{}", Uuid::new_v4(), extension)))
    }
}

pub(crate) fn run_command_with_stop_flag(
    mut command: Command,
    stop_flag: &AtomicBool,
    timeout: std::time::Duration,
) -> Result<std::process::Output, String> {
    if stop_flag.load(Ordering::Relaxed) {
        return Err("Speech output was cancelled.".to_string());
    }

    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());

    let mut child = command
        .spawn()
        .map_err(|err| format!("Failed to start speech process: {err}"))?;

    let started_at = std::time::Instant::now();
    loop {
        if stop_flag.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Speech output was cancelled.".to_string());
        }

        if started_at.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "Speech process timed out after {}s",
                timeout.as_secs()
            ));
        }

        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(30)),
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Failed while waiting for speech process: {err}"));
            }
        }
    }

    child
        .wait_with_output()
        .map_err(|err| format!("Failed to read speech process output: {err}"))
}

pub fn synthesize_sherpa_chunk(
    text: &str,
    context: &SherpaContext,
    rate: f32,
    stop_flag: &AtomicBool,
) -> Result<PathBuf, String> {
    if stop_flag.load(Ordering::Relaxed) {
        return Err("Speech output was cancelled.".to_string());
    }

    let temp_file = std::env::temp_dir().join(format!("vox-jot-sherpa-{}.wav", Uuid::new_v4()));
    let binary_path = sherpa_runtime_binary_path(&context.runtime_root);
    let lib_dir = context.runtime_root.join("lib");
    let mut command = Command::new(&binary_path);
    command
        .arg(format!("--output-filename={}", temp_file.display()))
        .arg("--num-threads=2");

    match context.manifest.model_family {
        SherpaModelFamily::Vits => {
            command
                .arg(format!(
                    "--vits-model={}",
                    context
                        .pack_root
                        .join(&context.manifest.model_file)
                        .display()
                ))
                .arg(format!(
                    "--vits-tokens={}",
                    context
                        .pack_root
                        .join(&context.manifest.tokens_file)
                        .display()
                ))
                .arg(format!(
                    "--vits-length-scale={:.3}",
                    (1.0 / rate.clamp(0.5, 2.0)).clamp(0.5, 2.0)
                ));

            if let Some(data_dir) = context.manifest.data_dir.as_deref() {
                command.arg(format!(
                    "--vits-data-dir={}",
                    context.pack_root.join(data_dir).display()
                ));
            }
            if let Some(lexicon_file) = context.manifest.lexicon_file.as_deref() {
                command.arg(format!(
                    "--vits-lexicon={}",
                    context.pack_root.join(lexicon_file).display()
                ));
            }
        }
    }

    if !context.manifest.rule_fsts.is_empty() {
        let joined = context
            .manifest
            .rule_fsts
            .iter()
            .map(|file| context.pack_root.join(file).display().to_string())
            .collect::<Vec<_>>()
            .join(",");
        command.arg(format!("--tts-rule-fsts={}", joined));
    }

    #[cfg(target_os = "macos")]
    command.env("DYLD_LIBRARY_PATH", &lib_dir);
    #[cfg(target_os = "linux")]
    command.env("LD_LIBRARY_PATH", &lib_dir);
    #[cfg(target_os = "windows")]
    {
        let existing_path = std::env::var_os("PATH").unwrap_or_default();
        let mut runtime_path = std::ffi::OsString::from(lib_dir.as_os_str());
        runtime_path.push(";");
        runtime_path.push(context.runtime_root.join("bin"));
        runtime_path.push(";");
        runtime_path.push(existing_path);
        command.env("PATH", runtime_path);
    }

    command.arg(text);
    let output =
        run_command_with_stop_flag(command, stop_flag, std::time::Duration::from_secs(120))
            .inspect_err(|_| {
                let _ = fs::remove_file(&temp_file);
            })?;

    if !output.status.success() {
        let _ = fs::remove_file(&temp_file);
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        return Err(if !stderr.is_empty() {
            format!("Sherpa-ONNX TTS failed: {stderr}")
        } else if !stdout.is_empty() {
            format!("Sherpa-ONNX TTS failed: {stdout}")
        } else {
            "Sherpa-ONNX TTS failed without a detailed error.".to_string()
        });
    }

    if stop_flag.load(Ordering::Relaxed) {
        let _ = fs::remove_file(&temp_file);
        return Err("Speech output was cancelled.".to_string());
    }

    Ok(temp_file)
}

pub fn synthesize_lfm_audio_gguf_chunk(
    text: &str,
    context: &crate::lfm_audio_gguf::LfmAudioGgufContext,
    preferred_voice_id: Option<&str>,
    stop_flag: &AtomicBool,
) -> Result<PathBuf, String> {
    if stop_flag.load(Ordering::Relaxed) {
        return Err("Speech output was cancelled.".to_string());
    }

    let temp_dir = std::env::temp_dir();
    let file_uuid = Uuid::new_v4().to_string();
    let temp_cwd = temp_dir.join(format!("lfm-audio-gguf-{}", file_uuid));
    std::fs::create_dir_all(&temp_cwd)
        .map_err(|err| format!("Failed to create temp LFM Audio dir: {err}"))?;
    let out_wav = temp_cwd.join("output.wav");

    let voice = crate::lfm_audio_gguf::LfmAudioVoice::from_voice_id(preferred_voice_id);
    let synth_result = context.synthesize_with_voice(text, &out_wav, voice);
    if let Err(err) = synth_result {
        let _ = std::fs::remove_dir_all(&temp_cwd);
        return Err(err);
    }

    if stop_flag.load(Ordering::Relaxed) {
        let _ = std::fs::remove_dir_all(&temp_cwd);
        return Err("Speech output was cancelled.".to_string());
    }

    repair_wav_riff_header(&out_wav);
    let temp_file = std::env::temp_dir().join(format!("vox-jot-lfm-audio-{}.wav", Uuid::new_v4()));
    std::fs::copy(&out_wav, &temp_file)
        .map_err(|err| format!("Failed to preserve LFM Audio output: {err}"))?;
    let _ = std::fs::remove_dir_all(&temp_cwd);
    Ok(temp_file)
}

pub fn synthesize_vibevoice_chunk(
    text: &str,
    context: &crate::vibevoice::VibeVoiceContext,
    preferred_voice_id: Option<&str>,
    tuning: &TtsVoiceTuningSettings,
    stop_flag: &AtomicBool,
) -> Result<PathBuf, String> {
    if stop_flag.load(Ordering::Relaxed) {
        return Err("Speech output was cancelled.".to_string());
    }

    let temp_dir = std::env::temp_dir();
    let file_uuid = Uuid::new_v4().to_string();
    let temp_cwd = temp_dir.join(format!("vibevoice-{}", file_uuid));
    std::fs::create_dir_all(&temp_cwd)
        .map_err(|err| format!("Failed to create temp VibeVoice dir: {err}"))?;
    let out_wav = temp_cwd.join("output.wav");

    let cfg_scale = tuning_number_override(tuning, "cfg_weight");
    let synth_result = context.synthesize(text, &out_wav, preferred_voice_id, cfg_scale);
    if let Err(err) = synth_result {
        let _ = std::fs::remove_dir_all(&temp_cwd);
        return Err(err);
    }

    if stop_flag.load(Ordering::Relaxed) {
        let _ = std::fs::remove_dir_all(&temp_cwd);
        return Err("Speech output was cancelled.".to_string());
    }

    let temp_file = std::env::temp_dir().join(format!("vox-jot-vibevoice-{}.wav", Uuid::new_v4()));
    std::fs::copy(&out_wav, &temp_file)
        .map_err(|err| format!("Failed to preserve VibeVoice output: {err}"))?;
    let _ = std::fs::remove_dir_all(&temp_cwd);
    Ok(temp_file)
}

pub fn synthesize_qwen3_chunk(
    text: &str,
    context: &Qwen3Context,
    tuning: &TtsVoiceTuningSettings,
    stop_flag: &AtomicBool,
) -> Result<PathBuf, String> {
    if stop_flag.load(Ordering::Relaxed) {
        return Err("Speech output was cancelled.".to_string());
    }

    let binary_path = if context.clone_profile.is_some() {
        qwen3_voice_clone_binary_path(&context.runtime_root)
    } else {
        qwen3_runtime_binary_path(&context.runtime_root)
    };
    if !binary_path.exists() {
        return Err(format!(
            "Qwen3 runtime binary is missing: {}",
            binary_path.display()
        ));
    }

    let temp_dir = std::env::temp_dir();
    let file_uuid = Uuid::new_v4().to_string();
    let temp_cwd = temp_dir.join(format!("qwen3-{}", file_uuid));
    std::fs::create_dir_all(&temp_cwd)
        .map_err(|e| format!("Failed to create temp qwen3 dir: {}", e))?;

    let mut command = Command::new(&binary_path);
    command.current_dir(&temp_cwd);
    command.arg(&context.model_root);
    if let Some(profile) = context.clone_profile.as_ref() {
        command.arg(&profile.reference_audio_path);
        command.arg(text);
        command.arg(&context.language);
        if let Some(transcript) = profile.transcript.as_deref() {
            command.arg(transcript);
        }
    } else {
        command.arg(text);
        if let Some(instruct) = tuning
            .style_instructions
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty() && context.supports_instruction_prompt)
        {
            command.arg("Vivian");
            command.arg(&context.language);
            command.arg(instruct);
        }
    }

    let output =
        run_command_with_stop_flag(command, stop_flag, std::time::Duration::from_secs(300))
            .inspect_err(|_| {
                let _ = std::fs::remove_dir_all(&temp_cwd);
            })?;

    if !output.status.success() {
        let _ = std::fs::remove_dir_all(&temp_cwd);
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        return Err(if !stderr.is_empty() {
            format!(
                "Qwen3 {} failed: {stderr}",
                if context.clone_profile.is_some() {
                    "voice cloning"
                } else {
                    "TTS"
                }
            )
        } else if !stdout.is_empty() {
            format!(
                "Qwen3 {} failed: {stdout}",
                if context.clone_profile.is_some() {
                    "voice cloning"
                } else {
                    "TTS"
                }
            )
        } else {
            format!(
                "Qwen3 {} failed without a detailed error.",
                if context.clone_profile.is_some() {
                    "voice cloning"
                } else {
                    "TTS"
                }
            )
        });
    }

    let out_wav = temp_cwd.join("output_voice_clone.wav");
    let out_wav_standard = temp_cwd.join("output.wav");
    let actual_out_wav = if out_wav.exists() {
        out_wav
    } else {
        out_wav_standard
    };

    if !actual_out_wav.exists() {
        let _ = std::fs::remove_dir_all(&temp_cwd);
        return Err("Qwen3 TTS succeeded but no output wav file was found.".to_string());
    }

    if stop_flag.load(Ordering::Relaxed) {
        let _ = std::fs::remove_dir_all(&temp_cwd);
        return Err("Speech output was cancelled.".to_string());
    }

    let temp_file = std::env::temp_dir().join(format!("vox-jot-qwen3-{}.wav", Uuid::new_v4()));
    std::fs::copy(&actual_out_wav, &temp_file)
        .map_err(|err| format!("Failed to preserve Qwen3 output: {err}"))?;
    let _ = std::fs::remove_dir_all(&temp_cwd);
    Ok(temp_file)
}

pub fn synthesize_mlx_audio_chunk(
    text: &str,
    context: &MlxAudioContext,
    preferred_voice_id: Option<&str>,
    voice: Option<&VoiceInfo>,
    tuning: &TtsVoiceTuningSettings,
    stop_flag: &AtomicBool,
) -> Result<PathBuf, String> {
    let preferred = preferred_voice_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            voice
                .map(|voice| voice.id.as_str())
                .filter(|value| !value.is_empty())
        });
    let options = mlx_audio_generation_options(
        text,
        &context.language,
        context.supports_instruction_prompt,
        context.supports_exaggeration,
        preferred,
        tuning,
        context.clone_profile.as_ref(),
    );
    context
        .model
        .synthesize(options, stop_flag)
        .map_err(|error| {
            format!(
                "MLX speech provider '{}' model '{}' ({}): {error}",
                context.provider_id, context.model_id, context.model_label
            )
        })
}

/// The native request mapping is shared by synthesis and its generated contract
/// fixture. Keep this pure: preparation and model ownership stay with the caller.
pub(super) fn mlx_audio_generation_options(
    text: &str,
    language: &str,
    supports_instruction_prompt: bool,
    supports_exaggeration: bool,
    preferred: Option<&str>,
    tuning: &TtsVoiceTuningSettings,
    clone_profile: Option<&MlxAudioCloneProfile>,
) -> serde_json::Value {
    let instruct = tuning
        .style_instructions
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty() && supports_instruction_prompt);
    let mut options = serde_json::json!({"text":text,"voice":preferred,"lang_code":language,"speed":tuning.tempo_rate.clamp(0.5,2.0),"temperature":tuning.randomness.clamp(0.0,2.0),"repetition_penalty":tuning.repetition_penalty.max(1.0),"instruct":instruct});
    if supports_exaggeration {
        options["exaggeration"] = serde_json::json!(tuning.exaggeration.clamp(0.0, 2.0));
    }
    for (key, min, max, integer) in [
        ("top_p", 0.0, 1.0, false),
        ("top_k", 1.0, 500.0, true),
        ("min_p", 0.0, 1.0, false),
        ("cfg_weight", 0.0, 5.0, false),
        ("max_tokens", 16.0, 4096.0, true),
    ] {
        if let Some(value) = tuning_number_override(tuning, key) {
            options[key] = if integer {
                serde_json::json!(value.clamp(min, max).round() as u64)
            } else {
                serde_json::json!(value.clamp(min, max))
            };
        }
    }
    if let Some(profile) = clone_profile {
        options["ref_audio"] = serde_json::json!(profile.reference_audio_path);
        options["ref_text"] = serde_json::json!(profile
            .transcript
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty()));
    }
    options
}

pub fn synthesize_system_chunk(
    context: &SystemSpeechContext,
    text: &str,
    locale: Option<&str>,
    voice: Option<&VoiceInfo>,
    rate: f32,
    stop_flag: &AtomicBool,
) -> Result<PathBuf, String> {
    #[cfg(target_os = "macos")]
    {
        let _ = locale;
        synthesize_system_chunk_macos(context, text, voice, rate, stop_flag)
    }
    #[cfg(target_os = "windows")]
    {
        synthesize_system_chunk_windows(context, text, locale, voice, rate, stop_flag)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (
            context.directory.as_path(),
            text,
            locale,
            voice,
            rate,
            stop_flag,
        );
        Err("System TTS is not supported on this platform.".to_string())
    }
}

#[cfg(target_os = "macos")]
fn synthesize_system_chunk_macos(
    context: &SystemSpeechContext,
    text: &str,
    voice: Option<&VoiceInfo>,
    rate: f32,
    stop_flag: &AtomicBool,
) -> Result<PathBuf, String> {
    // `say` on this macOS stack will happily synthesize AIFF, while our playback
    // path is happiest with PCM WAV. Generate AIFF first, then normalize with
    // `afconvert` before playback.
    let synthesized_file = context.temp_file("aiff")?;
    let playback_file = context.temp_file("wav")?;
    let owned_files =
        super::RenderedAudioFiles::from(vec![synthesized_file.clone(), playback_file.clone()]);
    let rate_wpm = (rate_to_words_per_minute(rate)).to_string();
    let mut command = Command::new("/usr/bin/say");
    if let Some(voice) = voice {
        command.args(["-v", &voice.id]);
    }
    command
        .arg("-r")
        .arg(rate_wpm)
        .arg("-o")
        .arg(&synthesized_file)
        .arg(text)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let mut child = command
        .spawn()
        .map_err(|err| format!("Failed to start macOS speech synthesis: {err}"))?;

    // Drain stderr continuously so `say` can never block on a full pipe
    // buffer while this loop only polls try_wait (same failure class as the
    // sidecar runtimes; see utils::drain_child_stderr).
    let stderr_tail = child
        .stderr
        .take()
        .map(|stderr| crate::utils::drain_child_stderr("say-tts", stderr))
        .unwrap_or_default();

    while !stop_flag.load(Ordering::Relaxed) {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    let stderr = crate::utils::child_stderr_tail_snapshot(&stderr_tail, 500)
                        .trim()
                        .to_string();
                    return Err(if stderr.is_empty() {
                        "macOS speech synthesis failed.".to_string()
                    } else {
                        format!("macOS speech synthesis failed: {stderr}")
                    });
                }
                break;
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(20)),
            Err(err) => return Err(format!("Failed to monitor speech synthesis: {err}")),
        }
    }

    if stop_flag.load(Ordering::Relaxed) {
        let _ = child.kill();
        let _ = child.wait();
        let _ = fs::remove_file(&synthesized_file);
        let _ = fs::remove_file(&playback_file);
        return Err("Speech output was cancelled.".to_string());
    }

    if !synthesized_file.exists() {
        return Err("macOS speech synthesis did not create an audio file.".to_string());
    }

    let afconvert_output = Command::new("/usr/bin/afconvert")
        .args(["-f", "WAVE", "-d", "LEI16@22050"])
        .arg(&synthesized_file)
        .arg(&playback_file)
        .output()
        .map_err(|err| format!("Failed to start macOS audio conversion: {err}"))?;
    if !afconvert_output.status.success() {
        let stderr = String::from_utf8_lossy(&afconvert_output.stderr)
            .trim()
            .to_string();
        let _ = fs::remove_file(&synthesized_file);
        let _ = fs::remove_file(&playback_file);
        return Err(if stderr.is_empty() {
            "macOS audio conversion failed.".to_string()
        } else {
            format!("macOS audio conversion failed: {stderr}")
        });
    }

    let _ = fs::remove_file(&synthesized_file);
    drop(owned_files.into_paths());
    Ok(playback_file)
}

#[cfg(target_os = "windows")]
fn synthesize_system_chunk_windows(
    context: &SystemSpeechContext,
    text: &str,
    locale: Option<&str>,
    voice: Option<&VoiceInfo>,
    rate: f32,
    stop_flag: &AtomicBool,
) -> Result<PathBuf, String> {
    let temp_file = context.temp_file("wav")?;
    let owned_files = super::RenderedAudioFiles::from(vec![temp_file.clone()]);
    let mut script = String::from(
        "Add-Type -AssemblyName System.Speech\n$synth = New-Object System.Speech.Synthesis.SpeechSynthesizer\n",
    );
    if let Some(voice) = voice {
        script.push_str(&format!(
            "$synth.SelectVoice('{}')\n",
            voice.id.replace('\'', "''")
        ));
    } else if let Some(locale) = locale {
        script.push_str(
            "$voice = $synth.GetInstalledVoices() | Where-Object { $_.VoiceInfo.Culture.Name -eq '",
        );
        script.push_str(&locale.replace('\'', "''"));
        script.push_str("' } | Select-Object -First 1\nif ($voice) { $synth.SelectVoice($voice.VoiceInfo.Name) }\n");
    }
    script.push_str(&format!(
        "$synth.Rate = {}\n$synth.SetOutputToWaveFile('{}')\n$synth.Speak('{}')\n$synth.Dispose()\n",
        rate_to_windows_rate(rate),
        temp_file.display().to_string().replace('\'', "''"),
        text.replace('\'', "''")
    ));

    let output = Command::new("powershell")
        .args(["-NoProfile", "-Command", &script])
        .output()
        .map_err(|err| format!("Failed to run Windows speech synthesis: {err}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }

    if stop_flag.load(Ordering::Relaxed) {
        let _ = fs::remove_file(&temp_file);
        return Err("Speech output was cancelled.".to_string());
    }

    drop(owned_files.into_paths());
    Ok(temp_file)
}
