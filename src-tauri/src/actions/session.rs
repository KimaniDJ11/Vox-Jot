//! The single owner of a live dictation's activation snapshot and children.
//! Engine leases still drain in the pipeline before its finish guard releases
//! the shortcut coordinator; cancelling a session does not free an engine.

use super::{active_app::PreparedActiveAppContext, DictationIntent, RewriteSelectionSource};
use crate::{
    cancellation::Cancellation, inference_admission::DictationReservation,
    pinned_target::PinnedTarget, settings::AppSettings,
};
use std::sync::{
    atomic::{AtomicU64, AtomicU8, Ordering},
    Arc, Mutex,
};

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum SessionStage {
    Recording,
    Transcribing,
    Processing,
    Preview,
    Output,
    Finished,
}

pub(super) struct Activation {
    pub(super) intent: DictationIntent,
    pub(super) context: PreparedActiveAppContext,
    pub(super) settings: Arc<AppSettings>,
    pub(super) resolved_rule: Option<crate::post_processing::ResolvedWriteRule>,
    selection_probe_pending: bool,
}

impl Activation {
    fn close_unresolved_selection(&mut self) {
        if matches!(self.intent, DictationIntent::Dictate { .. }) {
            self.intent = DictationIntent::RewriteSelection {
                selected_text: String::new(),
                source: RewriteSelectionSource::AdaptiveShortcut,
                target_guard: None,
            };
        }
        self.selection_probe_pending = false;
    }
}

pub(crate) struct DictationSession {
    pub(super) id: u64,
    binding_id: String,
    stage: AtomicU8,
    pub(crate) cancellation: Arc<Cancellation>,
    pub(crate) preparation: Cancellation,
    pub(super) selection_capture: Arc<Cancellation>,
    pub(super) pinned_target: Option<PinnedTarget>,
    inference_priority: DictationReservation,
    activation: Mutex<Activation>,
}

impl DictationSession {
    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    pub(super) fn inference_priority(&self) -> &DictationReservation {
        &self.inference_priority
    }

    pub(super) fn set_stage(&self, stage: SessionStage) {
        self.stage.store(stage as u8, Ordering::Release);
    }

    pub(super) fn release_inference_priority(&self) {
        self.preparation.cancel();
        self.inference_priority.release();
    }

    pub(crate) fn is_recording(&self) -> bool {
        self.stage.load(Ordering::Acquire) == SessionStage::Recording as u8
            && !self.cancellation.is_cancelled()
    }

    fn cancel(&self) {
        self.cancellation.cancel();
        self.selection_capture.cancel();
        self.release_inference_priority();
    }

    pub(super) fn prepare(
        &self,
        context: PreparedActiveAppContext,
        settings: Arc<AppSettings>,
        resolved_rule: Option<crate::post_processing::ResolvedWriteRule>,
    ) -> bool {
        let mut activation = self.activation.lock().unwrap_or_else(|e| e.into_inner());
        if !self.is_recording() {
            return false;
        }
        activation.context = context;
        activation.settings = settings;
        activation.resolved_rule = resolved_rule;
        true
    }

    pub(super) fn finish_selection_probe(
        &self,
        selected_text: Option<String>,
        target_guard: Option<crate::clipboard::SelectionGuard>,
    ) -> bool {
        let mut activation = self.activation.lock().unwrap_or_else(|e| e.into_inner());
        if self.cancellation.is_cancelled()
            || self.stage.load(Ordering::Acquire) != SessionStage::Recording as u8
            || !activation.selection_probe_pending
        {
            return false;
        }
        if let Some(selected_text) = selected_text.filter(|text| !text.trim().is_empty()) {
            activation.intent = DictationIntent::RewriteSelection {
                selected_text,
                target_guard,
                source: match activation.intent {
                    DictationIntent::RewriteSelection { source, .. } => source,
                    DictationIntent::Dictate { .. } => RewriteSelectionSource::AdaptiveShortcut,
                },
            };
        }
        activation.selection_probe_pending = false;
        true
    }

