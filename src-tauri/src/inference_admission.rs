//! Admission belongs to one engine owner, not to all speech in the app.
//! Uncontended recording/final inference uses atomics; only competing work
//! registers a blocking waiter. Cancellation releases demand, never a running
//! inference lease. The native worker must actually drain before reuse.

use crate::cancellation::Cancellation;
#[cfg(any(test, not(feature = "ci-mock-transcription")))]
use std::sync::atomic::AtomicBool;
use std::sync::{
    atomic::{AtomicU8, AtomicUsize, Ordering::SeqCst},
    Arc, Condvar, Mutex,
};
use std::time::{Duration, Instant};
const FREE: u8 = 0;
const PREPARING: u8 = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Priority {
    Dictation = 1,
    #[cfg(any(test, not(feature = "ci-mock-transcription")))]
    Preparation = PREPARING,
    Background = 3,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AdmissionError {
    Cancelled,
    Closed,
    PreparationTimeout,
}

impl std::fmt::Display for AdmissionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Cancelled => "Transcription cancelled.",
            Self::Closed => "Transcription engine is shutting down.",
            Self::PreparationTimeout => "Transcription model took too long to prepare.",
        })
    }
}
impl std::error::Error for AdmissionError {}

#[derive(Default)]
pub(crate) struct InferenceAdmission {
    // The active lease's purpose and occupancy have one atomic authority.
    busy: AtomicU8,
    recording_demand: AtomicUsize,
    final_demand: AtomicUsize,
    #[cfg(any(test, not(feature = "ci-mock-transcription")))]
    idle_maintenance: AtomicBool,
    waiters: AtomicUsize,
    wait_mutex: Mutex<()>,
    changed: Condvar,
    shutdown: Cancellation,
}

impl InferenceAdmission {
    #[cfg(test)]
    pub(crate) fn reserve_dictation(self: &Arc<Self>) -> DictationReservation {
        DictationReservation::for_resources(vec![self.clone()].into(), 0)
    }

    pub(crate) fn close(&self) {
        self.shutdown.cancel();
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.shutdown.is_cancelled()
    }

    #[cfg(any(test, not(feature = "ci-mock-transcription")))]
    pub(crate) async fn closed(&self) {
        self.shutdown.cancelled().await;
    }

    pub(crate) fn background_must_yield(&self) -> bool {
        self.recording_demand.load(SeqCst) > 0 || self.final_demand.load(SeqCst) > 0
    }

    #[cfg(not(feature = "ci-mock-transcription"))]
    pub(crate) fn dictation_pending(&self) -> bool {
        self.final_demand.load(SeqCst) > 0
    }

    pub(crate) fn check(&self, cancellation: &Cancellation) -> Result<(), AdmissionError> {
        if cancellation.is_cancelled() {
            Err(AdmissionError::Cancelled)
        } else if self.is_closed() {
            Err(AdmissionError::Closed)
        } else {
            Ok(())
        }
    }

    fn allowed(&self, priority: Priority) -> bool {
        match priority {
            Priority::Dictation => true,
            #[cfg(any(test, not(feature = "ci-mock-transcription")))]
            Priority::Preparation => self.final_demand.load(SeqCst) == 0,
            Priority::Background => {
                self.recording_demand.load(SeqCst) == 0 && self.final_demand.load(SeqCst) == 0
            }
        }
    }

    fn claim_if(
        &self,
        priority: Priority,
        permitted: impl Fn() -> bool,
        wake_after_release: impl FnOnce(),
    ) -> bool {
        if self.is_closed()
            || !permitted()
            || self
                .busy
                .compare_exchange(FREE, priority as u8, SeqCst, SeqCst)
                .is_err()
        {
            return false;
        }
        // Demand can arrive between the first check and claiming the engine.
        if self.is_closed() || !permitted() {
            self.busy.store(FREE, SeqCst);
            wake_after_release();
            return false;
        }
        true
    }

    pub(crate) fn acquire(
        self: &Arc<Self>,
        priority: Priority,
        cancellation: &Cancellation,
    ) -> Result<InferenceLease, AdmissionError> {
        self.acquire_with_preparation_budget(priority, cancellation, None)
    }

