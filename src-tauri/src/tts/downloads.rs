//! All TTS asset transfers use the shared verified installation transaction.
use super::{
    install::{speech_bundle_source, Validation},
    TtsManager,
};
use crate::artifact_download::{
    hf::{HfInstallFile, HfSource},
    ArtifactProgress, ProgressCallback,
};
use std::{
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, Arc},
};

#[derive(Clone, Copy, Debug)]
pub(super) enum SnapshotLayout {
    RepositorySubdirectory,
    ExactDirectory,
}

pub(super) fn progress_callback(app: tauri::AppHandle) -> ProgressCallback {
    Arc::new(move |p: ArtifactProgress| {
        crate::artifact_download::emit_artifact_progress(
            &app,
            super::installation::preparation_progress(p),
        );
    })
}

impl TtsManager {
    pub(super) async fn download_and_extract_archive(
        &self,
        candidate_urls: &[String],
        local_archive: Option<PathBuf>,
        install_dir: &Path,
        artifact_id: &str,
        validation: Validation,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<(), String> {
        let mut scope = crate::artifact_download::DownloadScope::new(cancel);
        let flag = scope.flag();
        let result = async {
            let downloads = crate::storage_paths::tts_downloads_dir(&self.app_handle)
                .map_err(|e| e.to_string())?;
            let mut last_error = "No verified archive source is configured.".to_string();
            for url in candidate_urls {
                crate::artifact_download::ensure_download_not_cancelled(Some(&flag))?;
                let source = if matches!(validation, Validation::SpeechRuntime) {
                    speech_bundle_source(url.clone())
                } else {
                    crate::artifact_download::resolve_publisher_source(
                        url,
                        crate::speech_analysis::hugging_face_token_for_runtime().as_deref(),
                        Some(&flag),
                    )
                    .await
                };
                let source = match source {
                    Ok(source) => source,
                    Err(error) => {
                        last_error = error;
                        continue;
                    }
                };
                let token = crate::speech_analysis::hugging_face_token_for_runtime();
                let contents = match validation {
                    Validation::SpeechRuntime
                    | Validation::SherpaRuntime
                    | Validation::QwenRuntime => {
                        crate::artifact_download::archive::Contents::RelocatableRuntime
                    }
                    _ => crate::artifact_download::archive::Contents::RegularFiles,
                };
                let check = validation.clone();
                let result = crate::artifact_download::archive::install_guarded(
                    crate::artifact_download::archive::ArchiveInstall {
                        domain: "tts".into(),
                        id: artifact_id.into(),
                        target: install_dir.to_path_buf(),
                        downloads: downloads.clone(),
                        source,
                        checksum: None,
                        local_archive: local_archive.clone(),
                        token,
                        cancel: Some(flag.clone()),
                        progress: Some(progress_callback(self.app_handle.clone())),
                        contents,
                    },
                    move |stage| check.check(stage),
                    self.installation_guard(install_dir, artifact_id, &validation),
                )
                .await;
                match result {
                    Ok(_) => return Ok(()),
                    Err(error) => last_error = error,
                }
            }
            crate::artifact_download::ensure_download_not_cancelled(Some(&flag))?;
            Err(last_error)
        }
        .await;
        scope.finish();
        result
    }

    pub(super) async fn download_hf_file_set_into_dir(
        &self,
        repo: &str,
        files: &[(&str, &str)],
        install: &Path,
        id: &str,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<(), String> {
        let source = HfSource::managed(crate::speech_analysis::hugging_face_token_for_runtime())?;
        let plan = selected_files(&source, repo, files, cancel.as_ref()).await?;
        let lfm = id == super::catalog::InstallDefinition::LfmAudio.artifact_id();
        let validation = if lfm {
            Validation::LfmPrepared
        } else {
            Validation::RequiredFiles(files.iter().map(|(_, dest)| dest.to_string()).collect())
        };
        let before_commit = self.installation_guard(install, id, &validation);
        let prepare_cancel = cancel.clone();
        source
            .install_prepared_guarded(
                install,
                "tts",
                id,
                plan,
                cancel,
                Some(progress_callback(self.app_handle.clone())),
                if lfm { &["runner"] } else { &[] },
                move |stage| {
                    if lfm {
                        super::lfm::materialize_stage(stage, prepare_cancel)?;
                    }
                    validation.check(stage)
                },
                before_commit,
            )
            .await
            .map(|_| ())
    }

    pub(super) async fn download_hf_snapshot(
        &self,
        repo: &str,
        install: &Path,
        id: &str,
        layout: SnapshotLayout,
        validation: Validation,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<(), String> {
        let source = HfSource::managed(crate::speech_analysis::hugging_face_token_for_runtime())?;
        let mut files = source.files(repo, cancel.as_ref(), |_| true).await?;
        if matches!(layout, SnapshotLayout::RepositorySubdirectory) {
            let dirname = repo.rsplit('/').next().ok_or("Invalid model repository.")?;
            for file in &mut files {
                file.relative = format!("{dirname}/{}", file.relative);
            }
        }
        // A model and its required tokenizer sidecar activate as one generation.
        if id == "mlx_kugel:kugel-audio-7b" {
            let sidecars = selected_files(
                &source,
                super::KUGEL_AUDIO_TOKENIZER_HF_REPO_ID,
                super::KUGEL_AUDIO_TOKENIZER_HF_FILES,
                cancel.as_ref(),
            )
            .await?;
            for sidecar in sidecars {
                files.retain(|f| f.relative != sidecar.relative);
                files.push(sidecar);
            }
        }
        let before_commit = self.installation_guard(install, id, &validation);
        source
            .install_guarded(
                install,
                "tts",
                id,
                files,
                cancel,
                Some(progress_callback(self.app_handle.clone())),
                move |stage| validation.check(stage),
                before_commit,
            )
            .await
            .map(|_| ())
    }
}

pub(super) async fn selected_files(
    source: &HfSource,
    repo: &str,
    wanted: &[(&str, &str)],
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Vec<HfInstallFile>, String> {
    if wanted.is_empty() {
        return Err("No model files are configured.".into());
    }
    let available = source
        .files(repo, cancel, |path| {
            wanted.iter().any(|(src, _)| *src == path)
        })
        .await?;
    wanted
        .iter()
        .map(|(src, dest)| {
            let mut file = available
                .iter()
                .find(|f| f.relative == *src)
                .ok_or_else(|| {
                    format!("Required model file is missing from the publisher manifest: {src}")
                })?
                .clone();
            file.relative = dest.to_string();
            Ok(file)
        })
        .collect()
}
