//! One atomic reader/writer owner per resolved executable/model destination.
//! Filesystem discovery is cold; cached admission performs only memory/atomic work.
use super::install::Validation;
use arc_swap::{ArcSwap, ArcSwapOption};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex, Weak,
    },
};

const WRITING: usize = usize::MAX;
pub(super) const BUSY: &str = "These speech files are in use or being changed. Retry after preparation, playback or rendering finishes.";

#[derive(Debug)]
pub(crate) enum AccessError {
    Busy,
    Invalid(String),
}
impl From<String> for AccessError {
    fn from(error: String) -> Self {
        Self::Invalid(error)
    }
}
impl From<&str> for AccessError {
    fn from(error: &str) -> Self {
        Self::Invalid(error.into())
    }
}
impl std::fmt::Display for AccessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Busy => BUSY,
            Self::Invalid(error) => error,
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Stamp {
    created: Option<std::time::SystemTime>,
    #[cfg(unix)]
    inode: (u64, u64),
}
impl Stamp {
    fn read(root: &Path) -> Result<Self, String> {
        let metadata = root.metadata().map_err(|e| e.to_string())?;
        if !metadata.is_dir() {
            return Err("The speech destination is not a directory.".into());
        }
        Ok(Self {
            created: metadata.created().ok(),
            #[cfg(unix)]
            inode: {
                use std::os::unix::fs::MetadataExt;
                (metadata.dev(), metadata.ino())
            },
        })
    }
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct Binding {
    pub(crate) artifact_id: String,
    pub(crate) model_root: PathBuf,
    pub(crate) model_path: PathBuf,
    pub(crate) model_generation: String,
}
impl Binding {
    pub(crate) fn readiness_identity(&self) -> String {
        serde_json::to_string(self).expect("owned model binding")
    }
}
#[derive(Debug)]
struct Generation {
    binding: Binding,
    stamp: Stamp,
}
#[derive(Default)]
struct Slot {
    access: AtomicUsize,
    current: ArcSwapOption<Generation>,
    activity: AtomicUsize,
}
impl Slot {
    fn read(self: &Arc<Self>) -> Result<Claim, AccessError> {
        self.access
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < WRITING - 1).then(|| n + 1)
            })
            .map_err(|_| AccessError::Busy)?;
        Ok(Claim(self.clone()))
    }
}
struct Claim(Arc<Slot>);
impl Drop for Claim {
    fn drop(&mut self) {
        self.0.access.fetch_sub(1, Ordering::Release);
    }
}