    #[cfg(any(test, not(feature = "ci-mock-transcription")))]
    pub(crate) fn acquire_for_inference(
        self: &Arc<Self>,
        priority: Priority,
        cancellation: &Cancellation,
        preparation_budget: Duration,
    ) -> Result<InferenceLease, AdmissionError> {
        self.acquire_with_preparation_budget(priority, cancellation, Some(preparation_budget))
    }

    fn acquire_with_preparation_budget(
        self: &Arc<Self>,
        priority: Priority,
        cancellation: &Cancellation,
        preparation_budget: Option<Duration>,
    ) -> Result<InferenceLease, AdmissionError> {
        self.check(cancellation)?;
        let demand = (priority == Priority::Dictation).then(|| {
            self.final_demand.fetch_add(1, SeqCst);
            FinalDemand(self.clone())
        });
        if self.claim_if(
            priority,
            || self.allowed(priority),
            || self.notify_waiters(),
        ) {
            let lease = InferenceLease {
                admission: self.clone(),
                _demand: demand,
            };
            self.check(cancellation)?;
            return Ok(lease);
        }

        // Publish before taking the mutex. A returning lease now synchronizes
        // its notification with this wait, even if it returns before we sleep.
        self.waiters.fetch_add(1, SeqCst);
        let queued = Queued(self.clone());
        let wake = Arc::downgrade(self);
        let _cancel = cancellation.subscribe(move || {
            if let Some(admission) = wake.upgrade() {
                admission.notify_waiters();
            }
        });
        let wake = Arc::downgrade(self);
        let _shutdown = self.shutdown.subscribe(move || {
            if let Some(admission) = wake.upgrade() {
                admission.notify_waiters();
            }
        });
        let mut guard = self.wait_mutex.lock().unwrap_or_else(|e| e.into_inner());
        let mut preparation_deadline = None;
        loop {
            // Drop the wait mutex before demand/queue guards on every exit.
            if let Err(error) = self.check(cancellation) {
                drop(guard);
                return Err(error);
            }
            // This path already holds the wait mutex, so a raced release
            // notifies directly. Both paths use the same atomic claim policy.
            if self.claim_if(
                priority,
                || self.allowed(priority),
                || self.changed.notify_all(),
            ) {
                drop(guard);
                drop(queued);
                let lease = InferenceLease {
                    admission: self.clone(),
                    _demand: demand,
                };
                self.check(cancellation)?;
                return Ok(lease);
            }
            // Preserve the inference preparation budget without a separate
            // loading flag. Only an eligible request waiting on preparation
            // starts this clock; a recording reservation or another inference
            // retains its own queue/drain policy. Ready inference never reads
            // the clock here. Timeout abandons demand, never the active lease.
            if self.allowed(priority) && self.busy.load(SeqCst) == PREPARING {
                if let Some(budget) = preparation_budget {
                    let deadline =
                        *preparation_deadline.get_or_insert_with(|| Instant::now() + budget);
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        drop(guard);
                        return Err(AdmissionError::PreparationTimeout);
                    }
                    guard = self
                        .changed
                        .wait_timeout(guard, remaining)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                    continue;
                }
            }
            guard = self.changed.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
    }

    #[cfg(any(test, not(feature = "ci-mock-transcription")))]
    pub(crate) fn try_partial(self: &Arc<Self>) -> Option<InferenceLease> {
        if !self.claim_if(
            Priority::Dictation,
            || self.final_demand.load(SeqCst) == 0,
            || self.notify_waiters(),
        ) {
            return None;
        }
        Some(InferenceLease {
            admission: self.clone(),
            _demand: None,
        })
    }

    pub(crate) fn try_background(self: &Arc<Self>) -> Option<InferenceLease> {
        self.claim_if(
            Priority::Background,
            || self.allowed(Priority::Background),
            || self.notify_waiters(),
        )
        .then(|| InferenceLease {
            admission: self.clone(),
            _demand: None,
        })
    }

    #[cfg(any(test, not(feature = "ci-mock-transcription")))]
    pub(crate) fn request_idle_maintenance(&self) {
        self.idle_maintenance.store(true, SeqCst);
    }

