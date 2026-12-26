//! Coalesced live-engine preparation. Readiness belongs to the engine lease,
//! never to this queue; its generation only owns the background worker.

use crate::cancellation::{Cancellation, CancellationScope};
use std::sync::{Arc, Mutex, Weak};

use crate::model_readiness::{EngineReadiness, Preparation, PreparationFailure};

/// Only cold background preparation watches recording demand. Dropping this
/// scope ends its watcher without joining or adding waits to recording/inference.
#[cfg(any(test, not(feature = "ci-mock-transcription")))]
pub(crate) struct BackgroundPreparation {
    scope: CancellationScope,
    finished: Arc<std::sync::atomic::AtomicBool>,
}
#[cfg(any(test, not(feature = "ci-mock-transcription")))]
impl BackgroundPreparation {
    pub(crate) fn start(
        gate: Arc<crate::inference_admission::InferenceAdmission>,
        parent: &Cancellation,
    ) -> Result<Self, String> {
        use std::sync::atomic::{AtomicBool, Ordering};
        let scope = CancellationScope::child(parent);
        let token = scope.token();
        let finished = Arc::new(AtomicBool::new(false));
        let stop = finished.clone();
        std::thread::Builder::new()
            .name("stt-background-preparation-demand".into())
            .spawn(move || {
                while !stop.load(Ordering::Acquire) && !token.is_cancelled() {
                    if gate.is_closed() || gate.background_must_yield() {
                        token.cancel();
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            })
            .map_err(|error| format!("Cannot supervise background model preparation: {error}"))?;
        Ok(Self { scope, finished })
    }
    pub(crate) fn token(&self) -> Arc<Cancellation> {
        self.scope.token()
    }
}
#[cfg(any(test, not(feature = "ci-mock-transcription")))]
impl Drop for BackgroundPreparation {
    fn drop(&mut self) {
        self.finished
            .store(true, std::sync::atomic::Ordering::Release);
    }
}

/// The engine and its identity have one authority. Taking an engine retains
/// its identity for status queries; only the matching generation can restore.
pub(crate) struct EngineSlot<E> {
    engine: Option<E>,
    model_id: Option<String>,
    generation: u64,
    readiness: Arc<EngineReadiness>,
}

pub(crate) struct TakenEngine<E> {
    pub(crate) engine: E,
    generation: u64,
}

impl<E> EngineSlot<E> {
    pub(crate) fn with_readiness(readiness: Arc<EngineReadiness>) -> Self {
        Self {
            readiness,
            engine: None,
            model_id: None,
            generation: 0,
        }
    }
    pub(crate) fn model_id(&self) -> Option<String> {
        self.model_id.clone()
    }
    pub(crate) fn is_loaded(&self) -> bool {
        // The handle remains resident while inference has taken it. Cache
        // readiness is narrower: it can be claimed only when back in the slot.
        self.model_id.is_some()
    }
    pub(crate) fn prepared(&self, model_id: &str) -> Option<&E> {
        (self.model_id.as_deref() == Some(model_id))
            .then_some(self.engine.as_ref())
            .flatten()
    }
    pub(crate) fn activate_observed(
        &mut self,
        model_id: String,
        engine: E,
        alive: Option<Weak<std::sync::atomic::AtomicBool>>,
    ) {
        assert!(
            self.engine.is_none(),
            "release the previous engine before activation"
        );
        self.generation += 1;
        self.readiness.activate(&model_id, alive);
        self.model_id = Some(model_id);
        self.engine = Some(engine);
    }
    pub(crate) fn remove(&mut self) -> Option<E> {
        self.generation += 1;
        self.model_id = None;
        self.readiness.remove();
        self.engine.take()
    }
    pub(crate) fn take(&mut self, model_id: &str) -> Option<TakenEngine<E>> {
        if self.model_id.as_deref() != Some(model_id) {
            return None;
        }
        self.engine.take().map(|engine| TakenEngine {
            engine,
            generation: self.generation,
        })
    }
    pub(crate) fn restore(&mut self, taken: TakenEngine<E>) -> Result<(), E> {
        if taken.generation != self.generation || self.engine.is_some() {
            return Err(taken.engine);
        }
        self.engine = Some(taken.engine);
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct ModelPreloads {
    state: Mutex<State>,
    readiness: Arc<EngineReadiness>,
}

#[derive(Default)]
struct State {
    generation: u64,
    worker: Option<u64>,
    pending: Option<Preload>,
    active: Weak<Cancellation>,
}

pub(crate) struct Preload {
    pub(crate) model_id: String,
    pub(crate) startup: bool,
    scope: CancellationScope,
    pub(crate) preparation: Preparation,
}

impl Preload {
    pub(crate) fn cancellation(&self) -> Arc<Cancellation> {
        self.scope.token()
    }
}

impl ModelPreloads {
    pub(crate) fn with_readiness(readiness: Arc<EngineReadiness>) -> Self {
        Self {
            readiness,
            state: Mutex::default(),
        }
    }
    /// Latest queued request wins. A native load already executing drains;
    /// replacing a queued request cancels only that request's children.
    pub(crate) fn submit(
        self: &Arc<Self>,
        model_id: String,
        parent: Option<&Cancellation>,
    ) -> Option<PreloadWorker> {
        let scope = parent.map(CancellationScope::child).unwrap_or_default();
        if scope.token().is_cancelled() {
            return None;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let superseded = state.pending.replace(Preload {
            preparation: self.readiness.begin(&model_id),
            model_id,
            scope,
            startup: parent.is_none(),
        });
        let worker = if state.worker.is_none() {
            state.generation += 1;
            let generation = state.generation;
            state.worker = Some(generation);
            Some(PreloadWorker {
                failure: state
                    .pending
                    .as_ref()
                    .unwrap()
                    .preparation
                    .failure_reporter(),
                queue: self.clone(),
                generation,
            })
        } else {
            None
        };
        drop(state);
        // Cancellation callbacks must never run under the queue's mutex.
        drop(superseded);
        worker
    }

    pub(crate) fn cancel_all(&self) {
        let (active, pending) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (state.active.upgrade(), state.pending.take())
        };
        if let Some(active) = active {
            active.cancel();
        }
        drop(pending);
    }
}

pub(crate) struct PreloadWorker {
    failure: PreparationFailure,
    queue: Arc<ModelPreloads>,
    generation: u64,
}

impl PreloadWorker {
    pub(crate) fn failure_reporter(&self) -> PreparationFailure {
        self.failure.clone()
    }
    pub(crate) fn next(&self) -> Option<Preload> {
        let mut state = self.queue.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.worker != Some(self.generation) {
            return None;
        }
        let request = state.pending.take();
        if let Some(request) = request.as_ref() {
            state.active = Arc::downgrade(&request.cancellation());
        } else {
            state.worker = None;
            state.active = Weak::new();
        }
        request
    }
}

impl Drop for PreloadWorker {
    fn drop(&mut self) {
        let pending = {
            let mut state = self.queue.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.worker != Some(self.generation) {
                return;
            }
            state.worker = None;
            state.active = Weak::new();
            state.pending.take()
        };
        drop(pending);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn recording_demand_only_cancels_its_background_preparation() {
        let parent = Cancellation::default();
        let gate = Arc::new(crate::inference_admission::InferenceAdmission::default());
        let independent = Arc::new(crate::inference_admission::InferenceAdmission::default());
        let work = BackgroundPreparation::start(gate.clone(), &parent).unwrap();
        let peer = BackgroundPreparation::start(independent, &parent).unwrap();
        let recording = gate.reserve_dictation();
        tokio::time::timeout(
            std::time::Duration::from_millis(200),
            work.token().cancelled(),
        )
        .await
        .unwrap();
        assert!(!peer.token().is_cancelled());
        assert!(!parent.is_cancelled());
        drop(recording);
        drop(peer);
        drop(work);
    }
    #[tokio::test]
    async fn shutdown_cancels_background_preparation_and_scope_drop_preserves_parent() {
        let parent = Cancellation::default();
        let gate = Arc::new(crate::inference_admission::InferenceAdmission::default());
        let work = BackgroundPreparation::start(gate.clone(), &parent).unwrap();
        gate.close();
        tokio::time::timeout(
            std::time::Duration::from_millis(200),
            work.token().cancelled(),
        )
        .await
        .unwrap();
        drop(work);
        assert!(!parent.is_cancelled());
    }

    #[test]
    fn engine_identity_is_atomic_and_stale_restore_cannot_replace_new_engine() {
        use crate::model_platform::ModelReadinessState as Status;
        let readiness = Arc::new(EngineReadiness::default());
        let mut slot = EngineSlot::with_readiness(readiness.clone());
        slot.activate_observed("a".into(), "engine a", None);
        assert_eq!(readiness.for_model("a", true).state, Status::Ready);
        assert_eq!(slot.prepared("a"), Some(&"engine a"));
        assert!(slot.prepared("b").is_none());
        assert!(slot.take("b").is_none());
        let a = slot.take("a").unwrap();
        assert_eq!(readiness.for_model("a", true).state, Status::Ready);
        assert!(slot.is_loaded());
        assert!(slot.prepared("a").is_none());
        assert_eq!(slot.model_id().as_deref(), Some("a"));
        slot.restore(a).unwrap();
        let a = slot.take("a").unwrap();
        assert!(slot.remove().is_none());
        slot.activate_observed("b".into(), "engine b", None);
        assert_eq!(readiness.for_model("a", true).state, Status::Installed);
        assert_eq!(readiness.for_model("b", true).state, Status::Ready);
        assert_eq!(slot.restore(a), Err("engine a"));
        assert_eq!(slot.prepared("b"), Some(&"engine b"));
        assert_eq!(slot.remove(), Some("engine b"));
        assert_eq!(readiness.for_model("b", true).state, Status::Installed);
        assert!(slot.model_id().is_none());
        assert!(!slot.is_loaded());
    }

    #[test]
    fn queue_cancellation_and_supersession_update_only_their_preparation() {
        use crate::model_platform::ModelReadinessState as Status;
        let readiness = Arc::new(EngineReadiness::default());
        let queue = Arc::new(ModelPreloads::with_readiness(readiness.clone()));
        let worker = queue.submit("a".into(), None).unwrap();
        let late_failure = worker.failure_reporter();
        let running = worker.next().unwrap();
        queue.submit("b".into(), None);
        queue.submit("c".into(), None);
        assert_eq!(readiness.for_model("a", true).state, Status::Preparing);
        assert_eq!(readiness.for_model("b", true).state, Status::Installed);
        assert_eq!(readiness.for_model("c", true).state, Status::Preparing);
        queue.cancel_all();
        // Running native work is still draining and owns its ticket.
        assert!(running.cancellation().is_cancelled());
        assert_eq!(readiness.for_model("a", true).state, Status::Preparing);
        assert_eq!(readiness.for_model("c", true).state, Status::Installed);
        drop(running);
        assert_eq!(readiness.for_model("a", true).state, Status::Installed);
        queue.submit("a".into(), None);
        late_failure.failed("old worker failure".into());
        assert_eq!(readiness.for_model("a", true).state, Status::Preparing);
        drop(worker);
        assert_eq!(readiness.for_model("a", true).state, Status::Installed);
    }

    #[test]
    fn readiness_reads_do_not_wait_for_the_engine_or_queue_mutex() {
        let readiness = Arc::new(EngineReadiness::default());
        let mut slot = EngineSlot::with_readiness(readiness.clone());
        slot.activate_observed("a".into(), (), None);
        let slot = Mutex::new(slot);
        let queue = ModelPreloads::with_readiness(readiness.clone());
        let _engine_guard = slot.lock().unwrap();
        let _queue_guard = queue.state.lock().unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            sender.send(readiness.for_model("a", true).state).unwrap();
        });
        assert_eq!(
            receiver
                .recv_timeout(std::time::Duration::from_secs(1))
                .unwrap(),
            crate::model_platform::ModelReadinessState::Ready
        );
        reader.join().unwrap();
    }

    #[test]
    fn latest_queued_request_wins_and_old_worker_cannot_clear_new_worker() {
        let queue = Arc::new(ModelPreloads::default());
        let old = queue.submit("a".into(), None).unwrap();
        let active = old.next().unwrap();
        assert_eq!(active.model_id, "a");
        assert!(active.startup);
        assert!(queue.submit("b".into(), None).is_none());
        let superseded = queue
            .state
            .lock()
            .unwrap()
            .pending
            .as_ref()
            .unwrap()
            .cancellation();
        assert!(queue.submit("c".into(), None).is_none());
        assert!(superseded.is_cancelled());
        assert!(!active.cancellation().is_cancelled());
        assert_eq!(old.next().unwrap().model_id, "c");
        assert!(old.next().is_none());
        let new = queue.submit("d".into(), None).unwrap();
        drop(old);
        assert_eq!(new.next().unwrap().model_id, "d");
        assert!(new.next().is_none());
    }

    #[test]
    fn cancellation_tracks_parent_without_cancelling_newer_request() {
        let queue = Arc::new(ModelPreloads::default());
        let parent = Cancellation::default();
        let worker = queue.submit("a".into(), Some(&parent)).unwrap();
        let active = worker.next().unwrap();
        assert!(!active.startup);
        queue.submit("b".into(), None);
        parent.cancel();
        assert!(active.cancellation().is_cancelled());
        let next = worker.next().unwrap();
        assert!(!next.cancellation().is_cancelled());
        assert!(queue.submit("c".into(), Some(&parent)).is_none());
        assert!(worker.next().is_none());
    }

    #[test]
    fn shutdown_and_abandoned_worker_cancel_queued_children() {
        let queue = Arc::new(ModelPreloads::default());
        let worker = queue.submit("a".into(), None).unwrap();
        let active = worker.next().unwrap();
        queue.submit("b".into(), None);
        let pending = queue
            .state
            .lock()
            .unwrap()
            .pending
            .as_ref()
            .unwrap()
            .cancellation();
        queue.cancel_all();
        assert!(active.cancellation().is_cancelled());
        assert!(pending.is_cancelled());
        assert!(worker.next().is_none());
        let worker = queue.submit("c".into(), None).unwrap();
        let pending = queue
            .state
            .lock()
            .unwrap()
            .pending
            .as_ref()
            .unwrap()
            .cancellation();
        drop(worker);
        assert!(pending.is_cancelled());
        assert!(queue.submit("d".into(), None).is_some());
    }
}
