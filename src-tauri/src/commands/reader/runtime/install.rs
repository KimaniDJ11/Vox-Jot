//! Stable generation paths and one atomic activation pointer. Runtime claims
//! outlive waiters and are inherited by the actual helper/setup process on Unix.
use super::*;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io::{Read, Write},
    sync::Arc,
};

const LIMIT: u64 = 64 * 1024;
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Entry {
    generation: String,
    fingerprint: String,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Pointer {
    schema_version: u32,
    current: Entry,
    previous: Option<Entry>,
}
#[derive(Deserialize, Serialize)]
struct Receipt {
    schema_version: u32,
    entry: Entry,
    descriptor: serde_json::Value,
    python: String,
    preparation_sha256: String,
}
pub(super) fn regular(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !metadata.file_type().is_symlink()
}
pub(super) fn directory(path: &Path) -> Result<(), String> {
    if let Ok(metadata) = fs::symlink_metadata(path) {
        if !regular(&metadata) || !metadata.is_dir() {
            return Err("Reader runtime storage is not a regular directory.".into());
        }
        return Ok(());
    }
    fs::create_dir_all(path).map_err(|e| e.to_string())?;
    let metadata = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !regular(&metadata) || !metadata.is_dir() {
        return Err("Reader runtime storage is not a regular directory.".into());
    }
    Ok(())
}
fn identity(entry: &Entry) -> Result<(), String> {
    let id = uuid::Uuid::parse_str(&entry.generation)
        .map_err(|_| "Invalid Reader runtime generation.")?;
    if id.get_version_num() != 4
        || id.to_string() != entry.generation
        || entry.fingerprint.len() != 64
        || !entry
            .fingerprint
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return Err("Invalid Reader runtime identity.".into());
    }
    Ok(())
}
fn open(path: &Path, create: bool) -> Result<File, String> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if !regular(&meta) || !meta.is_file() {
            return Err("Reader runtime metadata is not a regular file.".into());
        }
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(create);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .mode(0o600);
    }
    let file = options.open(path).map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("Reader runtime metadata is not a file.".into());
    }
    Ok(file)
}
fn bytes(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
        Ok(meta) if !regular(&meta) || !meta.is_file() => {
            return Err("Reader runtime metadata is not a regular file.".into())
        }
        Ok(_) => {}
    }
    let file = open(path, false)?;
    if file.metadata().map_err(|e| e.to_string())?.len() > LIMIT {
        return Err("Reader runtime receipt is too large.".into());
    }
    let mut data = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    if data.len() as u64 > LIMIT {
        return Err("Reader runtime receipt is too large.".into());
    }
    Ok(Some(data))
}
fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>, String> {
    bytes(path)?
        .map(|data| {
            serde_json::from_slice(&data).map_err(|_| "Reader runtime receipt is invalid.".into())
        })
        .transpose()
}
fn atomic(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let temporary = path.with_file_name(format!(".{}.pending", uuid::Uuid::new_v4()));
    let result = (|| {
        let bytes = serde_json::to_vec(value).map_err(|e| e.to_string())?;
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary).map_err(|e| e.to_string())?;
        file.write_all(&bytes)
            .and_then(|_| file.sync_all())
            .map_err(|e| e.to_string())?;
        crate::atomic_file::replace_file(&temporary, path)?;
        #[cfg(unix)]
        File::open(path.parent().ok_or("Missing Reader metadata parent.")?)
            .and_then(|f| f.sync_all())
            .map_err(|e| e.to_string())?;
        Ok(())
    })();
    let _ = fs::remove_file(temporary);
    result
}
fn shared(path: &Path) -> Result<Arc<File>, String> {
    let file = open(path, true)?;
    file.try_lock_shared()
        .map_err(|e| format!("Reader runtime is being retired: {e}"))?;
    Ok(Arc::new(file))
}
fn writer(path: &Path, flag: &AtomicBool) -> Result<File, String> {
    let file = open(path, true)?;
    loop {
        check(flag)?;
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(20)),
            Err(TryLockError::Error(error)) => return Err(error.to_string()),
        }
    }
}
fn provenance(root: &Path) -> Result<String, String> {
    let file = open(&root.join("prepare-report.json"), false)?;
    const MAX_REPORT: u64 = 16 * 1024 * 1024;
    if file.metadata().map_err(|e| e.to_string())?.len() > MAX_REPORT {
        return Err("Reader preparation report is too large.".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_REPORT + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_REPORT {
        return Err("Reader preparation report is too large.".into());
    }
    let _: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| "Reader preparation report is invalid.")?;
    Ok(hex::encode(Sha256::digest(bytes)))
}
fn inspect(generations: &Path, entry: &Entry) -> Result<(Arc<Generation>, Receipt), String> {
    identity(entry)?;
    let root = generations.join(&entry.generation);
    let meta = fs::symlink_metadata(&root).map_err(|e| e.to_string())?;
    if !regular(&meta) || !meta.is_dir() {
        return Err("Reader generation is not a regular directory.".into());
    }
    let claim = shared(&root.join("lease.lock"))?;
    let receipt: Receipt =
        read(&root.join("receipt.json"))?.ok_or("Reader runtime receipt is missing.")?;
    let digest = hex::encode(Sha256::digest(
        serde_json::to_vec(&receipt.descriptor).map_err(|e| e.to_string())?,
    ));
    if receipt.schema_version != 1
        || provenance(&root)? != receipt.preparation_sha256
        || receipt.entry != *entry
        || digest != entry.fingerprint
        || !Path::new(&receipt.python)
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return Err("Reader runtime receipt does not match its generation.".into());
    }
    let python = root.join(&receipt.python);
    let resolved = python.canonicalize().map_err(|e| e.to_string())?;
    if !resolved.starts_with(root.canonicalize().map_err(|e| e.to_string())?) || !resolved.is_file()
    {
        return Err("Reader Python is outside its owned generation.".into());
    }
    Ok((
        Arc::new(Generation {
            python,
            root,
            claim,
        }),
        receipt,
    ))
}
fn collect(generations: &Path, keep: &[String]) -> Result<(), String> {
    for child in fs::read_dir(generations).map_err(|e| e.to_string())? {
        let child = child.map_err(|e| e.to_string())?;
        let name = child.file_name().to_string_lossy().to_string();
        if keep.contains(&name)
            || !uuid::Uuid::parse_str(&name)
                .is_ok_and(|id| id.get_version_num() == 4 && id.to_string() == name)
        {
            continue;
        }
        let meta = fs::symlink_metadata(child.path()).map_err(|e| e.to_string())?;
        if !regular(&meta) || !meta.is_dir() {
            continue;
        }
        let file = open(&child.path().join("lease.lock"), true)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => continue,
            Err(TryLockError::Error(e)) => return Err(e.to_string()),
        }
        // Keep the exclusive claim through every content removal. Unknown
        // siblings and linked generation roots are never traversed.
        for item in fs::read_dir(child.path()).map_err(|e| e.to_string())? {
            let item = item.map_err(|e| e.to_string())?;
            if item.file_name() == "lease.lock" {
                continue;
            }
            let meta = fs::symlink_metadata(item.path()).map_err(|e| e.to_string())?;
            if regular(&meta) && meta.is_dir() {
                fs::remove_dir_all(item.path())
            } else {
                fs::remove_file(item.path())
            }
            .map_err(|e| e.to_string())?;
        }
        drop(file);
        fs::remove_file(child.path().join("lease.lock"))
            .and_then(|_| fs::remove_dir(child.path()))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}
