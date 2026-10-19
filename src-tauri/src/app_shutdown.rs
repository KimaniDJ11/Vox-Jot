//! Native quit stays deferred until the owned shutdown attempt drains workers.
use std::sync::atomic::{AtomicU8, Ordering::SeqCst};

const IDLE: u8 = 0;
const DRAINING: u8 = 1;
const READY: u8 = 2;
const FAILED: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ShutdownPhase {
    Running,
    Draining,
    Ready,
    Failed,
}

pub(crate) struct AppShutdown {
    phase: AtomicU8,
}

impl AppShutdown {
    pub(crate) const fn new() -> Self {
        Self {
            phase: AtomicU8::new(IDLE),
        }
    }

    pub(crate) fn is_started(&self) -> bool {
        self.phase.load(SeqCst) != IDLE
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.phase.load(SeqCst) == READY
    }

    pub(crate) fn phase(&self) -> ShutdownPhase {
        match self.phase.load(SeqCst) {
            IDLE => ShutdownPhase::Running,
            DRAINING => ShutdownPhase::Draining,
            READY => ShutdownPhase::Ready,
            _ => ShutdownPhase::Failed,
        }
    }

    pub(crate) fn request(&self) -> ExitRequest<'_> {
        loop {
            let phase = self.phase.load(SeqCst);
            match phase {
                READY => return ExitRequest::Allow,
                DRAINING => return ExitRequest::Defer,
                _ => {
                    if self
                        .phase
                        .compare_exchange(phase, DRAINING, SeqCst, SeqCst)
                        .is_ok()
                    {
                        return ExitRequest::Start(ShutdownAttempt { owner: self });
                    }
                }
            }
        }
    }
}

pub(crate) enum ExitRequest<'a> {
    Allow,
    Defer,
    Start(ShutdownAttempt<'a>),
}

pub(crate) struct ShutdownAttempt<'a> {
    owner: &'a AppShutdown,
}

impl ShutdownAttempt<'_> {
    pub(crate) fn finish(self) {
        self.owner.phase.store(READY, SeqCst);
    }
}

impl Drop for ShutdownAttempt<'_> {
    fn drop(&mut self) {
        // A failed/panicked worker cannot authorize exit or silently reopen
        // resources that have already closed. A later Quit retries cleanup.
        let _ = self
            .owner
            .phase
            .compare_exchange(DRAINING, FAILED, SeqCst, SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_quit_defers_until_drain_and_failure_is_retryable() {
        let owner = AppShutdown::new();
        assert!(!owner.is_started());
        assert_eq!(owner.phase(), ShutdownPhase::Running);
        let ExitRequest::Start(first) = owner.request() else {
            panic!("first quit")
        };
        assert!(owner.is_started());
        assert!(!owner.is_ready());
        assert_eq!(owner.phase(), ShutdownPhase::Draining);
        assert!(matches!(owner.request(), ExitRequest::Defer));
        drop(first);
        assert!(owner.is_started());
        assert_eq!(owner.phase(), ShutdownPhase::Failed);
        let ExitRequest::Start(retry) = owner.request() else {
            panic!("retry quit")
        };
        retry.finish();
        assert!(owner.is_ready());
        assert_eq!(owner.phase(), ShutdownPhase::Ready);
        assert!(matches!(owner.request(), ExitRequest::Allow));
    }

    #[test]
    fn concurrent_quit_requests_have_one_drain_owner() {
        use std::sync::{Arc, Barrier};
        let owner = Arc::new(AppShutdown::new());
        let requests = Arc::new(Barrier::new(12));
        let drain = Arc::new(Barrier::new(12));
        let workers: Vec<_> = (0..12)
            .map(|_| {
                let owner = owner.clone();
                let requests = requests.clone();
                let drain = drain.clone();
                std::thread::spawn(move || {
                    requests.wait();
                    let request = owner.request();
                    drain.wait();
                    match request {
                        ExitRequest::Start(attempt) => {
                            attempt.finish();
                            true
                        }
                        ExitRequest::Defer => false,
                        ExitRequest::Allow => panic!("early exit"),
                    }
                })
            })
            .collect();
        assert_eq!(
            workers
                .into_iter()
                .map(|worker| worker.join().unwrap() as usize)
                .sum::<usize>(),
            1
        );
        assert!(owner.is_ready());
    }
}