    pub(super) fn fail_selection_probe(&self) -> bool {
        let mut activation = self.activation.lock().unwrap_or_else(|e| e.into_inner());
        if self.cancellation.is_cancelled()
            || self.stage.load(Ordering::Acquire) != SessionStage::Recording as u8
            || !activation.selection_probe_pending
        {
            return false;
        }
        activation.close_unresolved_selection();
        true
    }

    pub(super) fn begin_processing(&self) -> Activation {
        let mut activation = self.activation.lock().unwrap_or_else(|e| e.into_inner());
        self.set_stage(SessionStage::Transcribing);
        // Freeze without waiting for Accessibility. An unresolved adaptive
        // selection must not turn a spoken edit instruction into a paste.
        if activation.selection_probe_pending {
            activation.close_unresolved_selection();
        }
        let snapshot = Activation {
            intent: activation.intent.clone(),
            context: activation.context.clone(),
            settings: activation.settings.clone(),
            resolved_rule: activation.resolved_rule.clone(),
            selection_probe_pending: false,
        };
        drop(activation);
        // Selection probing ends with recording, independently of warm model
        // preparation and processing. A queued probe must never copy later.
        self.selection_capture.cancel();
        snapshot
    }
}

#[derive(Default)]
pub(crate) struct DictationSessions {
    next_id: AtomicU64,
    active: Mutex<Option<Arc<DictationSession>>>,
}

impl DictationSessions {
    #[cfg(any(test, not(feature = "ci-mock-transcription")))]
    pub(crate) fn has_started(&self) -> bool {
        self.next_id.load(Ordering::Acquire) != 0
    }

    pub(super) fn begin(
        &self,
        binding_id: String,
        intent: DictationIntent,
        selection_probe_pending: bool,
        pinned_target: Option<PinnedTarget>,
        settings: Arc<AppSettings>,
        inference_priority: DictationReservation,
    ) -> Arc<DictationSession> {
        let session = Arc::new(DictationSession {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            binding_id,
            stage: AtomicU8::new(SessionStage::Recording as u8),
            cancellation: Arc::new(Cancellation::default()),
            preparation: Cancellation::default(),
            selection_capture: Arc::new(Cancellation::default()),
            pinned_target,
            inference_priority,
            activation: Mutex::new(Activation {
                intent,
                context: PreparedActiveAppContext::default(),
                settings,
                resolved_rule: None,
                selection_probe_pending,
            }),
        });
        if let Some(previous) = self
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replace(session.clone())
        {
            previous.cancel();
        }
        session
    }

