//! Window-owned Reader work. Admission and cancellation use cached snapshots;
//! no database, filesystem, model work or blocking control lock precedes speech.
use super::{DocumentUse, ReaderDocumentHandle, Repository};
use crate::audio_policy::AudioPolicy;
use arc_swap::ArcSwap;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, OnceLock, Weak,
    },
};
use tauri::Manager;

mod opening;
mod pages;

const MAX_WINDOW_VISITS: usize = 16;
const MAX_VISITS: usize = 64;
const MAX_REVISION: u64 = 9_007_199_254_740_991;
const CANCELLED: &str = "This Reader request was cancelled or replaced.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ReaderWorkKind {
    Prepare,
    Export,
    Transform,
    Listen,
    Page(u32),
}
impl ReaderWorkKind {
    fn index(self) -> Option<usize> {
        match self {
            Self::Prepare => Some(0),
            Self::Export => Some(1),
            Self::Transform => Some(2),
            Self::Listen => Some(3),
            Self::Page(_) => None,
        }
    }
    fn audio(self) -> bool {
        matches!(self, Self::Prepare | Self::Export | Self::Listen)
    }
    fn cache(self) -> bool {
        matches!(self, Self::Prepare | Self::Export)
    }
}
#[derive(Clone, Debug, Deserialize, Serialize, Type)]
pub struct ReaderWorkIntent {
    pub visit: String,
    pub kind: ReaderWorkKind,
    pub revision: u64,
    pub audio_revision: u64,
}
#[derive(Default, Clone)]
struct Lane {
    revision: u64,
    flag: Weak<AtomicBool>,
}
#[derive(Clone)]
struct Visit {
    window: String,
    document: ReaderDocumentHandle,
    opening: Option<Weak<AtomicBool>>,
    audio_revision: u64,
    lanes: [Lane; 4],
    // Page requests never enlarge the snapshots cloned by audio controls.
    pages: Arc<pages::Lanes>,
}
#[derive(Default, Clone)]
struct State {
    closed: bool,
    visits: HashMap<String, Arc<Visit>>,
}
#[derive(Default)]
pub(crate) struct ReaderVisits {
    state: ArcSwap<State>,
    policy: OnceLock<Weak<AudioPolicy>>,
}
type Flags = Vec<Arc<AtomicBool>>;