pub(crate) struct Lease {
    claim: Claim,
    binding: Arc<Generation>,
}
impl Lease {
    pub(crate) fn path(&self) -> &Path {
        &self.binding.binding.model_path
    }
    pub(crate) fn executing(&self) -> Activity {
        self.claim.0.activity.fetch_add(1, Ordering::AcqRel);
        Activity(self.clone())
    }
    pub(crate) fn is_executing(&self) -> bool {
        self.claim.0.activity.load(Ordering::Acquire) > 0
    }
    pub(crate) fn binding(&self) -> &Binding {
        &self.binding.binding
    }
}
impl std::fmt::Debug for Lease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.binding.fmt(f)
    }
}
impl Clone for Lease {
    fn clone(&self) -> Self {
        Self {
            claim: self
                .claim
                .0
                .read()
                .expect("retained reader excludes writer"),
            binding: self.binding.clone(),
        }
    }
}
pub(crate) struct Activity(Lease);
impl Drop for Activity {
    fn drop(&mut self) {
        self.0.claim.0.activity.fetch_sub(1, Ordering::AcqRel);
    }
}
pub(in crate::tts) struct Inspection {
    _claim: Claim,
}
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Selector {
    pub(crate) store: PathBuf,
    pub(crate) routing_revision: u64,
}
#[derive(Clone)]
struct Cached {
    selector: Selector,
    slot: Arc<Slot>,
}
#[derive(Default)]
pub(in crate::tts) struct Assets {
    roots: ArcSwap<BTreeMap<String, Cached>>,
    // Only cold discovery/mutation uses this mutex. Weak entries cannot retain
    // old configured stores after their last context/cache reference ends.
    destinations: Mutex<BTreeMap<PathBuf, Weak<Slot>>>,
}
impl Assets {
    fn slot(&self, destination: &Path) -> Arc<Slot> {
        let mut slots = self.destinations.lock().unwrap_or_else(|e| e.into_inner());
        slots.retain(|_, slot| slot.strong_count() > 0);
        if let Some(slot) = slots.get(destination).and_then(Weak::upgrade) {
            return slot;
        }
        let slot = Arc::new(Slot::default());
        slots.insert(destination.into(), Arc::downgrade(&slot));
        slot
    }
    pub(in crate::tts) fn get(
        &self,
        artifact: &str,
        selector: &Selector,
    ) -> Result<Option<Lease>, AccessError> {
        let roots = self.roots.load();
        let Some(cached) = roots
            .get(artifact)
            .filter(|root| &root.selector == selector)
        else {
            return Ok(None);
        };
        let claim = cached.slot.read()?;
        Ok(cached
            .slot
            .current
            .load_full()
            .filter(|g| g.binding.artifact_id == artifact)
            .map(|binding| Lease { claim, binding }))
    }
    /// Inventory and cold preparation only. An incomplete preferred installation
    /// is a retryable blocked state, never silently replaced by a different alias.
    pub(in crate::tts) fn discover(
        &self,
        artifact: &str,
        selector: &Selector,
        candidates: &[PathBuf],
        validation: &Validation,
    ) -> Result<Option<Lease>, AccessError> {
        // Keep a known destination stable throughout cold validation. If a
        // writer owns it, inventory reports preparation before touching files.
        let _prior = self
            .roots
            .load()
            .get(artifact)
            .filter(|cached| &cached.selector == selector)
            .map(|cached| cached.slot.read())
            .transpose()?;
        let Some(container) = candidates.iter().find(|p| p.exists()) else {
            self.roots.rcu(|current| {
                let mut next = (**current).clone();
                next.remove(artifact);
                Arc::new(next)
            });
            return Ok(None);
        };
        let destination = container.canonicalize().map_err(|e| e.to_string())?;
        let slot = self.slot(&destination);
        let claim = slot.read()?;
        self.roots.rcu(|current| {
            let mut next = (**current).clone();
            next.insert(
                artifact.into(),
                Cached {
                    selector: selector.clone(),
                    slot: slot.clone(),
                },
            );
            Arc::new(next)
        });
        let result: Result<Arc<Generation>, AccessError> = (|| {
            validation.check(&destination)?;
            let payload = super::runtime::resolve_extracted_root(&destination)
                .ok_or("The speech installation is empty.")?
                .canonicalize()
                .map_err(|e| e.to_string())?;
            if !payload.starts_with(&destination) {
                return Err("The speech payload is outside its installation.".into());
            }
            let stamp = Stamp::read(&destination)?;
            let generation = if destination
                .join(crate::artifact_install::RECEIPT_FILE)
                .exists()
            {
                let metadata = std::fs::symlink_metadata(
                    destination.join(crate::artifact_install::RECEIPT_FILE),
                )
                .map_err(|e| e.to_string())?;
                if !metadata.is_file() || metadata.len() > 1024 * 1024 {
                    return Err(
                        "The speech installation receipt is invalid. Reinstall from Model Hub."
                            .into(),
                    );
                }
                let receipt = crate::artifact_install::read_receipt(&destination).ok_or(
                    "The speech installation receipt is invalid. Reinstall from Model Hub.",
                )?;
                if receipt.artifact_id != artifact {
                    return Err("The speech receipt belongs to a different artifact.".into());
                }
                receipt.generation
            } else {
                slot.current
                    .load()
                    .as_ref()
                    .filter(|g| {
                        g.stamp == stamp
                            && g.binding.model_path == payload
                            && g.binding.artifact_id == artifact
                    })
                    .map(|g| g.binding.model_generation.clone())
                    .unwrap_or_else(|| format!("observed:{}", uuid::Uuid::new_v4()))
            };
            Ok(Arc::new(Generation {
                binding: Binding {
                    artifact_id: artifact.into(),
                    model_root: destination,
                    model_path: payload,
                    model_generation: generation,
                },
                stamp,
            }))
        })();
        match result {
            Ok(binding) => {
                slot.current.store(Some(binding.clone()));
                Ok(Some(Lease { claim, binding }))
            }
            Err(error) => {
                slot.current.store(None);
                Err(error)
            }
        }
    }
    pub(in crate::tts) fn inspect(&self, target: &Path) -> Result<Inspection, AccessError> {
        let path = target.canonicalize().map_err(|e| e.to_string())?;
        Ok(Inspection {
            _claim: self.slot(&path).read()?,
        })
    }
    pub(crate) fn begin_mutation(&self, target: &Path) -> Result<Mutation, String> {
        let destination = if target.exists() {
            target.canonicalize()
        } else {
            target
                .parent()
                .ok_or("The speech destination needs a parent.")?
                .canonicalize()
                .map(|parent| parent.join(target.file_name().unwrap()))
        }
        .map_err(|e| format!("The speech destination is unavailable: {e}"))?;
        let slot = self.slot(&destination);
        slot.access
            .compare_exchange(0, WRITING, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| BUSY)?;
        Ok(Mutation {
            slot,
            root: destination,
        })
    }
}
pub(crate) struct Mutation {
    slot: Arc<Slot>,
    root: PathBuf,
}
impl Mutation {
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }
}
impl crate::artifact_install::ActivationGuard for Mutation {
    fn committed(&mut self) {
        self.slot.current.store(None);
    }
}
impl Drop for Mutation {
    fn drop(&mut self) {
        self.slot.access.store(0, Ordering::Release);
    }
}
