//! A private owned Higgs generation holds admission until completion or child reaping.
use crate::cancellation::Cancellation;
use crate::inference_admission::InferenceAdmission;
use crate::owned_speech_runtime::{OwnedSpeechRuntime, SpeechRuntimeSession};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

pub(crate) fn command(python: &Path, adapter: &Path, core: &Path) -> Result<Command, String> {
    let descriptor = std::fs::read(adapter.join("protocol.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<super::HiggsDescriptor>(&bytes).ok());
    if descriptor.as_ref() != Some(super::descriptor()) || !adapter.join("app.py").is_file() {
        return Err("The bundled Higgs audio adapter does not match this app.".into());
    }
    if !crate::owned_speech_runtime::runtime_protocol_is_current(core)
        || crate::owned_speech_runtime::managed_python_path(core).is_none()
    {
        return Err("Prepare the app-managed Python core through Model Hub.".into());
    }
    let mut command = Command::new(python);
    command
        .args(["-m", "vox_jot_higgs.app"])
        .arg(core)
        .current_dir(adapter.parent().ok_or("Missing Higgs adapter parent.")?)
        .env("PYTHONUNBUFFERED", "1")
        .env("HF_HUB_OFFLINE", "1")
        .env("TRANSFORMERS_OFFLINE", "1")
        .env("TOKENIZERS_PARALLELISM", "false")
        .env("PYTORCH_ENABLE_MPS_FALLBACK", "1");
    Ok(command)
}

pub(crate) struct HiggsSttEngine(crate::owned_pcm::OwnedPcmModel);
impl std::ops::Deref for HiggsSttEngine {
    type Target = crate::owned_pcm::OwnedPcmModel;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl std::ops::DerefMut for HiggsSttEngine {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
impl HiggsSttEngine {
    pub(crate) fn prepare(
        owner: Arc<OwnedSpeechRuntime>,
        session: Arc<SpeechRuntimeSession>,
        source: String,
        backend: &'static str,
        gate: Arc<InferenceAdmission>,
        cancellation: &Cancellation,
    ) -> Result<Self, String> {
        crate::owned_pcm::OwnedPcmModel::prepare(
            owner,
            session,
            source,
            backend,
            gate,
            cancellation,
            crate::owned_pcm::PcmContract {
                label: "Higgs audio",
                max_pcm_samples: super::descriptor().max_pcm_samples,
                min_pcm_samples: super::descriptor().min_pcm_samples,
            },
        )
        .map(Self)
    }
}
