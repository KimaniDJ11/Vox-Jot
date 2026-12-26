//! Explicit local snapshots share the same receipt/atomic activation owner as
//! publisher downloads. Nothing here runs during capture or inference.
use super::{ActivationGuard, DirectoryInstall, ImportedFile, InstallReceipt, LocalImport};
use crate::artifact_download::{ensure_download_not_cancelled, progress, ProgressCallback};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, File, Metadata, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, Arc},
};

pub(crate) struct LocalInstall {
    pub domain: String,
    pub id: String,
    pub source: PathBuf,
    pub target: PathBuf,
    pub replace_existing: bool,
    pub cancel: Arc<AtomicBool>,
    pub progress: Option<ProgressCallback>,
}
struct PlannedFile {
    relative: String,
    source: PathBuf,
    resolved: PathBuf,
    metadata: Metadata,
}

pub(crate) fn import_directory<G: ActivationGuard>(
    options: LocalInstall,
    validate: impl FnOnce(&Path) -> Result<(), String>,
    before_commit: impl FnOnce() -> Result<G, String>,
) -> Result<InstallReceipt, String> {
    let check = || ensure_download_not_cancelled(Some(&options.cancel));
    check()?;
    let root = options
        .source
        .canonicalize()
        .map_err(|_| "The selected model folder is unavailable.")?;
    if !root.is_dir() {
        return Err("Pick the folder containing the model files.".into());
    }
    let target_parent = options
        .target
        .parent()
        .ok_or("Invalid model destination.")?;
    fs::create_dir_all(target_parent).map_err(|e| e.to_string())?;
    let target = target_parent
        .canonicalize()
        .map_err(|e| e.to_string())?
        .join(
            options
                .target
                .file_name()
                .ok_or("Invalid model destination.")?,
        );
    if target.starts_with(&root) && target != root {
        return Err("The selected source contains the installation destination. Pick the model folder itself.".into());
    }
    let mut plan = Vec::new();
    plan_tree(&root, &root, 0, &options.cancel, &mut plan)?;
    plan.sort_by(|a, b| a.relative.cmp(&b.relative));
    let mut paths = HashSet::new();
    let total = plan.iter().try_fold(0_u64, |sum, file| {
        if !paths.insert(file.relative.to_lowercase()) {
            return Err("Local model paths collide on a supported filesystem.");
        }
        sum.checked_add(file.metadata.len())
            .ok_or("Local model size overflow.")
    })?;
    if plan.is_empty() || total == 0 {
        return Err("The selected model folder contains no usable files.".into());
    }
    let install = DirectoryInstall::begin(&target, &options.id, Some(options.cancel.clone()))?;
    if !options.replace_existing && fs::symlink_metadata(&target).is_ok() {
        return Err("This OCR model is already installed. Choose Replace from folder and confirm the replacement.".into());
    }
    let mut copied = 0_u64;
    let mut manifest = Vec::with_capacity(plan.len());
    let mut buffer = vec![0; 256 * 1024];
    for file in &plan {
        check()?;
        let mut input = open_source(file)?;
        let destination = install.stage().join(&file.relative);
        fs::create_dir_all(destination.parent().ok_or("Invalid imported model file.")?)
            .map_err(|e| e.to_string())?;
        let mut output = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(destination)
            .map_err(|e| e.to_string())?;
        let mut hash = Sha256::new();
        let mut bytes = 0_u64;
        loop {
            check()?;
            let n = input
                .read(&mut buffer)
                .map_err(|e| format!("Cannot read local model file: {e}"))?;
            if n == 0 {
                break;
            }
            bytes = bytes
                .checked_add(n as u64)
                .ok_or("Local model size overflow.")?;
            if bytes > file.metadata.len() {
                return Err("The selected model changed during import; the prior installation was preserved.".into());
            }
            output
                .write_all(&buffer[..n])
                .map_err(|e| format!("Cannot copy local model file: {e}"))?;
            hash.update(&buffer[..n]);
            copied += n as u64;
            if let Some(emit) = &options.progress {
                emit(progress(
                    &options.domain,
                    &options.id,
                    "importing",
                    Some(&file.relative),
                    None,
                    Some(plan.len()),
                    copied,
                    total,
                    None,
                ));
            }
        }
        if bytes != file.metadata.len()
            || !same_file(
                &file.metadata,
                &input.metadata().map_err(|e| e.to_string())?,
            )
        {
            return Err(
                "The selected model changed during import; the prior installation was preserved."
                    .into(),
            );
        }
        manifest.push(ImportedFile {
            path: file.relative.clone(),
            sha256: hex::encode(hash.finalize()),
            bytes,
        });
    }
    // Detect renamed/replaced files and changed link targets after copying. The
    // activated payload is an independent snapshot, never a live external link.
    for file in &plan {
        check()?;
        let _ = open_source(file)?;
    }
    if let Some(emit) = &options.progress {
        emit(progress(
            &options.domain,
            &options.id,
            "installing",
            None,
            Some(plan.len()),
            Some(plan.len()),
            copied,
            total,
            None,
        ));
    }
    let source = LocalImport {
        source_dir: root,
        files: manifest,
    };
    install.activate_import(source, validate, before_commit)
}

