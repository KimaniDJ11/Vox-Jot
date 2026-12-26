//! LFM native inference uses one immutable lease covering weights and runner.
use std::{path::Path, process::Command, sync::atomic::AtomicBool};

#[cfg(test)]
mod tests;

pub(crate) const RUNNER_ARCHIVE: &str = "llama-liquid-audio-macos-arm64.zip";
pub(crate) const VOICES: &[(&str, &str, &str)] = &[
    ("lfm-us-female", "US Female", "en-US"),
    ("lfm-us-male", "US Male", "en-US"),
    ("lfm-uk-female", "UK Female", "en-GB"),
    ("lfm-uk-male", "UK Male", "en-GB"),
];
pub(crate) const CLI_BINARY: &str = "llama-liquid-audio-cli";
pub(crate) const MODEL_FILES: &[&str] = &[
    "LFM2.5-Audio-1.5B-Q4_0.gguf",
    "mmproj-LFM2.5-Audio-1.5B-Q4_0.gguf",
    "vocoder-LFM2.5-Audio-1.5B-Q4_0.gguf",
    "tokenizer-LFM2.5-Audio-1.5B-Q4_0.gguf",
];

/// Built-in voice variants accepted by the upstream `llama-liquid-audio-cli`
/// system prompt. Anything outside this set causes the CLI to abort with
/// `ERR: Unsupported system prompt` (regardless of GPU / Metal support).
#[derive(Debug, Clone, Copy, Default)]
pub enum LfmAudioVoice {
    #[default]
    UsFemale,
    UsMale,
    UkFemale,
    UkMale,
}

impl LfmAudioVoice {
    pub fn from_voice_id(voice_id: Option<&str>) -> Self {
        let Some(raw) = voice_id else {
            return Self::default();
        };
        let normalized: String = raw
            .chars()
            .filter_map(|ch| {
                if ch.is_ascii_alphanumeric() {
                    Some(ch.to_ascii_lowercase())
                } else {
                    None
                }
            })
            .collect();
        let has_uk = normalized.contains("uk") || normalized.contains("british");
        let has_male = normalized.contains("male") && !normalized.contains("female");
        match (has_uk, has_male) {
            (true, true) => Self::UkMale,
            (true, false) => Self::UkFemale,
            (false, true) => Self::UsMale,
            (false, false) => Self::UsFemale,
        }
    }

    fn system_prompt(self) -> &'static str {
        match self {
            Self::UsFemale => "Perform TTS. Use the US female voice.",
            Self::UsMale => "Perform TTS. Use the US male voice.",
            Self::UkFemale => "Perform TTS. Use the UK female voice.",
            Self::UkMale => "Perform TTS. Use the UK male voice.",
        }
    }
}

/// Prepared only by the shared destination owner; no discovery, extraction or
/// permissions write belongs to a synthesis chunk.
pub(crate) struct LfmAudioGgufContext {
    files: crate::tts::assets::Lease,
}
impl LfmAudioGgufContext {
    pub(crate) fn from_files(files: crate::tts::assets::Lease) -> Self {
        Self { files }
    }
    pub(crate) fn root_dir(&self) -> &Path {
        self.files.path()
    }
    pub(crate) fn synthesize_with_voice(
        &self,
        text: &str,
        output_path: &Path,
        voice: LfmAudioVoice,
        cancelled: &AtomicBool,
    ) -> Result<(), String> {
        let _activity = self.files.executing();
        let mut command = Command::new(self.root_dir().join("runner").join(CLI_BINARY));
        command
            .arg("-m")
            .arg(self.root_dir().join(MODEL_FILES[0]))
            .arg("--mmproj")
            .arg(self.root_dir().join(MODEL_FILES[1]))
            .arg("-mv")
            .arg(self.root_dir().join(MODEL_FILES[2]))
            .arg("--tts-speaker-file")
            .arg(self.root_dir().join(MODEL_FILES[3]))
            .arg("-sys")
            .arg(voice.system_prompt())
            .arg("-p")
            .arg(text)
            .arg("-o")
            .arg(output_path);
        #[cfg(target_os = "macos")]
        command.env("DYLD_LIBRARY_PATH", self.root_dir().join("runner"));
        let output = crate::owned_command::run_command_with_stop_flag(
            command,
            cancelled,
            std::time::Duration::from_secs(300),
        )?;
        if !output.status.success() {
            return Err(format!(
                "LFM Audio TTS exited with {}: {}",
                output.status,
                cli_stderr_preview(&String::from_utf8_lossy(&output.stderr))
            ));
        }
        if !output_path.is_file() {
            return Err("LFM Audio CLI completed but produced no output file.".into());
        }
        Ok(())
    }
}

/// Prefer the full stderr when short; otherwise keep the tail so CLI usage /
/// error lines after verbose GGML init logs remain visible in UI previews.
fn cli_stderr_preview(stderr: &str) -> String {
    const MAX_FULL_CHARS: usize = 2048;
    const TAIL_CHARS: usize = 1000;
    let chars: Vec<char> = stderr.chars().collect();
    if chars.len() <= MAX_FULL_CHARS {
        chars.into_iter().collect()
    } else {
        let start = chars.len().saturating_sub(TAIL_CHARS);
        format!("…{}", chars[start..].iter().collect::<String>())
    }
}
