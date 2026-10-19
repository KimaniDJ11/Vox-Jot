use super::*;
use std::sync::{MutexGuard, OnceLock};

fn isolated() -> (MutexGuard<'static, ()>, String) {
    static DISPLAY_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    let guard = DISPLAY_LOCK
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let display =
        std::env::var("VOX_JOT_X11_TEST_DISPLAY").expect("run the isolated X11 test launcher");
    assert_eq!(
        std::env::var("DISPLAY").unwrap(),
        display,
        "never touch a user's display"
    );
    (guard, display)
}

fn peer() -> Clipboard {
    Clipboard::start(Some(std::env::var("VOX_JOT_X11_TEST_DISPLAY").unwrap())).unwrap()
}
fn copied(peer: &Clipboard, text: &[u8]) {
    peer.write(
        String::from_utf8(text.to_vec()).unwrap(),
        &Cancellation::default(),
    )
    .unwrap();
    peer.read(&Cancellation::default()).unwrap();
}
fn pasted(peer: &Clipboard) -> Vec<u8> {
    peer.read(&Cancellation::default())
        .unwrap()
        .text
        .unwrap()
        .into_bytes()
}

#[test]
#[ignore = "requires an isolated X11 test display"]
fn native_x11_cached_ownership_tracks_queued_loss_then_our_reassertion() {
    let (_guard, display) = isolated();
    let mut native = Native::connect(Some(&display)).unwrap();
    let mut external = Native::connect(Some(&display)).unwrap();
    native
        .write("first".into(), &Cancellation::default(), CURRENT_TIME)
        .unwrap();
    native.receipt().unwrap();
    external
        .write("external".into(), &Cancellation::default(), CURRENT_TIME)
        .unwrap();
    external.receipt().unwrap();
    // Native has deliberately not dispatched the queued loss notification.
    let newest = native
        .write("newest".into(), &Cancellation::default(), CURRENT_TIME)
        .unwrap();
    native.receipt().unwrap();
    assert_eq!(native.owned.load(Ordering::Acquire), newest.revision);
    external
        .write(
            "newer user copy".into(),
            &Cancellation::default(),
            CURRENT_TIME,
        )
        .unwrap();
    external.receipt().unwrap();
    native.receipt().unwrap();
    assert_eq!(native.owned.load(Ordering::Acquire), 0);
}

