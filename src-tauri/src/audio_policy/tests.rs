use super::*;
use std::sync::Barrier;

fn policy() -> Arc<AudioPolicy> {
    Arc::new(AudioPolicy::default())
}

#[test]
fn recording_never_waits_for_the_native_output_gate_and_cancelled_file_never_opens_a_device() {
    let policy = policy();
    let playback = policy.begin_playback().unwrap();
    let _output_in_use = policy.native_output();
    let capture = policy.begin_recording(true).unwrap();
    assert!(playback.cancellation().load(Ordering::Acquire));
    // Even a held native output gate cannot block already-cancelled work.
    crate::audio_playback::play_owned_file(
        &policy,
        playback,
        std::path::Path::new("/missing/fixture.wav"),
        None,
        1.0,
    )
    .unwrap();
    drop(capture);
}

#[test]
fn a_missing_native_file_returns_an_error_and_releases_only_its_scope() {
    let policy = policy();
    let playback = policy.begin_playback().unwrap();
    let result = crate::audio_playback::play_owned_file(
        &policy,
        playback,
        std::path::Path::new("/missing/fixture.wav"),
        None,
        1.0,
    );
    assert!(result.unwrap_err().contains("missing"));
    assert_eq!(policy.snapshot().active_session_id, None);
}

#[test]
fn web_file_failure_is_reported_before_its_window_releases_admission() {
    let policy = policy();
    let intent = web_intent(&policy, "main");
    let id = policy.begin_web("main", &intent).unwrap();
    let playback = policy.web_playback("main", id).unwrap();
    let flag = playback.cancellation();
    let error = crate::audio_playback::play_owned_file(
        &policy,
        playback,
        std::path::Path::new("/missing/fixture.wav"),
        None,
        1.0,
    )
    .unwrap_err();
    assert!(error.contains("missing"));
    // No unsolicited stopped event may race ahead of the error reply.
    assert_eq!(policy.snapshot().active_session_id, Some(id));
    assert!(!flag.load(Ordering::Acquire));
    policy.end_web("main", &intent);
    assert!(flag.load(Ordering::Acquire));
    assert_eq!(policy.snapshot().active_session_id, None);
}

#[test]
fn cancelled_and_reordered_web_admission_cannot_preempt_a_newer_player() {
    let policy = policy();
    let old = web_intent(&policy, "main");
    let next = WebPlaybackIntent {
        request_sequence: old.request_sequence + 1,
        ..old.clone()
    };
    let id = policy.begin_web("main", &next).unwrap();
    assert!(policy.begin_web("main", &old).is_err());
    policy.end_web("main", &old);
    assert_eq!(policy.snapshot().active_session_id, Some(id));
    let pending = web_intent(&policy, "main");
    policy.end_web("main", &pending); // cancel reaches native before begin
    assert!(policy.begin_web("main", &pending).is_err());
    assert_eq!(policy.snapshot().active_session_id, Some(id));
    policy.end_web("main", &next); // current still has its exact stop authority
    assert_eq!(policy.snapshot().active_session_id, None);
}

#[test]
fn global_stop_recording_and_reload_fence_queued_begins_after_they_end() {
    let policy = policy();
    let before_stop = web_intent(&policy, "main");
    policy.stop(); // no active player is necessary to cancel a queued begin
    assert!(policy.begin_web("main", &before_stop).is_err());
    let before_record = web_intent(&policy, "main");
    drop(policy.begin_recording(false).unwrap());
    assert!(policy.begin_web("main", &before_record).is_err());
    let before_reload = web_intent(&policy, "main");
    policy.end_window("main");
    let current = web_intent(&policy, "main");
    let id = policy.begin_web("main", &current).unwrap();
    assert!(policy.begin_web("main", &before_reload).is_err());
    policy.end_web("main", &before_reload);
    assert_eq!(policy.snapshot().active_session_id, Some(id));
}

