//! One repository-owned background scavenger. SQLite generations are the only
//! durable authority; actual worker uses fence deletion, including after errors.
use super::{error, is_valid_reader_id, Generation, State};
use futures_util::{stream::FuturesUnordered, StreamExt};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Weak,
    },
    time::Duration,
};
use tokio::sync::{Mutex, Notify};

type Key = (String, String);
const CANDIDATE_BATCH: usize = 128;

pub(super) struct Owner {
    root: PathBuf,
    state: Weak<Mutex<State>>,
    changed: Notify,
    done: Notify,
    closed: AtomicBool,
    running: AtomicBool,
    active: AtomicUsize,
    #[cfg(test)]
    passes: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    failures: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    after_snapshot: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
}
impl Owner {
    pub(super) fn new(root: PathBuf, state: Weak<Mutex<State>>) -> Arc<Self> {
        Arc::new(Self {
            root,
            state,
            changed: Notify::new(),
            done: Notify::new(),
            closed: AtomicBool::new(false),
            running: AtomicBool::new(false),
            active: AtomicUsize::new(0),
            #[cfg(test)]
            passes: Default::default(),
            #[cfg(test)]
            failures: Default::default(),
            #[cfg(test)]
            after_snapshot: Default::default(),
        })
    }
    /// Only explicit repository control calls this; never per-unit admission.
    pub(super) fn request(self: &Arc<Self>) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        self.changed.notify_one();
        if let Some(lease) = WorkerLease::begin(self) {
            let owner = self.clone();
            tauri::async_runtime::spawn(async move {
                let _lease = lease;
                owner.run().await;
            });
        }
    }
    pub(super) fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.changed.notify_one();
    }
    pub(super) async fn wait_stopped(&self) {
        loop {
            let done = self.done.notified();
            tokio::pin!(done);
            done.as_mut().enable();
            if !self.running.load(Ordering::Acquire) && self.active.load(Ordering::Acquire) == 0 {
                return;
            }
            done.await;
        }
    }
    async fn wait_active(&self) {
        loop {
            let done = self.done.notified();
            tokio::pin!(done);
            done.as_mut().enable();
            if self.active.load(Ordering::Acquire) == 0 {
                return;
            }
            done.await;
        }
    }
    async fn run(self: Arc<Self>) {
        let mut waiting = FuturesUnordered::new();
        let mut retry = None;
        let mut backoff = Duration::from_secs(1);
        let mut last_issue = String::new();
        loop {
            tokio::select! {
                _ = self.changed.notified() => {},
                _ = waiting.next(), if !waiting.is_empty() => {},
                _ = tokio::time::sleep(retry.unwrap_or(Duration::ZERO)), if retry.is_some() => {},
            }
            if self.closed.load(Ordering::Acquire) {
                return;
            }
            // An abandoned coordinator cannot overlap a replacement with its
            // still-running filesystem pass. Only background cleanup waits.
            self.wait_active().await;
            if self.closed.load(Ordering::Acquire) {
                return;
            }
            let owner = self.clone();
            let lease = PassLease::new(owner.clone());
            // No filesystem traversal/deletion holds the SQLite mutex or an
            // async worker. Only this owner submits a background pass at a time.
            let report = tauri::async_runtime::spawn_blocking(move || {
                let _lease = lease;
                owner.sweep()
            })
            .await;
            let report = match report {
                Ok(report) => report,
                Err(_) => {
                    Report::failed("Reader cleanup worker failed; cleanup will retry.".into())
                }
            };
            let issue = report.issues.join("; ");
            if issue != last_issue {
                if !issue.is_empty() {
                    log::warn!("Reader background cleanup: {issue}");
                }
                last_issue = issue;
            }
            #[cfg(test)]
            {
                if !report.issues.is_empty() {
                    self.failures.fetch_add(1, Ordering::Release);
                }
                self.passes.fetch_add(1, Ordering::Release);
                self.done.notify_waiters();
            }
            retry = report.retry.then_some(backoff);
            backoff = if report.retry {
                (backoff * 2).min(Duration::from_secs(30))
            } else {
                Duration::from_secs(1)
            };
            waiting = report
                .waiting
                .into_values()
                .map(|generations| async move {
                    for generation in generations {
                        generation.wait_drained().await;
                    }
                })
                .collect();
        }
    }
    fn snapshot(&self) -> Result<Option<Snapshot>, SnapshotFailure> {
        let Some(state) = self.state.upgrade() else {
            return Ok(None);
        };
        let state = state.blocking_lock();
        if state.closed {
            return Ok(None);
        }
        let Some(connection) = &state.connection else {
            return Ok(None);
        };
        let mut query = connection.prepare("SELECT id,generation FROM reader_documents")?;
        let canonical = query
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<Result<HashSet<_>, _>>()?;
        if canonical
            .iter()
            .any(|(id, generation)| !is_valid_reader_id(id) || !canonical_uuid(generation))
        {
            return Err(SnapshotFailure::InvalidGeneration);
        }
        let mut kept = canonical;
        let mut busy: HashMap<Key, Vec<Arc<Generation>>> = HashMap::new();
        for generation in state
            .generations
            .values()
            .flatten()
            .filter_map(Weak::upgrade)
        {
            let key = (generation.id.clone(), generation.handle.clone());
            if generation.is_valid() {
                kept.insert(key);
            } else if !generation.is_drained() && generation.cache.is_ok() {
                busy.entry(key).or_default().push(generation);
            }
        }
        let removing = state
            .removing
            .iter()
            .filter(|(_, claim)| claim.strong_count() > 0)
            .map(|(id, _)| id.clone())
            .collect();
        Ok(Some(Snapshot {
            kept,
            busy,
            removing,
        }))
    }
    fn sweep(&self) -> Report {
        if self.closed.load(Ordering::Acquire) {
            return Report::default();
        }
        let snapshot = match self.snapshot() {
            Ok(Some(snapshot)) => snapshot,
            Ok(None) => return Report::default(),
            Err(SnapshotFailure::InvalidGeneration) => {
                return Report {
                    issues: vec!["Invalid stored Reader generation; no audio was scavenged.".into()],
                    ..Report::default()
                }
            }
            Err(SnapshotFailure::Read(issue)) => return Report::failed(error(issue)),
        };
        let mut report = Report {
            waiting: snapshot.busy,
            ..Report::default()
        };
        #[cfg(test)]
        {
            let hook = self.after_snapshot.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
        }
        if !directory(&self.root, &mut report) {
            return report;
        }
        // Migration has committed before the owner is requested. Retired JSON
        // is never read again, and no old archive can resurrect a removed row.
        self.prune_json(&mut report);
        let audio = self.root.join("audio-cache");
        if !directory(&audio, &mut report) {
            return report;
        }
        let mut candidates = Vec::with_capacity(CANDIDATE_BATCH);
        for entry in entries(&audio, &mut report) {
            let Some(entry) = report.entry(entry) else {
                continue;
            };
            if self.closed.load(Ordering::Acquire) {
                break;
            }
            let Some(id) = entry
                .file_name()
                .to_str()
                .filter(|id| is_valid_reader_id(id))
                .map(str::to_owned)
            else {
                continue;
            };
            if snapshot.removing.contains(&id) {
                continue;
            }
            let parent = entry.path();
            if !directory(&parent, &mut report) {
                continue;
            }
            for child in entries(&parent, &mut report) {
                let Some(child) = report.entry(child) else {
                    continue;
                };
                if self.closed.load(Ordering::Acquire) {
                    break;
                }
                let name = child.file_name();
                let Some(name) = name.to_str() else {
                    continue;
                };
                if legacy_audio(name) {
                    match child.file_type() {
                        Ok(kind) if !kind.is_dir() => report.io(fs::remove_file(child.path())),
                        Ok(_) => {}
                        Err(issue) => report.io(Err(issue)),
                    }
                } else if canonical_uuid(name) {
                    let key = (id.clone(), name.to_owned());
                    if snapshot.kept.contains(&key) || report.waiting.contains_key(&key) {
                        continue;
                    }
                    candidates.push((key, child.path()));
                    if candidates.len() == CANDIDATE_BATCH
                        && !self.remove_batch(&mut candidates, &mut report)
                    {
                        return report;
                    }
                }
            }
            // Keep stable document parents: removing an empty one here would
            // race a new generation's prepare_cache. Confirmed document removal
            // owns that whole-directory operation behind its existing fence.
        }
        self.remove_batch(&mut candidates, &mut report);
        report
    }
    fn remove_batch(&self, candidates: &mut Vec<(Key, PathBuf)>, report: &mut Report) -> bool {
        if candidates.is_empty() {
            return true;
        }
        // Discovery MUST precede this canonical view. A new native save commits
        // its fresh UUID before preparing that directory; a folder discovered
        // after an older view cannot safely be called an orphan from that view.
        // Batches bound memory and never hold SQLite's mutex during filesystem IO.
        let current = match self.snapshot() {
            Ok(Some(current)) => current,
            Ok(None) => return false,
            Err(SnapshotFailure::InvalidGeneration) => {
                report.issue(
                    "Invalid stored Reader generation; no further audio was scavenged.".into(),
                );
                return false;
            }
            Err(SnapshotFailure::Read(issue)) => {
                report.retry = true;
                report.issue(error(issue));
                return false;
            }
        };
        report.waiting.extend(current.busy);
        for (key, path) in candidates.drain(..) {
            if self.closed.load(Ordering::Acquire) {
                return false;
            }
            if !current.kept.contains(&key)
                && !report.waiting.contains_key(&key)
                && !current.removing.contains(&key.0)
            {
                // The namespace helper already accepts complete absence. Any
                // remaining error, including a partial traversal's NotFound,
                // leaves unfinished cleanup and must retain a retry.
                if let Err(issue) = remove_namespace(&path) {
                    report.retry = true;
                    report.issue(issue.to_string());
                }
            }
        }
        true
    }
    fn prune_json(&self, report: &mut Report) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        let archive = self.root.join("library.json");
        match fs::symlink_metadata(&archive) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => report.io(fs::remove_file(archive)),
            Err(issue) => report.io(Err(issue)),
        }
        let documents = self.root.join("documents");
        if !directory(&documents, report) {
            return;
        }
        for entry in entries(&documents, report) {
            let Some(entry) = report.entry(entry) else {
                continue;
            };
            if self.closed.load(Ordering::Acquire) {
                break;
            }
            let name = entry.file_name();
            if name
                .to_str()
                .and_then(|name| name.strip_suffix(".json"))
                .is_some_and(is_valid_reader_id)
            {
                match entry.file_type() {
                    Ok(kind) if !kind.is_dir() => report.io(fs::remove_file(entry.path())),
                    Ok(_) => {}
                    Err(issue) => report.io(Err(issue)),
                }
            }
        }
    }
    /// Explicit confirmed removal keeps its awaited, retryable result and
    /// clears the whole document directory only after its uses have drained.
    pub(super) fn remove_document_audio(&self, id: &str) -> Result<(), String> {
        if !is_valid_reader_id(id) {
            return Err("Invalid Reader document id.".into());
        }
        let directory = self.root.join("audio-cache");
        if !real_directory(&directory).map_err(error)? {
            return Ok(());
        }
        remove_owned(&directory.join(id)).map_err(error)
    }
}

