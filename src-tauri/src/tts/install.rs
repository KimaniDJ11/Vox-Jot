//! Semantic installation requirements shared by local archives and network
//! sources. These checks run only in preparation workers.
use super::{
    catalog::{ManagedRuntimeModelDefinition, PackDefinition},
    runtime::{
        managed_speech_runtime_definition, qwen3_runtime_binary_path,
        qwen3_voice_clone_binary_path, resolve_extracted_root, sherpa_runtime_binary_path,
    },
};
use crate::artifact_install::VerifiedSource;
use std::{fs, path::Path};

#[derive(Clone)]
pub(super) enum Validation {
    SpeechRuntime,
    SherpaRuntime,
    QwenRuntime,
    SherpaPack(PackDefinition),
    QwenPack,
    ManagedModel(ManagedRuntimeModelDefinition),
    MlxModel,
    LfmPrepared,
    RequiredFiles(Vec<String>),
}

pub(super) enum CommitGuard {
    Unrestricted,
    Managed(super::managed::access::ModelMutation),
    Binary(super::assets::Mutation),
    Mlx(crate::mlx_tts_runtime::ModelMutation),
}
impl crate::artifact_install::ActivationGuard for CommitGuard {
    fn committed(&mut self) {
        match self {
            Self::Unrestricted => {}
            Self::Managed(guard) => guard.committed(),
            Self::Binary(guard) => guard.committed(),
            Self::Mlx(guard) => guard.committed(),
        }
    }
}

impl Validation {
    pub(super) fn check(&self, stage: &Path) -> Result<(), String> {
        let root =
            resolve_extracted_root(stage).ok_or("The archive did not contain an installation.")?;
        match self {
            Self::SpeechRuntime if !super::managed_speech_runtime_is_current(&root) => return Err(
                "Speech runtime is missing its required interpreter, protocol or model support."
                    .into(),
            ),
            Self::SherpaRuntime => require_executable(&sherpa_runtime_binary_path(&root))?,
            Self::QwenRuntime => {
                require_executable(&qwen3_runtime_binary_path(&root))?;
                require_executable(&qwen3_voice_clone_binary_path(&root))?;
            }
            Self::SherpaPack(def) => {
                require_file(&root.join(def.model_file))?;
                require_file(&root.join(def.tokens_file))?;
                if let Some(path) = def.data_dir {
                    if !root.join(path).is_dir() {
                        return Err(format!("Required TTS data directory is missing: {path}"));
                    }
                }
                if let Some(path) = def.lexicon_file {
                    require_file(&root.join(path))?;
                }
                for path in def.rule_fsts {
                    require_file(&root.join(path))?;
                }
            }
            Self::QwenPack => {
                require_json(&root.join("config.json"))?;
                require_json(&root.join("speech_tokenizer/config.json"))?;
                require_weights(&root)?;
                require_weights(&root.join("speech_tokenizer"))?;
            }
            Self::ManagedModel(def) => {
                if def.prepared_payload(stage).is_none() {
                    return Err(format!(
                        "The {} installation is missing required inference files.",
                        def.model_id
                    ));
                }
            }
            Self::MlxModel => {
                require_json(&root.join("config.json"))?;
                if !super::TtsManager::mlx_audio_model_root_has_weights(&root) {
                    return Err("The MLX model is missing its safetensor/NumPy weights.".into());
                }
            }
            Self::LfmPrepared => super::lfm::validate_prepared(&root)?,
            Self::RequiredFiles(paths) => {
                for path in paths {
                    require_file(&stage.join(path))?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn require_file(path: &Path) -> Result<(), String> {
    if !fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0) {
        return Err(format!(
            "Required installation file is missing or empty: {}",
            path.file_name().unwrap_or_default().to_string_lossy()
        ));
    }
    Ok(())
}
fn require_executable(path: &Path) -> Result<(), String> {
    require_file(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if fs::metadata(path)
            .map_err(|e| e.to_string())?
            .permissions()
            .mode()
            & 0o111
            == 0
        {
            return Err("A required native speech executable is not executable. Retry preparation from Model Hub.".into());
        }
    }
    Ok(())
}
fn require_json(path: &Path) -> Result<(), String> {
    require_file(path)?;
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    if file.metadata().map_err(|e| e.to_string())?.len() > 8 * 1024 * 1024 {
        return Err("Model configuration exceeds the supported size.".into());
    }
    let value: serde_json::Value =
        serde_json::from_reader(std::io::Read::take(file, 8 * 1024 * 1024))
            .map_err(|_| "The model configuration is not valid JSON.")?;
    if !value.is_object() {
        return Err("The model configuration must be a JSON object.".into());
    }
    Ok(())
}
fn require_weights(root: &Path) -> Result<(), String> {
    for file in fs::read_dir(root).map_err(|e| e.to_string())? {
        let file = file.map_err(|e| e.to_string())?;
        if file.path().extension().is_some_and(|ext| {
            ["safetensors", "onnx", "gguf", "pth", "pt", "npz", "bin"]
                .iter()
                .any(|x| ext == *x)
        }) && file.metadata().is_ok_and(|m| m.is_file() && m.len() > 0)
        {
            return Ok(());
        }
    }
    Err("The model does not contain its required weights.".into())
}
/// The already published bundle index is the sole source of runtime digests.
/// Consuming it does not change any hosted payload or duplicate its checksum.
pub(super) fn speech_bundle_source(url: String) -> Result<VerifiedSource, String> {
    let definition = managed_speech_runtime_definition()
        .ok_or("Speech runtime is unsupported on this platform.")?;
    let index: serde_json::Value = serde_json::from_str(include_str!(
        "../../resources/tts-runtime/speech-runtime-index.json"
    ))
    .map_err(|_| "The bundled Speech manifest is invalid.")?;
    let item = &index[definition.platform_id];
    if item["archive_name"].as_str() != Some(&definition.archive_name)
        || item["adapter_version"].as_str()
            != Some(
                crate::owned_speech_runtime::speech_protocol()
                    .adapter_version
                    .as_str(),
            )
    {
        return Err("The bundled Speech manifest does not match this adapter.".into());
    }
    VerifiedSource::new(
        url,
        item["sha256"]
            .as_str()
            .ok_or("Speech bundle digest is missing.")?
            .to_string(),
        item["bytes"]
            .as_u64()
            .ok_or("Speech bundle size is missing.")?,
    )
}

pub(crate) fn install_bundled_speech_archive(
    archive: &Path,
    target: &Path,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Result<(), String> {
    let definition = managed_speech_runtime_definition().ok_or("Speech runtime is unsupported.")?;
    let source = speech_bundle_source(format!(
        "https://huggingface.co/IrieDinamik/vox-jot-models/resolve/main/tts/releases/{}",
        definition.archive_name
    ))?;
    let transaction = crate::artifact_install::DirectoryInstall::begin(
        target,
        &format!("speech-runtime:{}", definition.platform_id),
        Some(cancel.clone()),
    )?;
    crate::artifact_install::extract_verified_archive(
        archive,
        transaction.stage(),
        &source,
        Some(&cancel),
    )?;
    transaction.activate(vec![source], |stage| Validation::SpeechRuntime.check(stage))?;
    Ok(())
}

#[cfg(test)]
mod tests;