    #[cfg(any(test, not(feature = "ci-mock-transcription")))]
    pub(crate) fn try_idle_maintenance(self: &Arc<Self>) -> Option<InferenceLease> {
        if !self.idle_maintenance.load(SeqCst) {
            return None;
        }
        let lease = self.try_background()?;
        self.idle_maintenance.store(false, SeqCst);
        Some(lease)
    }

    fn notify_waiters(&self) {
        if self.waiters.load(SeqCst) > 0 {
            let _guard = self.wait_mutex.lock().unwrap_or_else(|e| e.into_inner());
            self.changed.notify_all();
        }
    }

    /// Only after close: real native work keeps its lease until it returns.
    /// Called on the shutdown worker, never on the native UI event loop.
    pub(crate) fn drain(self: &Arc<Self>) {
        assert!(self.is_closed(), "close admission before draining it");
        self.waiters.fetch_add(1, SeqCst);
        let _queued = Queued(self.clone());
        let mut guard = self.wait_mutex.lock().unwrap_or_else(|e| e.into_inner());
        while self.busy.load(SeqCst) != FREE {
            guard = self.changed.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
    }
}

pub(crate) struct DictationReservation {
    admissions: Arc<[Arc<InferenceAdmission>]>,
    state: AtomicUsize,
}

const RESERVATION_RELEASED: usize = usize::MAX;

impl DictationReservation {
    pub(crate) fn for_resources(admissions: Arc<[Arc<InferenceAdmission>]>, key: usize) -> Self {
        admissions[key].recording_demand.fetch_add(1, SeqCst);
        Self {
            admissions,
            state: AtomicUsize::new(key),
        }
    }

    fn admission(&self, key: usize) -> &Arc<InferenceAdmission> {
        &self.admissions[key]
    }

    fn release_resource(&self, key: usize) {
        let admission = self.admission(key);
        admission.recording_demand.fetch_sub(1, SeqCst);
        #[cfg(any(test, not(feature = "ci-mock-transcription")))]
        admission.request_idle_maintenance();
        admission.notify_waiters();
    }

    /// Reserve the new resource before publishing the transfer. Cancellation
    /// races release exactly the resource that won the CAS; no new lock, heap
    /// allocation, model lookup or I/O enters recording's reservation path.
    pub(crate) fn retarget(&self, target: &Arc<InferenceAdmission>) -> bool {
        let Some(target_key) = self.admissions.iter().position(|a| Arc::ptr_eq(a, target)) else {
            return false;
        };
        loop {
            let current = self.state.load(SeqCst);
            if current == RESERVATION_RELEASED {
                return false;
            }
            if current == target_key {
                return true;
            }
            target.recording_demand.fetch_add(1, SeqCst);
            match self
                .state
                .compare_exchange(current, target_key, SeqCst, SeqCst)
            {
                Ok(_) => {
                    self.release_resource(current);
                    return true;
                }
                Err(_) => self.release_resource(target_key),
            }
        }
    }