/// Capture before dispatch: even a never-polled supervisor relinquishes its
/// slot. A still-running blocking child retains its separate actual pass lease.
struct WorkerLease(Arc<Owner>);
impl WorkerLease {
    fn begin(owner: &Arc<Owner>) -> Option<Self> {
        owner
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;
        Some(Self(owner.clone()))
    }
}
impl Drop for WorkerLease {
    fn drop(&mut self) {
        self.0.running.store(false, Ordering::Release);
        self.0.done.notify_waiters();
    }
}

/// Follows the actual blocking child, never merely its async waiting future.
struct PassLease(Arc<Owner>);
impl PassLease {
    fn new(owner: Arc<Owner>) -> Self {
        owner.active.fetch_add(1, Ordering::AcqRel);
        Self(owner)
    }
}
impl Drop for PassLease {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::AcqRel);
        self.0.done.notify_waiters();
    }
}

enum SnapshotFailure {
    Read(rusqlite::Error),
    InvalidGeneration,
}
impl From<rusqlite::Error> for SnapshotFailure {
    fn from(issue: rusqlite::Error) -> Self {
        Self::Read(issue)
    }
}

struct Snapshot {
    kept: HashSet<Key>,
    busy: HashMap<Key, Vec<Arc<Generation>>>,
    removing: HashSet<String>,
}
#[derive(Default)]
struct Report {
    waiting: HashMap<Key, Vec<Arc<Generation>>>,
    issues: Vec<String>,
    retry: bool,
}
impl Report {
    fn failed(issue: String) -> Self {
        Self {
            issues: vec![issue],
            retry: true,
            ..Self::default()
        }
    }
    fn issue(&mut self, issue: String) {
        if self.issues.len() < 8 {
            self.issues.push(issue);
        }
    }
    fn entry(&mut self, result: std::io::Result<fs::DirEntry>) -> Option<fs::DirEntry> {
        match result {
            Ok(entry) => Some(entry),
            Err(issue) => {
                self.io(Err(issue));
                None
            }
        }
    }
    fn io(&mut self, result: std::io::Result<()>) {
        if let Err(issue) = result {
            if issue.kind() != std::io::ErrorKind::NotFound {
                self.retry = true;
                self.issue(issue.to_string());
            }
        }
    }
}
fn canonical_uuid(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok_and(|id| id.to_string() == value)
}
fn legacy_audio(name: &str) -> bool {
    name.strip_suffix(".wav")
        .or_else(|| name.strip_suffix(".words.json"))
        .is_some_and(|digest| digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()))
}
enum Directory {
    Missing,
    Ready,
    Unsafe,
}
fn inspect_directory(path: &Path) -> std::io::Result<Directory> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
            Ok(Directory::Ready)
        }
        Ok(_) => Ok(Directory::Unsafe),
        Err(issue) if issue.kind() == std::io::ErrorKind::NotFound => Ok(Directory::Missing),
        Err(issue) => Err(issue),
    }
}
fn unsafe_directory() -> std::io::Error {
    std::io::Error::other("Reader cache directory is a symbolic link or non-directory; its contents were not removed.")
}
fn real_directory(path: &Path) -> std::io::Result<bool> {
    match inspect_directory(path)? {
        Directory::Ready => Ok(true),
        Directory::Missing => Ok(false),
        Directory::Unsafe => Err(unsafe_directory()),
    }
}
fn directory(path: &Path, report: &mut Report) -> bool {
    match inspect_directory(path) {
        Ok(Directory::Ready) => true,
        Ok(Directory::Missing) => false,
        Ok(Directory::Unsafe) => {
            // Unsafe ancestors are blocked, never followed. Normal Reader
            // control retries inspection, without an endless disk retry loop.
            report.issue(unsafe_directory().to_string());
            false
        }
        Err(issue) => {
            report.retry = true;
            report.issue(issue.to_string());
            false
        }
    }
}