    pub(super) fn for_binding(&self, binding_id: &str) -> Option<Arc<DictationSession>> {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|session| session.binding_id == binding_id)
            .cloned()
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|session| !session.cancellation.is_cancelled())
    }

    pub(crate) fn cancel_current(&self) {
        if let Some(session) = self
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            session.cancel();
        }
    }

    /// Durable pinned delivery takes ownership of the finished dictation;
    /// its token survives a new recording while PinManager owns Clear/retry.
    pub(super) fn detach(&self, session: &DictationSession) -> bool {
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if active
            .as_ref()
            .is_some_and(|current| current.id == session.id)
        {
            session.release_inference_priority();
            active.take();
            true
        } else {
            false
        }
    }

    pub(super) fn finish(&self, session: &DictationSession) -> bool {
        session.set_stage(SessionStage::Finished);
        session.cancel();
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if active
            .as_ref()
            .is_some_and(|current| current.id == session.id)
        {
            active.take();
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::get_default_settings;

    fn begin(sessions: &DictationSessions, pending: bool, explicit: bool) -> Arc<DictationSession> {
        sessions.begin(
            "transcribe".into(),
            if explicit {
                DictationIntent::RewriteSelection {
                    selected_text: String::new(),
                    source: RewriteSelectionSource::ExplicitShortcut,
                    target_guard: None,
                }
            } else {
                DictationIntent::Dictate { post_process: true }
            },
            pending,
            None,
            Arc::new(get_default_settings()),
            Arc::new(crate::inference_admission::InferenceAdmission::default()).reserve_dictation(),
        )
    }

    #[test]
    fn superseded_probe_and_finish_cannot_change_current_session() {
        let sessions = DictationSessions::default();
        assert!(!sessions.has_started());
        let old = begin(&sessions, true, false);
        assert!(sessions.has_started());
        let current = begin(&sessions, true, false);
        assert!(old.cancellation.is_cancelled());
        assert!(!old.finish_selection_probe(Some("stale".into()), None));
        assert!(!old.fail_selection_probe());
        assert!(current.finish_selection_probe(Some("current".into()), None));
        assert!(!current.finish_selection_probe(Some("duplicate".into()), None));
        assert!(!sessions.finish(&old));
        assert!(sessions.is_active());
        assert_eq!(
            current.begin_processing().intent,
            DictationIntent::RewriteSelection {
                selected_text: "current".into(),
                source: RewriteSelectionSource::AdaptiveShortcut,
                target_guard: None,
            }
        );
        assert!(!current.finish_selection_probe(Some("late".into()), None));
        assert!(!current.fail_selection_probe());
    }

    #[test]
    fn recording_boundaries_cancel_queued_selection_capture_before_native_copy() {
        use crate::text_output::OutputService;
        use std::{sync::mpsc, time::Duration};

        for boundary in ["processing", "finish", "supersede", "cancel"] {
            let sessions = DictationSessions::default();
            let session = begin(&sessions, true, true);
            let output = Arc::new(OutputService::default());
            let held = output.acquire(&Cancellation::default()).unwrap();
            let (started, waiting) = mpsc::channel();
            let (sent, result) = mpsc::channel();
            let worker = {
                let output = output.clone();
                let token = session.selection_capture.clone();
                std::thread::spawn(move || {
                    started.send(()).unwrap();
                    // Native capture only runs after this same admission call.
                    let admitted = output.acquire(&token).is_ok();
                    sent.send(admitted).unwrap();
                })
            };
            waiting.recv_timeout(Duration::from_secs(1)).unwrap();
            assert!(result.recv_timeout(Duration::from_millis(10)).is_err());
            match boundary {
                "processing" => {
                    let snapshot = session.begin_processing();
                    assert!(matches!(
                        snapshot.intent,
                        DictationIntent::RewriteSelection { .. }
                    ));
                    assert!(!session.cancellation.is_cancelled());
                    assert!(!session.preparation.is_cancelled());
                }
                "finish" => {
                    sessions.finish(&session);
                }
                "supersede" => {
                    begin(&sessions, true, true);
                }
                "cancel" => {
                    sessions.cancel_current();
                }
                _ => unreachable!(),
            }
            let admitted = result.recv_timeout(Duration::from_secs(1));
            // Release only after cancellation has had to wake the queued probe.
            drop(held);
            worker.join().unwrap();
            assert!(!admitted.unwrap(), "late selection copy at {boundary}");
        }
    }

    #[test]
    fn failed_selection_probe_blocks_instruction_paste_and_rejects_late_results() {
        let sessions = DictationSessions::default();
        let session = begin(&sessions, true, false);
        assert!(session.fail_selection_probe());
        assert!(!session.fail_selection_probe());
        assert!(!session.finish_selection_probe(Some("late".into()), None));
        assert_eq!(
            session.begin_processing().intent,
            DictationIntent::RewriteSelection {
                selected_text: String::new(),
                source: RewriteSelectionSource::AdaptiveShortcut,
                target_guard: None,
            }
        );
    }

    #[test]
    fn unresolved_probes_fail_closed_and_no_selection_remains_dictation() {
        for explicit in [false, true] {
            let sessions = DictationSessions::default();
            let session = begin(&sessions, true, explicit);
            assert_eq!(
                session.begin_processing().intent,
                DictationIntent::RewriteSelection {
                    selected_text: String::new(),
                    source: if explicit {
                        RewriteSelectionSource::ExplicitShortcut
                    } else {
                        RewriteSelectionSource::AdaptiveShortcut
                    },
                    target_guard: None,
                }
            );
            assert!(!session.finish_selection_probe(Some("late".into()), None));
        }
        let sessions = DictationSessions::default();
        let session = begin(&sessions, true, false);
        assert!(session.finish_selection_probe(None, None));
        assert_eq!(
            session.begin_processing().intent,
            DictationIntent::Dictate { post_process: true }
        );
    }

    #[test]
    fn cancellation_keeps_session_owned_until_worker_drains() {
        let sessions = DictationSessions::default();
        let session = begin(&sessions, false, false);
        session.begin_processing();
        sessions.cancel_current();
        assert!(session.cancellation.is_cancelled());
        assert!(!sessions.is_active());
        assert!(sessions.for_binding("transcribe").is_some());
        assert!(sessions.finish(&session));
        assert!(sessions.for_binding("transcribe").is_none());
    }

    #[test]
    fn handed_off_delivery_keeps_its_token_without_finishing_a_new_session() {
        let sessions = DictationSessions::default();
        let delivery = begin(&sessions, false, false);
        delivery.set_stage(SessionStage::Output);
        assert!(sessions.detach(&delivery));
        let current = begin(&sessions, false, false);
        assert!(!delivery.cancellation.is_cancelled());
        assert!(!sessions.finish(&delivery));
        assert!(sessions.is_active());
        assert_eq!(sessions.for_binding("transcribe").unwrap().id, current.id);
    }

    #[test]
    fn prepared_settings_and_context_are_frozen_for_processing() {
        let sessions = DictationSessions::default();
        let session = begin(&sessions, false, false);
        let mut settings = get_default_settings();
        settings.selected_language = "fr".into();
        let context = PreparedActiveAppContext {
            active_url: Some("https://example.com".into()),
            ..Default::default()
        };
        assert!(session.prepare(context, Arc::new(settings), None));
        let snapshot = session.begin_processing();
        assert_eq!(snapshot.settings.selected_language, "fr");
        assert_eq!(
            snapshot.context.active_url.as_deref(),
            Some("https://example.com")
        );
        let mut late = get_default_settings();
        late.selected_language = "de".into();
        assert!(!session.prepare(Default::default(), Arc::new(late), None));
        let still_frozen = session.begin_processing();
        assert_eq!(still_frozen.settings.selected_language, "fr");
        assert_eq!(still_frozen.context.active_url, snapshot.context.active_url);
    }

    #[test]
    fn completed_asr_cancels_warmup_without_cancelling_preview_or_recovery() {
        let sessions = DictationSessions::default();
        let session = begin(&sessions, false, false);
        let warmup = crate::cancellation::CancellationScope::child(&session.preparation);
        session.begin_processing();
        session.release_inference_priority();
        assert!(warmup.token().is_cancelled());
        assert!(
            crate::cancellation::CancellationScope::child(&session.preparation)
                .token()
                .is_cancelled()
        );
        assert!(!session.cancellation.is_cancelled());
        assert!(sessions.is_active());
        session.set_stage(SessionStage::Preview);
        sessions.cancel_current();
        assert!(session.cancellation.is_cancelled());
    }

    #[test]
    fn finishing_old_session_cannot_release_new_recordings_priority() {
        use crate::inference_admission::{InferenceAdmission, Priority};
        use std::{sync::mpsc, thread, time::Duration};
        let sessions = DictationSessions::default();
        let admission = Arc::new(InferenceAdmission::default());
        let begin = || {
            sessions.begin(
                "transcribe".into(),
                DictationIntent::Dictate { post_process: true },
                false,
                None,
                Arc::new(get_default_settings()),
                admission.reserve_dictation(),
            )
        };
        let old = begin();
        let current = begin();
        assert!(old.cancellation.is_cancelled());
        assert!(!sessions.finish(&old));
        let (sent, received) = mpsc::channel();
        let worker = {
            let admission = admission.clone();
            thread::spawn(move || {
                let _lease = admission
                    .acquire(Priority::Background, &Cancellation::default())
                    .unwrap();
                sent.send(()).unwrap();
            })
        };
        assert!(received.recv_timeout(Duration::from_millis(10)).is_err());
        // Completed ASR releases only inference priority: preview/output keep
        // the same session and cancellation owner while files can resume.
        current.release_inference_priority();
        received.recv_timeout(Duration::from_millis(100)).unwrap();
        assert!(sessions.is_active());
        worker.join().unwrap();
        assert!(sessions.finish(&current));
    }
}