fn plan_tree(
    root: &Path,
    dir: &Path,
    depth: usize,
    cancel: &Arc<AtomicBool>,
    plan: &mut Vec<PlannedFile>,
) -> Result<(), String> {
    if depth > 32 {
        return Err("The selected model directory is too deeply nested.".into());
    }
    for entry in fs::read_dir(dir).map_err(|e| format!("Cannot read model folder: {e}"))? {
        ensure_download_not_cancelled(Some(cancel))?;
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or("Model filenames must be valid Unicode.")?;
        if name.starts_with('.') || matches!(name, "__MACOSX" | "__pycache__") {
            continue;
        }
        let path = entry.path();
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        if kind.is_dir() {
            plan_tree(root, &path, depth + 1, cancel, plan)?;
            continue;
        }
        let resolved = if kind.is_symlink() {
            let resolved = path
                .canonicalize()
                .map_err(|_| "The model contains a broken or cyclic file link.")?;
            if !resolved.starts_with(root) && !hf_blob_link(root, &resolved) {
                return Err("The model contains a link outside its selected folder or Hugging Face snapshot. Import a complete model folder.".into());
            }
            resolved
        } else if kind.is_file() {
            path.clone()
        } else {
            return Err(
                "Model imports may contain only regular files and supported file links.".into(),
            );
        };
        let metadata = fs::symlink_metadata(&resolved).map_err(|e| e.to_string())?;
        if !metadata.is_file() {
            return Err("Model directory links and special files cannot be imported.".into());
        }
        let relative = path
            .strip_prefix(root)
            .map_err(|_| "Model path escapes its selected folder.")?
            .to_str()
            .ok_or("Invalid model filename.")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        crate::artifact_download::hf::validate_relative(&relative)?;
        if plan.len() >= 100_000 {
            return Err("The selected model contains too many files.".into());
        }
        plan.push(PlannedFile {
            relative,
            source: path,
            resolved,
            metadata,
        });
    }
    Ok(())
}
fn hf_blob_link(root: &Path, resolved: &Path) -> bool {
    let Some(snapshots) = root
        .parent()
        .filter(|p| p.file_name().is_some_and(|n| n == "snapshots"))
    else {
        return false;
    };
    let revision = root
        .file_name()
        .and_then(|p| p.to_str())
        .unwrap_or_default();
    if revision.len() != 40 || !revision.bytes().all(|c| c.is_ascii_hexdigit()) {
        return false;
    }
    let Some(repo) = snapshots.parent() else {
        return false;
    };
    let blobs = repo.join("blobs");
    resolved.parent() == Some(blobs.as_path())
        && resolved
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| matches!(n.len(), 40 | 64) && n.bytes().all(|c| c.is_ascii_hexdigit()))
}
fn open_source(file: &PlannedFile) -> Result<File, String> {
    if file.source.canonicalize().ok().as_ref() != Some(&file.resolved) {
        return Err("The selected model changed during import.".into());
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let input = options
        .open(&file.resolved)
        .map_err(|e| format!("Cannot open model source: {e}"))?;
    let metadata = input.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || !same_file(&file.metadata, &metadata) {
        return Err("The selected model changed during import.".into());
    }
    Ok(input)
}
fn same_file(a: &Metadata, b: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if a.dev() != b.dev() || a.ino() != b.ino() {
            return false;
        }
    }
    a.len() == b.len() && a.modified().ok() == b.modified().ok()
}

pub(super) fn verify_snapshot(
    root: &Path,
    source: &LocalImport,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<(), String> {
    if !source.source_dir.is_absolute() || source.files.is_empty() {
        return Err("Invalid local snapshot provenance.".into());
    }
    let mut seen = HashSet::new();
    for file in &source.files {
        crate::artifact_download::hf::validate_relative(&file.path)?;
        if !seen.insert(file.path.to_lowercase())
            || file.sha256.len() != 64
            || !file.sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("Invalid local snapshot manifest.".into());
        }
    }
    verify_paths(root, root, &seen)?;
    for file in &source.files {
        let path = root.join(&file.path);
        super::reject_link(&path)?;
        let mut input = File::open(path).map_err(|e| e.to_string())?;
        let metadata = input.metadata().map_err(|e| e.to_string())?;
        if !metadata.is_file() || metadata.len() != file.bytes {
            return Err("Imported snapshot size changed before activation.".into());
        }
        let mut digest = Sha256::new();
        let mut buffer = vec![0; 256 * 1024];
        loop {
            ensure_download_not_cancelled(cancel)?;
            let n = input.read(&mut buffer).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            digest.update(&buffer[..n]);
        }
        if hex::encode(digest.finalize()) != file.sha256 {
            return Err("Imported snapshot digest changed before activation.".into());
        }
    }
    Ok(())
}
fn verify_paths(root: &Path, dir: &Path, expected: &HashSet<String>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        if kind.is_dir() {
            verify_paths(root, &path, expected)?;
        } else if !kind.is_file()
            || !expected.contains(
                &path
                    .strip_prefix(root)
                    .map_err(|e| e.to_string())?
                    .to_string_lossy()
                    .replace(std::path::MAIN_SEPARATOR, "/")
                    .to_lowercase(),
            )
        {
            return Err("Unexpected file in imported snapshot.".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
