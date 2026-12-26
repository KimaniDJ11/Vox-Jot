//! Cached, destination-qualified generation ownership. Readers use atomics and
//! immutable snapshots only. Discovery and mutation run on preparation workers.
use super::ManagedRuntimeModelDefinition;
use crate::{artifact_install::ActivationGuard, owned_speech_runtime::SpeechRuntimeSession};
use arc_swap::{ArcSwap, ArcSwapOption};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex, Weak,
    },
    time::{Duration, SystemTime},
};
const MUTATING: usize = usize::MAX;
const BUSY: &str = "This model is in use or being changed. Wait for speech, rendering or voice conversion to finish, then retry.";

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(crate) struct ModelBinding {
    pub provider_id: String,
    pub model_id: String,
    pub model_path: PathBuf,
    pub model_root: PathBuf,
    pub model_generation: String,
}
#[derive(Debug, PartialEq, Eq)]
struct Stamp {
    created: Option<SystemTime>,
    #[cfg(unix)]
    inode: (u64, u64),
}
impl Stamp {
    fn read(root: &Path) -> Result<Self, String> {
        let metadata = root
            .metadata()
            .map_err(|e| format!("The model store is unavailable: {e}"))?;
        if !metadata.is_dir() {
            return Err("The model destination is not a directory.".into());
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
struct Generation {
    binding: ModelBinding,
    stamp: Stamp,
}
#[derive(Default)]
struct Slot {
    access: AtomicUsize,
    current: ArcSwapOption<Generation>,
}
impl Slot {
    fn reader(self: &Arc<Self>) -> Result<ReadClaim, String> {
        self.access
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < MUTATING - 1).then(|| count + 1)
            })
            .map_err(|_| BUSY)?;
        Ok(ReadClaim(self.clone()))
    }
}
struct ReadClaim(Arc<Slot>);
impl Drop for ReadClaim {
    fn drop(&mut self) {
        self.0.access.fetch_sub(1, Ordering::Release);
    }
}
pub(crate) struct ModelLease {
    claim: ReadClaim,
    generation: Arc<Generation>,
}
impl ModelLease {
    pub(crate) fn binding(&self) -> &ModelBinding {
        &self.generation.binding
    }
}
impl Clone for ModelLease {
    fn clone(&self) -> Self {
        // The retained source claim excludes a writer throughout this increment.
        let claim = self
            .claim
            .0
            .reader()
            .expect("a retained model reader excludes mutation");
        Self {
            claim,
            generation: self.generation.clone(),
        }
    }
}
#[derive(Clone)]
struct CachedRoot {
    store: PathBuf,
    target: PathBuf,
    slot: Arc<Slot>,
}
type Roots = BTreeMap<(&'static str, &'static str), CachedRoot>;
#[derive(Default)]
pub(in crate::tts) struct RootCache {
    roots: ArcSwap<Roots>,
    // Cold discovery only. Weak slots cannot accumulate old configured stores.
    destinations: Mutex<BTreeMap<PathBuf, Weak<Slot>>>,
    next_mutation: AtomicU64,
}
impl RootCache {
    fn slot(&self, root: &Path) -> Arc<Slot> {
        let mut slots = self.destinations.lock().unwrap_or_else(|e| e.into_inner());
        slots.retain(|_, slot| slot.strong_count() > 0);
        if let Some(slot) = slots.get(root).and_then(Weak::upgrade) {
            return slot;
        }
        let slot = Arc::new(Slot::default());
        slots.insert(root.into(), Arc::downgrade(&slot));
        slot
    }
    pub(in crate::tts) fn get(
        &self,
        model: &ManagedRuntimeModelDefinition,
        store: &Path,
    ) -> Result<Option<ModelLease>, String> {
        let roots = self.roots.load();
        let Some(cached) = roots
            .get(&(model.provider_id, model.model_id))
            .filter(|entry| entry.store == store)
        else {
            return Ok(None);
        };
        let claim = cached.slot.reader()?;
        Ok(cached
            .slot
            .current
            .load_full()
            .map(|generation| ModelLease { claim, generation }))
    }
    /// Called only during inventory or cold preparation. Recheck under the same
    /// destination claim used by atomic activation, including an empty target.
    pub(in crate::tts) fn discover(
        &self,
        model: &'static ManagedRuntimeModelDefinition,
        store: &Path,
        container: &Path,
    ) -> Result<Option<ModelLease>, String> {
        if !container.is_dir() {
            return Ok(None);
        }
        let container = container.canonicalize().map_err(|e| e.to_string())?;
        let Some(payload) = model.prepared_payload(&container) else {
            return Ok(None);
        };
        let root = payload
            .ancestors()
            .take_while(|p| p.starts_with(&container))
            .find(|p| p.join(crate::artifact_install::RECEIPT_FILE).exists())
            .unwrap_or(&container)
            .to_path_buf();
        let slot = self.slot(&root);
        let claim = slot.reader()?;
        let Some(payload) = model.prepared_payload(&container) else {
            return Ok(None);
        };
        let payload = payload.canonicalize().map_err(|e| e.to_string())?;
        let stamp = Stamp::read(&root)?;
        let receipt_path = root.join(crate::artifact_install::RECEIPT_FILE);
        let generation = if receipt_path.exists() {
            let receipt = crate::artifact_install::read_receipt(&root)
                .ok_or("The model installation receipt is invalid. Reinstall from Model Hub.")?;
            if receipt.artifact_id != format!("{}:{}", model.provider_id, model.model_id) {
                return Err("The model receipt belongs to another provider/model.".into());
            }
            receipt.generation
        } else {
            slot.current
                .load()
                .as_ref()
                .filter(|prior| prior.stamp == stamp && prior.binding.model_path == payload)
                .map(|prior| prior.binding.model_generation.clone())
                .unwrap_or_else(|| format!("observed:{}", uuid::Uuid::new_v4()))
        };
        let generation = Arc::new(Generation {
            binding: ModelBinding {
                provider_id: model.provider_id.into(),
                model_id: model.model_id.into(),
                model_path: payload,
                model_root: root,
                model_generation: generation,
            },
            stamp,
        });
        slot.current.store(Some(generation.clone()));
        self.roots.rcu(|current| {
            let mut next = (**current).clone();
            next.insert(
                (model.provider_id, model.model_id),
                CachedRoot {
                    store: store.into(),
                    target: generation.binding.model_root.clone(),
                    slot: slot.clone(),
                },
            );
            Arc::new(next)
        });
        Ok(Some(ModelLease { claim, generation }))
    }
    pub(in crate::tts) fn removal_target(
        &self,
        model: &ManagedRuntimeModelDefinition,
        store: &Path,
    ) -> Option<PathBuf> {
        self.roots
            .load()
            .get(&(model.provider_id, model.model_id))
            .filter(|entry| entry.store == store)
            .map(|entry| entry.target.clone())
    }

