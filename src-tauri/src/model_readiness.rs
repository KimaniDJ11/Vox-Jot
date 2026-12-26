//! Read-only catalog projection owned by the engine slot and its preparations.
//! Observers never acquire the execution/engine mutex or inspect model files.
//! A ticket updates only its own record; late completion cannot clear a newer
//! queued request. Slot activation is the only writer of prepared identity.

use crate::model_platform::{ModelReadiness, ModelReadinessState};
use arc_swap::ArcSwap;
use arc_swap::ArcSwapOption;
use std::collections::BTreeMap;
use std::sync::{
    atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering},
    Arc, OnceLock, Weak,
};

const PREPARING: u8 = 0;
const SUCCEEDED: u8 = 1;
const CANCELLED: u8 = 2;
const FAILED: u8 = 3;

#[derive(Default)]
pub(crate) struct EngineReadiness {
    prepared: ArcSwapOption<Prepared>,
    // One latest attempt per canonical model. Preparing A must remain visible
    // while B waits for the same resource; neither completion can erase the
    // other's state. This small map changes only during cold preparation.
    attempts: ArcSwap<BTreeMap<String, Arc<Attempt>>>,
}

struct Prepared {
    model_id: String,
    identity: Option<String>,
    alive: Option<Weak<AtomicBool>>,
    activity: Option<Weak<AtomicUsize>>,
    claims: Option<Arc<AtomicUsize>>,
}

/// A confirmed model claim, separate from a request currently executing it.
/// Multiple claims for the same owned process share counters. Dropping an old
/// process's claim can never revoke the replacement's prepared identity.
pub(crate) struct ModelClaim {
    claims: Arc<AtomicUsize>,
    activity: Arc<AtomicUsize>,
}

pub(crate) struct ModelActivity(Arc<AtomicUsize>);

impl ModelClaim {
    pub(crate) fn executing(&self) -> ModelActivity {
        self.activity.fetch_add(1, Ordering::AcqRel);
        ModelActivity(self.activity.clone())
    }
}