    pub(crate) fn release(&self) {
        let current = self.state.swap(RESERVATION_RELEASED, SeqCst);
        if current != RESERVATION_RELEASED {
            self.release_resource(current);
        }
    }
}

impl Drop for DictationReservation {
    fn drop(&mut self) {
        self.release();
    }
}

struct FinalDemand(Arc<InferenceAdmission>);
impl Drop for FinalDemand {
    fn drop(&mut self) {
        self.0.final_demand.fetch_sub(1, SeqCst);
        self.0.notify_waiters();
    }
}

struct Queued(Arc<InferenceAdmission>);
impl Drop for Queued {
    fn drop(&mut self) {
        self.0.waiters.fetch_sub(1, SeqCst);
    }
}

pub(crate) struct InferenceLease {
    admission: Arc<InferenceAdmission>,
    _demand: Option<FinalDemand>,
}

impl Drop for InferenceLease {
    fn drop(&mut self) {
        self.admission.busy.store(FREE, SeqCst);
        self.admission.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_reservation_transfer_and_release_never_leak_or_underflow_demand() {
        for _ in 0..256 {
            let gates: Arc<[Arc<InferenceAdmission>]> = (0..3)
                .map(|_| Arc::new(InferenceAdmission::default()))
                .collect();
            let reservation = Arc::new(DictationReservation::for_resources(gates.clone(), 0));
            let ready = Arc::new(std::sync::Barrier::new(3));
            let workers: Vec<_> = (1..3)
                .map(|key| {
                    let reservation = reservation.clone();
                    let target = gates[key].clone();
                    let ready = ready.clone();
                    std::thread::spawn(move || {
                        ready.wait();
                        for _ in 0..16 {
                            reservation.retarget(&target);
                        }
                    })
                })
                .collect();
            ready.wait();
            reservation.release();
            for worker in workers {
                worker.join().unwrap();
            }
            reservation.release();
            assert!(!reservation.retarget(&gates[0]));
            for gate in gates.iter() {
                assert_eq!(gate.recording_demand.load(SeqCst), 0);
                assert!(gate.try_background().is_some());
            }
        }
    }
    use std::{sync::mpsc, thread};

    fn wait_until(predicate: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !predicate() {
            assert!(
                Instant::now() < deadline,
                "worker did not reach wait boundary"
            );
            thread::yield_now();
        }
    }

    #[test]
    fn recording_defers_shared_background_but_not_independent_engines() {
        let shared = Arc::new(InferenceAdmission::default());
        let independent = Arc::new(InferenceAdmission::default());
        let recording = shared.reserve_dictation();
        let token = Arc::new(Cancellation::default());
        let (sent, received) = mpsc::channel();
        let worker = {
            let gate = shared.clone();
            let token = token.clone();
            thread::spawn(move || {
                let lease = gate.acquire(Priority::Background, &token).unwrap();
                sent.send(()).unwrap();
                drop(lease);
            })
        };
        wait_until(|| shared.waiters.load(SeqCst) == 1);
        let _independent = independent.acquire(Priority::Background, &token).unwrap();
        assert!(received.try_recv().is_err());
        // A captured model can warm while its recording reserves the engine.
        // It is preparation, never final demand that terminates live partials.
        drop(shared.acquire(Priority::Preparation, &token).unwrap());
        assert_eq!(shared.final_demand.load(SeqCst), 0);
        // Partials belong to the live recording and can use its reserved engine.
        drop(
            shared
                .try_partial()
                .expect("partial should use reserved engine"),
        );
        recording.release();
        recording.release(); // Early completion and Drop cannot release twice.
        received.recv_timeout(Duration::from_millis(100)).unwrap();
        worker.join().unwrap();
        assert_eq!(shared.recording_demand.load(SeqCst), 0);
    }

    #[test]
    fn final_dictation_overtakes_queued_warmup_during_recording() {
        let gate = Arc::new(InferenceAdmission::default());
        let recording = gate.reserve_dictation();
        let active = gate.try_partial().unwrap();
        let (sent, received) = mpsc::channel();
        let (finish, finish_rx) = mpsc::channel();
        let warmup = {
            let gate = gate.clone();
            let sent = sent.clone();
            thread::spawn(move || {
                let _lease = gate
                    .acquire(Priority::Preparation, &Cancellation::default())
                    .unwrap();
                sent.send("warmup").unwrap();
            })
        };
        wait_until(|| gate.waiters.load(SeqCst) == 1);
        assert_eq!(gate.final_demand.load(SeqCst), 0);
        let final_inference = {
            let gate = gate.clone();
            thread::spawn(move || {
                let _lease = gate
                    .acquire(Priority::Dictation, &Cancellation::default())
                    .unwrap();
                sent.send("dictation").unwrap();
                finish_rx.recv().unwrap();
            })
        };
        wait_until(|| gate.final_demand.load(SeqCst) == 1 && gate.waiters.load(SeqCst) == 2);
        drop(active);
        assert_eq!(
            received.recv_timeout(Duration::from_secs(1)).unwrap(),
            "dictation"
        );
        assert!(received.try_recv().is_err());
        finish.send(()).unwrap();
        assert_eq!(
            received.recv_timeout(Duration::from_secs(1)).unwrap(),
            "warmup"
        );
        final_inference.join().unwrap();
        warmup.join().unwrap();
        drop(recording);
        assert!(gate.try_partial().is_some());
    }

    #[test]
    fn final_dictation_runs_before_queued_files_and_suppresses_partials() {
        let gate = Arc::new(InferenceAdmission::default());
        let token = Arc::new(Cancellation::default());
        let active = gate.acquire(Priority::Background, &token).unwrap();
        let (sent, received) = mpsc::channel();
        let (finish, finish_rx) = mpsc::channel();
        let dictation = {
            let gate = gate.clone();
            let token = token.clone();
            let sent = sent.clone();
            thread::spawn(move || {
                let _lease = gate.acquire(Priority::Dictation, &token).unwrap();
                sent.send("dictation").unwrap();
                finish_rx.recv().unwrap();
            })
        };
        wait_until(|| gate.final_demand.load(SeqCst) == 1 && gate.waiters.load(SeqCst) == 1);
        let background = {
            let gate = gate.clone();
            let token = token.clone();
            thread::spawn(move || {
                let _lease = gate.acquire(Priority::Background, &token).unwrap();
                sent.send("file").unwrap();
            })
        };
        wait_until(|| gate.waiters.load(SeqCst) == 2);
        drop(active);
        assert_eq!(
            received.recv_timeout(Duration::from_secs(1)).unwrap(),
            "dictation"
        );
        assert!(gate.try_partial().is_none());
        finish.send(()).unwrap();
        assert_eq!(
            received.recv_timeout(Duration::from_secs(1)).unwrap(),
            "file"
        );
        dictation.join().unwrap();
        background.join().unwrap();
    }

    #[test]
    fn queued_cancellation_wakes_without_entering_inference_or_releasing_active_work() {
        let gate = Arc::new(InferenceAdmission::default());
        let token = Arc::new(Cancellation::default());
        let active = gate.acquire(Priority::Background, &token).unwrap();
        let (sent, received) = mpsc::channel();
        let worker = {
            let gate = gate.clone();
            let token = token.clone();
            thread::spawn(move || {
                sent.send(gate.acquire(Priority::Dictation, &token).map(|_| ()))
                    .unwrap()
            })
        };
        wait_until(|| gate.waiters.load(SeqCst) == 1);
        token.cancel();
        assert_eq!(
            received.recv_timeout(Duration::from_millis(100)).unwrap(),
            Err(AdmissionError::Cancelled)
        );
        worker.join().unwrap();
        assert_ne!(gate.busy.load(SeqCst), FREE);
        assert!(gate.try_partial().is_none());
        assert_eq!(gate.final_demand.load(SeqCst), 0);
        drop(active);
        assert!(gate.try_partial().is_some());
    }

    #[test]
    fn cancelling_active_inference_never_releases_its_lease() {
        let gate = Arc::new(InferenceAdmission::default());
        let token = Cancellation::default();
        let active = gate.acquire(Priority::Dictation, &token).unwrap();
        token.cancel();
        assert!(gate.try_partial().is_none());
        drop(active);
        assert!(gate.try_partial().is_some());
    }

    #[test]
    fn idle_eviction_cannot_take_recording_or_draining_inference_resource() {
        let gate = Arc::new(InferenceAdmission::default());
        let recording = gate.reserve_dictation();
        assert!(gate.try_background().is_none());
        let inference = gate
            .acquire(Priority::Dictation, &Cancellation::default())
            .unwrap();
        recording.release();
        assert!(gate.try_background().is_none());
        drop(inference);
        assert!(gate.try_background().is_some());
    }

    #[test]
    fn shutdown_wakes_waiters_and_rejects_new_work() {
        let gate = Arc::new(InferenceAdmission::default());
        let reservation = gate.reserve_dictation();
        let (sent, received) = mpsc::channel();
        let worker = {
            let gate = gate.clone();
            thread::spawn(move || {
                sent.send(
                    gate.acquire(Priority::Background, &Cancellation::default())
                        .map(|_| ()),
                )
                .unwrap()
            })
        };
        wait_until(|| gate.waiters.load(SeqCst) == 1);
        gate.close();
        assert_eq!(
            received.recv_timeout(Duration::from_millis(100)).unwrap(),
            Err(AdmissionError::Closed)
        );
        worker.join().unwrap();
        drop(reservation);
        assert_eq!(
            gate.acquire(Priority::Dictation, &Cancellation::default())
                .map(|_| ()),
            Err(AdmissionError::Closed)
        );
    }

    #[test]
    fn shutdown_drain_waits_for_actual_native_lease() {
        let gate = Arc::new(InferenceAdmission::default());
        let active = gate
            .acquire(Priority::Dictation, &Cancellation::default())
            .unwrap();
        gate.close();
        let (sent, received) = mpsc::channel();
        let worker = {
            let gate = gate.clone();
            thread::spawn(move || {
                gate.drain();
                sent.send(()).unwrap();
            })
        };
        wait_until(|| gate.waiters.load(SeqCst) == 1);
        assert!(received.try_recv().is_err());
        drop(active);
        received.recv_timeout(Duration::from_millis(100)).unwrap();
        worker.join().unwrap();
        gate.drain(); // Already drained close is idempotent.
    }

    #[test]
    fn preparation_timeout_releases_queued_demand_without_releasing_running_loader() {
        let gate = Arc::new(InferenceAdmission::default());
        let active = gate
            .acquire(Priority::Preparation, &Cancellation::default())
            .unwrap();
        let (sent, received) = mpsc::channel();
        let worker = {
            let gate = gate.clone();
            thread::spawn(move || {
                sent.send(
                    gate.acquire_for_inference(
                        Priority::Dictation,
                        &Cancellation::default(),
                        Duration::from_millis(2),
                    )
                    .map(|_| ()),
                )
                .unwrap();
            })
        };
        assert_eq!(
            received.recv_timeout(Duration::from_millis(100)).unwrap(),
            Err(AdmissionError::PreparationTimeout)
        );
        worker.join().unwrap();
        assert_eq!(gate.busy.load(SeqCst), PREPARING);
        assert_eq!(gate.final_demand.load(SeqCst), 0);
        assert_eq!(gate.waiters.load(SeqCst), 0);
        assert!(gate.try_partial().is_none());
        drop(active);
        drop(
            gate.acquire_for_inference(
                Priority::Dictation,
                &Cancellation::default(),
                Duration::ZERO,
            )
            .unwrap(),
        );
    }

    #[test]
    fn preparation_budget_does_not_replace_recording_or_inference_queue_policy() {
        for reserved_recording in [false, true] {
            let gate = Arc::new(InferenceAdmission::default());
            let active_priority = if reserved_recording {
                Priority::Preparation
            } else {
                Priority::Background
            };
            let recording = reserved_recording.then(|| gate.reserve_dictation());
            let active = gate
                .acquire(active_priority, &Cancellation::default())
                .unwrap();
            let (sent, received) = mpsc::channel();
            let worker = {
                let gate = gate.clone();
                thread::spawn(move || {
                    sent.send(
                        gate.acquire_for_inference(
                            Priority::Background,
                            &Cancellation::default(),
                            Duration::ZERO,
                        )
                        .map(|_| ()),
                    )
                    .unwrap();
                })
            };
            wait_until(|| gate.waiters.load(SeqCst) == 1);
            assert!(received.recv_timeout(Duration::from_millis(10)).is_err());
            drop(recording);
            if reserved_recording {
                assert_eq!(
                    received.recv_timeout(Duration::from_millis(100)).unwrap(),
                    Err(AdmissionError::PreparationTimeout)
                );
                assert_eq!(gate.busy.load(SeqCst), PREPARING);
                drop(active);
            } else {
                drop(active);
                assert_eq!(
                    received.recv_timeout(Duration::from_millis(100)).unwrap(),
                    Ok(())
                );
            }
            worker.join().unwrap();
        }
    }

    #[test]
    fn cancelled_recordings_keep_idle_cleanup_requested_until_loader_and_new_recording_drain() {
        let gate = Arc::new(InferenceAdmission::default());
        let old = gate.reserve_dictation();
        let loader = gate
            .acquire(Priority::Preparation, &Cancellation::default())
            .unwrap();
        old.release();
        assert!(gate.try_idle_maintenance().is_none());
        let current = gate.reserve_dictation();
        drop(loader);
        assert!(gate.try_idle_maintenance().is_none());
        drop(old);
        assert!(gate.try_idle_maintenance().is_none());
        current.release();
        let cleanup = gate.try_idle_maintenance().unwrap();
        assert!(gate.try_idle_maintenance().is_none());
        drop(cleanup);
        assert!(gate.try_idle_maintenance().is_none());
    }

    #[test]
    fn new_idle_requests_during_cleanup_remain_pending_for_the_next_idle_lease() {
        let gate = Arc::new(InferenceAdmission::default());
        gate.request_idle_maintenance();
        let cleanup = gate.try_idle_maintenance().unwrap();
        gate.request_idle_maintenance();
        assert!(gate.try_idle_maintenance().is_none());
        drop(cleanup);
        assert!(gate.try_idle_maintenance().is_some());
        assert!(gate.try_idle_maintenance().is_none());
    }

    #[test]
    fn cancelled_final_demand_does_not_strand_background_after_active_work_drains() {
        for _ in 0..100 {
            let gate = Arc::new(InferenceAdmission::default());
            let active = gate
                .acquire(Priority::Background, &Cancellation::default())
                .unwrap();
            let token = Arc::new(Cancellation::default());
            let worker = {
                let gate = gate.clone();
                let token = token.clone();
                thread::spawn(move || gate.acquire(Priority::Dictation, &token).map(|_| ()))
            };
            wait_until(|| gate.final_demand.load(SeqCst) == 1);
            token.cancel();
            assert_eq!(worker.join().unwrap(), Err(AdmissionError::Cancelled));
            drop(active);
            drop(
                gate.acquire(Priority::Background, &Cancellation::default())
                    .unwrap(),
            );
        }
    }

    #[test]
    fn admission_lease_is_released_after_worker_panic() {
        let gate = Arc::new(InferenceAdmission::default());
        let result = std::panic::catch_unwind(|| {
            let _lease = gate
                .acquire(Priority::Dictation, &Cancellation::default())
                .unwrap();
            panic!("provider panic");
        });
        assert!(result.is_err());
        drop(
            gate.acquire(Priority::Background, &Cancellation::default())
                .unwrap(),
        );
    }

    #[test]
    fn reports_admission_timing_with_concurrent_background_load() {
        const SAMPLES: usize = 5_000;
        fn measure(gate: &Arc<InferenceAdmission>) -> Vec<u64> {
            let recording_resources: Arc<[Arc<InferenceAdmission>]> = vec![gate.clone()].into();
            let token = Cancellation::default();
            (0..SAMPLES)
                .map(|_| {
                    let started = Instant::now();
                    let reservation =
                        DictationReservation::for_resources(recording_resources.clone(), 0);
                    drop(
                        gate.acquire_for_inference(
                            Priority::Dictation,
                            &token,
                            Duration::from_secs(120),
                        )
                        .unwrap(),
                    );
                    reservation.release();
                    started.elapsed().as_nanos() as u64
                })
                .collect()
        }
        fn report(label: &str, mut values: Vec<u64>) {
            values.sort_unstable();
            println!("{label}: source admission only, debug build, n={}, p50={}ns p95={}ns p99={}ns max={}ns", values.len(), values[values.len()/2], values[values.len()*95/100], values[values.len()*99/100], values.last().unwrap());
        }
        let gate = Arc::new(InferenceAdmission::default());
        report("Uncontended reserve/final/release", measure(&gate));
        let start = Arc::new(std::sync::Barrier::new(5));
        let workers: Vec<_> = (0..4)
            .map(|_| {
                let gate = gate.clone();
                let start = start.clone();
                thread::spawn(move || {
                    start.wait();
                    let token = Cancellation::default();
                    for _ in 0..SAMPLES {
                        drop(gate.acquire(Priority::Background, &token).unwrap());
                    }
                })
            })
            .collect();
        start.wait();
        report(
            "Concurrent four-worker background reserve/final/release",
            measure(&gate),
        );
        for worker in workers {
            worker.join().unwrap();
        }
        assert_eq!(gate.waiters.load(SeqCst), 0);
        assert_eq!(gate.final_demand.load(SeqCst), 0);
        assert_eq!(gate.recording_demand.load(SeqCst), 0);
    }
}
