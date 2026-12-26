//! One permanent preparation flag, independently cancellable interested callers,
//! and a result only after the actual preparation worker has drained.
use super::*;
use std::sync::{Condvar, Weak};

const POLL: Duration = Duration::from_millis(20);
#[derive(Default)]
struct State {
    next: u64,
    interested: Vec<(u64, Weak<AtomicBool>)>,
    result: Option<Result<Lease, String>>,
}
impl State {
    fn has_interest(&self) -> bool {
        self.interested.iter().any(|(_, flag)| {
            flag.upgrade()
                .is_some_and(|flag| !flag.load(Ordering::Acquire))
        })
    }
}
pub(super) struct Job {
    state: Mutex<State>,
    changed: Condvar,
    pub(super) cancelled: Arc<AtomicBool>,
}
pub(super) struct Subscription {
    job: Arc<Job>,
    id: u64,
    flag: Arc<AtomicBool>,
}
impl Job {
    pub(super) fn checkpoint(&self) -> Result<(), String> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.has_interest() {
            self.cancel();
        }
        check(&self.cancelled)
    }
    #[cfg(test)]
    pub(super) fn interests(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .interested
            .len()
    }
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Default::default(),
            changed: Condvar::new(),
            cancelled: Arc::new(AtomicBool::new(false)),
        })
    }
    pub(super) fn subscribe(
        self: &Arc<Self>,
        flag: Arc<AtomicBool>,
    ) -> Result<Option<Subscription>, String> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if self.cancelled.load(Ordering::Acquire) || state.result.is_some() {
            return Ok(None);
        }
        // Observe the original callers before adding a new one: their waiter
        // may not have polled cancellation yet. Lost interest is permanent.
        if !state.interested.is_empty() && !state.has_interest() {
            self.cancel();
            return Ok(None);
        }
        state.interested.retain(|(_, flag)| flag.strong_count() > 0);
        if state.interested.len() >= 128 {
            return Err(
                "Too many Reader requests are waiting for preparation. Retry when some finish."
                    .into(),
            );
        }
        state.next += 1;
        let id = state.next;
        state.interested.push((id, Arc::downgrade(&flag)));
        Ok(Some(Subscription {
            job: self.clone(),
            id,
            flag,
        }))
    }
    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.changed.notify_all();
    }
    pub(super) fn finish(&self, result: Result<Lease, String>) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).result = Some(result);
        self.changed.notify_all();
    }
    pub(super) fn wait_drained(&self, flag: &AtomicBool) -> Result<(), String> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while state.result.is_none() {
            check(flag)?;
            state = self
                .changed
                .wait_timeout(state, POLL)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        check(flag)
    }
    pub(super) fn wait_until(&self, deadline: Instant) -> Result<(), String> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while state.result.is_none() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(
                    "Reader runtime work is still stopping. Retry shutdown after it drains.".into(),
                );
            }
            state = self
                .changed
                .wait_timeout(state, remaining)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        Ok(())
    }
}
impl Subscription {
    pub(super) fn wait(&self) -> Result<Lease, String> {
        let mut state = self.job.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            check(&self.flag)?;
            if let Some(result) = &state.result {
                return result.clone();
            }
            state = self
                .job
                .changed
                .wait_timeout(state, POLL)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}
impl Drop for Subscription {
    fn drop(&mut self) {
        let mut state = self.job.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .interested
            .retain(|(id, flag)| *id != self.id && flag.strong_count() > 0);
        if state.result.is_none() && !state.has_interest() {
            self.job.cancel();
        }
    }
}