impl Drop for ModelClaim {
    fn drop(&mut self) {
        self.claims.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Drop for ModelActivity {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

struct Attempt {
    identity: Option<String>,
    phase: AtomicU8,
    error: OnceLock<String>,
}

pub(crate) struct Preparation {
    attempt: Arc<Attempt>,
}

#[cfg(any(test, not(feature = "ci-mock-transcription")))]
#[derive(Clone)]
pub(crate) struct PreparationFailure {
    attempt: Arc<Attempt>,
}

impl EngineReadiness {
    pub(crate) fn begin(&self, model_id: &str) -> Preparation {
        self.begin_with_identity(model_id, None)
    }
    pub(crate) fn begin_with_identity(
        &self,
        model_id: &str,
        identity: Option<&str>,
    ) -> Preparation {
        let attempt = Arc::new(Attempt {
            identity: identity.map(str::to_owned),
            phase: AtomicU8::new(PREPARING),
            error: OnceLock::new(),
        });
        self.attempts.rcu(|current| {
            let mut next = (**current).clone();
            next.insert(model_id.into(), attempt.clone());
            Arc::new(next)
        });
        Preparation { attempt }
    }

    #[cfg(any(test, not(feature = "ci-mock-transcription")))]
    pub(super) fn activate(&self, model_id: &str, alive: Option<Weak<AtomicBool>>) {
        self.activate_observed(model_id, alive, None);
    }

    pub(crate) fn activate_observed(
        &self,
        model_id: &str,
        alive: Option<Weak<AtomicBool>>,
        activity: Option<Weak<AtomicUsize>>,
    ) {
        self.prepared.store(Some(Arc::new(Prepared {
            model_id: model_id.into(),
            identity: None,
            alive,
            activity,
            claims: None,
        })));
    }

    /// Called only after a confirmed acquire while holding the engine's
    /// existing resource admission. Observers never take that admission.
    pub(crate) fn claim_with_identity(
        &self,
        model_id: &str,
        alive: Weak<AtomicBool>,
        identity: Option<&str>,
    ) -> ModelClaim {
        if let Some(prepared) = self.prepared.load_full().filter(|prepared| {
            prepared.model_id == model_id
                && prepared.identity.as_deref() == identity
                && prepared
                    .alive
                    .as_ref()
                    .is_some_and(|old| old.ptr_eq(&alive))
        }) {
            if let (Some(claims), Some(activity)) = (
                &prepared.claims,
                prepared.activity.as_ref().and_then(Weak::upgrade),
            ) {
                claims.fetch_add(1, Ordering::AcqRel);
                return ModelClaim {
                    claims: claims.clone(),
                    activity,
                };
            }
        }
        let claim = ModelClaim {
            claims: Arc::new(AtomicUsize::new(1)),
            activity: Arc::new(AtomicUsize::new(0)),
        };
        self.prepared.store(Some(Arc::new(Prepared {
            model_id: model_id.into(),
            identity: identity.map(str::to_owned),
            alive: Some(alive),
            activity: Some(Arc::downgrade(&claim.activity)),
            claims: Some(claim.claims.clone()),
        })));
        claim
    }

    pub(crate) fn remove(&self) {
        self.prepared.store(None);
    }

    pub(crate) fn for_model(&self, model_id: &str, installed: bool) -> ModelReadiness {
        self.for_model_with_identity(model_id, installed, None)
    }
    pub(crate) fn for_model_with_identity(
        &self,
        model_id: &str,
        installed: bool,
        identity: Option<&str>,
    ) -> ModelReadiness {
        let result = |state, issues| ModelReadiness {
            state,
            issues,
            active: false,
        };
        // Installation ownership is independent of a cached runtime. Removal
        // or storage loss must never leave an executable-ready catalog row.
        if !installed {
            return result(ModelReadinessState::Missing, vec![]);
        }
        let attempts = self.attempts.load();
        let attempt = attempts
            .get(model_id)
            .filter(|a| a.identity.as_deref() == identity);
        let preparing = attempt.is_some_and(|a| a.phase.load(Ordering::Acquire) == PREPARING);
        if let Some(prepared) = self
            .prepared
            .load()
            .as_ref()
            .filter(|p| p.model_id == model_id && p.identity.as_deref() == identity)
        {
            let alive = prepared.alive.as_ref().is_none_or(|signal| {
                signal
                    .upgrade()
                    .is_some_and(|signal| signal.load(Ordering::Acquire))
            });
            let claimed = prepared
                .claims
                .as_ref()
                .is_none_or(|claims| claims.load(Ordering::Acquire) > 0);
            if alive && claimed {
                return ModelReadiness {
                    state: ModelReadinessState::Ready,
                    issues: vec![],
                    active: prepared.activity.as_ref().is_some_and(|activity| {
                        activity
                            .upgrade()
                            .is_some_and(|uses| uses.load(Ordering::Acquire) > 0)
                    }),
                };
            }
            if !alive
                && claimed
                && !preparing
                && attempt.is_none_or(|a| a.phase.load(Ordering::Acquire) != FAILED)
            {
                return result(
                    ModelReadinessState::Failed,
                    vec![
                        "The prepared runtime ended. Select the model to prepare it again.".into(),
                    ],
                );
            }
        }
        if preparing {
            return result(ModelReadinessState::Preparing, vec![]);
        }
        if let Some(attempt) = attempt.filter(|a| a.phase.load(Ordering::Acquire) == FAILED) {
            return result(
                ModelReadinessState::Failed,
                attempt.error.get().cloned().into_iter().collect(),
            );
        }
        result(ModelReadinessState::Installed, vec![])
    }
}

impl Preparation {
    #[cfg(any(test, not(feature = "ci-mock-transcription")))]
    pub(crate) fn is_preparing(&self) -> bool {
        self.attempt.phase.load(Ordering::Acquire) == PREPARING
    }
    pub(crate) fn cancelled(&self) -> bool {
        self.attempt
            .phase
            .compare_exchange(PREPARING, CANCELLED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
    #[cfg(any(test, not(feature = "ci-mock-transcription")))]
    pub(crate) fn failure_reporter(&self) -> PreparationFailure {
        PreparationFailure {
            attempt: self.attempt.clone(),
        }
    }
    pub(crate) fn succeeded(&self) {
        self.attempt.phase.store(SUCCEEDED, Ordering::Release);
    }
    pub(crate) fn failed(&self, error: String) {
        let _ = self.attempt.error.set(error);
        self.attempt.phase.store(FAILED, Ordering::Release);
    }
}

#[cfg(any(test, not(feature = "ci-mock-transcription")))]
impl PreparationFailure {
    pub(crate) fn failed(&self, error: String) {
        let _ = self.attempt.error.set(error);
        self.attempt.phase.store(FAILED, Ordering::Release);
    }
}

impl Drop for Preparation {
    fn drop(&mut self) {
        self.cancelled();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(owner: &EngineReadiness, model: &str) -> ModelReadinessState {
        owner.for_model(model, true).state
    }

    #[test]
    fn generation_and_store_qualify_readiness_and_late_claim_release() {
        let owner = EngineReadiness::default();
        let alive = Arc::new(AtomicBool::new(true));
        let state = |identity: &str| {
            owner
                .for_model_with_identity("voice", true, Some(identity))
                .state
        };
        let old = owner.claim_with_identity("voice", Arc::downgrade(&alive), Some("store-a:g1"));
        let old_activity = old.executing();
        assert_eq!(state("store-a:g1"), ModelReadinessState::Ready);
        assert_eq!(state("store-a:g2"), ModelReadinessState::Installed);
        assert_eq!(state("store-b:g1"), ModelReadinessState::Installed);
        assert_eq!(
            owner.for_model("voice", true).state,
            ModelReadinessState::Installed
        );
        let preparing = owner.begin_with_identity("voice", Some("store-a:g2"));
        assert_eq!(state("store-a:g2"), ModelReadinessState::Preparing);
        let current =
            owner.claim_with_identity("voice", Arc::downgrade(&alive), Some("store-a:g2"));
        preparing.succeeded();
        drop(old_activity);
        drop(old);
        assert_eq!(state("store-a:g2"), ModelReadinessState::Ready);
        assert!(
            !owner
                .for_model_with_identity("voice", true, Some("store-a:g2"))
                .active
        );
        assert_eq!(state("store-a:g1"), ModelReadinessState::Installed);
        drop(current);
        assert_eq!(state("store-a:g2"), ModelReadinessState::Installed);
    }

    #[test]
    fn newer_generation_attempt_is_not_overwritten_by_late_old_generation_failure() {
        let owner = EngineReadiness::default();
        let old = owner.begin_with_identity("voice", Some("old"));
        let late = old.failure_reporter();
        let current = owner.begin_with_identity("voice", Some("new"));
        old.succeeded();
        late.failed("Old generation failed".into());
        assert_eq!(
            owner
                .for_model_with_identity("voice", true, Some("new"))
                .state,
            ModelReadinessState::Preparing
        );
        assert_eq!(
            owner
                .for_model_with_identity("voice", true, Some("old"))
                .state,
            ModelReadinessState::Installed
        );
        current.failed("Current generation failed".into());
        assert_eq!(
            owner
                .for_model_with_identity("voice", true, Some("new"))
                .issues,
            ["Current generation failed"]
        );
    }

    #[test]
    fn installation_and_success_require_an_actual_resident_engine() {
        let owner = EngineReadiness::default();
        assert_eq!(
            owner.for_model("a", false).state,
            ModelReadinessState::Missing
        );
        assert_eq!(state(&owner, "a"), ModelReadinessState::Installed);
        let load = owner.begin("a");
        assert_eq!(state(&owner, "a"), ModelReadinessState::Preparing);
        load.succeeded();
        // Completing a preparation without activating a slot cannot invent readiness.
        assert_eq!(state(&owner, "a"), ModelReadinessState::Installed);
        owner.activate("a", None);
        assert_eq!(state(&owner, "a"), ModelReadinessState::Ready);
        assert_eq!(
            owner.for_model("a", false).state,
            ModelReadinessState::Missing
        );
        owner.remove();
        assert_eq!(state(&owner, "a"), ModelReadinessState::Installed);
    }

    #[test]
    fn claim_activity_remains_atomic_under_concurrent_catalog_observation() {
        let owner = Arc::new(EngineReadiness::default());
        let alive = Arc::new(AtomicBool::new(true));
        let claim = owner.claim_with_identity("voice", Arc::downgrade(&alive), None);
        let running = Arc::new(AtomicBool::new(true));
        let observer = {
            let owner = owner.clone();
            let running = running.clone();
            std::thread::spawn(move || {
                while running.load(Ordering::Acquire) {
                    assert_eq!(
                        owner.for_model("voice", true).state,
                        ModelReadinessState::Ready
                    );
                    std::hint::black_box(owner.for_model("voice", true));
                }
            })
        };
        let mut timings = Vec::with_capacity(4000);
        for _ in 0..4000 {
            let start = std::time::Instant::now();
            let activity = claim.executing();
            std::hint::black_box(&activity);
            drop(activity);
            timings.push(start.elapsed().as_nanos());
        }
        running.store(false, Ordering::Release);
        observer.join().unwrap();
        timings.sort_unstable();
        println!(
            "mlx_tts_activity_metadata_ns n=4000 p50={} p95={}",
            timings[1999], timings[3799]
        );
        assert!(!owner.for_model("voice", true).active);
    }

    #[test]
    fn confirmed_claims_keep_residence_separate_from_synthesis_and_selection() {
        let owner = EngineReadiness::default();
        let alive = Arc::new(AtomicBool::new(true));
        let load = owner.begin("voice");
        let first = owner.claim_with_identity("voice", Arc::downgrade(&alive), None);
        load.succeeded();
        assert_eq!(state(&owner, "voice"), ModelReadinessState::Ready);
        assert!(!owner.for_model("voice", true).active);
        let peer = owner.claim_with_identity("voice", Arc::downgrade(&alive), None);
        let executing = first.executing();
        assert!(owner.for_model("voice", true).active);
        drop(peer);
        assert!(owner.for_model("voice", true).active);
        drop(executing);
        assert!(!owner.for_model("voice", true).active);
        assert_eq!(state(&owner, "voice"), ModelReadinessState::Ready);
        drop(first);
        assert_eq!(state(&owner, "voice"), ModelReadinessState::Installed);
    }

    #[test]
    fn old_claim_release_and_process_exit_cannot_revoke_a_replacement() {
        let owner = EngineReadiness::default();
        let old_signal = Arc::new(AtomicBool::new(true));
        let old = owner.claim_with_identity("voice", Arc::downgrade(&old_signal), None);
        old_signal.store(false, Ordering::Release);
        assert_eq!(state(&owner, "voice"), ModelReadinessState::Failed);
        let new_signal = Arc::new(AtomicBool::new(true));
        let replacement = owner.claim_with_identity("voice", Arc::downgrade(&new_signal), None);
        drop(old);
        assert_eq!(state(&owner, "voice"), ModelReadinessState::Ready);
        assert_eq!(
            owner.for_model("voice", false).state,
            ModelReadinessState::Missing
        );
        drop(replacement);
        assert_eq!(state(&owner, "voice"), ModelReadinessState::Installed);
        drop(new_signal);
        assert_eq!(state(&owner, "voice"), ModelReadinessState::Installed);
    }

    #[test]
    fn released_idle_cache_does_not_hide_a_new_preparation_error_or_cancellation() {
        let owner = EngineReadiness::default();
        let alive = Arc::new(AtomicBool::new(true));
        drop(owner.claim_with_identity("voice", Arc::downgrade(&alive), None));
        let retry = owner.begin("voice");
        assert_eq!(state(&owner, "voice"), ModelReadinessState::Preparing);
        retry.failed("Model load rejected".into());
        assert_eq!(
            owner.for_model("voice", true).issues,
            ["Model load rejected"]
        );
        let retry = owner.begin("voice");
        drop(retry);
        assert_eq!(state(&owner, "voice"), ModelReadinessState::Installed);
    }

    #[test]
    fn cancellation_failure_and_retry_leave_no_stuck_preparation() {
        let owner = EngineReadiness::default();
        let cancelled = owner.begin("a");
        drop(cancelled);
        assert_eq!(state(&owner, "a"), ModelReadinessState::Installed);
        let failed = owner.begin("a");
        failed.failed("Cannot load verified model".into());
        drop(failed);
        let status = owner.for_model("a", true);
        assert_eq!(status.state, ModelReadinessState::Failed);
        assert_eq!(status.issues, ["Cannot load verified model"]);
        let retry = owner.begin("a");
        assert_eq!(state(&owner, "a"), ModelReadinessState::Preparing);
        assert!(owner.for_model("a", true).issues.is_empty());
        drop(retry);
        assert_eq!(state(&owner, "a"), ModelReadinessState::Installed);
    }

    #[test]
    fn late_completion_cannot_replace_a_newer_same_model_attempt() {
        let owner = EngineReadiness::default();
        let old = owner.begin("a");
        let late_failure = old.failure_reporter();
        let new = owner.begin("a");
        old.succeeded();
        drop(old);
        late_failure.failed("Old worker could not spawn".into());
        assert_eq!(state(&owner, "a"), ModelReadinessState::Preparing);
        new.failed("Current failure".into());
        assert_eq!(owner.for_model("a", true).issues, ["Current failure"]);
    }

    #[test]
    fn waiting_and_running_models_have_independent_preparation_records() {
        let owner = EngineReadiness::default();
        let running = owner.begin("a");
        let waiting = owner.begin("b");
        assert_eq!(state(&owner, "a"), ModelReadinessState::Preparing);
        assert_eq!(state(&owner, "b"), ModelReadinessState::Preparing);
        owner.activate("a", None);
        running.succeeded();
        assert_eq!(state(&owner, "a"), ModelReadinessState::Ready);
        assert_eq!(state(&owner, "b"), ModelReadinessState::Preparing);
        drop(waiting);
        assert_eq!(state(&owner, "b"), ModelReadinessState::Installed);
        assert_eq!(state(&owner, "a"), ModelReadinessState::Ready);
    }

    #[test]
    fn ended_or_dropped_remote_session_is_failed_without_retaining_a_lease() {
        let owner = EngineReadiness::default();
        let active = Arc::new(AtomicBool::new(true));
        owner.activate("remote", Some(Arc::downgrade(&active)));
        assert_eq!(Arc::strong_count(&active), 1);
        assert_eq!(state(&owner, "remote"), ModelReadinessState::Ready);
        active.store(false, Ordering::Release);
        assert_eq!(state(&owner, "remote"), ModelReadinessState::Failed);
        let retry = owner.begin("remote");
        assert_eq!(state(&owner, "remote"), ModelReadinessState::Preparing);
        drop(retry);
        active.store(true, Ordering::Release);
        drop(active);
        let status = owner.for_model("remote", true);
        assert_eq!(status.state, ModelReadinessState::Failed);
        assert!(!status.issues.is_empty());
    }

    #[test]
    fn terminal_event_snapshot_observes_activation_and_explicit_cancellation() {
        let owner = EngineReadiness::default();
        let load = owner.begin("a");
        assert!(load.is_preparing());
        owner.activate("a", None);
        // Slot activation precedes the native loading-completed event. Even
        // before the factory returns, its resident engine is authoritative.
        assert_eq!(state(&owner, "a"), ModelReadinessState::Ready);
        load.succeeded();
        let cancelled = owner.begin("b");
        assert!(cancelled.cancelled());
        assert!(!cancelled.is_preparing());
        assert_eq!(state(&owner, "b"), ModelReadinessState::Installed);
    }

    #[test]
    fn unwinding_cancels_the_ticket() {
        let owner = EngineReadiness::default();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ticket = owner.begin("a");
            panic!("factory panic");
        }));
        assert_eq!(state(&owner, "a"), ModelReadinessState::Installed);
    }

    #[test]
    #[ignore = "opt-in catalog projection CPU timing; not model or installed-app acceptance"]
    fn catalog_projection_latency_with_concurrent_preparation() {
        use std::hint::black_box;
        use std::time::Instant;
        let owner = Arc::new(EngineReadiness::default());
        let ids: Vec<_> = (0..64).map(|index| format!("model-{index}")).collect();
        for id in &ids {
            drop(owner.begin(id));
        }
        owner.activate(&ids[0], None);
        let measure = || {
            let mut timings: Vec<u64> = (0..4_000)
                .map(|_| {
                    let start = Instant::now();
                    for id in &ids {
                        black_box(owner.for_model(id, true));
                    }
                    start.elapsed().as_nanos() as u64
                })
                .collect();
            timings.sort_unstable();
            serde_json::json!({ "rows": 64, "samples": timings.len(),
                "p50_us": timings[timings.len()/2] as f64 / 1000.0,
                "p95_us": timings[timings.len()*95/100] as f64 / 1000.0 })
        };
        let idle = measure();
        let stop = Arc::new(AtomicBool::new(false));
        let publisher = {
            let owner = owner.clone();
            let stop = stop.clone();
            std::thread::spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    drop(owner.begin("model-63"));
                }
            })
        };
        let contended = measure();
        stop.store(true, Ordering::Release);
        publisher.join().unwrap();
        println!(
            "READINESS_LATENCY_JSON={}",
            serde_json::json!({ "profile": "unoptimized native unit binary", "idle": idle, "concurrent_cold_publication": contended })
        );
    }
}
