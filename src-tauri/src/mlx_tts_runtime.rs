//! MLX speech output carries its negotiated process, model and resource claim.
use crate::inference_admission::{InferenceAdmission, InferenceLease};
use crate::owned_python_environment::{self, PythonEnvironmentSpec};
use crate::owned_speech_runtime::{OwnedSpeechRuntime, SpeechProtocol, SpeechRuntimeSession};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;

pub(crate) fn protocol() -> &'static SpeechProtocol {
    static PROTOCOL: std::sync::LazyLock<SpeechProtocol> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../resources/python/vox_jot_mlx_tts/protocol.json"
        ))
        .expect("bundled TTS protocol")
    });
    &PROTOCOL
}
pub(crate) fn environment_dir(app_data: &Path) -> PathBuf {
    app_data
        .join("mlx-tts-runtime")
        .join(&protocol().adapter_version)
        .join("environment")
}
fn spec() -> PythonEnvironmentSpec {
    PythonEnvironmentSpec {
        adapter_version: &protocol().adapter_version,
        requirements: include_str!("../resources/python/vox_jot_mlx_tts/requirements.txt"),
        imports: "import mlx.core, mlx_audio, numpy, transformers, fastapi, uvicorn, torch, phonemizer, espeakng_loader; from phonemizer.backend.espeak.wrapper import EspeakWrapper; EspeakWrapper.set_library(espeakng_loader.get_library_path()); EspeakWrapper.set_data_path(espeakng_loader.get_data_path()); assert EspeakWrapper().version; assert fastapi.__version__ == '0.143.0'",
    }
}
pub(crate) fn prepare_environment(
    environment: &Path,
    core: &Path,
    cancelled: &impl Fn() -> bool,
) -> Result<PathBuf, String> {
    owned_python_environment::prepare(environment, core, &spec(), cancelled)
}
pub(crate) fn command(python: &Path, adapter: &Path, core: &Path) -> Result<Command, String> {
    let descriptor = std::fs::read(adapter.join("protocol.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<SpeechProtocol>(&bytes).ok());
    if descriptor.as_ref() != Some(protocol()) || !adapter.join("app.py").is_file() {
        return Err("The bundled MLX TTS adapter does not match this app.".into());
    }
    if !crate::owned_speech_runtime::runtime_protocol_is_current(core)
        || crate::owned_speech_runtime::managed_python_path(core).is_none()
    {
        return Err("Install the app-managed Python core through Model Hub.".into());
    }
    let mut command = Command::new(python);
    command
        .args(["-m", "vox_jot_mlx_tts.app"])
        .arg(core)
        .current_dir(adapter.parent().ok_or("Missing TTS adapter parent.")?)
        .env("PYTHONUNBUFFERED", "1")
        .env("HF_HUB_OFFLINE", "1")
        .env("TRANSFORMERS_OFFLINE", "1");
    Ok(command)
}

fn admit(gate: &Arc<InferenceAdmission>, cancelled: &AtomicBool) -> Result<InferenceLease, String> {
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err("Speech output was cancelled.".into());
        }
        if gate.is_closed() {
            return Err("The speech resource is shutting down.".into());
        }
        if gate.background_must_yield() {
            cancelled.store(true, Ordering::Release);
            return Err("Speech output was cancelled for dictation.".into());
        }
        if let Some(lease) = gate.try_background() {
            return Ok(lease);
        }
        // Only a contended resource waits. Warm uncontended inference takes
        // its existing resource's atomic guard and never a supervisor lock.
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn validate_audio(bytes: &[u8]) -> Result<(), String> {
    let riff_size = bytes
        .get(4..8)
        .and_then(|value| value.try_into().ok())
        .map(u32::from_le_bytes);
    if !bytes.starts_with(b"RIFF") || riff_size.is_none_or(|size| size as usize + 8 != bytes.len())
    {
        return Err("MLX speech returned incomplete RIFF audio.".into());
    }
    let reader = hound::WavReader::new(std::io::Cursor::new(bytes))
        .map_err(|error| format!("MLX speech returned invalid audio: {error}"))?;
    let spec = reader.spec();
    let frames = reader.duration() as usize;
    if frames == 0
        || spec.bits_per_sample != 16
        || spec.sample_format != hound::SampleFormat::Int
        || !(1..=8).contains(&spec.channels)
        || !(8000..=192000).contains(&spec.sample_rate)
    {
        return Err("MLX speech returned empty or unsupported audio.".into());
    }
    let data_start = reader.into_inner().position() as usize;
    if frames * usize::from(spec.channels) * 2 != bytes.len().saturating_sub(data_start) {
        return Err("MLX speech returned incomplete audio frames.".into());
    }
    Ok(())
}

pub(crate) struct MlxTtsLease {
    owner: Arc<OwnedSpeechRuntime>,
    session: Arc<SpeechRuntimeSession>,
    source: String,
    lease_id: String,
    gate: Arc<InferenceAdmission>,
    registered: bool,
}
impl MlxTtsLease {
    pub(crate) fn prepare(
        owner: Arc<OwnedSpeechRuntime>,
        session: Arc<SpeechRuntimeSession>,
        source: String,
        dependencies_root: String,
        gate: Arc<InferenceAdmission>,
        cancelled: &AtomicBool,
    ) -> Result<Self, String> {
        let _resource = admit(&gate, cancelled)?;
        let mut lease = Self {
            owner,
            session,
            source,
            lease_id: uuid::Uuid::new_v4().to_string(),
            gate,
            registered: false,
        };
        let result = lease.request(
            "runtime/models",
            serde_json::json!({"action":"acquire","model":lease.source,
            "lease_id":lease.lease_id,"dependencies_root":dependencies_root}),
            cancelled,
            Duration::from_secs(300),
        );
        match result {
            Ok(bytes) => {
                let state: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| {
                    lease.owner.stop_session(&lease.session);
                    "Invalid MLX preparation response."
                })?;
                if state["ready"] != true
                    || state["leases"].as_u64().unwrap_or(0) == 0
                    || state["lease_id"] != lease.lease_id
                {
                    lease.owner.stop_session(&lease.session);
                    return Err("The MLX TTS model was not confirmed ready.".into());
                }
                lease.registered = true;
                Ok(lease)
            }
            Err(error) => {
                if lease.session.is_active() && lease.release_claim().is_err() {
                    lease.owner.stop_session(&lease.session);
                }
                Err(error)
            }
        }
    }
    fn request(
        &self,
        path: &str,
        body: serde_json::Value,
        cancelled: &AtomicBool,
        timeout: Duration,
    ) -> Result<Vec<u8>, String> {
        let executes_model = matches!(path, "runtime/models" | "tts/synthesize");
        let mut result = crate::owned_speech_runtime::speech_block_on(async {
            let request = self.session.adapter_post(path, timeout)?.json(&body);
            let pending = async {
                let mut response = request
                    .send()
                    .await
                    .map_err(|error| format!("MLX speech request failed: {error}"))?;
                if !response.status().is_success() {
                    let status = response.status();
                    let mut detail = Vec::new();
                    while detail.len() < 1500 {
                        match response.chunk().await {
                            Ok(Some(chunk)) => {
                                detail.extend_from_slice(
                                    &chunk[..chunk.len().min(1500 - detail.len())],
                                );
                            }
                            _ => break,
                        }
                    }
                    return Err(format!(
                        "MLX speech failed ({status}): {}",
                        String::from_utf8_lossy(&detail)
                    ));
                }
                if response
                    .content_length()
                    .is_some_and(|bytes| bytes > 64 * 1024 * 1024)
                {
                    return Err("MLX audio exceeded its output limit.".into());
                }
                let mut bytes = Vec::new();
                while let Some(chunk) = response
                    .chunk()
                    .await
                    .map_err(|error| format!("Failed to receive MLX audio: {error}"))?
                {
                    if chunk.len() > 64 * 1024 * 1024 - bytes.len() {
                        return Err("MLX audio exceeded its output limit.".into());
                    }
                    bytes.extend_from_slice(&chunk);
                }
                Ok(bytes)
            };
            tokio::pin!(pending);
            loop {
                if executes_model && self.gate.background_must_yield() {
                    cancelled.store(true, Ordering::Release);
                }
                if cancelled.load(Ordering::Acquire) {
                    return Err("Speech output was cancelled.".into());
                }
                tokio::select! { result=&mut pending => return result,
                _=tokio::time::sleep(Duration::from_millis(20))=>{} }
            }
        })?;
        if executes_model && self.gate.background_must_yield() {
            cancelled.store(true, Ordering::Release);
            result = Err("Speech output was cancelled for dictation.".into());
        }
        if result.is_err() && cancelled.load(Ordering::Acquire) {
            // A Python GPU call cannot be freed by dropping its HTTP future.
            // Reap this exact generation while the caller holds admission.
            self.owner.preempt_session(&self.session);
        }
        result
    }
    fn release_claim(&self) -> Result<(), String> {
        if !self.session.is_active() {
            return Ok(());
        }
        let mut response = self
            .session
            .blocking_post("runtime/models", Duration::from_secs(5))?
            .header("content-type", "application/json")
            .send(
                serde_json::to_vec(
                    &serde_json::json!({"action":"release","lease_id":self.lease_id}),
                )
                .expect("valid claim"),
            )
            .map_err(|error| format!("MLX model release failed: {error}"))?;
        let body = response
            .body_mut()
            .read_to_string()
            .map_err(|error| format!("MLX model release failed: {error}"))?;
        let state: serde_json::Value =
            serde_json::from_str(&body).map_err(|_| "Invalid MLX release response.")?;
        if state["leases"].as_u64().is_none()
            || state["lease_id"] != self.lease_id
            || state["released"] != true
        {
            return Err("MLX model release was not confirmed.".into());
        }
        Ok(())
    }
    pub(crate) fn voices(&self, cancelled: &AtomicBool) -> Result<Vec<String>, String> {
        let bytes = self.request(
            "tts/voices",
            serde_json::json!({"model":self.source,"lease_id":self.lease_id}),
            cancelled,
            Duration::from_secs(10),
        )?;
        #[derive(serde::Deserialize)]
        struct Voices {
            voices: Vec<String>,
        }
        serde_json::from_slice::<Voices>(&bytes)
            .map(|result| result.voices)
            .map_err(|_| "Invalid MLX voice inventory.".into())
    }
    pub(crate) fn synthesize(
        &self,
        options: serde_json::Value,
        cancelled: &AtomicBool,
    ) -> Result<PathBuf, String> {
        let _resource = admit(&self.gate, cancelled)?;
        let bytes = self.request(
            "tts/synthesize",
            serde_json::json!({"model":self.source,"lease_id":self.lease_id,"options":options}),
            cancelled,
            Duration::from_secs(300),
        );
        let bytes = match bytes {
            Ok(bytes) => bytes,
            Err(error) => {
                // Error/timeout cannot advertise a drained engine without proof.
                self.owner.stop_session(&self.session);
                return Err(error);
            }
        };
        validate_audio(&bytes).inspect_err(|_| {
            self.owner.stop_session(&self.session);
        })?;
        if cancelled.load(Ordering::Acquire) {
            return Err("Speech output was cancelled.".into());
        }
        let path =
            std::env::temp_dir().join(format!("vox-jot-mlx-tts-{}.wav", uuid::Uuid::new_v4()));
        std::fs::write(&path, &bytes).map_err(|error| {
            let _ = std::fs::remove_file(&path);
            format!("Failed to save MLX audio: {error}")
        })?;
        if cancelled.load(Ordering::Acquire) {
            let _ = std::fs::remove_file(&path);
            return Err("Speech output was cancelled.".into());
        }
        Ok(path)
    }
}
impl Drop for MlxTtsLease {
    fn drop(&mut self) {
        if self.registered && self.release_claim().is_err() {
            self.owner.stop_session(&self.session);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::validate_audio;

    #[test]
    fn prepared_audio_requires_complete_frames_in_its_declared_container() {
        let mut bytes = std::io::Cursor::new(Vec::new());
        let mut writer = hound::WavWriter::new(
            &mut bytes,
            hound::WavSpec {
                channels: 1,
                sample_rate: 24000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        writer.write_sample(123i16).unwrap();
        writer.write_sample(-456i16).unwrap();
        writer.finalize().unwrap();
        let bytes = bytes.into_inner();
        validate_audio(&bytes).unwrap();
        let mut truncated = bytes[..bytes.len() - 2].to_vec();
        assert!(validate_audio(&truncated).is_err());
        // An internally inconsistent data chunk must fail even if its outer
        // RIFF size is rewritten to match the received bytes.
        let shortened = (truncated.len() - 8) as u32;
        truncated[4..8].copy_from_slice(&shortened.to_le_bytes());
        assert!(validate_audio(&truncated).is_err());
    }

    #[test]
    fn non_audio_payload_cannot_be_saved_as_successful_synthesis() {
        assert!(validate_audio(b"{}").is_err());
        assert!(validate_audio(b"").is_err());
    }
}
