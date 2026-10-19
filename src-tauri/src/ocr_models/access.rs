//! Model ownership stored inside the existing OCR route-cache mutex. Capture
//! admission adds atomic lease bookkeeping, never another lock or filesystem IO.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
};

#[derive(Debug)]
struct Epoch {
    generation: u64,
    open: AtomicBool,
    readers: AtomicUsize,
}
#[derive(Debug)]
struct Entry {
    current: Arc<Epoch>,
    retired: Vec<Arc<Epoch>>,
    root: Option<PathBuf>,
    mutating: bool,
}
#[derive(Debug, Default)]
pub(super) struct Access {
    entries: HashMap<String, Entry>,
    next: u64,
}
#[derive(Debug)]
pub(crate) struct ReadLease(Arc<Epoch>);
impl Clone for ReadLease {
    fn clone(&self) -> Self {
        self.0.readers.fetch_add(1, Ordering::Acquire);
        Self(self.0.clone())
    }
}
impl Drop for ReadLease {
    fn drop(&mut self) {
        self.0.readers.fetch_sub(1, Ordering::Release);
    }
}
impl ReadLease {
    pub(crate) fn valid(&self) -> bool {
        self.0.open.load(Ordering::Acquire)
    }
    pub(crate) fn generation(&self) -> u64 {
        self.0.generation
    }
    #[cfg(test)]
    pub(crate) fn fixture(generation: u64) -> Self {
        Self(Arc::new(Epoch {
            generation,
            open: AtomicBool::new(true),
            readers: AtomicUsize::new(1),
        }))
    }
    #[cfg(test)]
    pub(crate) fn invalidate_fixture(&self) {
        self.0.open.store(false, Ordering::Release);
    }
}
pub(super) struct Mutation {
    id: String,
    epochs: Vec<(Arc<Epoch>, bool)>,
}
impl Mutation {
    pub(super) fn has_readers(&self) -> bool {
        self.epochs
            .iter()
            .any(|(e, _)| e.readers.load(Ordering::Acquire) > 0)
    }
    pub(super) fn only_idle_worker(&self, warm: Option<&ReadLease>) -> bool {
        self.epochs.iter().all(|(epoch, _)| {
            let allowed = usize::from(warm.is_some_and(|lease| Arc::ptr_eq(&lease.0, epoch)));
            epoch.readers.load(Ordering::Acquire) <= allowed
        })
    }
}
impl Access {
    fn new_epoch(&mut self) -> Arc<Epoch> {
        self.next = self.next.wrapping_add(1).max(1);
        Arc::new(Epoch {
            generation: self.next,
            open: AtomicBool::new(true),
            readers: AtomicUsize::new(0),
        })
    }
    fn ensure(&mut self, id: &str) {
        if !self.entries.contains_key(id) {
            let epoch = self.new_epoch();
            self.entries.insert(
                id.into(),
                Entry {
                    current: epoch,
                    retired: Vec::new(),
                    root: None,
                    mutating: false,
                },
            );
        }
    }
    pub(super) fn set_root(&mut self, id: &str, root: &Path) -> bool {
        self.ensure(id);
        let state = &self.entries[id];
        if state.mutating {
            return false;
        }
        if state.root.as_deref().is_some_and(|r| r != root) {
            self.advance(id);
        }
        self.entries.get_mut(id).unwrap().root = Some(root.to_owned());
        true
    }
    pub(super) fn selection_read(&mut self, id: &str) -> Option<ReadLease> {
        self.ensure(id);
        self.read(id)
    }
    pub(super) fn read(&self, id: &str) -> Option<ReadLease> {
        let state = self.entries.get(id)?;
        if state.mutating || !state.current.open.load(Ordering::Acquire) {
            return None;
        }
        state.current.readers.fetch_add(1, Ordering::Acquire);
        Some(ReadLease(state.current.clone()))
    }
    pub(super) fn begin(&mut self, id: &str) -> Result<Mutation, String> {
        self.ensure(id);
        let state = self.entries.get_mut(id).unwrap();
        if state.mutating {
            return Err("This OCR model is already being changed.".into());
        }
        state
            .retired
            .retain(|e| e.readers.load(Ordering::Acquire) > 0);
        let epochs = std::iter::once(&state.current)
            .chain(&state.retired)
            .map(|epoch| (epoch.clone(), epoch.open.swap(false, Ordering::AcqRel)))
            .collect();
        state.mutating = true;
        Ok(Mutation {
            id: id.into(),
            epochs,
        })
    }
    pub(super) fn advance(&mut self, id: &str) {
        self.ensure(id);
        let next = self.new_epoch();
        let state = self.entries.get_mut(id).unwrap();
        state.current.open.store(false, Ordering::Release);
        let old = std::mem::replace(&mut state.current, next);
        if old.readers.load(Ordering::Acquire) > 0 {
            state.retired.push(old);
        }
        state
            .retired
            .retain(|e| e.readers.load(Ordering::Acquire) > 0);
        state.root = None;
    }
    pub(super) fn finish(&mut self, ticket: Mutation, committed: bool) {
        if !committed {
            let current = self.entries.get(&ticket.id).map(|state| &state.current);
            for (epoch, open) in ticket.epochs {
                // Selection/storage can advance an epoch while a failed commit
                // is unwinding. Rollback must never reopen that retired route.
                let still_current = current.is_some_and(|current| Arc::ptr_eq(current, &epoch));
                epoch.open.store(open && still_current, Ordering::Release);
            }
        }
        if let Some(state) = self.entries.get_mut(&ticket.id) {
            state.mutating = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn leases_close_stale_admission_and_failed_mutation_restores_only_current_epoch() {
        let mut access = Access::default();
        access.set_root("a", Path::new("/a"));
        access.set_root("b", Path::new("/b"));
        let read = access.read("a").unwrap();
        let warm = read.clone();
        let peer = access.read("b").unwrap();
        let ticket = access.begin("a").unwrap();
        assert!(ticket.has_readers());
        assert!(!read.valid());
        assert!(peer.valid());
        assert!(access.read("a").is_none());
        assert!(access.begin("a").is_err());
        drop(read);
        assert!(ticket.has_readers());
        drop(warm);
        assert!(!ticket.has_readers());
        access.finish(ticket, false);
        assert!(access.read("a").unwrap().valid());
    }
    #[test]
    fn committed_replacement_and_storage_switch_never_reopen_old_routes() {
        let mut access = Access::default();
        access.set_root("a", Path::new("/local"));
        let old = access.read("a").unwrap();
        access.set_root("a", Path::new("/external"));
        let current = access.read("a").unwrap();
        assert!(!old.valid());
        assert_ne!(old.generation(), current.generation());
        let ticket = access.begin("a").unwrap();
        assert!(ticket.has_readers());
        access.finish(ticket, false);
        assert!(!old.valid());
        assert!(current.valid());
        drop(old);
        drop(current);
        let ticket = access.begin("a").unwrap();
        assert!(!ticket.has_readers());
        access.advance("a");
        access.finish(ticket, true);
        access.set_root("a", Path::new("/external"));
        assert!(access.read("a").unwrap().valid());
    }
    #[test]
    fn busy_mutation_cannot_flush_a_warm_worker_before_its_capture_drains() {
        let mut access = Access::default();
        access.set_root("model", Path::new("/model"));
        let warm = access.read("model").unwrap();
        let capture = warm.clone();
        let ticket = access.begin("model").unwrap();
        assert!(!ticket.only_idle_worker(Some(&warm)));
        drop(capture);
        assert!(ticket.only_idle_worker(Some(&warm)));
        assert!(!ticket.only_idle_worker(None));
        drop(warm);
        assert!(ticket.only_idle_worker(None));
        access.finish(ticket, false);
    }
    #[test]
    #[ignore = "explicit cache-only source timing diagnostic; physical app latency remains separate"]
    fn cached_route_admission_timing_during_unrelated_preparation() {
        use std::{
            sync::{Barrier, Mutex},
            time::Instant,
        };
        struct State {
            route: super::super::CachedRoute,
            access: Access,
        }
        fn measure(cache: &Mutex<State>, leased: bool) -> serde_json::Value {
            let mut samples = Vec::with_capacity(2000);
            for _ in 0..2000 {
                let began = Instant::now();
                let state = cache.lock().unwrap();
                let route = state.route.clone();
                let lease = leased.then(|| state.access.read("selected").unwrap());
                drop(state);
                std::hint::black_box((route, lease));
                samples.push(began.elapsed().as_secs_f64() * 1_000_000.);
            }
            samples.sort_by(|a, b| a.total_cmp(b));
            serde_json::json!({"p50_us":samples[1000],"p95_us":samples[1900],"max_us":samples[1999]})
        }
        let mut access = Access::default();
        access.set_root("selected", Path::new("/cached/model"));
        access.set_root("preparing", Path::new("/other"));
        let state = Arc::new(Mutex::new(State {
            route: super::super::CachedRoute {
                backend: super::super::OcrBackendKind::TransformersVl,
                catalog_id: "selected".into(),
                install_dir: "/cached/model".into(),
            },
            access,
        }));
        let idle =
            serde_json::json!({"baseline":measure(&state,false),"leased":measure(&state,true)});
        let stop = Arc::new(AtomicBool::new(false));
        let began = Arc::new(Barrier::new(2));
        let mutations = Arc::new(AtomicUsize::new(0));
        let peer = state.clone();
        let done = stop.clone();
        let ready = began.clone();
        let count = mutations.clone();
        let worker = std::thread::spawn(move || {
            ready.wait();
            while !done.load(Ordering::Acquire) {
                {
                    let mut state = peer.lock().unwrap();
                    let mutation = state.access.begin("preparing").unwrap();
                    assert!(!mutation.has_readers());
                    state.access.advance("preparing");
                    state.access.finish(mutation, true);
                }
                count.fetch_add(1, Ordering::Relaxed);
                std::thread::yield_now();
            }
        });
        began.wait();
        let concurrent =
            serde_json::json!({"baseline":measure(&state,false),"leased":measure(&state,true)});
        stop.store(true, Ordering::Release);
        worker.join().unwrap();
        assert!(state
            .lock()
            .unwrap()
            .access
            .read("selected")
            .unwrap()
            .valid());
        println!(
            "OCR_ROUTE_DIAGNOSTIC {}",
            serde_json::json!({"samples_per_phase":2000,"idle":idle,"simulated_unrelated_preparation":concurrent,"preparation_mutations":mutations.load(Ordering::Relaxed),"native_cache_only":true,"installed_app":false,"physical_budget_acceptance":false})
        );
    }
    #[test]
    fn rollback_racing_new_selection_never_reopens_the_retired_capture_epoch() {
        let mut access = Access::default();
        access.set_root("old", Path::new("/model"));
        let read = access.read("old").unwrap();
        let ticket = access.begin("old").unwrap();
        access.advance("old");
        assert!(access.read("old").is_none());
        access.finish(ticket, false);
        assert!(!read.valid());
        let current = access.read("old").unwrap();
        assert!(current.valid());
        assert_ne!(read.generation(), current.generation());
    }
}