fn web_intent(policy: &AudioPolicy, window: &str) -> WebPlaybackIntent {
    let state = policy.window_snapshot(window);
    WebPlaybackIntent {
        window_epoch: state.window_epoch,
        request_sequence: state.request_sequence + 1,
        interruption_epoch: state.policy.interruption_epoch,
    }
}

#[test]
fn simultaneous_reader_units_converge_and_ended_intents_never_replay() {
    for _ in 0..100 {
        let policy = policy();
        let intent = web_intent(&policy, "main");
        let barrier = Arc::new(Barrier::new(3));
        let threads: Vec<_> = (0..3)
            .map(|_| {
                let policy = policy.clone();
                let intent = intent.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    policy.begin_web("main", &intent).unwrap()
                })
            })
            .collect();
        let ids: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        assert!(ids.iter().all(|id| *id == ids[0]));
        assert_eq!(policy.snapshot().revision, 1);
        let flag = policy.web_cancellation("main", ids[0]).unwrap();
        let capture = policy.begin_recording(false).unwrap();
        assert_eq!(policy.begin_web("main", &intent).unwrap(), ids[0]);
        assert!(!flag.load(Ordering::Acquire));
        policy.end_web("main", &intent);
        drop(capture);
        assert!(flag.load(Ordering::Acquire));
        assert!(policy.begin_web("main", &intent).is_err());
    }
}
fn begin_web(policy: &AudioPolicy, window: &str) -> u64 {
    policy
        .begin_web(window, &web_intent(policy, window))
        .unwrap()
}
fn end_web(policy: &AudioPolicy, window: &str, id: u64) {
    let state = policy.state.load();
    let owner = state
        .active
        .as_ref()
        .filter(|p| p.id == id)
        .unwrap()
        .owner
        .as_ref()
        .unwrap();
    let intent = WebPlaybackIntent {
        window_epoch: owner.epoch,
        request_sequence: owner.sequence,
        interruption_epoch: state.interruption_epoch,
    };
    drop(state);
    policy.end_web(window, &intent);
}

#[test]
fn recording_cancels_current_and_pending_synthesis_using_the_same_permanent_flag() {
    let policy = policy();
    let id = begin_web(&policy, "main");
    let current = policy.web_cancellation("main", id).unwrap();
    let prefetch = policy.web_cancellation("main", id).unwrap();
    assert!(Arc::ptr_eq(&current, &prefetch));
    let capture = policy.begin_recording(true).unwrap();
    assert!(current.load(Ordering::Acquire));
    assert!(prefetch.load(Ordering::Acquire));
    assert!(policy.begin_playback().is_err());
    assert!(policy.web_cancellation("main", id).is_err());
    drop(capture);
    assert!(!policy.snapshot().recording);
    assert!(current.load(Ordering::Acquire));
    assert_eq!(policy.snapshot().active_session_id, None);
}

#[test]
fn noninterrupting_recording_keeps_current_work_but_blocks_new_playback() {
    let policy = policy();
    let playback = policy.begin_playback().unwrap();
    let capture = policy.begin_recording(false).unwrap();
    assert!(!playback.cancellation().load(Ordering::Acquire));
    assert!(policy.begin_playback().is_err());
    policy.stop();
    assert!(playback.cancellation().load(Ordering::Acquire));
    drop(capture);
    assert_eq!(policy.snapshot().active_session_id, None);
}

#[test]
fn stale_cleanup_and_wrong_windows_cannot_cancel_a_replacement() {
    let policy = policy();
    let old = policy.begin_playback().unwrap();
    let id = begin_web(&policy, "main");
    assert!(old.cancellation().load(Ordering::Acquire));
    drop(old);
    end_web(&policy, "overlay", id);
    assert!(policy.web_cancellation("overlay", id).is_err());
    assert!(policy.web_playback("overlay", id).is_err());
    assert!(!policy
        .web_cancellation("main", id)
        .unwrap()
        .load(Ordering::Acquire));
    assert_eq!(policy.snapshot().active_session_id, Some(id));
    end_web(&policy, "main", id);
    assert_eq!(policy.snapshot().active_session_id, None);
}

