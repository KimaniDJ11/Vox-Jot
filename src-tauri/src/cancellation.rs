//! Cancellation owned by an operation, rather than by an inference engine.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, Weak,
};
use tokio::sync::Notify;

type Wake = dyn Fn() + Send + Sync;

#[derive(Default)]
pub(crate) struct Cancellation {
    cancelled: AtomicBool,
    wake: Notify,
    blocking_waiters: Mutex<Vec<Weak<Wake>>>,
    blocking_registered: AtomicBool,
}

impl std::fmt::Debug for Cancellation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cancellation")
            .field("cancelled", &self.is_cancelled())
            .finish()
    }
}

impl Cancellation {
    pub(crate) fn cancel(&self) {
        if self.cancelled.swap(true, Ordering::SeqCst) {
            return;
        }
        self.wake.notify_waiters();
        if !self.blocking_registered.load(Ordering::SeqCst) {
            return;
        }
        let waiters = std::mem::take(
            &mut *self
                .blocking_waiters
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        // Never invoke callbacks under the registry lock: their condition
        // variables synchronize with the blocking operation's own mutex.
        for wake in waiters.into_iter().filter_map(|wake| wake.upgrade()) {
            wake();
        }
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub(crate) async fn cancelled(&self) {
        // Register before checking the flag, so cancel cannot fall between
        // the check and registering the waiter. Cancellation is permanent.
        let notified = self.wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if !self.is_cancelled() {
            notified.await;
        }
    }

    /// Subscribe only when an operation actually needs to block. The caller
    /// registers before taking its wait mutex, and the callback takes that
    /// same mutex before notifying, closing the check-to-sleep race.
    pub(crate) fn subscribe(&self, wake: impl Fn() + Send + Sync + 'static) -> Registration {
        let wake: Arc<Wake> = Arc::new(wake);
        let mut waiters = self
            .blocking_waiters
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // Publish before the permanent-state check. Together with cancel's
        // sequentially consistent checks this prevents both threads missing
        // each other; never-registered tokens cancel without a blocking lock.
        self.blocking_registered.store(true, Ordering::SeqCst);
        waiters.retain(|waiter| waiter.strong_count() > 0);
        if self.cancelled.load(Ordering::SeqCst) {
            drop(waiters);
            wake();
        } else {
            waiters.push(Arc::downgrade(&wake));
        }
        Registration { _wake: wake }
    }
}

pub(crate) struct Registration {
    _wake: Arc<Wake>,
}

/// Dropping an async request cancels its queued blocking child. A child that
/// already entered native inference keeps its resource lease until it drains.
#[derive(Default)]
pub(crate) struct CancellationScope {
    token: Arc<Cancellation>,
    _parent: Option<Registration>,
}

impl CancellationScope {
    pub(crate) fn token(&self) -> Arc<Cancellation> {
        self.token.clone()
    }

    pub(crate) fn child(parent: &Cancellation) -> Self {
        let token = Arc::new(Cancellation::default());
        let child = Arc::downgrade(&token);
        let registration = parent.subscribe(move || {
            if let Some(child) = child.upgrade() {
                child.cancel();
            }
        });
        Self {
            token,
            _parent: Some(registration),
        }
    }
}

impl Drop for CancellationScope {
    fn drop(&mut self) {
        self.token.cancel();
    }
}

/// Control-only bridge for an existing cancellation flag (for example a Reader
/// encoder). The original flag remains authoritative; dropping this scope stops
/// its derived operation without changing the flag or another request.
pub(crate) struct FlagCancellation {
    scope: CancellationScope,
    observer: Option<tauri::async_runtime::JoinHandle<()>>,
}
impl FlagCancellation {
    pub(crate) fn new(flag: Arc<AtomicBool>) -> Self {
        let scope = CancellationScope::default();
        let token = scope.token();
        let observer = if flag.load(Ordering::Acquire) {
            token.cancel();
            None
        } else {
            Some(tauri::async_runtime::spawn(async move {
                while !flag.load(Ordering::Acquire) {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                token.cancel();
            }))
        };
        Self { scope, observer }
    }
    pub(crate) fn token(&self) -> Arc<Cancellation> {
        self.scope.token()
    }
}
impl Drop for FlagCancellation {
    fn drop(&mut self) {
        self.scope.token.cancel();
        if let Some(observer) = self.observer.take() {
            observer.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::Arc, time::Duration};

    #[tokio::test]
    async fn flag_control_bridge_forwards_cancellation_and_keeps_scopes_independent() {
        let parent = Arc::new(AtomicBool::new(false));
        let first = FlagCancellation::new(parent.clone());
        let unrelated = FlagCancellation::new(Arc::new(AtomicBool::new(false)));
        let token = first.token();
        parent.store(true, Ordering::Release);
        tokio::time::timeout(Duration::from_secs(1), token.cancelled())
            .await
            .unwrap();
        assert!(!unrelated.token().is_cancelled());
        let other_parent = Arc::new(AtomicBool::new(false));
        let scope = FlagCancellation::new(other_parent.clone());
        let child = scope.token();
        drop(scope);
        assert!(child.is_cancelled());
        assert!(!other_parent.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn flag_control_bridge_honors_early_cancel_and_releases_its_observer_on_drop() {
        let early = FlagCancellation::new(Arc::new(AtomicBool::new(true)));
        assert!(early.token().is_cancelled());
        assert!(early.observer.is_none());
        let flag = Arc::new(AtomicBool::new(false));
        let weak = Arc::downgrade(&flag);
        let scope = FlagCancellation::new(flag);
        drop(scope);
        tokio::time::timeout(Duration::from_secs(1), async {
            while weak.upgrade().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[test]
    fn never_registered_cancellation_does_not_wait_for_a_registry_lock() {
        let token = Arc::new(Cancellation::default());
        let registry = token.blocking_waiters.lock().unwrap();
        let (sent, received) = std::sync::mpsc::channel();
        let worker = {
            let token = token.clone();
            std::thread::spawn(move || {
                token.cancel();
                sent.send(()).unwrap();
            })
        };
        let completed = received.recv_timeout(Duration::from_millis(100)).is_ok();
        drop(registry);
        worker.join().unwrap();
        assert!(completed, "unused registry delayed cancellation");
        assert!(token.is_cancelled());
    }

    #[test]
    fn concurrent_blocking_registration_and_cancellation_never_miss_a_wake() {
        use std::sync::{atomic::AtomicUsize, Barrier};
        for _ in 0..256 {
            let token = Arc::new(Cancellation::default());
            let start = Arc::new(Barrier::new(2));
            let wakes = Arc::new(AtomicUsize::new(0));
            let worker = {
                let token = token.clone();
                let start = start.clone();
                let wakes = wakes.clone();
                std::thread::spawn(move || {
                    start.wait();
                    token.subscribe(move || {
                        wakes.fetch_add(1, Ordering::SeqCst);
                    })
                })
            };
            start.wait();
            token.cancel();
            let registration = worker.join().unwrap();
            token.cancel(); // Cancellation and its notification are permanent.
            assert_eq!(wakes.load(Ordering::SeqCst), 1);
            drop(registration);
        }
    }

    #[tokio::test]
    async fn cancellation_wakes_all_children_and_late_waiters() {
        let cancellation = Arc::new(Cancellation::default());
        let children: Vec<_> = (0..4)
            .map(|_| {
                let cancellation = cancellation.clone();
                tokio::spawn(async move { cancellation.cancelled().await })
            })
            .collect();
        tokio::task::yield_now().await;
        cancellation.cancel();
        for child in children {
            tokio::time::timeout(Duration::from_millis(100), child)
                .await
                .unwrap()
                .unwrap();
        }
        tokio::time::timeout(Duration::from_millis(100), cancellation.cancelled())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn child_scope_tracks_parent_and_drop_without_cancelling_parent() {
        let parent = Cancellation::default();
        let child = CancellationScope::child(&parent);
        let token = child.token();
        drop(child);
        assert!(token.is_cancelled());
        assert!(!parent.is_cancelled());

        let child = CancellationScope::child(&parent);
        parent.cancel();
        tokio::time::timeout(Duration::from_millis(100), child.token().cancelled())
            .await
            .unwrap();
        assert!(CancellationScope::child(&parent).token().is_cancelled());
    }

    #[test]
    fn dropped_scope_cancels_queued_blocking_child() {
        use crate::inference_admission::{AdmissionError, InferenceAdmission, Priority};
        use std::{sync::mpsc, thread, time::Instant};
        let admission = Arc::new(InferenceAdmission::default());
        let reservation = admission.reserve_dictation();
        let scope = CancellationScope::default();
        let token = scope.token();
        let (sent, received) = mpsc::channel();
        let worker = {
            let admission = admission.clone();
            let token = token.clone();
            thread::spawn(move || {
                sent.send(admission.acquire(Priority::Background, &token).map(|_| ()))
                    .unwrap()
            })
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        while token.blocking_waiters.lock().unwrap().is_empty() {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        drop(scope);
        assert_eq!(
            received.recv_timeout(Duration::from_millis(100)).unwrap(),
            Err(AdmissionError::Cancelled)
        );
        worker.join().unwrap();
        drop(reservation);
    }
}
