//! One pinned, digest-verified Hugging Face installation path for models and
//! dependency files. Catalogs decide which files; this module owns their transfer.
use super::{
    cancellable, default_hf_file_filter, encode_hf_path, progress, FileDownloadOptions,
    ProgressCallback,
};
use crate::artifact_install::{DirectoryInstall, PublisherDigest, VerifiedSource};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    path::Path,
    sync::{atomic::AtomicBool, Arc},
};

#[derive(Clone)]
pub(crate) struct HfSource {
    pub(super) client: reqwest::Client,
    pub(super) origin: String,
    pub(super) token: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct HfInstallFile {
    pub relative: String,
    pub source: VerifiedSource,
}

#[derive(Deserialize)]
struct Lfs {
    sha256: String,
    size: u64,
}
#[derive(Deserialize)]
struct Sibling {
    rfilename: String,
    size: Option<u64>,
    #[serde(rename = "blobId")]
    blob_id: Option<String>,
    lfs: Option<Lfs>,
}
#[derive(Deserialize)]
struct Manifest {
    sha: String,
    siblings: Vec<Sibling>,
}

impl HfSource {
    #[cfg(test)]
    pub(crate) fn fixture(origin: String) -> Self {
        Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(4))
                .build()
                .unwrap(),
            origin,
            token: Some("test-only-token".into()),
        }
    }

    pub(crate) fn managed(token: Option<String>) -> Result<Self, String> {
        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(1800))
                .build()
                .map_err(|_| "Cannot prepare model download transport.")?,
            origin: "https://huggingface.co".into(),
            token,
        })
    }

    pub(crate) async fn files(
        &self,
        repo: &str,
        cancel: Option<&Arc<AtomicBool>>,
        filter: impl Fn(&str) -> bool,
    ) -> Result<Vec<HfInstallFile>, String> {
        if repo.split('/').count() != 2
            || repo.split('/').any(|part| {
                part.is_empty()
                    || !part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                    || part == "."
                    || part == ".."
            })
        {
            return Err("Invalid Hugging Face repository ID.".into());
        }
        let mut request = self
            .client
            .get(format!("{}/api/models/{repo}?blobs=true", self.origin));
        if let Some(token) = &self.token {
            request = request.bearer_auth(token);
        }
        let mut response = cancellable(cancel, request.send())
            .await?
            .map_err(|_| "Cannot fetch the model publisher manifest.")?;
        match response.status().as_u16() {
            401 | 403 => return Err(format!("{repo} requires access. Accept its Hugging Face terms and save a read token in Vox Jot, then retry.")),
            _ if !response.status().is_success() => return Err(format!("Cannot fetch {repo}: HTTP {}.", response.status())),
            _ => {},
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = cancellable(cancel, response.chunk())
            .await?
            .map_err(|_| "Cannot read the model publisher manifest.")?
        {
            if bytes.len() + chunk.len() > 32 * 1024 * 1024 {
                return Err("Model manifest exceeds the supported size.".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        let manifest: Manifest =
            serde_json::from_slice(&bytes).map_err(|_| "Invalid model publisher manifest.")?;
        if manifest.sha.len() != 40 || !manifest.sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("The model publisher did not provide an immutable revision.".into());
        }
        let mut paths = HashSet::new();
        let mut files = Vec::new();
        for file in manifest.siblings {
            if !default_hf_file_filter(&file.rfilename) || !filter(&file.rfilename) {
                continue;
            }
            validate_relative(&file.rfilename)?;
            if !paths.insert(file.rfilename.to_lowercase()) {
                return Err("The model manifest contains duplicate file paths.".into());
            }
            let url = format!(
                "{}/{repo}/resolve/{}/{}",
                self.origin,
                manifest.sha,
                encode_hf_path(&file.rfilename)
            );
            let source = if let Some(lfs) = file.lfs {
                VerifiedSource::new(url, lfs.sha256, lfs.size)?
            } else {
                let oid = file
                    .blob_id
                    .filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                    .ok_or("A model file is missing its publisher Git object digest.")?;
                VerifiedSource {
                    url,
                    digest: PublisherDigest::GitBlobSha1(oid.to_ascii_lowercase()),
                    bytes: file
                        .size
                        .ok_or("A model file is missing its publisher size.")?,
                }
            };
            files.push(HfInstallFile {
                relative: file.rfilename,
                source,
            });
        }
        if files.is_empty() {
            return Err(format!("No downloadable files in {repo}."));
        }
        files.sort_by(|a, b| a.relative.cmp(&b.relative));
        Ok(files)
    }

    pub(crate) async fn install(
        &self,
        target: &Path,
        domain: &str,
        id: &str,
        files: Vec<HfInstallFile>,
        cancel: Option<Arc<AtomicBool>>,
        callback: Option<ProgressCallback>,
        validate: impl FnOnce(&Path) -> Result<(), String> + Send + 'static,
    ) -> Result<crate::artifact_install::InstallReceipt, String> {
        self.install_guarded(
            target,
            domain,
            id,
            files,
            cancel,
            callback,
            validate,
            || Ok(()),
        )
        .await
    }

    pub(crate) async fn install_guarded<
        G: crate::artifact_install::ActivationGuard + Send + 'static,
    >(
        &self,
        target: &Path,
        domain: &str,
        id: &str,
        files: Vec<HfInstallFile>,
        cancel: Option<Arc<AtomicBool>>,
        callback: Option<ProgressCallback>,
        validate: impl FnOnce(&Path) -> Result<(), String> + Send + 'static,
        before_commit: impl FnOnce() -> Result<G, String> + Send + 'static,
    ) -> Result<crate::artifact_install::InstallReceipt, String> {
        self.install_prepared_guarded(
            target,
            domain,
            id,
            files,
            cancel,
            callback,
            &[],
            validate,
            before_commit,
        )
        .await
    }

    pub(crate) async fn install_prepared_guarded<
        G: crate::artifact_install::ActivationGuard + Send + 'static,
    >(
        &self,
        target: &Path,
        domain: &str,
        id: &str,
        files: Vec<HfInstallFile>,
        cancel: Option<Arc<AtomicBool>>,
        callback: Option<ProgressCallback>,
        derived_roots: &'static [&'static str],
        validate: impl FnOnce(&Path) -> Result<(), String> + Send + 'static,
        before_commit: impl FnOnce() -> Result<G, String> + Send + 'static,
    ) -> Result<crate::artifact_install::InstallReceipt, String> {
        let mut scope = crate::artifact_download::DownloadScope::new(cancel);
        let cancel = Some(scope.flag());
        let result = async {
            let mut names = HashSet::new();
            for file in &files {
                validate_relative(&file.relative)?;
                if !names.insert(file.relative.to_lowercase()) {
                    return Err("Install plan contains duplicate destination paths.".into());
                }
            }
            for derived in derived_roots {
                validate_relative(derived)?;
                if files.iter().any(|file| {
                    file.relative == *derived || file.relative.starts_with(&format!("{derived}/"))
                }) {
                    return Err("Derived preparation overlaps a publisher file.".into());
                }
            }
            let recipe = hex::encode(Sha256::digest(
                serde_json::to_vec(
                    &files
                        .iter()
                        .map(|f| (&f.relative, &f.source))
                        .collect::<Vec<_>>(),
                )
                .map_err(|e| e.to_string())?,
            ));
            let recipe = if derived_roots.is_empty() {
                recipe
            } else {
                hex::encode(Sha256::digest(
                    serde_json::to_vec(&(recipe, derived_roots)).map_err(|e| e.to_string())?,
                ))
            };
            let target = target.to_path_buf();
            let task_target = target.clone();
            let task_id = id.to_string();
            let task_cancel = cancel.clone();
            let install = super::spawn_preparation(cancel.clone(), move || {
                DirectoryInstall::resume(&task_target, &task_id, task_cancel, &recipe)
            })
            .await
            .map_err(|e| format!("Cannot prepare installation: {e}"))??;
            let total = files
                .iter()
                .try_fold(0_u64, |sum, file| sum.checked_add(file.source.bytes))
                .ok_or("Model manifest total size is invalid.")?;
            let count = files.len();
            let mut downloaded = 0;
            for (index, file) in files.iter().enumerate() {
                install.check_cancelled()?;
                let output = super::safe_join(install.stage(), &file.relative)?;
                let task_path = output.clone();
                let task_source = file.source.clone();
                let task_cancel = cancel.clone();
                let already_verified = super::spawn_preparation(cancel.clone(), move || {
                    crate::artifact_install::verify_file(
                        &task_path,
                        &task_source,
                        task_cancel.as_ref(),
                    )
                    .is_ok()
                })
                .await
                .map_err(|e| e.to_string())?;
                if !already_verified {
                    let partial = install
                        .stage()
                        .join(".vox-jot-partials")
                        .join(file.source.cache_key());
                    let base = downloaded;
                    let event_callback = callback.clone();
                    let event_domain = domain.to_string();
                    let event_id = id.to_string();
                    let event_file = file.relative.clone();
                    let progress: ProgressCallback = Arc::new(move |p| {
                        if let Some(emit) = &event_callback {
                            emit(super::progress(
                                &event_domain,
                                &event_id,
                                "downloading",
                                Some(&event_file),
                                Some(index + 1),
                                Some(count),
                                base + p.downloaded_bytes,
                                total,
                                None,
                            ));
                        }
                    });
                    super::download_file(FileDownloadOptions {
                        domain: domain.to_string(),
                        artifact_id: id.to_string(),
                        url: file.source.url.clone(),
                        partial_path: partial,
                        final_path: output.clone(),
                        expected_sha256: file.source.sha256().map(str::to_string),
                        expected_size: Some(file.source.bytes),
                        authorization: super::DownloadAuthorization::for_origin(
                            &self.origin,
                            self.token.clone(),
                        ),
                        cancel_flag: cancel.clone(),
                        progress: Some(progress),
                    })
                    .await?;
                    let task_path = output.clone();
                    let task_source = file.source.clone();
                    let task_cancel = cancel.clone();
                    let verified = super::spawn_preparation(cancel.clone(), move || {
                        crate::artifact_install::verify_file(
                            &task_path,
                            &task_source,
                            task_cancel.as_ref(),
                        )
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                    if let Err(error) = verified {
                        let _ = tokio::fs::remove_file(output).await;
                        return Err(error);
                    }
                }
                downloaded += file.source.bytes;
                if let Some(emit) = &callback {
                    emit(progress(
                        domain,
                        id,
                        "downloading",
                        Some(&file.relative),
                        Some(index + 1),
                        Some(count),
                        downloaded,
                        total,
                        None,
                    ));
                }
            }
            install.check_cancelled()?;
            if let Some(emit) = &callback {
                emit(progress(
                    domain,
                    id,
                    "installing",
                    None,
                    Some(count),
                    Some(count),
                    downloaded,
                    total,
                    None,
                ));
            }
            let sources = files.iter().map(|f| f.source.clone()).collect();
            let verify_cancel = cancel.clone();
            let receipt = super::spawn_preparation(cancel.clone(), move || {
                let partials = install.stage().join(".vox-jot-partials");
                if partials.exists() {
                    fs::remove_dir_all(partials).map_err(|e| e.to_string())?;
                }
                install.activate_guarded(
                    sources,
                    |stage| {
                        let expected: HashSet<_> =
                            files.iter().map(|file| file.relative.as_str()).collect();
                        discard_derived(stage, derived_roots)?;
                        verify_tree(stage, stage, &expected)?;
                        for file in files {
                            crate::artifact_install::verify_file(
                                &stage.join(file.relative),
                                &file.source,
                                verify_cancel.as_ref(),
                            )?;
                        }
                        validate(stage)
                    },
                    before_commit,
                )
            })
            .await
            .map_err(|e| format!("Model activation worker failed: {e}"))??;
            if let Some(emit) = &callback {
                emit(progress(
                    domain,
                    id,
                    "complete",
                    None,
                    Some(count),
                    Some(count),
                    downloaded,
                    total,
                    None,
                ));
            }
            Ok(receipt)
        }
        .await;
        scope.finish();
        result
    }
}

pub(crate) fn validate_relative(path: &str) -> Result<(), String> {
    super::safe_join(Path::new("payload"), path)?;
    if path.split('/').count() > 64
        || path.split('/').any(|p| {
            p.starts_with(".vox-jot-")
                || p == "__MACOSX"
                || p.starts_with("._")
                || !crate::artifact_install::portable_component(p)
        })
    {
        return Err("Model manifest contains an unsafe or reserved destination.".into());
    }
    Ok(())
}

/// A recipe may derive extra runtime files only after publisher verification.
/// Retrying that recipe clears exactly its declared outputs in private staging,
/// retaining all digest-verified downloads and still rejecting other extras.
fn discard_derived(stage: &Path, roots: &[&str]) -> Result<(), String> {
    for relative in roots {
        let path = super::safe_join(stage, relative)?;
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
            Ok(metadata) if metadata.is_dir() => {
                fs::remove_dir_all(path).map_err(|e| e.to_string())?
            }
            Ok(metadata) if metadata.is_file() => {
                fs::remove_file(path).map_err(|e| e.to_string())?
            }
            Ok(_) => return Err("Derived download staging contains a link or special file.".into()),
        }
    }
    Ok(())
}

fn verify_tree(root: &Path, current: &Path, expected: &HashSet<&str>) -> Result<(), String> {
    for entry in fs::read_dir(current).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        if kind.is_dir() {
            verify_tree(root, &entry.path(), expected)?;
        } else {
            let path = entry.path();
            let relative = path
                .strip_prefix(root)
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .replace('\\', "/");
            if !kind.is_file() || !expected.contains(relative.as_str()) {
                return Err("Download staging contains an unexpected file or link; prior installation preserved.".into());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