fn completed(generations: &Path) -> Result<Vec<Entry>, String> {
    let mut entries = Vec::new();
    for item in fs::read_dir(generations).map_err(|e| e.to_string())? {
        let item = item.map_err(|e| e.to_string())?;
        let name = item.file_name().to_string_lossy().to_string();
        let Ok(id) = uuid::Uuid::parse_str(&name) else {
            continue;
        };
        if id.get_version_num() != 4 || id.to_string() != name {
            continue;
        }
        let meta = fs::symlink_metadata(item.path()).map_err(|e| e.to_string())?;
        if !regular(&meta) || !meta.is_dir() {
            continue;
        }
        let Ok(Some(receipt)) = read::<Receipt>(&item.path().join("receipt.json")) else {
            continue;
        };
        if receipt.entry.generation == name && inspect(generations, &receipt.entry).is_ok() {
            entries.push(receipt.entry);
        }
    }
    Ok(entries)
}
fn prior(generations: &Path, entries: &[Entry], exclude: &str) -> Option<Entry> {
    entries
        .iter()
        .find(|entry| entry.generation != exclude && inspect(generations, entry).is_ok())
        .cloned()
}
fn activate(
    slot: &Path,
    generations: &Path,
    entry: &Entry,
    previous: Option<Entry>,
) -> Result<(), String> {
    atomic(
        &slot.join("active.json"),
        &Pointer {
            schema_version: 1,
            current: entry.clone(),
            previous: previous.clone(),
        },
    )?;
    let mut keep = vec![entry.generation.clone()];
    if let Some(previous) = previous {
        keep.push(previous.generation);
    }
    collect(generations, &keep)
}
pub(super) fn prepare(
    root: &Path,
    profile: Profile,
    builder: &dyn Builder,
    job: &Job,
) -> Result<Arc<Generation>, String> {
    let flag = &job.cancelled;
    job.checkpoint()?;
    directory(root)?;
    let slot = root.join(profile.name());
    directory(&slot)?;
    let generations = slot.join("generations");
    directory(&generations)?;
    let _writer = writer(&slot.join("prepare.lock"), flag)?;
    let descriptor = builder.descriptor(profile)?;
    let fingerprint = hex::encode(Sha256::digest(
        serde_json::to_vec(&descriptor).map_err(|e| e.to_string())?,
    ));
    // Unsafe/oversized/linked metadata blocks. Malformed atomic-pointer contents
    // can recover only from independently validated completed receipts.
    let pointer = bytes(&slot.join("active.json"))?
        .and_then(|data| serde_json::from_slice::<Pointer>(&data).ok())
        .filter(|p| {
            p.schema_version == 1
                && identity(&p.current).is_ok()
                && p.previous.as_ref().is_none_or(|e| identity(e).is_ok())
        });
    let mut entries = Vec::new();
    if let Some(pointer) = &pointer {
        entries.push(pointer.current.clone());
        if let Some(previous) = &pointer.previous {
            entries.push(previous.clone());
        }
    }
    for entry in completed(&generations)? {
        if !entries.contains(&entry) {
            entries.push(entry);
        }
    }
    for entry in &entries {
        if entry.fingerprint != fingerprint {
            continue;
        }
        if let Ok((generation, receipt)) = inspect(&generations, entry) {
            job.checkpoint()?;
            if receipt.descriptor == descriptor
                && builder
                    .validate(
                        &generation.root,
                        &generation.python,
                        profile,
                        flag,
                        &generation.claim,
                    )
                    .is_ok()
            {
                job.checkpoint()?;
                let previous = prior(&generations, &entries, &entry.generation);
                activate(&slot, &generations, entry, previous)?;
                return Ok(generation);
            }
        }
    }
    job.checkpoint()?;
    let keep: Vec<_> = entries.iter().map(|e| e.generation.clone()).collect();
    collect(&generations, &keep)?;
    let id = uuid::Uuid::new_v4().to_string();
    let path = generations.join(&id);
    fs::create_dir(&path).map_err(|e| e.to_string())?;
    let claim = shared(&path.join("lease.lock"))?;
    let built = (|| {
        let python = builder.build(&path, profile, flag, &claim)?;
        job.checkpoint()?;
        let resolved = python.canonicalize().map_err(|e| e.to_string())?;
        if !resolved.starts_with(path.canonicalize().map_err(|e| e.to_string())?)
            || !resolved.is_file()
        {
            return Err("Reader Python escaped its generation.".into());
        }
        builder.validate(&path, &python, profile, flag, &claim)?;
        job.checkpoint()?;
        Ok::<_, String>(python)
    })();
    let python = match built {
        Ok(python) => python,
        Err(error) => {
            drop(claim);
            let cleanup = collect(&generations, &keep);
            return Err(cleanup.err().map_or(error.clone(), |e| {
                format!("{error}; preparation cleanup failed: {e}")
            }));
        }
    };
    let python_relative = python
        .strip_prefix(&path)
        .map_err(|_| "Reader Python escaped its generation.")?
        .to_str()
        .ok_or("Invalid Reader Python path.")?
        .to_string();
    let entry = Entry {
        generation: id,
        fingerprint,
    };
    atomic(
        &path.join("receipt.json"),
        &Receipt {
            schema_version: 1,
            entry: entry.clone(),
            descriptor,
            python: python_relative,
            preparation_sha256: provenance(&path)?,
        },
    )?;
    job.checkpoint()?;
    // A validated candidate remains retryable after failed activation. Once a
    // rename starts it is never deleted merely because its durability flush failed.
    let previous = prior(&generations, &entries, &entry.generation);
    activate(&slot, &generations, &entry, previous)?;
    job.checkpoint()?;
    Ok(Arc::new(Generation {
        python,
        root: path,
        claim,
    }))
}

pub(super) fn inherit(command: &mut Command, claim: Arc<File>) {
    #[cfg(unix)]
    {
        use std::os::{fd::AsRawFd, unix::process::CommandExt};
        unsafe {
            command.pre_exec(move || {
                let fd = claim.as_raw_fd();
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags < 0 || libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    // Windows owned-command jobs terminate every child if the owner dies; the
    // native lease stays captured until the actual owned job has reaped.
    #[cfg(not(unix))]
    {
        let _ = claim;
        let _ = command;
    }
}
