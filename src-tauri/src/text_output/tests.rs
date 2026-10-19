use super::*;

#[derive(Default)]
struct Probe {
    calls: Vec<&'static str>,
    cancelled: bool,
    fail: Option<&'static str>,
}
impl Backend for Probe {
    fn check(&mut self) -> Result<(), String> {
        if self.cancelled {
            Err("cancelled".into())
        } else {
            Ok(())
        }
    }
    fn wait(&mut self, _: u64) -> Result<(), String> {
        self.calls.push("wait");
        if self.fail == Some("during-wait") {
            self.cancelled = true;
        }
        self.check()
    }
    fn clipboard(&mut self, _: &str) -> Result<(), String> {
        self.calls.push("clipboard");
        if self.fail == Some("clipboard") {
            Err("clipboard failed".into())
        } else {
            Ok(())
        }
    }
    fn copy(&mut self, _: &str) -> Result<(), String> {
        self.calls.push("copy");
        if self.fail == Some("copy") {
            Err("copy failed".into())
        } else {
            Ok(())
        }
    }
    fn dispatch(&mut self, _: &str, _: PasteMethod, _: &AppSettings) -> Result<(), String> {
        self.calls.push("input");
        if self.fail == Some("input") {
            Err("input may have been sent".into())
        } else {
            if self.fail == Some("after-input") {
                self.cancelled = true;
            }
            Ok(())
        }
    }
    fn submit(&mut self, _: AutoSubmitKey) -> Result<(), String> {
        self.calls.push("submit");
        Ok(())
    }
}

#[test]
fn no_paste_never_enters_input_or_submit_and_copy_is_distinct() {
    for copy in [false, true] {
        let mut backend = Probe::default();
        let mut settings = crate::settings::get_default_settings();
        settings.auto_submit = true;
        settings.clipboard_handling = if copy {
            ClipboardHandling::CopyToClipboard
        } else {
            ClipboardHandling::DontModify
        };
        let report = execute(
            &mut backend,
            "text".into(),
            &settings,
            PasteMethod::None,
            Some(AutoSubmitKey::Enter),
        );
        assert_eq!(
            report.outcome,
            if copy {
                OutputOutcome::Copied
            } else {
                OutputOutcome::Skipped
            }
        );
        assert_eq!(backend.calls, if copy { vec!["copy"] } else { vec![] });
        assert!(!report.dispatched());
        assert!(report.allows_readback());
        assert_eq!(
            report.saved().outcome,
            if copy {
                OutputOutcome::Copied
            } else {
                OutputOutcome::Saved
            }
        );
    }
}

#[test]
fn input_is_dispatched_without_claiming_acknowledgement() {
    let mut backend = Probe::default();
    let mut settings = crate::settings::get_default_settings();
    settings.auto_submit = false;
    let report = execute(
        &mut backend,
        "text".into(),
        &settings,
        PasteMethod::CtrlV,
        None,
    );
    assert_eq!(backend.calls, ["clipboard", "wait", "input"]);
    assert_eq!(report.outcome, OutputOutcome::Dispatched);
    assert!(report.allows_readback());
    assert!(!report.submitted);
}

#[test]
fn cancellation_before_or_during_delay_cannot_inject_text_or_submit() {
    for before in [false, true] {
        let mut backend = Probe {
            cancelled: before,
            fail: Some("during-wait"),
            ..Probe::default()
        };
        let report = execute(
            &mut backend,
            "text".into(),
            &crate::settings::get_default_settings(),
            PasteMethod::CtrlV,
            Some(AutoSubmitKey::Enter),
        );
        assert_eq!(report.outcome, OutputOutcome::Cancelled);
        assert!(!report.allows_readback());
        assert!(!backend.calls.contains(&"input"));
        assert!(!backend.calls.contains(&"submit"));
    }
}

#[test]
fn possible_input_failure_or_cancel_after_dispatch_is_uncertain_without_replay() {
    for fail in ["input", "after-input"] {
        let mut backend = Probe {
            fail: Some(fail),
            ..Probe::default()
        };
        let report = execute(
            &mut backend,
            "text".into(),
            &crate::settings::get_default_settings(),
            PasteMethod::Direct,
            Some(AutoSubmitKey::Enter),
        );
        assert_eq!(report.outcome, OutputOutcome::Uncertain);
        assert!(!report.allows_readback());
        assert_eq!(backend.calls.iter().filter(|c| **c == "input").count(), 1);
        assert!(!backend.calls.contains(&"submit"));
    }
}

