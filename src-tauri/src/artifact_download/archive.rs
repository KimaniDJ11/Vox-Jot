//! Shared archive preparation. Payload validation and the receipt commit occur
//! only after publisher verification; all IO stays on preparation workers.
use super::{hf::HfSource, FileDownloadOptions, ProgressCallback};
use crate::artifact_install::{DirectoryInstall, InstallReceipt, VerifiedSource};
use std::{
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, Arc},
};

#[derive(Clone, Copy)]
pub(crate) enum Contents {
    RegularFiles,
    RelocatableRuntime,
}

pub(crate) struct ArchiveInstall {
    pub domain: String,
    pub id: String,
    pub target: PathBuf,
    pub downloads: PathBuf,
    pub source: VerifiedSource,
    pub checksum: Option<VerifiedSource>,
    pub local_archive: Option<PathBuf>,
    pub token: Option<String>,
    pub cancel: Option<Arc<AtomicBool>>,
    pub progress: Option<ProgressCallback>,
    pub contents: Contents,
}

/// Resolve both files from the same immutable publisher revision. A sidecar
/// checksum is checked against the publisher digest, never used as its own trust.
pub(crate) async fn hf_sources(
    repo: &str,
    archive: &str,
    checksum: &str,
    token: Option<String>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<(VerifiedSource, VerifiedSource), String> {
    let source = HfSource::managed(token)?;
    let files = source
        .files(repo, cancel, |path| path == archive || path == checksum)
        .await?;
    let find = |name: &str| {
        files
            .iter()
            .find(|f| f.relative == name)
            .map(|f| f.source.clone())
            .ok_or_else(|| format!("The publisher manifest is missing {name}."))
    };
    let checksum = find(checksum)?;
    if checksum.bytes > 64 * 1024 {
        return Err("Runtime checksum exceeds its size limit.".into());
    }
    let archive = find(archive)?;
    if archive.sha256().is_none() {
        return Err("The runtime publisher did not provide SHA-256.".into());
    }
    Ok((archive, checksum))
}

pub(crate) async fn install(
    options: ArchiveInstall,
    validate: impl FnOnce(&Path) -> Result<(), String> + Send + 'static,
) -> Result<InstallReceipt, String> {
    install_guarded(options, validate, || Ok(())).await
}

pub(crate) async fn install_guarded<
    G: crate::artifact_install::ActivationGuard + Send + 'static,
>(
    options: ArchiveInstall,
    validate: impl FnOnce(&Path) -> Result<(), String> + Send + 'static,
    before_commit: impl FnOnce() -> Result<G, String> + Send + 'static,
) -> Result<InstallReceipt, String> {
    let mut scope = super::DownloadScope::new(options.cancel.clone());
    let flag = scope.flag();
    let result = async {
        let task_target = options.target.clone();
        let task_id = options.id.clone();
        let task_flag = flag.clone();
        let mut tx = super::spawn_preparation(Some(flag.clone()), move || {
            DirectoryInstall::begin(&task_target, &task_id, Some(task_flag))
        })
        .await
        .map_err(|e| format!("Cannot prepare archive installation: {e}"))??;
        if options.source.sha256().is_none() {
            return Err("Archive installation requires publisher SHA-256.".into());
        }
        let archive = cached_file(
            &options,
            &options.source,
            options.local_archive.as_deref(),
            &flag,
        )
        .await?;
        if let Some(checksum) = &options.checksum {
            if checksum.bytes > 64 * 1024 {
                return Err("Runtime checksum exceeds its size limit.".into());
            }
            let path = cached_file(&options, checksum, None, &flag).await?;
            let text = tokio::fs::read_to_string(path)
                .await
                .map_err(|e| e.to_string())?;
            let expected = text.split_whitespace().next().unwrap_or_default();
            if !options
                .source
                .sha256()
                .is_some_and(|sha| sha.eq_ignore_ascii_case(expected))
            {
                return Err(
                    "Published runtime checksum does not match the pinned publisher manifest."
                        .into(),
                );
            }
        }
        tx.check_cancelled()?;
        emit(&options, "installing", options.source.bytes);
        let source = options.source.clone();
        let mut sources = vec![source.clone()];
        sources.extend(options.checksum.clone());
        let contents = options.contents;
        let receipt = super::spawn_preparation(Some(flag.clone()), move || {
            match contents {
                Contents::RegularFiles => crate::artifact_install::extract_verified_archive(
                    &archive,
                    tx.stage(),
                    &source,
                    Some(&flag),
                )?,
                Contents::RelocatableRuntime => tx.extract_runtime_archive(&archive, &source)?,
            }
            tx.activate_guarded(sources, validate, before_commit)
        })
        .await
        .map_err(|e| format!("Archive activation worker failed: {e}"))??;
        // Cancellation after commit cannot turn an installed generation into a
        // failed event or cause an automatic rollback of a successful write.
        emit(&options, "complete", options.source.bytes);
        Ok(receipt)
    }
    .await;
    scope.finish();
    result
}

fn emit(options: &ArchiveInstall, phase: &str, bytes: u64) {
    if let Some(emit) = &options.progress {
        emit(super::progress(
            &options.domain,
            &options.id,
            phase,
            None,
            None,
            None,
            bytes,
            options.source.bytes,
            None,
        ));
    }
}

async fn verified(
    path: &Path,
    source: &VerifiedSource,
    flag: &Arc<AtomicBool>,
) -> Result<bool, String> {
    let path = path.to_path_buf();
    let source = source.clone();
    let flag = flag.clone();
    super::spawn_preparation(Some(flag.clone()), move || {
        crate::artifact_install::verify_file(&path, &source, Some(&flag)).is_ok()
    })
    .await
    .map_err(|e| format!("Archive verification worker failed: {e}"))
}

async fn cached_file(
    options: &ArchiveInstall,
    source: &VerifiedSource,
    local: Option<&Path>,
    flag: &Arc<AtomicBool>,
) -> Result<PathBuf, String> {
    super::ensure_download_not_cancelled(Some(flag))?;
    if let Some(path) = local {
        if verified(path, source, flag).await? {
            return Ok(path.to_path_buf());
        }
    }
    let url = reqwest::Url::parse(&source.url).map_err(|_| "Invalid verified archive URL.")?;
    let name = url
        .path_segments()
        .and_then(Iterator::last)
        .filter(|name| !name.is_empty())
        .ok_or("Archive URL has no filename.")?;
    super::hf::validate_relative(name)?;
    let path = options
        .downloads
        .join(format!("{}-{name}", source.cache_key()));
    if !verified(&path, source, flag).await? {
        let emit = options.progress.clone();
        super::download_file(FileDownloadOptions {
            domain: options.domain.clone(),
            artifact_id: options.id.clone(),
            url: source.url.clone(),
            partial_path: path.with_file_name(format!("{}-{name}.partial", source.cache_key())),
            final_path: path.clone(),
            expected_sha256: source.sha256().map(str::to_string),
            expected_size: Some(source.bytes),
            authorization: super::DownloadAuthorization::hugging_face(options.token.clone()),
            cancel_flag: Some(flag.clone()),
            progress: Some(Arc::new(move |mut p| {
                if p.phase == "complete" {
                    p.phase = "installing".into();
                }
                if let Some(emit) = &emit {
                    emit(p);
                }
            })),
        })
        .await?;
        // Git checksum sidecars need Git framing verification too, not only size.
        let task_path = path.clone();
        let task_source = source.clone();
        let task_flag = flag.clone();
        super::spawn_preparation(Some(flag.clone()), move || {
            crate::artifact_install::verify_file(&task_path, &task_source, Some(&task_flag))
        })
        .await
        .map_err(|e| e.to_string())??;
    }
    Ok(path)
}

#[cfg(test)]
mod tests;