fn collect(lane: &Lane, flags: &mut Flags) {
    if let Some(flag) = lane.flag.upgrade() {
        flags.push(flag);
    }
}
fn advance(visit: &mut Visit, revision: u64, flags: &mut Flags) {
    if revision > visit.audio_revision {
        visit.audio_revision = revision;
        for kind in [
            ReaderWorkKind::Prepare,
            ReaderWorkKind::Export,
            ReaderWorkKind::Listen,
        ] {
            collect(&visit.lanes[kind.index().expect("audio lane")], flags);
        }
    }
}
fn revision(value: u64) -> Result<(), String> {
    if value == 0 || value > MAX_REVISION {
        Err("Invalid Reader request revision.".into())
    } else {
        Ok(())
    }
}
impl ReaderVisits {
    pub(crate) fn get(app: &tauri::AppHandle) -> tauri::State<'_, Self> {
        let owner = app.state::<Self>();
        if let Some(policy) = app.try_state::<Arc<AudioPolicy>>() {
            owner.policy.get_or_init(|| Arc::downgrade(&policy));
        }
        owner
    }
    fn notify(&self, flags: &Flags) {
        // Side effects follow the successful CAS only. A failed retry cannot
        // cancel a newer lane; every actual job has its own permanent flag.
        for flag in flags {
            flag.store(true, Ordering::Release);
        }
        if !flags.is_empty() {
            if let Some(policy) = self.policy.get().and_then(Weak::upgrade) {
                policy.cancel_flags(flags);
            }
        }
    }
    fn change<T>(
        &self,
        edit: impl Fn(&State) -> Result<(State, T, Flags), String>,
    ) -> Result<T, String> {
        loop {
            let old = self.state.load_full();
            let (next, result, flags) = edit(&old)?;
            let previous = self.state.compare_and_swap(&old, Arc::new(next));
            if Arc::ptr_eq(&old, &previous) {
                self.notify(&flags);
                return Ok(result);
            }
        }
    }
    pub(crate) fn admit(
        &self,
        repository: &Repository,
        window: &str,
        intent: &ReaderWorkIntent,
        kind: ReaderWorkKind,
        document: &ReaderDocumentHandle,
        flag: Arc<AtomicBool>,
    ) -> Result<Arc<DocumentUse>, String> {
        revision(intent.revision)?;
        if kind.audio() {
            revision(intent.audio_revision)?;
        }
        if intent.kind != kind {
            return Err("Invalid Reader work kind.".into());
        }
        if let ReaderWorkKind::Page(page) = kind {
            let stored = self.state.load_full();
            let visit = stored
                .visits
                .get(&intent.visit)
                .filter(|v| v.window == window && &v.document == document)
                .ok_or(CANCELLED)?;
            let claim = visit
                .pages
                .admit(repository, document, page, intent.revision, flag)?;
            // Removal can win between the visit lookup and page publication.
            let current = self.state.load_full();
            if !current
                .visits
                .get(&intent.visit)
                .is_some_and(|v| Arc::ptr_eq(&v.pages, &visit.pages))
            {
                claim.cancelled.store(true, Ordering::Release);
            }
            claim.check()?;
            return Ok(claim);
        }
        let index = kind.index().ok_or("Invalid Reader batch lane.")?;
        let claim = self.change(|state| {
            let stored = state
                .visits
                .get(&intent.visit)
                .filter(|v| v.window == window && &v.document == document)
                .ok_or(CANCELLED)?;
            let mut visit = (**stored).clone();
            let mut flags = vec![];
            if kind.audio() {
                if intent.audio_revision < visit.audio_revision {
                    return Err(CANCELLED.into());
                }
                advance(&mut visit, intent.audio_revision, &mut flags);
            }
            let lane = &mut visit.lanes[index];
            if intent.revision <= lane.revision {
                return Err(CANCELLED.into());
            }
            collect(lane, &mut flags);
            lane.revision = intent.revision;
            let claim = if kind.cache() {
                repository.use_audio(document, flag.clone())?
            } else {
                repository.use_document(document, flag.clone())?
            };
            lane.flag = Arc::downgrade(&claim.cancelled);
            let mut next = state.clone();
            next.visits.insert(intent.visit.clone(), Arc::new(visit));
            Ok((next, claim, flags))
        })?;
        // Close/retirement can race publication of the claim; never start work
        // from a flag that was cancelled immediately after this admission.
        claim.check()?;
        Ok(claim)
    }
    pub(super) fn cancel_work(
        &self,
        window: &str,
        intent: &ReaderWorkIntent,
    ) -> Result<(), String> {
        revision(intent.revision)?;
        if let ReaderWorkKind::Page(page) = intent.kind {
            if let Some(visit) = self
                .state
                .load()
                .visits
                .get(&intent.visit)
                .filter(|v| v.window == window)
            {
                visit.pages.cancel(page, intent.revision)?;
            }
            return Ok(());
        }
        let index = intent.kind.index().ok_or("Invalid Reader batch lane.")?;
        self.change(|state| {
            let mut next = state.clone();
            let mut flags = vec![];
            if let Some(stored) = state
                .visits
                .get(&intent.visit)
                .filter(|v| v.window == window)
            {
                let mut visit = (**stored).clone();
                let lane = &mut visit.lanes[index];
                if intent.revision >= lane.revision {
                    lane.revision = intent.revision;
                    collect(lane, &mut flags);
                }
                next.visits.insert(intent.visit.clone(), Arc::new(visit));
            }
            Ok((next, (), flags))
        })
    }
    pub(super) fn advance_audio(
        &self,
        window: &str,
        id: &str,
        audio_revision: u64,
    ) -> Result<(), String> {
        revision(audio_revision)?;
        self.change(|state| {
            let mut next = state.clone();
            let mut flags = vec![];
            if let Some(stored) = state.visits.get(id).filter(|v| v.window == window) {
                let mut visit = (**stored).clone();
                advance(&mut visit, audio_revision, &mut flags);
                next.visits.insert(id.into(), Arc::new(visit));
            }
            Ok((next, (), flags))
        })
    }
    pub(super) fn close_visit(&self, window: &str, id: &str) {
        self.close_matching(|key, v| key == id && v.window == window);
    }
    fn close_matching(&self, matches: impl Fn(&str, &Visit) -> bool) {
        let retired = self.change(|state| {
            let mut next = state.clone();
            let mut flags = vec![];
            let mut pages = vec![];
            next.visits.retain(|id, visit| {
                if !matches(id, visit) {
                    return true;
                }
                if let Some(flag) = visit.opening.as_ref().and_then(Weak::upgrade) {
                    flags.push(flag);
                }
                for lane in &visit.lanes {
                    collect(lane, &mut flags);
                }
                pages.push(visit.pages.clone());
                false
            });
            Ok((next, pages, flags))
        });
        if let Ok(pages) = retired {
            for page in pages {
                page.close();
            }
        }
    }
    pub(crate) fn end_window(&self, window: &str) {
        self.close_matching(|_, visit| visit.window == window);
    }
    pub(crate) fn close(&self) {
        let retired = self.change(|state| {
            let mut next = state.clone();
            next.closed = true;
            let mut flags = vec![];
            let mut pages = vec![];
            for visit in next.visits.values() {
                if let Some(flag) = visit.opening.as_ref().and_then(Weak::upgrade) {
                    flags.push(flag);
                }
                for lane in &visit.lanes {
                    collect(lane, &mut flags);
                }
                pages.push(visit.pages.clone());
            }
            next.visits.clear();
            Ok((next, pages, flags))
        });
        if let Ok(pages) = retired {
            for page in pages {
                page.close();
            }
        }
    }
}
#[cfg(test)]
mod tests;