#[test]
fn native_worker_lease_exit_and_unwinding_release_playback_admission() {
    let policy = policy();
    let old = policy.begin_playback().unwrap();
    let cloned = old.clone();
    drop(old);
    assert_eq!(policy.snapshot().active_session_id, Some(cloned.id()));
    drop(cloned);
    assert_eq!(policy.snapshot().active_session_id, None);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _worker = policy.begin_playback().unwrap();
        panic!("fixture worker panic");
    }));
    assert!(result.is_err());
    assert_eq!(policy.snapshot().active_session_id, None);
}

#[test]
fn native_file_playback_borrows_the_web_session_without_new_admission() {
    let policy = policy();
    let id = begin_web(&policy, "main");
    let flag = policy.web_cancellation("main", id).unwrap();
    let playback = policy.web_playback("main", id).unwrap();
    assert_eq!(playback.id(), id);
    assert!(Arc::ptr_eq(&flag, &playback.cancellation()));
    assert!(!flag.load(Ordering::Acquire));
    end_web(&policy, "main", id);
    assert!(flag.load(Ordering::Acquire));
    let next = begin_web(&policy, "main");
    drop(playback);
    assert_eq!(policy.snapshot().active_session_id, Some(next));
}

#[test]
fn overlapping_capture_leases_and_failed_start_cleanup_are_exact() {
    let policy = policy();
    let failed_start = policy.begin_recording(true).unwrap();
    let current = policy.begin_recording(true).unwrap();
    drop(failed_start);
    assert!(policy.snapshot().recording);
    assert!(policy.begin_playback().is_err());
    drop(current);
    assert!(!policy.snapshot().recording);
    assert!(policy.begin_playback().is_ok());
}

#[test]
fn window_reload_or_exit_only_cancels_its_owned_work() {
    let policy = policy();
    let id = begin_web(&policy, "main");
    let flag = policy.web_cancellation("main", id).unwrap();
    policy.end_window("overlay");
    assert!(!flag.load(Ordering::Acquire));
    policy.end_window("main");
    assert!(flag.load(Ordering::Acquire));
    assert_eq!(policy.snapshot().active_session_id, None);
}

#[test]
fn shutdown_is_permanent_and_cancels_all_owners() {
    let policy = policy();
    let playback = policy.begin_playback().unwrap();
    let capture = policy.begin_recording(false).unwrap();
    policy.close();
    let closed = policy.snapshot();
    policy.close();
    assert_eq!(policy.snapshot(), closed);
    assert!(playback.cancellation().load(Ordering::Acquire));
    drop(capture);
    assert!(policy.snapshot().closed);
    assert!(policy.begin_playback().is_err());
    assert!(policy.begin_recording(true).is_err());
}

#[test]
fn racing_playback_and_recording_never_admit_uncancelled_playback_after_capture() {
    let policy = policy();
    for _ in 0..250 {
        let barrier = Arc::new(Barrier::new(2));
        let worker = {
            let policy = policy.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                policy.begin_playback()
            })
        };
        barrier.wait();
        let capture = policy.begin_recording(true).unwrap();
        if let Ok(playback) = worker.join().unwrap() {
            assert!(playback.cancellation().load(Ordering::Acquire));
        }
        assert_eq!(policy.snapshot().active_session_id, None);
        drop(capture);
    }
}

#[test]
fn blocked_status_consumer_cannot_block_or_grow_capture_notifications() {
    let policy = policy();
    // Leave the observer attached but undrained, as if the UI process stalled.
    for _ in 0..10_000 {
        let capture = policy.begin_recording(true).unwrap();
        drop(capture);
    }
    let mut observer = policy.observer.lock().unwrap().take().unwrap();
    assert!(observer.try_recv().is_ok());
    assert!(observer.try_recv().is_err());
    assert!(!policy.snapshot().recording);
    assert_eq!(policy.snapshot().revision, 20_000);
}