fn entries(
    path: &Path,
    report: &mut Report,
) -> impl Iterator<Item = std::io::Result<fs::DirEntry>> {
    match fs::read_dir(path) {
        Ok(entries) => Some(entries),
        Err(issue) => {
            report.io(Err(issue));
            None
        }
    }
    .into_iter()
    .flatten()
}

fn remove_owned(path: &Path) -> std::io::Result<()> {
    let result = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
            fs::remove_dir_all(path)
        }
        Ok(_) => fs::remove_file(path),
        Err(issue) => Err(issue),
    };
    match result {
        // Concurrent confirmed removal can finish first. A partial traversal
        // error remains retryable unless this exact leaf is actually absent.
        Err(issue)
            if issue.kind() == std::io::ErrorKind::NotFound
                && fs::symlink_metadata(path)
                    .is_err_and(|issue| issue.kind() == std::io::ErrorKind::NotFound) =>
        {
            Ok(())
        }
        result => result,
    }
}
fn remove_namespace(path: &Path) -> std::io::Result<()> {
    let Some(parent) = path.parent() else {
        return Err(std::io::Error::other("Invalid Reader namespace."));
    };
    for ancestor in [parent.parent(), Some(parent)].into_iter().flatten() {
        if !real_directory(ancestor)? {
            return Ok(());
        }
    }
    remove_owned(path)
}

#[cfg(test)]
mod tests;
