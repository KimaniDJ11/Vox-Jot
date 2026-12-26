use super::*;
use std::sync::{atomic::AtomicBool, Barrier};
use std::time::Duration;

fn handle() -> ReaderDocumentHandle {
    uuid::Uuid::new_v4().to_string()
}
fn generation() -> Arc<Generation> {
    Generation::new(
        "abc".into(),
        handle(),
        Err("No audio directory for this control fixture.".into()),
        Weak::new(),
    )
}

#[test]
fn admission_is_bounded_and_cancellation_remains_per_document() {
    let first = generation();
    let other = generation();
    let uses: Vec<_> = (0..MAX_USES)
        .map(|_| first.acquire(Arc::new(AtomicBool::new(false))).unwrap())
        .collect();
    assert!(first.acquire(Arc::new(AtomicBool::new(false))).is_err());
    let unrelated = other.acquire(Arc::new(AtomicBool::new(false))).unwrap();
    first.retire();
    assert!(uses
        .iter()
        .all(|claim| claim.check().is_err() && claim.cancelled.load(Ordering::Acquire)));
    assert!(unrelated.check().is_ok());
    assert!(!first.is_drained());
    drop(uses);
    assert!(first.is_drained());
}

#[test]
fn retirement_cancels_a_web_flag_after_render_drain_and_deduplicates_unit_flags() {
    let generation = generation();
    let web_flag = Arc::new(AtomicBool::new(false));
    for _ in 0..1000 {
        drop(generation.acquire(web_flag.clone()).unwrap());
    }
    assert!(generation.is_drained());
    assert_eq!(generation.active.load().len(), 1);
    generation.retire();
    assert!(web_flag.load(Ordering::Acquire));
}

#[test]
fn retirement_advances_web_playback_state_but_preserves_an_unrelated_replacement() {
    use crate::audio_policy::WebPlaybackIntent;
    let policy = Arc::new(AudioPolicy::default());
    let first = WebPlaybackIntent {
        window_epoch: 0,
        request_sequence: 1,
        interruption_epoch: 0,
    };
    let id = policy.begin_web("reader", &first).unwrap();
    let flag = policy.web_cancellation("reader", id).unwrap();
    let generation = Generation::new(
        "abc".into(),
        handle(),
        Err("control fixture".into()),
        Arc::downgrade(&policy),
    );
    drop(generation.acquire(flag.clone()).unwrap());
    let revision = policy.snapshot().revision;
    generation.retire();
    assert!(flag.load(Ordering::Acquire));
    assert!(policy.snapshot().revision > revision);
    assert_eq!(policy.snapshot().active_session_id, None);
    let other = policy.begin_playback().unwrap();
    let other_id = other.id();
    generation.retire();
    assert_eq!(policy.snapshot().active_session_id, Some(other_id));
    assert!(!other.cancellation().load(Ordering::Acquire));
}

#[tokio::test]
async fn dropping_a_waiter_does_not_release_the_actual_worker_claim() {
    let generation = generation();
    let flag = Arc::new(AtomicBool::new(false));
    let caller = generation.acquire(flag.clone()).unwrap();
    let worker_claim = caller.clone();
    let (release, held) = std::sync::mpsc::channel();
    let (started, began) = tokio::sync::oneshot::channel();
    let worker = tokio::task::spawn_blocking(move || {
        started.send(()).unwrap();
        held.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(worker_claim);
    });
    began.await.unwrap();
    drop(caller);
    generation.retire();
    assert!(flag.load(Ordering::Acquire));
    assert!(
        tokio::time::timeout(Duration::from_millis(20), generation.wait_drained())
            .await
            .is_err()
    );
    release.send(()).unwrap();
    worker.await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), generation.wait_drained())
        .await
        .unwrap();
}

#[test]
fn retirement_racing_admission_never_admits_work_past_the_final_check() {
    for _ in 0..32 {
        let generation = generation();
        let start = Arc::new(Barrier::new(9));
        let workers: Vec<_> = (0..8)
            .map(|_| {
                let generation = generation.clone();
                let start = start.clone();
                std::thread::spawn(move || {
                    start.wait();
                    generation.acquire(Arc::new(AtomicBool::new(false)))
                })
            })
            .collect();
        start.wait();
        generation.retire();
        for worker in workers {
            if let Ok(claim) = worker.join().unwrap() {
                assert!(claim.check().is_err());
            }
        }
        assert!(generation.is_drained());
    }
}

#[cfg(unix)]
#[test]
fn preparation_refuses_linked_ancestors() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let handle = handle();
    symlink(outside.path(), root.path().join("audio-cache")).unwrap();
    assert!(prepare_cache(root.path(), "abc", &handle).is_err());
    let victim = outside.path().join("abc").join(&handle);
    std::fs::create_dir_all(&victim).unwrap();
    std::fs::write(victim.join("keep.wav"), "keep").unwrap();
    assert!(victim.join("keep.wav").exists());
}

#[test]
fn concurrent_namespace_preparation_does_not_report_spurious_missing_folders() {
    let root = tempfile::tempdir().unwrap();
    let handle = handle();
    let start = Arc::new(Barrier::new(8));
    let workers: Vec<_> = (0..8)
        .map(|_| {
            let root = root.path().to_path_buf();
            let handle = handle.clone();
            let start = start.clone();
            std::thread::spawn(move || {
                start.wait();
                prepare_cache(&root, "abc", &handle)
            })
        })
        .collect();
    for worker in workers {
        assert!(worker.join().unwrap().unwrap().is_dir());
    }
}

#[test]
fn shutdown_cannot_be_reopened_by_a_late_removal_failure_or_retirement() {
    let generation = generation();
    generation.retire();
    generation.close();
    generation.restore();
    generation.retire();
    generation.restore();
    assert!(!generation.is_valid());
    assert!(generation
        .acquire(Arc::new(AtomicBool::new(false)))
        .is_err());
}
