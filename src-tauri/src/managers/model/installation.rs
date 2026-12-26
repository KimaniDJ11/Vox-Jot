//! Catalog-owned STT recipes use the shared verified installation transaction.
//! This module runs during preparation/status refresh, never during inference.
use super::{EngineType, ModelInfo};
use crate::artifact_download::{
    archive::{self, ArchiveInstall, Contents},
    hf::{HfInstallFile, HfSource},
    HfValidation, ProgressCallback,
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, Arc},
};

pub(crate) fn target(root: &Path, model: &ModelInfo) -> Result<PathBuf, String> {
    crate::artifact_download::hf::validate_relative(&model.filename)?;
    if model.filename.split('/').any(|part| part.starts_with('.')) {
        return Err("Model installation paths must be visible catalog paths.".into());
    }
    if model.is_directory {
        Ok(root.join(&model.filename))
    } else {
        if Path::new(&model.filename).components().count() != 1 {
            return Err("A single-file model requires one catalog filename.".into());
        }
        Ok(root
            .join("whisper")
            .join(hex::encode(Sha256::digest(model.id.as_bytes()))))
    }
}

fn require(root: &Path, names: &[&str]) -> Result<(), String> {
    for name in names {
        if !root
            .join(name)
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() > 0)
        {
            return Err(format!("The model is missing required file {name}."));
        }
    }
    Ok(())
}

fn component(root: &Path, name: &str, int8: bool) -> Result<(), String> {
    let quantized = root.join(format!("{name}.int8.onnx"));
    if int8 && quantized.is_file() {
        return require(root, &[&format!("{name}.int8.onnx")]);
    }
    require(root, &[&format!("{name}.onnx")])
}

/// Match transcribe-rs' actual loader filenames/quantization, including its ORT
/// preference. This is installation format validation, not inference readiness.
pub(super) fn validate(root: &Path, model: &ModelInfo) -> Result<(), String> {
    match model.engine_type {
        EngineType::Whisper => {
            let mut file = fs::File::open(root.join(&model.filename))
                .map_err(|_| "The Whisper model file is missing.")?;
            let mut header = [0; 8];
            file.read_exact(&mut header)
                .map_err(|_| "The Whisper model header is truncated.")?;
            let vocabulary = u32::from_le_bytes(header[4..8].try_into().unwrap());
            if &header[..4] != b"lmgg" || !(1..=1_000_000).contains(&vocabulary) {
                return Err("The publisher payload is not a supported Whisper GGML model.".into());
            }
            Ok(())
        }
        EngineType::Parakeet => {
            component(root, "encoder-model", true)?;
            component(root, "decoder_joint-model", true)?;
            require(root, &["nemo128.onnx", "vocab.txt"])
        }
        EngineType::Moonshine => {
            component(root, "encoder_model", false)?;
            component(root, "decoder_model_merged", false)?;
            require(root, &["tokenizer.json"])
        }
        EngineType::MoonshineStreaming => {
            require(root, &["streaming_config.json", "tokenizer.bin"])?;
            let _: serde_json::Value = serde_json::from_slice(
                &fs::read(root.join("streaming_config.json")).map_err(|e| e.to_string())?,
            )
            .map_err(|_| "The streaming model configuration is invalid.")?;
            for name in ["frontend", "encoder", "adapter", "cross_kv", "decoder_kv"] {
                let ort = root.join(format!("{name}.ort"));
                if ort.is_file() {
                    require(root, &[&format!("{name}.ort")])?;
                } else {
                    component(root, name, false)?;
                }
            }
            Ok(())
        }
        EngineType::SenseVoice => {
            component(root, "model", true)?;
            require(root, &["tokens.txt"])
        }
        EngineType::GigaAM => {
            component(root, "model", true)?;
            require(root, &["vocab.txt"])
        }
        EngineType::MlxAudioStt | EngineType::GemmaAudioStt | EngineType::HiggsAudioStt => {
            if crate::shared_model_assets::is_shared_model_asset(&model.id) {
                HfValidation::SharedModel(model.id.clone()).check(root)
            } else {
                require(root, &["config.json"])?;
                if fs::read_dir(root).map_err(|e| e.to_string())?.any(|entry| {
                    entry.ok().is_some_and(|entry| {
                        entry.path().extension().is_some_and(|e| e == "safetensors")
                            && entry.metadata().is_ok_and(|m| m.is_file() && m.len() > 0)
                    })
                }) {
                    Ok(())
                } else {
                    Err("The speech snapshot is missing its safetensors weights.".into())
                }
            }
        }
        EngineType::AppleSpeech | EngineType::AppleSpeechStreaming => {
            Err("System speech models are managed by the operating system.".into())
        }
    }
}