#[test]
fn copy_failure_cannot_erase_a_dispatched_input_or_claim_copied() {
    let mut backend = Probe {
        fail: Some("copy"),
        ..Probe::default()
    };
    let mut settings = crate::settings::get_default_settings();
    settings.auto_submit = false;
    settings.clipboard_handling = ClipboardHandling::CopyToClipboard;
    let report = execute(
        &mut backend,
        "text".into(),
        &settings,
        PasteMethod::Direct,
        None,
    );
    assert_eq!(report.outcome, OutputOutcome::Dispatched);
    assert!(!report.copied);
    assert!(report.message.unwrap().contains("copying failed"));
}

#[test]
fn serialized_output_holds_lease_until_drain_and_queued_cancel_never_writes() {
    use std::{sync::mpsc, time::Duration};
    let service = Arc::new(OutputService::default());
    let active = service.acquire(&Cancellation::default()).unwrap();
    let cancelled = Arc::new(Cancellation::default());
    let (tx, rx) = mpsc::channel();
    let worker = {
        let service = service.clone();
        let token = cancelled.clone();
        std::thread::spawn(move || {
            let result = service.acquire(&token);
            tx.send(result.is_err()).unwrap();
        })
    };
    cancelled.cancel();
    assert!(rx.recv_timeout(Duration::from_millis(200)).unwrap());
    worker.join().unwrap();
    let (tx, rx) = mpsc::channel();
    let shutdown = {
        let service = service.clone();
        std::thread::spawn(move || {
            service.stop();
            tx.send(()).unwrap();
        })
    };
    assert!(rx.recv_timeout(Duration::from_millis(20)).is_err());
    drop(active);
    rx.recv_timeout(Duration::from_millis(200)).unwrap();
    shutdown.join().unwrap();
    assert!(service.acquire(&Cancellation::default()).is_err());
}

#[test]
fn cancellation_registry_cancels_pending_outputs_without_poisoning_future_output() {
    let service = OutputService::default();
    let first = service.cancellation();
    let queued = service.cancellation();
    service.cancel_outputs();
    assert!(first.is_cancelled() && queued.is_cancelled());
    let next = service.cancellation();
    assert!(!next.is_cancelled());
}

#[test]
fn output_contention_does_not_serialize_recording_or_inference_resources() {
    use std::time::Instant;
    let output = OutputService::default();
    let held = output.acquire(&Cancellation::default()).unwrap();
    let engine = Arc::new(InferenceAdmission::default());
    let cancellation = Cancellation::default();
    let mut microseconds = Vec::new();
    for _ in 0..1000 {
        let started = Instant::now();
        let lease = engine.acquire(Priority::Dictation, &cancellation).unwrap();
        microseconds.push(started.elapsed().as_secs_f64() * 1_000_000.0);
        drop(lease);
    }
    microseconds.sort_by(f64::total_cmp);
    eprintln!("Output held: independent inference admission p50 {:.3} us, p95 {:.3} us (source coordinator only)", microseconds[500], microseconds[950]);
    // This is a liveness bound, not a hardware performance ranking.
    assert!(microseconds[950] < 100_000.0);
    drop(held);
}

#[test]
fn no_paste_preserves_explicit_speech_without_keyboard_or_submit() {
    let mut settings = crate::settings::get_default_settings();
    settings.tts_enabled = true;
    settings.tts_auto_readback_mode = crate::settings::TtsAutoReadbackMode::AfterOutput;
    settings.clipboard_handling = ClipboardHandling::DontModify;
    let plan = crate::tts::build_auto_speak_plan(
        &settings,
        crate::translation::TranslationOrigin::Dictation,
        false,
        "Speak this text",
        None,
        None,
    );
    let mut backend = Probe::default();
    let report = execute(
        &mut backend,
        plan.text.clone(),
        &settings,
        PasteMethod::None,
        Some(AutoSubmitKey::Enter),
    );
    assert!(report.allows_readback() && plan.should_speak);
    assert!(!report.dispatched());
    assert!(backend.calls.is_empty());
    assert!(!report.succeeded()); // only the durable save changes skipped to saved
    assert!(report.saved().succeeded());
}
