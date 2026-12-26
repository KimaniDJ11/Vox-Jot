//! Independent page lanes, never copied or locked by speech/audio controls.
use super::*;

// Imported PDFs currently expose at most 4,000 pages. Bound even hostile
// cancel-before-admission identities without changing that import algorithm.
const MAX_PAGE_LANES: usize = 4096;

#[derive(Default)]
struct Slot(ArcSwap<Lane>);
impl Slot {
    fn change<T>(&self, edit: impl Fn(&Lane) -> Result<(Lane, T), String>) -> Result<T, String> {
        loop {
            let old = self.0.load_full();
            let (next, result) = edit(&old)?;
            if Arc::ptr_eq(&old, &self.0.compare_and_swap(&old, Arc::new(next))) {
                self.cancel_flag(&old);
                return Ok(result);
            }
        }
    }
    fn cancel_flag(&self, lane: &Lane) {
        if let Some(flag) = lane.flag.upgrade() {
            flag.store(true, Ordering::Release);
        }
    }
    fn close(&self) {
        self.cancel_flag(&self.0.load());
    }
}
#[derive(Default, Clone)]
struct State {
    closed: bool,
    slots: HashMap<u32, Arc<Slot>>,
}
#[derive(Default)]
pub(super) struct Lanes {
    state: ArcSwap<State>,
}
impl Lanes {
    // The map is copied only when a page is first encountered. Cancellation and
    // retry update that page's tiny slot, even for a large document.
    fn slot(&self, page: u32) -> Result<Arc<Slot>, String> {
        loop {
            let old = self.state.load_full();
            if old.closed {
                return Err(CANCELLED.into());
            }
            if let Some(slot) = old.slots.get(&page) {
                return Ok(slot.clone());
            }
            if old.slots.len() >= MAX_PAGE_LANES {
                return Err(
                    "This Reader visit has too many page requests. Reopen the document and retry."
                        .into(),
                );
            }
            let slot = Arc::new(Slot::default());
            let mut next = (*old).clone();
            next.slots.insert(page, slot.clone());
            if Arc::ptr_eq(&old, &self.state.compare_and_swap(&old, Arc::new(next))) {
                return Ok(slot);
            }
        }
    }
    pub(super) fn admit(
        &self,
        repository: &Repository,
        document: &ReaderDocumentHandle,
        page: u32,
        revision: u64,
        flag: Arc<AtomicBool>,
    ) -> Result<Arc<DocumentUse>, String> {
        let claim = self.slot(page)?.change(|old| {
            if revision <= old.revision {
                return Err(CANCELLED.into());
            }
            let claim = repository.use_document(document, flag.clone())?;
            Ok((
                Lane {
                    revision,
                    flag: Arc::downgrade(&claim.cancelled),
                },
                claim,
            ))
        })?;
        if self.state.load().closed {
            claim.cancelled.store(true, Ordering::Release);
        }
        claim.check()?;
        Ok(claim)
    }
    pub(super) fn cancel(&self, page: u32, revision: u64) -> Result<(), String> {
        let result = self.slot(page).and_then(|slot| {
            // Older cleanup must not cancel a newer page, including a race
            // where that newer request replaces the snapshot below.
            loop {
                let old = slot.0.load_full();
                if revision < old.revision {
                    return Ok(());
                }
                let mut next = (*old).clone();
                next.revision = revision;
                if Arc::ptr_eq(&old, &slot.0.compare_and_swap(&old, Arc::new(next))) {
                    slot.cancel_flag(&old);
                    return Ok(());
                }
            }
        });
        if self.state.load().closed {
            Ok(())
        } else {
            result
        }
    }
    pub(super) fn close(&self) {
        let old = self.state.swap(Arc::new(State {
            closed: true,
            slots: HashMap::new(),
        }));
        for slot in old.slots.values() {
            slot.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn page_identity_storage_is_bounded_without_blocking_existing_cleanup_or_retry() {
        let lanes = Lanes::default();
        lanes.state.store(Arc::new(State {
            closed: false,
            slots: (0..MAX_PAGE_LANES as u32)
                .map(|i| (i, Arc::new(Slot::default())))
                .collect(),
        }));
        assert!(lanes.slot(MAX_PAGE_LANES as u32).is_err());
        let before = lanes.state.load_full();
        lanes.cancel(0, 9).unwrap();
        assert!(Arc::ptr_eq(&before, &lanes.state.load_full()));
        assert_eq!(lanes.slot(0).unwrap().0.load().revision, 9);
        lanes.close();
        lanes.cancel(0, 9).unwrap();
        assert!(lanes.slot(0).is_err());
    }
}