    pub(in crate::tts) fn forget(&self, model: &ManagedRuntimeModelDefinition) {
        self.roots.rcu(|current| {
            let mut next = (**current).clone();
            next.remove(&(model.provider_id, model.model_id));
            Arc::new(next)
        });
    }
    pub(in crate::tts) fn begin_mutation(
        &self,
        model: &ManagedRuntimeModelDefinition,
        root: &Path,
        session: Option<Arc<SpeechRuntimeSession>>,
    ) -> Result<ModelMutation, String> {
        // Existing targets and future targets share their canonical parent/path.
        let root = if root.exists() {
            root.canonicalize()
        } else {
            root.parent()
                .ok_or("The model destination needs a parent.")?
                .canonicalize()
                .map(|parent| parent.join(root.file_name().unwrap()))
        }
        .map_err(|e| format!("The model destination is unavailable: {e}"))?;
        let slot = self.slot(&root);
        slot.access
            .compare_exchange(0, MUTATING, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| BUSY)?;
        let guard = ModelMutation {
            slot,
            provider_id: model.provider_id.into(),
            model_id: model.model_id.into(),
            root,
            revision: self.next_mutation.fetch_add(1, Ordering::AcqRel) + 1,
            session,
            committed: false,
            retired: false,
        };
        guard.retire()
    }
}

pub(in crate::tts) struct ModelMutation {
    slot: Arc<Slot>,
    provider_id: String,
    model_id: String,
    root: PathBuf,
    revision: u64,
    session: Option<Arc<SpeechRuntimeSession>>,
    committed: bool,
    retired: bool,
}
impl ModelMutation {
    fn control(&self, action: &str) -> Result<(), String> {
        let Some(session) = &self.session else {
            return Ok(());
        };
        if !session.is_active() {
            return if action == "retire" {
                Err("The Speech session changed during model admission. Retry after it finishes stopping; prior files were preserved.".into())
            } else {
                Ok(())
            };
        }
        let mut response = session.blocking_post("listen/model-access", Duration::from_secs(10))?
            .header("content-type", "application/json")
            .send(serde_json::to_vec(&serde_json::json!({"action": action, "provider_id": self.provider_id, "model_id": self.model_id, "model_root": self.root, "revision": self.revision})).expect("model access request"))
            .map_err(|e| format!("Speech model access acknowledgment failed ({action}); retry when the session recovers: {e}"))?;
        let body = response
            .body_mut()
            .read_to_string()
            .map_err(|e| e.to_string())?;
        let result: serde_json::Value = serde_json::from_str(&body)
            .map_err(|_| "Invalid Speech model access acknowledgment.")?;
        if result["action"] != action || result["revision"] != self.revision {
            return Err("The Speech worker did not confirm generation admission.".into());
        }
        Ok(())
    }
    fn retire(mut self) -> Result<Self, String> {
        self.retired = true;
        self.control("retire")?;
        Ok(self)
    }
}
impl ActivationGuard for ModelMutation {
    fn committed(&mut self) {
        self.committed = true;
        self.slot.current.store(None);
    }
}
impl Drop for ModelMutation {
    fn drop(&mut self) {
        if self.retired {
            if let Err(error) = self.control(if self.committed { "commit" } else { "restore" }) {
                log::warn!("Model mutation finished; retry preparation after the Speech session recovers: {error}");
            }
        }
        self.slot.access.store(0, Ordering::Release);
    }
}

#[cfg(test)]
pub(super) mod tests;