fn prepare_archive(root: &Path, model: &ModelInfo) -> Result<(), String> {
    // Publishers may wrap all payload files in one directory. Flatten only in
    // the private transaction stage; never repair an activated installation.
    let entries = fs::read_dir(root)
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    if entries.len() == 1 && entries[0].path().is_dir() {
        let wrapper = entries[0].path();
        for entry in fs::read_dir(&wrapper).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            fs::rename(entry.path(), root.join(entry.file_name())).map_err(|e| e.to_string())?;
        }
        fs::remove_dir(wrapper).map_err(|e| e.to_string())?;
    }
    if matches!(model.engine_type, EngineType::GigaAM) {
        for (source, destination) in [
            ("v3_e2e_ctc.int8.onnx", "model.int8.onnx"),
            ("v3_e2e_ctc_vocab.txt", "vocab.txt"),
        ] {
            if !root.join(destination).exists() && root.join(source).is_file() {
                fs::rename(root.join(source), root.join(destination)).map_err(|e| e.to_string())?;
            }
        }
    }
    validate(root, model)
}

pub(crate) fn resolved(root: &Path, model: &ModelInfo) -> Option<PathBuf> {
    if !model.is_directory && !model.is_custom {
        let managed = target(root, model).ok()?;
        for dir in crate::external_model_storage::expand_candidate(managed) {
            if crate::artifact_install::read_receipt(&dir)
                .is_some_and(|r| r.artifact_id == model.id)
                && validate(&dir, model).is_ok()
            {
                return Some(dir.join(&model.filename));
            }
        }
    }
    // Deliberate existing local/external imports remain readable; they are not
    // another installer and are never modified by preparation or status reads.
    crate::external_model_storage::expand_candidate(root.join(&model.filename))
        .into_iter()
        .find(|path| {
            if model.is_directory {
                path.is_dir() && validate(path, model).is_ok()
            } else {
                path.is_file()
            }
        })
}

pub(super) async fn install(
    root: &Path,
    model: ModelInfo,
    token: Option<String>,
    cancel: Arc<AtomicBool>,
    progress: ProgressCallback,
) -> Result<(), String> {
    let destination = target(root, &model)?;
    let url = model
        .url
        .as_deref()
        .ok_or("This model has no downloadable source.")?;
    if let Some(repo) = url.strip_prefix("hf-snapshot://") {
        if !model.is_directory || !super::engine_uses_remote_runtime(&model.engine_type) {
            return Err("The catalog snapshot recipe does not match its model engine.".into());
        }
        let source = HfSource::managed(token)?;
        let files = source.files(repo, Some(&cancel), |_| true).await?;
        let id = model.id.clone();
        return source
            .install(
                &destination,
                "stt",
                &id,
                files,
                Some(cancel),
                Some(progress),
                move |stage| validate(stage, &model),
            )
            .await
            .map(|_| ());
    }
    let source =
        crate::artifact_download::resolve_publisher_source(url, token.as_deref(), Some(&cancel))
            .await?;
    if model.sha256.as_deref().is_some_and(|expected| {
        !source
            .sha256()
            .is_some_and(|actual| actual.eq_ignore_ascii_case(expected))
    }) {
        return Err("The publisher digest disagrees with the model catalog; the prior installation was preserved.".into());
    }
    if model.is_directory {
        archive::install(
            ArchiveInstall {
                domain: "stt".into(),
                id: model.id.clone(),
                target: destination,
                downloads: root.join(".downloads"),
                source,
                checksum: None,
                local_archive: None,
                token,
                cancel: Some(cancel),
                progress: Some(progress),
                contents: Contents::RegularFiles,
            },
            move |stage| prepare_archive(stage, &model),
        )
        .await
        .map(|_| ())
    } else if matches!(model.engine_type, EngineType::Whisper) {
        HfSource::managed(token)?
            .install(
                &destination,
                "stt",
                &model.id.clone(),
                vec![HfInstallFile {
                    relative: model.filename.clone(),
                    source,
                }],
                Some(cancel),
                Some(progress),
                move |stage| validate(stage, &model),
            )
            .await
            .map(|_| ())
    } else {
        Err("This catalog model has no supported installation recipe.".into())
    }
}

#[cfg(test)]
mod tests;