#[test]
fn cancelled_work_keeps_its_inference_lease_until_drain_without_blocking_unrelated_resources() {
    let policy = policy();
    let inference = Arc::new(crate::inference_admission::InferenceAdmission::default());
    let unrelated = Arc::new(crate::inference_admission::InferenceAdmission::default());
    let playback = policy.begin_playback().unwrap();
    let worker = inference.try_background().unwrap();
    let capture = policy.begin_recording(true).unwrap();
    assert!(playback.cancellation().load(Ordering::Acquire));
    assert!(inference.try_background().is_none());
    assert!(unrelated.try_background().is_some());
    drop(worker);
    assert!(inference.try_background().is_some());
    drop(capture);
}

#[test]
#[ignore = "opt-in coordinator timing; excludes devices, models, IPC and installed-app latency"]
fn playback_capture_coordinator_timing() {
    use std::time::Instant;
    let policy = policy();
    let mut quiet = Vec::new();
    let mut active = Vec::new();
    let mut concurrent = Vec::new();
    for _ in 0..10_000 {
        let begin = Instant::now();
        let capture = policy.begin_recording(true).unwrap();
        quiet.push(begin.elapsed().as_nanos());
        drop(capture);
        let playback = policy.begin_playback().unwrap();
        let begin = Instant::now();
        let capture = policy.begin_recording(true).unwrap();
        active.push(begin.elapsed().as_nanos());
        assert!(playback.cancellation().load(Ordering::Acquire));
        drop(capture);
    }
    let done = Arc::new(AtomicBool::new(false));
    let workers: Vec<_> = (0..4)
        .map(|_| {
            let policy = policy.clone();
            let done = done.clone();
            std::thread::spawn(move || {
                while !done.load(Ordering::Acquire) {
                    let _ = policy.begin_playback();
                }
            })
        })
        .collect();
    let unrelated = Arc::new(crate::inference_admission::InferenceAdmission::default());
    let mut unrelated_times = Vec::new();
    for _ in 0..1_000 {
        let begin = Instant::now();
        let capture = policy.begin_recording(true).unwrap();
        concurrent.push(begin.elapsed().as_nanos());
        let begin = Instant::now();
        let _inference = unrelated.try_background().unwrap();
        unrelated_times.push(begin.elapsed().as_nanos());
        drop(capture);
    }
    done.store(true, Ordering::Release);
    for worker in workers {
        worker.join().unwrap();
    }
    for (label, mut samples) in [
        ("quiet", quiet),
        ("interrupt", active),
        ("competing_playback", concurrent),
        ("unrelated_inference", unrelated_times),
    ] {
        samples.sort_unstable();
        println!(
            "audio_policy {label}: n={} p50={}ns p95={}ns max={}ns",
            samples.len(),
            samples[samples.len() / 2],
            samples[samples.len() * 95 / 100],
            samples.last().unwrap()
        );
    }
}

#[test]
fn reader_listen_shares_its_actual_flag_and_cancelled_admission_preserves_current_playback() {
    let policy = policy();
    let previous = policy.begin_playback().unwrap();
    let cancelled = Arc::new(AtomicBool::new(true));
    assert!(policy.begin_playback_with_flag(cancelled).is_err());
    assert!(!previous.cancellation().load(Ordering::Acquire));
    let flag = Arc::new(AtomicBool::new(false));
    let reader = policy.begin_playback_with_flag(flag.clone()).unwrap();
    assert!(Arc::ptr_eq(&flag, &reader.cancellation()));
    assert!(previous.cancellation().load(Ordering::Acquire));
    let recording = policy.begin_recording(true).unwrap();
    assert!(flag.load(Ordering::Acquire));
    assert!(policy
        .begin_playback_with_flag(Arc::new(AtomicBool::new(false)))
        .is_err());
    drop(recording);
    let fresh = policy.begin_playback().unwrap();
    policy.cancel_flags(&[flag]);
    drop(reader);
    assert!(!fresh.cancellation().load(Ordering::Acquire));
}