struct ExternalCopy(std::process::Child);
impl Drop for ExternalCopy {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn external_copy(target: &str, bytes: &[u8]) -> ExternalCopy {
    use std::io::BufRead;
    use std::process::{Command, Stdio};
    let mut owned = ExternalCopy(
        Command::new(std::env::var("VOX_JOT_XCLIP").expect("set the independent X11 client"))
            .args([
                "-selection",
                "clipboard",
                "-in",
                "-quiet",
                "-verbose",
                "-target",
                target,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let child = &mut owned.0;
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    let mut stderr = std::io::BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    // xclip emits this after installing the owner; no timed readiness sleep.
    loop {
        line.clear();
        assert_ne!(
            stderr.read_line(&mut line).unwrap(),
            0,
            "xclip exited before ownership: {line}"
        );
        if line.contains("Waiting for selection requests") {
            break;
        }
    }
    // Keep stderr drained: a verbose independent client must never block
    // while serving large INCR transfers because its diagnostics filled up.
    std::thread::spawn(move || {
        let mut sink = std::io::sink();
        let _ = std::io::copy(&mut stderr, &mut sink);
    });
    owned
}
fn external_paste() -> Vec<u8> {
    external_paste_target("UTF8_STRING")
}
fn external_paste_target(target: &str) -> Vec<u8> {
    let output = std::process::Command::new(std::env::var("VOX_JOT_XCLIP").unwrap())
        .args(["-selection", "clipboard", "-out", "-target", target])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

#[test]
#[ignore = "requires an isolated X11 test display"]
fn native_x11_declared_targets_match_text_encodings_and_supported_requests() {
    let (_guard, display) = isolated();
    let clipboard = Clipboard::start(Some(display)).unwrap();
    clipboard
        .write("café 🗣️".into(), &Cancellation::default())
        .unwrap();
    clipboard.read(&Cancellation::default()).unwrap();
    assert_eq!(external_paste_target("TEXT"), "café 🗣️".as_bytes());
    assert_eq!(external_paste_target("STRING"), b"caf\xe9 ??");
    let targets = String::from_utf8(external_paste_target("TARGETS")).unwrap();
    assert!(targets.contains("UTF8_STRING"));
    assert!(targets.contains("TIMESTAMP"));
    assert!(!targets.contains("SAVE_TARGETS"));
}

#[test]
fn invalid_display_is_an_explicit_error_and_stop_is_idempotent() {
    let clipboard = Clipboard::start(Some("not-a-display".into())).unwrap();
    assert!(clipboard
        .write("text".into(), &Cancellation::default())
        .unwrap_err()
        .contains("X11 clipboard connection"));
    assert!(clipboard.read(&Cancellation::default()).is_err());
    clipboard.stop();
    clipboard.stop();
    assert!(clipboard
        .write("late write".into(), &Cancellation::default())
        .is_err());
}

#[test]
#[ignore = "requires an isolated X11 test display"]
fn native_x11_unicode_empty_and_large_incr_interoperate_with_independent_client() {
    let (_guard, display) = isolated();
    let clipboard = Clipboard::start(Some(display)).unwrap();
    for text in ["", "Vox Jot — こんにちは 🗣️\nsecond line"] {
        clipboard
            .write(text.into(), &Cancellation::default())
            .unwrap();
        // Fence our own write before asking an independent connection.
        assert_eq!(
            clipboard
                .read(&Cancellation::default())
                .unwrap()
                .text
                .as_deref(),
            Some(text)
        );
        assert_eq!(external_paste(), text.as_bytes());
        let _copy = external_copy("UTF8_STRING", text.as_bytes());
        assert_eq!(
            clipboard
                .read(&Cancellation::default())
                .unwrap()
                .text
                .as_deref(),
            Some(text)
        );
    }
    let text = "Large Unicode clipboard 🗣️\n".repeat(50_000);
    clipboard
        .write(text.clone(), &Cancellation::default())
        .unwrap();
    clipboard.read(&Cancellation::default()).unwrap();
    assert_eq!(external_paste(), text.as_bytes());
    let _copy = external_copy("UTF8_STRING", text.as_bytes());
    assert_eq!(
        clipboard.read(&Cancellation::default()).unwrap().text,
        Some(text)
    );
}

#[test]
#[ignore = "requires an isolated X11 test display"]
fn native_x11_identical_external_copy_and_same_owner_reassertion_invalidate_receipts() {
    let (_guard, display) = isolated();
    let clipboard = Clipboard::start(Some(display)).unwrap();
    let peer = peer();
    let staged = clipboard
        .write("same text".into(), &Cancellation::default())
        .unwrap();
    clipboard.read(&Cancellation::default()).unwrap();
    copied(&peer, b"same text");
    assert!(!clipboard.restore(staged, "original".into()).unwrap());
    assert_eq!(pasted(&peer), b"same text");
    let observed = clipboard.read(&Cancellation::default()).unwrap();
    copied(&peer, b"same text");
    assert!(!clipboard
        .restore(observed.receipt, "original".into())
        .unwrap());
    assert_eq!(pasted(&peer), b"same text");
}

#[test]
#[ignore = "requires an isolated X11 test display"]
fn native_x11_rapid_output_and_selection_snapshot_restore_only_the_current_receipt() {
    let (_guard, display) = isolated();
    let clipboard = Clipboard::start(Some(display)).unwrap();
    let peer = peer();
    let first = clipboard
        .write("first".into(), &Cancellation::default())
        .unwrap();
    let second = clipboard
        .write("second".into(), &Cancellation::default())
        .unwrap();
    assert!(!clipboard.restore(first, "original".into()).unwrap());
    assert!(clipboard.restore(second, "original".into()).unwrap());
    clipboard.read(&Cancellation::default()).unwrap();
    assert_eq!(pasted(&peer), b"original");
    copied(&peer, b"selected text");
    // Match selection capture's existing 120 ms observation delay. Product
    // restoration adds no wait; the server timestamp proof uses the text reply.
    std::thread::sleep(Duration::from_millis(120));
    let observed = clipboard.read(&Cancellation::default()).unwrap();
    assert_eq!(observed.text.as_deref(), Some("selected text"));
    assert!(clipboard
        .restore(observed.receipt, "original".into())
        .unwrap());
    clipboard.read(&Cancellation::default()).unwrap();
    assert_eq!(pasted(&peer), b"original");
}

#[test]
fn timestamp_guard_handles_equal_older_and_wrapped_server_times() {
    assert!(!newer_timestamp(42, 42));
    assert!(!newer_timestamp(41, 42));
    assert!(newer_timestamp(43, 42));
    assert!(newer_timestamp(2, u32::MAX - 1));
    assert!(!newer_timestamp(u32::MAX - 1, 2));
}

#[test]
#[ignore = "requires an isolated X11 test display"]
fn native_x11_external_reclaim_without_timestamp_proof_fails_closed() {
    let (_guard, display) = isolated();
    let mut source = Native::connect(Some(&display)).unwrap();
    let peer = peer();
    copied(&peer, b"user copy");
    let unproven = source.receipt().unwrap();
    assert!(!unproven.read_after_owner_time);
    assert!(source
        .restore(unproven, "original".into())
        .unwrap_err()
        .contains("safely restore"));
    assert_eq!(pasted(&peer), b"user copy");
}

#[test]
#[ignore = "requires an isolated X11 test display"]
fn native_x11_owned_restore_never_reclaims_a_copy_between_check_and_local_commit() {
    let (_guard, display) = isolated();
    let mut owner = Native::connect(Some(&display)).unwrap();
    let staged = owner
        .write("output".into(), &Cancellation::default(), CURRENT_TIME)
        .unwrap();
    assert_eq!(owner.receipt().unwrap(), staged);
    let peer = peer();
    copied(&peer, b"concurrent user copy");
    // Force the exact check-to-commit interleaving. The commit changes our
    // private serving bytes, not the server's selection owner.
    owner.replace_text("original".into()).unwrap();
    assert_eq!(pasted(&peer), b"concurrent user copy");
    assert!(!owner.restore(staged, "original".into()).unwrap());
}

#[test]
#[ignore = "requires an isolated X11 test display"]
fn native_x11_cancel_before_write_does_not_change_ownership_or_text() {
    let (_guard, display) = isolated();
    let clipboard = Clipboard::start(Some(display)).unwrap();
    let peer = peer();
    copied(&peer, b"user clipboard");
    let token = Cancellation::default();
    token.cancel();
    assert!(clipboard
        .write("cancelled output".into(), &token)
        .unwrap_err()
        .contains("cancelled"));
    assert_eq!(pasted(&peer), b"user clipboard");
}

#[test]
#[ignore = "requires an isolated X11 test display"]
fn native_x11_latin1_fallback_and_nontext_selection_are_honest() {
    let (_guard, display) = isolated();
    let clipboard = Clipboard::start(Some(display)).unwrap();
    let _latin = external_copy("STRING", b"caf\xe9");
    assert_eq!(
        clipboard
            .read(&Cancellation::default())
            .unwrap()
            .text
            .as_deref(),
        Some("café")
    );
    let _image = external_copy("image/png", &[1, 2, 3]);
    assert_eq!(clipboard.read(&Cancellation::default()).unwrap().text, None);
}

fn unresponsive(display: &str) -> Native {
    let owner = Native::connect(Some(display)).unwrap();
    owner
        .connection
        .set_selection_owner(owner.window, owner.atoms.clipboard, CURRENT_TIME)
        .unwrap()
        .check()
        .unwrap();
    owner
}

fn requested(owner: &Native) -> SelectionRequestEvent {
    loop {
        if let Event::SelectionRequest(event) = owner.connection.wait_for_event().unwrap() {
            return event;
        }
    }
}

#[test]
#[ignore = "requires an isolated X11 test display"]
fn native_x11_cancelled_read_drains_and_late_response_cannot_poison_next_read() {
    let (_guard, display) = isolated();
    let clipboard = Arc::new(Clipboard::start(Some(display.clone())).unwrap());
    let owner = unresponsive(&display);
    let token = Arc::new(Cancellation::default());
    let worker = {
        let clipboard = clipboard.clone();
        let token = token.clone();
        std::thread::spawn(move || clipboard.read(&token))
    };
    let request = requested(&owner);
    let started = Instant::now();
    token.cancel();
    assert!(worker.join().unwrap().unwrap_err().contains("cancelled"));
    assert!(started.elapsed() < Duration::from_millis(200));
    // A slow old owner responds after cancellation. Its retired requestor
    // cannot be mistaken for the next request, even for the same MIME type.
    owner
        .connection
        .send_event(
            false,
            request.requestor,
            EventMask::NO_EVENT,
            SelectionNotifyEvent {
                response_type: SELECTION_NOTIFY_EVENT,
                sequence: 0,
                time: request.time,
                requestor: request.requestor,
                selection: request.selection,
                target: request.target,
                property: request.property,
            },
        )
        .unwrap();
    owner.connection.flush().unwrap();
    let peer = peer();
    copied(&peer, b"fresh data");
    assert_eq!(
        clipboard
            .read(&Cancellation::default())
            .unwrap()
            .text
            .as_deref(),
        Some("fresh data")
    );
    assert!(clipboard
        .write("after cancellation".into(), &Cancellation::default())
        .is_ok());
}

#[test]
#[ignore = "requires an isolated X11 test display"]
fn native_x11_incr_cancel_and_independent_inference_remain_responsive() {
    let (_guard, display) = isolated();
    let clipboard = Arc::new(Clipboard::start(Some(display.clone())).unwrap());
    let owner = unresponsive(&display);
    let token = Arc::new(Cancellation::default());
    let worker = {
        let clipboard = clipboard.clone();
        let token = token.clone();
        std::thread::spawn(move || clipboard.read(&token))
    };
    let request = requested(&owner);
    owner
        .connection
        .change_window_attributes(
            request.requestor,
            &x11rb::protocol::xproto::ChangeWindowAttributesAux::new()
                .event_mask(EventMask::PROPERTY_CHANGE),
        )
        .unwrap();
    owner
        .connection
        .change_property32(
            PropMode::REPLACE,
            request.requestor,
            request.property,
            owner.atoms.incr,
            &[1024 * 1024],
        )
        .unwrap();
    owner
        .connection
        .send_event(
            false,
            request.requestor,
            EventMask::NO_EVENT,
            SelectionNotifyEvent {
                response_type: SELECTION_NOTIFY_EVENT,
                sequence: 0,
                time: request.time,
                requestor: request.requestor,
                selection: request.selection,
                target: request.target,
                property: request.property,
            },
        )
        .unwrap();
    owner.connection.flush().unwrap();
    loop {
        if matches!(owner.connection.wait_for_event().unwrap(), Event::PropertyNotify(event)
            if event.window == request.requestor && event.state == Property::DELETE)
        {
            break;
        }
    }
    // The clipboard worker is now waiting for a stalled native INCR chunk.
    // Independent inference has its own admission resource and never queues here.
    let admission = Arc::new(crate::inference_admission::InferenceAdmission::default());
    let mut samples = Vec::new();
    for _ in 0..1000 {
        let started = Instant::now();
        let lease = admission
            .acquire(
                crate::inference_admission::Priority::Dictation,
                &Cancellation::default(),
            )
            .unwrap();
        samples.push(started.elapsed().as_nanos());
        drop(lease);
    }
    samples.sort_unstable();
    eprintln!(
        "Independent admission while native INCR is stalled, 1000 samples: p50={}ns p95={}ns",
        samples[500], samples[950]
    );
    let started = Instant::now();
    token.cancel();
    assert!(worker.join().unwrap().unwrap_err().contains("cancelled"));
    assert!(started.elapsed() < Duration::from_millis(200));
    let receipt = clipboard
        .write("after INCR cancellation".into(), &Cancellation::default())
        .unwrap();
    assert!(clipboard.restore(receipt, "original".into()).unwrap());
}

#[test]
#[ignore = "requires an isolated X11 test display"]
fn native_x11_unresponsive_owner_times_out_without_destroying_service() {
    let (_guard, display) = isolated();
    let clipboard = Clipboard::start(Some(display.clone())).unwrap();
    let _owner = unresponsive(&display);
    let started = Instant::now();
    assert!(clipboard
        .read(&Cancellation::default())
        .unwrap_err()
        .contains("did not respond"));
    assert!(started.elapsed() >= READ_TIMEOUT);
    assert!(started.elapsed() < READ_TIMEOUT + Duration::from_secs(1));
    let receipt = clipboard
        .write("recovered".into(), &Cancellation::default())
        .unwrap();
    assert!(clipboard.restore(receipt, "original".into()).unwrap());
}

#[test]
#[ignore = "requires an isolated X11 test display"]
fn native_x11_stop_cancels_pending_transfer_and_rejects_late_writes() {
    let (_guard, display) = isolated();
    let clipboard = Arc::new(Clipboard::start(Some(display.clone())).unwrap());
    let owner = unresponsive(&display);
    let worker = {
        let clipboard = clipboard.clone();
        std::thread::spawn(move || clipboard.read(&Cancellation::default()))
    };
    requested(&owner);
    let started = Instant::now();
    clipboard.stop();
    assert!(worker.join().unwrap().is_err());
    assert!(started.elapsed() < Duration::from_millis(200));
    assert!(clipboard
        .write("late".into(), &Cancellation::default())
        .is_err());
    clipboard.stop();
}

#[test]
#[ignore = "requires an isolated X11 test display"]
fn native_x11_disconnected_owner_fails_without_replay_and_new_service_rejects_old_receipt() {
    let (_guard, display) = isolated();
    let clipboard = Clipboard::start(Some(display.clone())).unwrap();
    let receipt = clipboard
        .write("staged".into(), &Cancellation::default())
        .unwrap();
    clipboard.read(&Cancellation::default()).unwrap();
    let admin = Native::connect(Some(&display)).unwrap();
    admin
        .connection
        .kill_client(receipt.owner)
        .unwrap()
        .check()
        .unwrap();
    assert!(clipboard
        .restore(receipt, "must not replay".into())
        .is_err());
    let new = Clipboard::start(Some(display)).unwrap();
    let peer = peer();
    copied(&peer, b"user copy after disconnect");
    assert!(!new.restore(receipt, "must not replay".into()).unwrap());
    assert_eq!(pasted(&peer), b"user copy after disconnect");
}

#[test]
#[ignore = "requires an isolated X11 test display"]
fn native_x11_exit_hands_text_to_clipboard_manager_before_owner_closes() {
    let (_guard, display) = isolated();
    let clipboard = Clipboard::start(Some(display.clone())).unwrap();
    let manager = Native::connect(Some(&display)).unwrap();
    let manager_atom = manager
        .connection
        .intern_atom(false, b"CLIPBOARD_MANAGER")
        .unwrap()
        .reply()
        .unwrap()
        .atom;
    manager
        .connection
        .set_selection_owner(manager.window, manager_atom, CURRENT_TIME)
        .unwrap()
        .check()
        .unwrap();
    let retained = Clipboard::start(Some(display)).unwrap();
    let manager_thread = std::thread::spawn(move || {
        let request = requested(&manager);
        assert_eq!(request.selection, manager_atom);
        let text = retained
            .read(&Cancellation::default())
            .unwrap()
            .text
            .unwrap();
        retained.write(text, &Cancellation::default()).unwrap();
        retained.read(&Cancellation::default()).unwrap();
        manager
            .connection
            .send_event(
                false,
                request.requestor,
                EventMask::NO_EVENT,
                SelectionNotifyEvent {
                    response_type: SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: request.time,
                    requestor: request.requestor,
                    selection: request.selection,
                    target: request.target,
                    property: request.property,
                },
            )
            .unwrap();
        manager.connection.flush().unwrap();
        (retained, manager)
    });
    clipboard
        .write("survives owner exit".into(), &Cancellation::default())
        .unwrap();
    clipboard.stop();
    let (retained, manager) = manager_thread.join().unwrap();
    assert_eq!(pasted(&peer()), b"survives owner exit");
    // Remove the synthetic manager before stopping the retained owner.
    drop(manager);
    retained.stop();
}

#[test]
#[ignore = "requires an isolated X11 test display"]
fn native_x11_warm_transaction_timing() {
    let (_guard, display) = isolated();
    let clipboard = Clipboard::start(Some(display)).unwrap();
    let token = Cancellation::default();
    clipboard.write("original".into(), &token).unwrap();
    clipboard.read(&token).unwrap();
    let mut samples = Vec::new();
    for _ in 0..500 {
        let started = Instant::now();
        let original = clipboard.read(&token).unwrap().text.unwrap();
        let staged = clipboard.write("output".into(), &token).unwrap();
        assert!(clipboard.restore(staged, original).unwrap());
        samples.push(started.elapsed().as_micros());
    }
    samples.sort_unstable();
    eprintln!(
        "X11 warm snapshot/write/conditional-restore, 500 samples: p50={}us p95={}us max={}us",
        samples[250], samples[475], samples[499]
    );
    assert_eq!(
        clipboard.read(&token).unwrap().text.as_deref(),
        Some("original")
    );
}
