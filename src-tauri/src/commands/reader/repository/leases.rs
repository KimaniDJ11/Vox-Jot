//! Cached document generations. Acquiring a use never reads the repository or
//! waits for a database/filesystem lock. Retirement and cleanup are control work.
use crate::{audio_policy::AudioPolicy, commands::reader::ReaderDocumentHandle};
use arc_swap::ArcSwap;
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering},
        Arc, Weak,
    },
};
use tokio::sync::Notify;

const MAX_USES: usize = 128;
const ACTIVE: u8 = 0;
const RETIRED: u8 = 1;
const CLOSED: u8 = 2;

pub(super) struct Generation {
    pub(super) id: String,
    pub(super) handle: ReaderDocumentHandle,
    pub(super) cache: Result<PathBuf, String>,
    state: AtomicU8,
    uses: AtomicUsize,
    active: ArcSwap<Vec<Weak<AtomicBool>>>,
    drained: Notify,
    policy: Weak<AudioPolicy>,
}

pub(crate) struct DocumentUse {
    generation: Arc<Generation>,
    pub(crate) cancelled: Arc<AtomicBool>,
}

impl Generation {
    pub(super) fn new(
        id: String,
        handle: ReaderDocumentHandle,
        cache: Result<PathBuf, String>,
        policy: Weak<AudioPolicy>,
    ) -> Arc<Self> {
        Arc::new(Self {
            id,
            handle,
            cache,
            state: AtomicU8::new(ACTIVE),
            uses: AtomicUsize::new(0),
            active: ArcSwap::from_pointee(Vec::new()),
            drained: Notify::new(),
            policy,
        })
    }

    pub(super) fn is_valid(&self) -> bool {
        self.state.load(Ordering::Acquire) == ACTIVE
    }

    pub(super) fn acquire(
        self: &Arc<Self>,
        cancelled: Arc<AtomicBool>,
    ) -> Result<Arc<DocumentUse>, String> {
        if !self.is_valid() {
            return Err("This Reader document was replaced or removed. Open it again.".into());
        }
        self.uses
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < MAX_USES).then_some(n + 1)
            })
            .map_err(|_| {
                "This Reader document has too much pending work. Retry when it finishes."
            })?;
        let claim = Arc::new(DocumentUse {
            generation: self.clone(),
            cancelled,
        });
        let flag = Arc::downgrade(&claim.cancelled);
        loop {
            let old = self.active.load_full();
            // Audible web playback can outlive rendering. Retain its weak flag
            // independently of the render use; repeated units share one flag.
            if old.iter().any(|p| p.ptr_eq(&flag)) {
                break;
            }
            let mut next: Vec<_> = old
                .iter()
                .filter(|p| p.strong_count() > 0)
                .cloned()
                .collect();
            next.push(flag.clone());
            if Arc::ptr_eq(&old, &self.active.compare_and_swap(&old, Arc::new(next))) {
                break;
            }
        }
        // Retirement can race registration; no work is admitted past this check.
        if !self.is_valid() {
            claim.cancelled.store(true, Ordering::Release);
        }
        claim.check()?;
        Ok(claim)
    }

    pub(super) fn retire(&self) {
        self.state.fetch_max(RETIRED, Ordering::AcqRel);
        self.cancel_registered();
    }

    pub(super) fn close(&self) {
        self.state.store(CLOSED, Ordering::Release);
        self.cancel_registered();
    }

    fn cancel_registered(&self) {
        let flags: Vec<_> = self
            .active
            .load()
            .iter()
            .filter_map(Weak::upgrade)
            .collect();
        if let Some(policy) = self.policy.upgrade() {
            policy.cancel_flags(&flags);
        } else {
            for flag in flags {
                flag.store(true, Ordering::Release);
            }
        }
    }

    pub(super) fn restore(&self) {
        // Shutdown is permanent; a failed removal may restore only retirement.
        let _ = self
            .state
            .compare_exchange(RETIRED, ACTIVE, Ordering::AcqRel, Ordering::Acquire);
    }
    pub(super) fn is_drained(&self) -> bool {
        self.uses.load(Ordering::Acquire) == 0
    }
    pub(super) async fn wait_drained(&self) {
        loop {
            let notified = self.drained.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.is_drained() {
                return;
            }
            notified.await;
        }
    }
}

impl DocumentUse {
    pub(crate) fn check(&self) -> Result<(), String> {
        if self.cancelled.load(Ordering::Acquire) || !self.generation.is_valid() {
            Err("This Reader work was cancelled, or its document was replaced or removed.".into())
        } else {
            Ok(())
        }
    }
    pub(crate) fn handle(&self) -> &ReaderDocumentHandle {
        &self.generation.handle
    }
    pub(crate) fn document_id(&self) -> &str {
        &self.generation.id
    }
    pub(crate) fn cache_dir(&self) -> Result<&Path, String> {
        self.check()?;
        self.generation.cache.as_deref().map_err(Clone::clone)
    }
}

impl Drop for DocumentUse {
    fn drop(&mut self) {
        if self.generation.uses.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.generation.drained.notify_waiters();
        }
    }
}

/// Only explicit document activation prepares a cache namespace. Failure blocks
/// audio for that generation, while text/page access remains available.
pub(super) fn prepare_cache(
    root: &Path,
    id: &str,
    handle: &ReaderDocumentHandle,
) -> Result<PathBuf, String> {
    let mut path = root.to_path_buf();
    for part in ["audio-cache", id, handle] {
        path.push(part);
        match std::fs::symlink_metadata(&path) {
            Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {},
            Ok(_) => return Err("The Reader audio cache contains a link or non-directory. Its contents were not used.".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if let Err(e) = std::fs::create_dir(&path) {
                    if e.kind() != std::io::ErrorKind::AlreadyExists || !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink()) {
                        return Err(format!("Could not prepare Reader audio storage: {e}"));
                    }
                }
            },
            Err(e) => return Err(format!("Could not inspect Reader audio storage: {e}")),
        }
    }
    Ok(path)
}

#[cfg(test)]
mod tests;
