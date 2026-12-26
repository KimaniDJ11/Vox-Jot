//! Installation transactions. All filesystem work here belongs to background
//! preparation, never recording, inference or a readiness poll.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, Arc},
};

pub(crate) const RECEIPT_FILE: &str = ".vox-jot-install.json";

/// Keep local snapshots, publisher plans and archives from addressing Windows
/// device names or aliases when the same artifact is used on another platform.
pub(crate) fn portable_component(name: &str) -> bool {
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name
            .chars()
            .any(|c| c.is_control() || ['<', '>', '"', '|', '?', '*', '\\', ':'].contains(&c))
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return false;
    }
    if let Some(digit) = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
    {
        if matches!(
            digit,
            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
        ) {
            return false;
        }
    }
    true
}

mod archive;
pub(crate) use archive::extract_verified_archive;
pub(crate) mod local;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PublisherDigest {
    Sha256(String),
    GitBlobSha1(String),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct VerifiedSource {
    pub url: String,
    pub digest: PublisherDigest,
    pub bytes: u64,
}

impl VerifiedSource {
    pub(crate) fn new(url: String, sha256: String, bytes: u64) -> Result<Self, String> {
        if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) || bytes == 0 {
            return Err("The publisher did not provide a valid SHA-256 and file size.".into());
        }
        let mut source = reqwest::Url::parse(&url).map_err(|_| "Invalid artifact source URL.")?;
        if !source.username().is_empty() || source.password().is_some() {
            return Err("Artifact source URLs must not contain credentials.".into());
        }
        source.set_query(None);
        source.set_fragment(None);
        Ok(Self {
            url: source.to_string(),
            digest: PublisherDigest::Sha256(sha256.to_ascii_lowercase()),
            bytes,
        })
    }

    pub(crate) fn sha256(&self) -> Option<&str> {
        match &self.digest {
            PublisherDigest::Sha256(value) => Some(value),
            _ => None,
        }
    }

