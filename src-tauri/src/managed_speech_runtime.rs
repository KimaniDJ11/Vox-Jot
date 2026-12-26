//! The Speech adapter ships with the app. Its interpreter/dependencies come
//! from the independently versioned, verified app-managed Python core.
use crate::owned_speech_runtime::{self, SpeechProtocol};
use std::path::Path;
use std::process::Command;

pub(crate) fn protocol() -> &'static SpeechProtocol {
    static PROTOCOL: std::sync::LazyLock<SpeechProtocol> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../resources/python/vox_jot_speech/protocol.json"
        ))
        .expect("bundled managed Speech adapter protocol")
    });
    &PROTOCOL
}

pub(crate) fn command(
    core: &Path,
    adapter: &Path,
    model_store: &Path,
    state: &Path,
    profiles: &Path,
) -> Result<Command, String> {
    if !owned_speech_runtime::runtime_protocol_is_current(core) {
        return Err("Install the app-managed Python core through Model Hub.".into());
    }
    let python = owned_speech_runtime::managed_python_path(core)
        .ok_or("The app-managed Python interpreter is missing.")?;
    let descriptor = std::fs::read(adapter.join("protocol.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<SpeechProtocol>(&bytes).ok());
    let manifest = std::fs::read(adapter.join("models.generated.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    if descriptor.as_ref() != Some(protocol())
        || manifest != Some(crate::tts::managed_contract())
        || !adapter.join("app.py").is_file()
    {
        return Err("The bundled Speech adapter or model manifest does not match this app.".into());
    }
    let mut command = Command::new(python);
    command
        .args(["-m", "vox_jot_speech.app"])
        .current_dir(adapter.parent().ok_or("Missing Speech adapter parent.")?)
        .env("SPEECH_MODEL_STORE", model_store)
        .env("SPEECH_RUNTIME_STATE_DIR", state)
        .env("SPEECH_VOICE_PROFILES_DIR", profiles)
        .env("PYTHONUNBUFFERED", "1")
        .env("PYTHONDONTWRITEBYTECODE", "1");
    Ok(command)
}

#[cfg(test)]
mod tests;
