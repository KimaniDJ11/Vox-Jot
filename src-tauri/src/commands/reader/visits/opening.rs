//! Opening starts with a native reservation, before any setup or extraction.
//! Removal of that opaque identity fences even an invocation delivered later.
use super::*;

pub(in crate::commands::reader) struct Opening<'a> {
    owner: &'a ReaderVisits,
    window: String,
    id: String,
    pub(in crate::commands::reader) cancelled: Arc<AtomicBool>,
}

impl ReaderVisits {
    pub(in crate::commands::reader) fn reserve(&self, window: &str) -> Result<String, String> {
        let id = uuid::Uuid::new_v4().to_string();
        self.change(|state| {
            if state.closed {
                return Err("Reader is shutting down.".into());
            }
            if state.visits.len() >= MAX_VISITS
                || state.visits.values().filter(|v| v.window == window).count() >= MAX_WINDOW_VISITS
            {
                return Err(
                    "Too many Reader documents are still open. Close Reader and retry.".into(),
                );
            }
            let mut next = state.clone();
            next.visits.insert(
                id.clone(),
                Arc::new(Visit {
                    window: window.into(),
                    document: String::new(),
                    opening: None,
                    audio_revision: 0,
                    lanes: Default::default(),
                    pages: Default::default(),
                }),
            );
            Ok((next, id.clone(), vec![]))
        })
    }

    pub(in crate::commands::reader) fn admit_open(
        &self,
        window: &str,
        id: &str,
    ) -> Result<Opening<'_>, String> {
        let cancelled = Arc::new(AtomicBool::new(false));
        self.change(|state| {
            let stored = state
                .visits
                .get(id)
                .filter(|v| v.window == window && v.document.is_empty() && v.opening.is_none())
                .ok_or(CANCELLED)?;
            let mut visit = (**stored).clone();
            visit.opening = Some(Arc::downgrade(&cancelled));
            let mut next = state.clone();
            next.visits.insert(id.into(), Arc::new(visit));
            Ok((next, (), vec![]))
        })?;
        Ok(Opening {
            owner: self,
            window: window.into(),
            id: id.into(),
            cancelled,
        })
    }
}

impl Opening<'_> {
    fn matches(&self, visit: &Visit) -> bool {
        visit.window == self.window
            && visit.document.is_empty()
            && visit
                .opening
                .as_ref()
                .is_some_and(|flag| flag.ptr_eq(&Arc::downgrade(&self.cancelled)))
    }

    pub(in crate::commands::reader) fn publish(
        &self,
        document: ReaderDocumentHandle,
    ) -> Result<(), String> {
        if document.is_empty() {
            return Err("The Reader document has no generation.".into());
        }
        self.owner.change(|state| {
            let stored = state
                .visits
                .get(&self.id)
                .filter(|visit| self.matches(visit))
                .ok_or(CANCELLED)?;
            if self.cancelled.load(Ordering::Acquire) {
                return Err(CANCELLED.into());
            }
            let mut visit = (**stored).clone();
            visit.document = document.clone();
            visit.opening = None;
            let mut next = state.clone();
            next.visits.insert(self.id.clone(), Arc::new(visit));
            Ok((next, (), vec![]))
        })
    }
}

impl Drop for Opening<'_> {
    fn drop(&mut self) {
        // The actual worker retains this flag and its repository use. Dropping
        // an async waiter asks it to stop; it never releases the real use early.
        self.cancelled.store(true, Ordering::Release);
        let _ = self.owner.change(|state| {
            let mut next = state.clone();
            if state
                .visits
                .get(&self.id)
                .is_some_and(|visit| self.matches(visit))
            {
                next.visits.remove(&self.id);
            }
            Ok((next, (), vec![]))
        });
    }
}

#[cfg(test)]
mod tests;