    pub(crate) fn cache_key(&self) -> &str {
        match &self.digest {
            PublisherDigest::Sha256(value) | PublisherDigest::GitBlobSha1(value) => value,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct InstallReceipt {
    pub schema: u32,
    pub artifact_id: String,
    pub generation: String,
    pub sources: Vec<VerifiedSource>,
    /// User-selected bytes are a local snapshot, never publisher verification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_import: Option<LocalImport>,
    pub files: u64,
    pub bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct LocalImport {
    pub source_dir: PathBuf,
    pub files: Vec<ImportedFile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ImportedFile {
    pub path: String,
    pub sha256: String,
    pub bytes: u64,
}

/// Acquired after verification/persistence, immediately before atomic replacement.
/// Dropping without `committed` must restore admission to the previous model.
pub(crate) trait ActivationGuard {
    fn committed(&mut self);
}
impl ActivationGuard for () {
    fn committed(&mut self) {}
}

#[derive(Serialize, Deserialize)]
struct Journal {
    generation: String,
}

/// An OS lock excludes duplicate installs, including a second app process. The
/// exact destination owns the lock; unrelated models never wait for each other.
pub(crate) struct DirectoryInstall {
    target: PathBuf,
    stage: PathBuf,
    previous: PathBuf,
    journal: PathBuf,
    _lock: DestinationReservation,
    artifact_id: String,
    generation: String,
    cancel: Option<Arc<AtomicBool>>,
    runtime_links: bool,
}

/// Reserve an existing artifact without recovering or staging a replacement.
/// Cold preparation of a derived runtime must exclude a whole-model installer
/// too; taking its child-directory lock alone would allow parent replacement.
pub(crate) fn reserve_existing_destination(
    target: &Path,
) -> Result<DestinationReservation, String> {
    require_mounted_volume(target)?;
    let parent = target
        .parent()
        .ok_or("Artifact destination needs a parent.")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let name = target.file_name().ok_or("Invalid artifact destination.")?;
    destination_lock(&parent, name)
}
fn destination_key(name: &std::ffi::OsStr) -> String {
    hex::encode(Sha256::digest(
        name.to_string_lossy().to_lowercase().as_bytes(),
    ))
}
/// Exclusive mutation reservations end with their native owner. An unrelated
/// fork/descriptor copy must not prolong a completed installer operation.
/// Process-inherited model-reader leases use their separate lifetime contract.
pub(crate) struct DestinationReservation {
    file: File,
}
impl Drop for DestinationReservation {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}
fn destination_lock(
    parent: &Path,
    name: &std::ffi::OsStr,
) -> Result<DestinationReservation, String> {
    let key = destination_key(name);
    let lock_path = parent.join(format!(".vox-jot-{key}.lock"));
    reject_link(&lock_path)?;
    let mut options = OpenOptions::new();
    options.create(true).read(true).write(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let lock = options
        .open(lock_path)
        .map_err(|e| format!("Cannot open installation lock: {e}"))?;
    lock.try_lock().map_err(|_| {
        "This installation is already being prepared by another operation.".to_string()
    })?;
    Ok(DestinationReservation { file: lock })
}

impl DirectoryInstall {
    pub(crate) fn begin(
        target: &Path,
        artifact_id: &str,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<Self, String> {
        Self::prepare(target, artifact_id, cancel, None)
    }

    pub(crate) fn resume(
        target: &Path,
        artifact_id: &str,
        cancel: Option<Arc<AtomicBool>>,
        recipe: &str,
    ) -> Result<Self, String> {
        Self::prepare(target, artifact_id, cancel, Some(recipe))
    }

    fn prepare(
        target: &Path,
        artifact_id: &str,
        cancel: Option<Arc<AtomicBool>>,
        recipe: Option<&str>,
    ) -> Result<Self, String> {
        crate::artifact_download::ensure_download_not_cancelled(cancel.as_ref())?;
        let parent = target
            .parent()
            .ok_or("Installation directory needs a parent.")?;
        require_mounted_volume(target)?;
        fs::create_dir_all(parent)
            .map_err(|e| format!("Cannot create installation parent: {e}"))?;
        let parent = parent
            .canonicalize()
            .map_err(|e| format!("Cannot resolve installation parent: {e}"))?;
        let name = target
            .file_name()
            .ok_or("Invalid installation directory.")?;
        let key = destination_key(name);
        let side = |suffix: &str| parent.join(format!(".vox-jot-{key}.{suffix}"));
        let lock = destination_lock(&parent, name)?;
        let mut install = Self {
            target: parent.join(name),
            stage: side("staging"),
            previous: side("previous"),
            journal: side("journal"),
            _lock: lock,
            artifact_id: artifact_id.to_string(),
            generation: uuid::Uuid::new_v4().to_string(),
            cancel,
            runtime_links: false,
        };
        install.recover()?;
        if fs::symlink_metadata(&install.target)
            .is_ok_and(|m| !m.is_dir() && !m.file_type().is_symlink())
        {
            return Err(
                "The installation destination is not a directory; existing data was preserved."
                    .into(),
            );
        }
        // Incomplete staging is never considered installed. Downloads keep
        // their resumable, digest-keyed partials outside the activation tree.
        let pending = side("pending");
        reject_link(&pending)?;
        let resume = recipe.is_some_and(|recipe| {
            fs::read_to_string(&pending)
                .ok()
                .and_then(|old| serde_json::from_str::<String>(&old).ok())
                .is_some_and(|old| old == recipe)
        });
        if !resume {
            remove_directory(&install.stage)?;
        }
        fs::create_dir_all(&install.stage)
            .map_err(|e| format!("Cannot create installation staging: {e}"))?;
        check_staging_paths(&install.stage)?;
        let pending_receipt = install.stage.join(RECEIPT_FILE);
        if pending_receipt.exists() {
            fs::remove_file(pending_receipt).map_err(|e| e.to_string())?;
        }
        if let Some(recipe) = recipe {
            write_json(&pending, &recipe)?;
            sync_parent(&pending)?;
        }
        Ok(install)
    }

    pub(crate) fn stage(&self) -> &Path {
        &self.stage
    }

    /// Runtime publishers may use relative Python/library links. Admit them
    /// only through the confined extractor, then revalidate them before commit.
    pub(crate) fn extract_runtime_archive(
        &mut self,
        path: &Path,
        source: &VerifiedSource,
    ) -> Result<(), String> {
        archive::extract_runtime_archive(path, &self.stage, source, self.cancel.as_ref())?;
        self.runtime_links = true;
        Ok(())
    }

    pub(crate) fn check_cancelled(&self) -> Result<(), String> {
        crate::artifact_download::ensure_download_not_cancelled(self.cancel.as_ref())
    }

    fn recover(&mut self) -> Result<(), String> {
        reject_link(&self.journal)?;
        if !self.journal.exists() {
            reject_link(&self.stage)?;
            if entry_exists(&self.previous) {
                return Err("An installation backup has no recovery journal; the existing files were preserved.".into());
            }
            return Ok(());
        }
        let journal: Journal = serde_json::from_reader(
            File::open(&self.journal)
                .map_err(|e| format!("Cannot read install recovery journal: {e}"))?,
        )
        .map_err(|e| format!("Invalid install recovery journal; files preserved: {e}"))?;
        let activated =
            read_receipt(&self.target).is_some_and(|r| r.generation == journal.generation);
        if activated {
            remove_prior_entry(&self.previous)?;
            remove_prior_entry(&self.stage)?;
        } else if entry_exists(&self.previous) {
            reject_link(&self.stage)?;
            if entry_exists(&self.target) {
                return Err(
                    "Installation recovery found conflicting directories; both were preserved."
                        .into(),
                );
            }
            fs::rename(&self.previous, &self.target)
                .map_err(|e| format!("Cannot recover the previous installation: {e}"))?;
        }
        // An exchange that did not happen leaves the old target in place.
        fs::remove_file(&self.journal)
            .map_err(|e| format!("Cannot finish installation recovery: {e}"))?;
        sync_parent(&self.target)?;
        Ok(())
    }

    /// The caller validates semantic requirements before this commit. Receipt,
    /// payload and identity become visible together. Cancellation after the
    /// activation point cannot turn an installed generation into a failure.
    pub(crate) fn activate(
        self,
        sources: Vec<VerifiedSource>,
        validate: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<InstallReceipt, String> {
        self.activate_guarded(sources, validate, || Ok(()))
    }

    pub(crate) fn activate_guarded<G: ActivationGuard>(
        self,
        sources: Vec<VerifiedSource>,
        validate: impl FnOnce(&Path) -> Result<(), String>,
        before_commit: impl FnOnce() -> Result<G, String>,
    ) -> Result<InstallReceipt, String> {
        self.activate_origin(sources, None, validate, before_commit, replace_directory)
    }

    pub(crate) fn activate_import<G: ActivationGuard>(
        self,
        source: LocalImport,
        validate: impl FnOnce(&Path) -> Result<(), String>,
        before_commit: impl FnOnce() -> Result<G, String>,
    ) -> Result<InstallReceipt, String> {
        self.activate_origin(
            Vec::new(),
            Some(source),
            validate,
            before_commit,
            replace_directory,
        )
    }

    /// Explicit user deletion holds the same destination reservation. A partial
    /// filesystem failure invalidates cached readers and remains a retryable error.
    pub(crate) fn remove_active<G: ActivationGuard>(
        self,
        before_delete: impl FnOnce() -> Result<G, String>,
    ) -> Result<(), String> {
        if !entry_exists(&self.target) {
            return Err("No installed model files were found to remove.".into());
        }
        let mut admission = before_delete()?;
        admission.committed();
        remove_prior_entry(&self.target)?;
        sync_parent(&self.target)
    }

    #[cfg(test)]
    fn activate_using(
        self,
        sources: Vec<VerifiedSource>,
        validate: impl FnOnce(&Path) -> Result<(), String>,
        replace: impl FnOnce(&Path, &Path, &Path) -> std::io::Result<()>,
    ) -> Result<InstallReceipt, String> {
        self.activate_origin(sources, None, validate, || Ok(()), replace)
    }

    fn activate_origin<G: ActivationGuard>(
        self,
        sources: Vec<VerifiedSource>,
        local_import: Option<LocalImport>,
        validate: impl FnOnce(&Path) -> Result<(), String>,
        before_commit: impl FnOnce() -> Result<G, String>,
        replace: impl FnOnce(&Path, &Path, &Path) -> std::io::Result<()>,
    ) -> Result<InstallReceipt, String> {
        self.check_cancelled()?;
        if sources.is_empty() == local_import.is_none() {
            return Err(
                "An installation requires exactly one publisher or local-snapshot origin.".into(),
            );
        }
        validate(&self.stage)?;
        if let Some(source) = &local_import {
            local::verify_snapshot(&self.stage, source, self.cancel.as_ref())?;
        }
        let (files, bytes) = inspect_payload(
            &self.stage,
            &self.stage,
            self.cancel.as_ref(),
            self.runtime_links,
        )?;
        if files == 0 {
            return Err("Installation produced no files.".into());
        }
        let receipt = InstallReceipt {
            schema: 1,
            artifact_id: self.artifact_id.clone(),
            generation: self.generation.clone(),
            sources,
            local_import,
            files,
            bytes,
        };
        write_json(&self.stage.join(RECEIPT_FILE), &receipt)?;
        sync_parent(&self.stage.join(RECEIPT_FILE))?;
        self.check_cancelled()?;
        write_json(
            &self.journal,
            &Journal {
                generation: self.generation.clone(),
            },
        )?;
        sync_parent(&self.journal)?;
        self.check_cancelled()?;

        let mut admission = before_commit()?;
        self.check_cancelled()?;
        let result = if entry_exists(&self.target) {
            replace(&self.stage, &self.target, &self.previous)
        } else {
            fs::rename(&self.stage, &self.target)
        };
        if let Err(error) = result {
            // On Windows, a failed second rename restores the old generation.
            // A failed rollback retains the journal and backup for restart.
            if entry_exists(&self.previous) && !entry_exists(&self.target) {
                fs::rename(&self.previous, &self.target).map_err(|rollback| format!("Installation failed ({error}); prior files retained for recovery ({rollback})."))?;
            }
            return Err(format!(
                "Cannot activate installation; previous files preserved: {error}"
            ));
        }
        admission.committed();
        // The new receipt is now authoritative. Cleanup is recoverable, never
        // allowed to report an already committed generation as a failed write.
        if let Err(error) = sync_parent(&self.target)
            .and_then(|()| remove_prior_entry(&self.stage))
            .and_then(|()| remove_prior_entry(&self.previous))
            .and_then(|()| fs::remove_file(&self.journal).map_err(|e| e.to_string()))
            .and_then(|()| sync_parent(&self.target))
        {
            log::warn!(
                "Installation committed; cleanup will resume at the next preparation: {error}"
            );
        }
        Ok(receipt)
    }
}

pub(crate) fn read_receipt(root: &Path) -> Option<InstallReceipt> {
    let receipt: InstallReceipt =
        serde_json::from_reader(File::open(root.join(RECEIPT_FILE)).ok()?).ok()?;
    let local_valid = receipt.local_import.as_ref().is_none_or(|source| {
        source.source_dir.is_absolute()
            && !source.files.is_empty()
            && source.files.len() as u64 == receipt.files
            && source
                .files
                .iter()
                .try_fold(0_u64, |total, file| total.checked_add(file.bytes))
                == Some(receipt.bytes)
            && source.files.iter().all(|file| {
                crate::artifact_download::hf::validate_relative(&file.path).is_ok()
                    && file.sha256.len() == 64
                    && file.sha256.bytes().all(|b| b.is_ascii_hexdigit())
            })
    });
    (receipt.schema == 1
        && local_valid
        && (receipt.sources.is_empty() != receipt.local_import.is_none()))
    .then_some(receipt)
}

/// Prepare confined executable permissions during runtime preparation.
/// Resolve confined aliases, then operate on the opened file rather than a link.
pub(crate) fn prepare_executable(root: &Path, path: &Path) -> Result<(), String> {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let path = path
        .canonicalize()
        .map_err(|_| "Required runtime executable is missing.")?;
    if !path.starts_with(root) {
        return Err("Runtime executable escapes its installation.".into());
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = options
        .open(path)
        .map_err(|e| format!("Cannot prepare runtime executable: {e}"))?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() == 0 {
        return Err("Required runtime executable is empty or not a file.".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(
            (metadata.permissions().mode() | 0o755) & 0o777,
        ))
        .map_err(|e| format!("Cannot prepare runtime executable permissions: {e}"))?;
    }
    Ok(())
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<(), String> {
    reject_link(path)?;
    let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or("Invalid receipt path.")?)
        .map_err(|e| format!("Cannot stage installation record: {e}"))?;
    serde_json::to_writer(file.as_file_mut(), value)
        .map_err(|e| format!("Cannot encode installation record: {e}"))?;
    file.write_all(b"\n")
        .and_then(|()| file.as_file().sync_all())
        .map_err(|e| format!("Cannot persist installation record: {e}"))?;
    file.persist(path)
        .map_err(|e| format!("Cannot activate installation record: {e}"))?;
    Ok(())
}

pub(crate) fn verify_file(
    path: &Path,
    source: &VerifiedSource,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<(), String> {
    open_verified_file(path, source, cancel).map(|_| ())
}

pub(super) fn open_verified_file(
    path: &Path,
    source: &VerifiedSource,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<File, String> {
    reject_link(path)?;
    if !fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
        return Err("An artifact must be a regular file.".into());
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options
        .open(path)
        .map_err(|e| format!("Cannot open artifact for verification: {e}"))?;
    if file.metadata().map_err(|e| e.to_string())?.len() != source.bytes {
        return Err("Artifact size does not match the publisher manifest.".into());
    }
    let mut buffer = vec![0_u8; 256 * 1024];
    let mut digest = Sha256::new();
    let mut git_digest = sha1::Sha1::new();
    git_digest.update(format!("blob {}\0", source.bytes).as_bytes());
    loop {
        crate::artifact_download::ensure_download_not_cancelled(cancel)?;
        let n = file
            .read(&mut buffer)
            .map_err(|e| format!("Cannot verify artifact: {e}"))?;
        if n == 0 {
            break;
        }
        digest.update(&buffer[..n]);
        if matches!(source.digest, PublisherDigest::GitBlobSha1(_)) {
            git_digest.update(&buffer[..n]);
        }
    }
    let valid = match &source.digest {
        PublisherDigest::Sha256(expected) => hex::encode(digest.finalize()) == *expected,
        PublisherDigest::GitBlobSha1(expected) => hex::encode(git_digest.finalize()) == *expected,
    };
    if !valid {
        return Err("Artifact digest does not match the publisher manifest.".into());
    }
    file.seek(SeekFrom::Start(0))
        .map_err(|e| format!("Cannot rewind verified artifact: {e}"))?;
    Ok(file)
}

fn inspect_payload(
    root: &Path,
    current: &Path,
    cancel: Option<&Arc<AtomicBool>>,
    runtime_links: bool,
) -> Result<(u64, u64), String> {
    let mut files = 0;
    let mut bytes = 0;
    for entry in fs::read_dir(current).map_err(|e| format!("Cannot inspect installation: {e}"))? {
        crate::artifact_download::ensure_download_not_cancelled(cancel)?;
        let entry = entry.map_err(|e| e.to_string())?;
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        if entry.file_name() == RECEIPT_FILE {
            return Err("Payload attempts to supply an installation receipt.".into());
        }
        if kind.is_dir() {
            let (n, size) = inspect_payload(root, &entry.path(), cancel, runtime_links)?;
            files += n;
            bytes += size;
        } else if kind.is_file() {
            #[cfg(not(windows))]
            let file = File::open(entry.path()).map_err(|e| e.to_string())?;
            #[cfg(windows)]
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(entry.path())
                .map_err(|e| e.to_string())?;
            bytes += file.metadata().map_err(|e| e.to_string())?.len();
            files += 1;
            file.sync_all()
                .map_err(|e| format!("Cannot persist installation file: {e}"))?;
        } else if runtime_links && kind.is_symlink() {
            archive::links::validate_confined_link(root, &entry.path())?;
            // Link storage counts once; never recurse through directory aliases.
            files += 1;
            bytes += fs::symlink_metadata(entry.path())
                .map_err(|e| e.to_string())?
                .len();
        } else {
            return Err("Installation contains links or special files.".into());
        }
    }
    sync_parent(&current.join("payload"))?;
    Ok((files, bytes))
}

fn check_staging_paths(root: &Path) -> Result<(), String> {
    for entry in fs::read_dir(root).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        if kind.is_dir() {
            check_staging_paths(&entry.path())?;
        } else if !kind.is_file() {
            return Err(
                "Download staging contains a link or special file; prior installation preserved."
                    .into(),
            );
        }
    }
    Ok(())
}

fn reject_link(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
            Err("Installation paths must not be symbolic links.".into())
        }
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Cannot inspect installation path: {e}")),
    }
}

fn remove_directory(path: &Path) -> Result<(), String> {
    reject_link(path)?;
    if path.exists() {
        fs::remove_dir_all(path)
            .map_err(|e| format!("Cannot remove incomplete installation: {e}"))?;
    }
    Ok(())
}

fn entry_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

// An imported model may be a deliberate link. Replacing that directory entry
// and unlinking the retired entry must never remove its external source tree.
fn remove_prior_entry(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::FileTypeExt;
                if m.file_type().is_symlink_dir() {
                    return fs::remove_dir(path).map_err(|e| e.to_string());
                }
            }
            fs::remove_file(path).map_err(|e| e.to_string())
        }
        Ok(_) => remove_directory(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

fn sync_parent(path: &Path) -> Result<(), String> {
    #[cfg(not(unix))]
    let _ = path;
    #[cfg(unix)]
    File::open(path.parent().ok_or("Invalid installation parent.")?)
        .and_then(|f| f.sync_all())
        .map_err(|e| format!("Cannot persist installation directory: {e}"))?;
    Ok(())
}

fn require_mounted_volume(target: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    if let Ok(relative) = target.strip_prefix("/Volumes") {
        use std::{
            ffi::{CStr, CString},
            os::unix::ffi::OsStrExt,
        };
        let name = relative
            .components()
            .next()
            .ok_or("An installation cannot replace /Volumes.")?;
        let volume = Path::new("/Volumes")
            .join(name.as_os_str())
            .canonicalize()
            .map_err(|_| "The external model volume is disconnected; reconnect it and retry.")?;
        let name = CString::new(volume.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
        let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
        if unsafe { libc::statfs(name.as_ptr(), stat.as_mut_ptr()) } != 0 {
            return Err("Cannot verify the external model volume; reconnect it and retry.".into());
        }
        let stat = unsafe { stat.assume_init() };
        let mounted = unsafe { CStr::from_ptr(stat.f_mntonname.as_ptr()) };
        if mounted.to_bytes() != volume.as_os_str().as_bytes() {
            return Err(
                "The external model volume is not mounted; no substitute directory was created."
                    .into(),
            );
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = target;
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn replace_directory(stage: &Path, target: &Path, _previous: &Path) -> std::io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let stage = CString::new(stage.as_os_str().as_bytes())?;
    let target = CString::new(target.as_os_str().as_bytes())?;
    // The OS exchanges both directories in one namespace operation. It either
    // succeeds or leaves the working target untouched, including on full disks.
    #[cfg(target_os = "macos")]
    let result = unsafe {
        libc::renameatx_np(
            libc::AT_FDCWD,
            stage.as_ptr(),
            libc::AT_FDCWD,
            target.as_ptr(),
            libc::RENAME_SWAP,
        )
    };
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            stage.as_ptr(),
            libc::AT_FDCWD,
            target.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn replace_directory(stage: &Path, target: &Path, previous: &Path) -> std::io::Result<()> {
    // Windows cannot exchange directories. The write-ahead journal retains the
    // old generation across the two renames; readers with open handles cause a
    // retryable failure instead of deleting their files.
    fs::rename(target, previous)?;
    fs::rename(stage, target)
}

#[cfg(test)]
mod tests;
