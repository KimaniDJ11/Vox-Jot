//! Reader uses the same published, digest-verified Python core, in a private
//! generation. It never borrows a mutable global interpreter or developer venv.
use super::*;

pub(crate) fn core_descriptor() -> Result<serde_json::Value, String> {
    let definition = managed_speech_runtime_definition()
        .ok_or("Reader Python is unsupported on this platform.")?;
    let source = install::speech_bundle_source(format!(
        "https://huggingface.co/IrieDinamik/vox-jot-models/resolve/main/tts/releases/{}",
        definition.archive_name
    ))?;
    Ok(
        serde_json::json!({"platform":definition.platform_id,"protocol":crate::owned_speech_runtime::speech_protocol(),"digest":source.digest,"bytes":source.bytes}),
    )
}

impl TtsManager {
    pub(crate) async fn install_reader_python_core(
        &self,
        target: &Path,
        cancel: Arc<AtomicBool>,
    ) -> Result<PathBuf, String> {
        let definition = managed_speech_runtime_definition()
            .ok_or("Reader Python is unsupported on this platform.")?;
        self.download_and_extract_archive(
            &[self.asset_download_url(&definition.archive_name)],
            self.find_managed_speech_runtime_source(&definition),
            target,
            &format!("reader-python-core:{}", definition.platform_id),
            install::Validation::SpeechRuntime,
            Some(cancel),
        )
        .await?;
        resolve_extracted_root(target).ok_or_else(|| "Reader core installation is empty.".into())
    }
}
