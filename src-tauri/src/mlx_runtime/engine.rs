//! Native execution carries an owned process and its exact model/decoder claims.

use crate::owned_speech_runtime::{OwnedSpeechRuntime, SpeechRuntimeSession};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

pub(crate) fn command(python: &Path, adapter: &Path, core: &Path) -> Result<Command, String> {
    let descriptor = std::fs::read(adapter.join("protocol.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<super::MlxDescriptor>(&bytes).ok());
    if descriptor.as_ref() != Some(super::descriptor()) || !adapter.join("app.py").is_file() {
        return Err("The bundled MLX STT adapter does not match this app.".into());
    }
    if !crate::owned_speech_runtime::runtime_protocol_is_current(core)
        || crate::owned_speech_runtime::managed_python_path(core).is_none()
    {
        return Err(
            "The app-managed Python core is not installed. Prepare MLX through Model Hub.".into(),
        );
    }
    let mut command = Command::new(python);
    command
        .args(["-m", "vox_jot_mlx.app"])
        .arg(core)
        .current_dir(adapter.parent().ok_or("Missing MLX adapter parent.")?)
        .env("PYTHONUNBUFFERED", "1")
        .env("HF_HUB_OFFLINE", "1")
        .env("TRANSFORMERS_OFFLINE", "1")
        .env("TOKENIZERS_PARALLELISM", "false");
    Ok(command)
}

pub(crate) struct MlxSttEngine(crate::owned_pcm::OwnedPcmModel);

impl MlxSttEngine {
    pub(crate) fn prepare(
        owner: Arc<OwnedSpeechRuntime>,
        session: Arc<SpeechRuntimeSession>,
        model_source: String,
        gate: Arc<crate::inference_admission::InferenceAdmission>,
        cancellation: &crate::cancellation::Cancellation,
    ) -> Result<Self, String> {
        crate::owned_pcm::OwnedPcmModel::prepare(
            owner,
            session,
            model_source,
            "mlx",
            gate,
            cancellation,
            crate::owned_pcm::PcmContract {
                label: "MLX",
                max_pcm_samples: super::descriptor().max_pcm_samples,
                min_pcm_samples: 1,
            },
        )
        .map(Self)
    }

    pub(crate) fn realtime_session(&self) -> MlxRealtimeSession {
        let claim = self.0.streaming_claim();
        MlxRealtimeSession {
            owner: claim.owner,
            session: claim.session,
            model_source: claim.source,
            backend: claim.backend,
            lease_id: claim.lease_id,
            drained: false,
        }
    }
}

impl std::ops::Deref for MlxSttEngine {
    type Target = crate::owned_pcm::OwnedPcmModel;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl std::ops::DerefMut for MlxSttEngine {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

pub(crate) struct MlxRealtimeSession {
    owner: Arc<OwnedSpeechRuntime>,
    session: Arc<SpeechRuntimeSession>,
    model_source: String,
    backend: &'static str,
    lease_id: String,
    drained: bool,
}

impl MlxRealtimeSession {
    pub(crate) fn request(&self) -> Result<tungstenite::http::Request<()>, String> {
        self.session.websocket_request(
            "v1/realtime",
            &[
                ("model", self.model_source.as_str()),
                ("backend", self.backend),
                ("lease_id", self.lease_id.as_str()),
            ],
        )
    }
    pub(crate) fn confirm_drained(&mut self) {
        self.drained = true;
    }

    pub(crate) fn lease_id(&self) -> &str {
        &self.lease_id
    }

    pub(crate) fn cancel(
        &mut self,
        socket: &mut tungstenite::WebSocket<
            tungstenite::stream::MaybeTlsStream<std::net::TcpStream>,
        >,
    ) -> anyhow::Result<()> {
        socket.send(tungstenite::Message::Text(
            serde_json::json!({"type":"session.cancel"})
                .to_string()
                .into(),
        ))?;
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            let remaining = deadline
                .checked_duration_since(std::time::Instant::now())
                .ok_or_else(|| {
                    anyhow::anyhow!("The MLX decoder did not confirm cancellation in time.")
                })?;
            match socket.get_mut() {
                tungstenite::stream::MaybeTlsStream::Plain(stream) => {
                    stream.set_read_timeout(Some(remaining))?
                }
                _ => anyhow::bail!("An owned MLX decoder must use its local session."),
            }
            if let tungstenite::Message::Text(text) = socket.read()? {
                let message: serde_json::Value = serde_json::from_str(text.as_str())?;
                if matches!(
                    message.get("type").and_then(serde_json::Value::as_str),
                    Some(
                        "session.closed" | "conversation.item.input_audio_transcription.completed"
                    )
                ) {
                    if message.get("lease_id").and_then(serde_json::Value::as_str)
                        != Some(&self.lease_id)
                    {
                        anyhow::bail!("The MLX decoder cancellation did not match its lease.");
                    }
                    self.confirm_drained();
                    return Ok(());
                }
                if message.get("type").and_then(serde_json::Value::as_str) == Some("error") {
                    anyhow::bail!("The MLX decoder failed while draining.");
                }
            }
        }
    }
}

impl Drop for MlxRealtimeSession {
    fn drop(&mut self) {
        if !self.drained {
            self.owner.stop_session(&self.session);
        }
    }
}
