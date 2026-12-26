use super::*;
use crate::commands::reader::read_reader_document_blocking;
use tempfile::{tempdir, TempDir};

struct Book {
    _root: TempDir,
    repository: Arc<Repository>,
    document: String,
}
impl Book {
    fn new() -> Self {
        let root = tempdir().unwrap();
        let path = root.path().join("book.txt");
        std::fs::write(&path, "A document for owned native batches.").unwrap();
        let repository = Arc::new(Repository::new(root.path().join("library")));
        let ticket = repository
            .begin(&crate::commands::reader::reader_document_id(&path))
            .unwrap();
        read_reader_document_blocking(
            path.to_str().unwrap(),
            None,
            None,
            Some((&repository, &ticket)),
        )
        .unwrap();
        let document = ticket.handle().unwrap();
        Self {
            _root: root,
            repository,
            document,
        }
    }
    fn visit(&self, owner: &ReaderVisits, window: &str) -> String {
        let visit = owner.reserve(window).unwrap();
        let opening = owner.admit_open(window, &visit).unwrap();
        opening.publish(self.document.clone()).unwrap();
        visit
    }
    fn claim(
        &self,
        owner: &ReaderVisits,
        window: &str,
        work: &ReaderWorkIntent,
    ) -> Result<Arc<DocumentUse>, String> {
        owner.admit(
            &self.repository,
            window,
            work,
            work.kind,
            &self.document,
            Arc::new(AtomicBool::new(false)),
        )
    }
}
fn work(visit: &str, kind: ReaderWorkKind, revision: u64, audio_revision: u64) -> ReaderWorkIntent {
    ReaderWorkIntent {
        visit: visit.into(),
        kind,
        revision,
        audio_revision,
    }
}

#[test]
fn context_replacement_cancels_both_batches_and_old_cleanup_cannot_cancel_new_work() {
    let book = Book::new();
    let owner = ReaderVisits::default();
    let visit = book.visit(&owner, "main");
    let first = work(&visit, ReaderWorkKind::Export, 1, 1);
    let export = book.claim(&owner, "main", &first).unwrap();
    let prepare = book
        .claim(&owner, "main", &work(&visit, ReaderWorkKind::Prepare, 2, 1))
        .unwrap();
    owner.advance_audio("main", &visit, 2).unwrap();
    assert!(export.check().is_err());
    assert!(prepare.check().is_err());
    assert!(book
        .claim(&owner, "main", &work(&visit, ReaderWorkKind::Prepare, 3, 1))
        .is_err());
    let current = book
        .claim(&owner, "main", &work(&visit, ReaderWorkKind::Export, 4, 2))
        .unwrap();
    owner.cancel_work("main", &first).unwrap();
    owner.advance_audio("main", &visit, 1).unwrap();
    owner.advance_audio("main", &visit, 2).unwrap();
    current.check().unwrap();
    let newer = book
        .claim(&owner, "main", &work(&visit, ReaderWorkKind::Prepare, 5, 3))
        .unwrap();
    assert!(current.check().is_err());
    newer.check().unwrap();
}

#[test]
fn cancellation_before_admission_and_duplicate_delivery_never_start_or_revive_a_batch() {
    let book = Book::new();
    let owner = ReaderVisits::default();
    let visit = book.visit(&owner, "main");
    let cancelled = work(&visit, ReaderWorkKind::Prepare, 4, 1);
    owner.cancel_work("main", &cancelled).unwrap();
    assert!(book.claim(&owner, "main", &cancelled).is_err());
    let next = work(&visit, ReaderWorkKind::Prepare, 5, 1);
    let claim = book.claim(&owner, "main", &next).unwrap();
    assert!(book.claim(&owner, "main", &next).is_err());
    owner.cancel_work("main", &cancelled).unwrap();
    claim.check().unwrap();
    let export = book
        .claim(&owner, "main", &work(&visit, ReaderWorkKind::Export, 1, 1))
        .unwrap();
    owner.cancel_work("main", &next).unwrap();
    assert!(claim.check().is_err());
    export.check().unwrap();
}

#[test]
fn visit_close_and_window_teardown_preserve_other_visits_and_independent_source_jobs() {
    let book = Book::new();
    let owner = ReaderVisits::default();
    let first = book.visit(&owner, "main");
    let other = book.visit(&owner, "other");
    let a = book
        .claim(&owner, "main", &work(&first, ReaderWorkKind::Export, 1, 1))
        .unwrap();
    let b = book
        .claim(&owner, "other", &work(&other, ReaderWorkKind::Export, 1, 1))
        .unwrap();
    let direct = book
        .repository
        .use_audio(&book.document, Arc::new(AtomicBool::new(false)))
        .unwrap();
    owner.close_visit("other", &first);
    a.check().unwrap();
    assert!(book
        .claim(
            &owner,
            "other",
            &work(&first, ReaderWorkKind::Prepare, 2, 1)
        )
        .is_err());
    owner.close_visit("main", &first);
    assert!(a.check().is_err());
    assert!(book
        .claim(&owner, "main", &work(&first, ReaderWorkKind::Prepare, 2, 1))
        .is_err());
    let next = book.visit(&owner, "main");
    let c = book
        .claim(&owner, "main", &work(&next, ReaderWorkKind::Prepare, 1, 1))
        .unwrap();
    owner.close_visit("main", &first);
    c.check().unwrap();
    let pending = owner.reserve("main").unwrap();
    owner.end_window("main");
    assert!(c.check().is_err());
    assert!(owner.admit_open("main", &pending).is_err());
    b.check().unwrap();
    direct.check().unwrap();
    owner.close();
    assert!(b.check().is_err());
    direct.check().unwrap();
    assert!(owner.reserve("main").is_err());
}

#[test]
fn admission_validates_document_kind_and_revisions_and_retains_only_weak_flags() {
    let book = Book::new();
    let owner = ReaderVisits::default();
    let visit = book.visit(&owner, "main");
    let good = work(&visit, ReaderWorkKind::Export, 1, 1);
    assert!(owner
        .admit(
            &book.repository,
            "main",
            &good,
            ReaderWorkKind::Prepare,
            &book.document,
            Arc::new(AtomicBool::new(false))
        )
        .is_err());
    assert!(owner
        .admit(
            &book.repository,
            "main",
            &good,
            good.kind,
            &"wrong-document".into(),
            Arc::new(AtomicBool::new(false))
        )
        .is_err());
    for invalid in [0, MAX_REVISION + 1] {
        assert!(book
            .claim(
                &owner,
                "main",
                &work(&visit, ReaderWorkKind::Export, invalid, 1)
            )
            .is_err());
        assert!(book
            .claim(
                &owner,
                "main",
                &work(&visit, ReaderWorkKind::Export, 1, invalid)
            )
            .is_err());
    }
    let claim = book.claim(&owner, "main", &good).unwrap();
    let weak = Arc::downgrade(&claim.cancelled);
    drop(claim);
    assert!(weak.upgrade().is_none());
    owner.cancel_work("main", &good).unwrap();
    for _ in 1..MAX_WINDOW_VISITS {
        book.visit(&owner, "main");
    }
    assert!(owner.reserve("main").is_err());
    owner.close_visit("main", &visit);
    book.visit(&owner, "main");
}

#[test]
#[ignore = "controlled per-unit admission under background context-control load; no provider/device/installed app"]
fn cached_unit_admission_with_concurrent_visit_control_timing() {
    use std::time::Instant;
    let book = Book::new();
    let owner = Arc::new(ReaderVisits::default());
    let visit = book.visit(&owner, "other");
    let measure = || {
        let mut values = Vec::new();
        for _ in 0..2_000 {
            let flag = Arc::new(AtomicBool::new(false));
            let start = Instant::now();
            let claim = book.repository.use_audio(&book.document, flag).unwrap();
            values.push(start.elapsed().as_nanos());
            drop(claim);
        }
        values.sort_unstable();
        (values[999], values[1899])
    };
    let idle = measure();
    let stop = Arc::new(AtomicBool::new(false));
    let started = Arc::new(AtomicBool::new(false));
    let control = {
        let owner = owner.clone();
        let stop = stop.clone();
        let started = started.clone();
        std::thread::spawn(move || {
            let mut n = 1;
            while !stop.load(Ordering::Acquire) {
                owner.advance_audio("other", &visit, n).unwrap();
                n += 1;
                started.store(true, Ordering::Release);
            }
        })
    };
    while !started.load(Ordering::Acquire) {
        std::thread::yield_now();
    }
    let concurrent = measure();
    stop.store(true, Ordering::Release);
    control.join().unwrap();
    stop.store(false, Ordering::Release);
    started.store(false, Ordering::Release);
    let openings = {
        let (owner, stop, started) = (owner.clone(), stop.clone(), started.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                let id = owner.reserve("opening").unwrap();
                owner
                    .admit_open("opening", &id)
                    .unwrap()
                    .publish("fixture-generation".into())
                    .unwrap();
                owner.close_visit("opening", &id);
                started.store(true, Ordering::Release);
            }
        })
    };
    while !started.load(Ordering::Acquire) {
        std::thread::yield_now();
    }
    let opening_load = measure();
    stop.store(true, Ordering::Release);
    openings.join().unwrap();
    eprintln!("reader_visit_control_unit_ns n=2000_each idle_p50={} idle_p95={} concurrent_control_p50={} concurrent_control_p95={} concurrent_opening_p50={} concurrent_opening_p95={}; cached unit admission only, not synthesis/recording/paste/installed latency", idle.0,idle.1,concurrent.0,concurrent.1,opening_load.0,opening_load.1);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn audio_context_change_stops_actual_encoding_but_keeps_claims_and_inputs_until_reap() {
    use crate::{
        commands::tts::{encode_reader_output, ReaderExportArtifacts},
        media_runtime::MediaRuntime,
    };
    use std::{fs, os::unix::fs::PermissionsExt, time::Duration};
    let book = tokio::task::spawn_blocking(Book::new).await.unwrap();
    let owner = ReaderVisits::default();
    let visit = book.visit(&owner, "main");
    let claim = book
        .claim(&owner, "main", &work(&visit, ReaderWorkKind::Export, 1, 1))
        .unwrap();
    let root = book._root.path();
    let input = root.join("input.wav");
    let encoded = root.join("partial.mp3");
    let target = root.join("book.mp3");
    let marker = root.join("started");
    let script = root.join("encoder.sh");
    fs::write(&input, b"owned input").unwrap();
    fs::write(&target, b"previous export").unwrap();
    fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf partial > '{}'\nprintf started > '{}'\nsleep 60 &\nwait\n",
            encoded.display(),
            marker.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let media = Arc::new(MediaRuntime::fixture_executable(script));
    let mut artifacts = ReaderExportArtifacts::default();
    artifacts.own(input.clone());
    artifacts.own(encoded.clone());
    let encoding = tokio::spawn(encode_reader_output(
        media,
        vec![],
        claim,
        artifacts,
        encoded.clone(),
        target.clone(),
    ));
    tokio::time::timeout(Duration::from_secs(3), async {
        while !marker.exists() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
    assert!(input.exists());
    owner.advance_audio("main", &visit, 2).unwrap();
    assert!(tokio::time::timeout(Duration::from_secs(3), encoding)
        .await
        .unwrap()
        .unwrap()
        .is_err());
    assert!(!input.exists());
    assert!(!encoded.exists());
    assert_eq!(fs::read(target).unwrap(), b"previous export");
    book.claim(&owner, "main", &work(&visit, ReaderWorkKind::Prepare, 2, 2))
        .unwrap()
        .check()
        .unwrap();
}

#[test]
fn transform_and_listen_have_separate_cancellation_and_share_document_retirement() {
    let book = Book::new();
    let owner = ReaderVisits::default();
    let policy = Arc::new(AudioPolicy::default());
    owner.policy.set(Arc::downgrade(&policy)).unwrap();
    let visit = book.visit(&owner, "main");
    let transform = book
        .claim(
            &owner,
            "main",
            &work(&visit, ReaderWorkKind::Transform, 1, 0),
        )
        .unwrap();
    let listen_intent = work(&visit, ReaderWorkKind::Listen, 2, 1);
    let listen = book.claim(&owner, "main", &listen_intent).unwrap();
    let playback = policy
        .begin_playback_with_flag(listen.cancelled.clone())
        .unwrap();
    owner.advance_audio("main", &visit, 2).unwrap();
    assert!(listen.check().is_err());
    assert!(playback.cancellation().load(Ordering::Acquire));
    assert!(policy.snapshot().active_session_id.is_none());
    transform.check().unwrap();
    let current = book
        .claim(&owner, "main", &work(&visit, ReaderWorkKind::Listen, 3, 2))
        .unwrap();
    let fresh = policy
        .begin_playback_with_flag(current.cancelled.clone())
        .unwrap();
    owner.cancel_work("main", &listen_intent).unwrap();
    assert!(!fresh.cancellation().load(Ordering::Acquire));
    owner.close_visit("main", &visit);
    assert!(current.check().is_err());
    assert!(transform.check().is_err());
    assert!(policy.snapshot().active_session_id.is_none());
}

#[test]
fn concurrent_cas_admission_converges_without_cancelling_the_winning_revision() {
    let book = Book::new();
    let owner = ReaderVisits::default();
    let visit = book.visit(&owner, "main");
    let barrier = std::sync::Barrier::new(8);
    std::thread::scope(|scope| {
        let jobs: Vec<_> = (1..=8)
            .map(|revision| {
                let (barrier, book, owner, visit) = (&barrier, &book, &owner, &visit);
                scope.spawn(move || {
                    barrier.wait();
                    (
                        revision,
                        book.claim(
                            owner,
                            "main",
                            &work(visit, ReaderWorkKind::Transform, revision, 0),
                        ),
                    )
                })
            })
            .collect();
        let results: Vec<_> = jobs.into_iter().map(|job| job.join().unwrap()).collect();
        for (revision, claim) in results {
            if let Ok(claim) = claim {
                assert_eq!(claim.check().is_ok(), revision == 8);
            }
        }
    });
}

#[test]
fn page_revisions_are_independent_from_other_pages_audio_and_late_cancellation() {
    let book = Book::new();
    let owner = ReaderVisits::default();
    let visit = book.visit(&owner, "main");
    let cancelled = work(&visit, ReaderWorkKind::Page(0), 4, 0);
    owner.cancel_work("main", &cancelled).unwrap();
    assert!(book.claim(&owner, "main", &cancelled).is_err());
    let page_one = book
        .claim(&owner, "main", &work(&visit, ReaderWorkKind::Page(1), 1, 0))
        .unwrap();
    let next = work(&visit, ReaderWorkKind::Page(0), 5, 0);
    let page_zero = book.claim(&owner, "main", &next).unwrap();
    assert!(book.claim(&owner, "main", &next).is_err());
    owner.advance_audio("main", &visit, 10).unwrap();
    let audio = book
        .claim(
            &owner,
            "main",
            &work(&visit, ReaderWorkKind::Prepare, 2, 10),
        )
        .unwrap();
    let newer = work(&visit, ReaderWorkKind::Page(0), 6, 0);
    let current = book.claim(&owner, "main", &newer).unwrap();
    assert!(page_zero.check().is_err());
    owner.cancel_work("main", &next).unwrap();
    current.check().unwrap();
    page_one.check().unwrap();
    audio.check().unwrap();
    owner.cancel_work("other", &newer).unwrap();
    current.check().unwrap();
    owner.cancel_work("main", &newer).unwrap();
    assert!(current.check().is_err());
    page_one.check().unwrap();
    audio.check().unwrap();
}

#[test]
fn page_admission_requires_the_exact_page_window_document_and_valid_revision() {
    let book = Book::new();
    let owner = ReaderVisits::default();
    let visit = book.visit(&owner, "main");
    let request = work(&visit, ReaderWorkKind::Page(7), 1, 0);
    assert_eq!(
        serde_json::to_value(request.kind).unwrap(),
        serde_json::json!({"page":7})
    );
    for kind in [ReaderWorkKind::Page(8), ReaderWorkKind::Transform] {
        assert!(owner
            .admit(
                &book.repository,
                "main",
                &request,
                kind,
                &book.document,
                Arc::new(AtomicBool::new(false))
            )
            .is_err());
    }
    assert!(book.claim(&owner, "other", &request).is_err());
    assert!(owner
        .admit(
            &book.repository,
            "main",
            &request,
            request.kind,
            &"wrong-document".into(),
            Arc::new(AtomicBool::new(false))
        )
        .is_err());
    for invalid in [0, MAX_REVISION + 1] {
        assert!(book
            .claim(
                &owner,
                "main",
                &work(&visit, ReaderWorkKind::Page(7), invalid, 0)
            )
            .is_err());
    }
    book.claim(&owner, "main", &request)
        .unwrap()
        .check()
        .unwrap();
}

#[test]
fn closing_page_visits_or_window_keeps_other_visits_and_actual_uses_independent() {
    let book = Book::new();
    let owner = ReaderVisits::default();
    let visit = book.visit(&owner, "main");
    let other = book.visit(&owner, "other");
    let a = book
        .claim(&owner, "main", &work(&visit, ReaderWorkKind::Page(0), 1, 0))
        .unwrap();
    let b = book
        .claim(
            &owner,
            "other",
            &work(&other, ReaderWorkKind::Page(0), 1, 0),
        )
        .unwrap();
    let direct = book
        .repository
        .use_document(&book.document, Arc::new(AtomicBool::new(false)))
        .unwrap();
    let old_pages = owner.state.load().visits[&visit].pages.clone();
    owner.close_visit("main", &visit);
    assert!(a.check().is_err());
    assert!(old_pages
        .admit(
            &book.repository,
            &book.document,
            0,
            2,
            Arc::new(AtomicBool::new(false))
        )
        .is_err());
    b.check().unwrap();
    direct.check().unwrap();
    let next = book.visit(&owner, "main");
    let c = book
        .claim(&owner, "main", &work(&next, ReaderWorkKind::Page(0), 1, 0))
        .unwrap();
    owner.close_visit("main", &visit);
    c.check().unwrap();
    owner.end_window("main");
    assert!(c.check().is_err());
    b.check().unwrap();
    owner.close();
    assert!(b.check().is_err());
    direct.check().unwrap();
}

#[test]
fn page_admission_racing_visit_close_never_leaves_executable_work() {
    let book = Book::new();
    let owner = ReaderVisits::default();
    for _ in 0..32 {
        let visit = book.visit(&owner, "main");
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                barrier.wait();
                book.claim(&owner, "main", &work(&visit, ReaderWorkKind::Page(0), 1, 0))
            });
            barrier.wait();
            owner.close_visit("main", &visit);
            if let Ok(claim) = worker.join().unwrap() {
                assert!(claim.check().is_err());
            }
        });
    }
}

#[test]
#[ignore = "controlled cached-unit timing with 4000 page identities; no provider/device/installed app"]
fn cached_unit_admission_with_large_page_catalog_and_page_cancellation_timing() {
    use std::time::Instant;
    let book = Book::new();
    let owner = ReaderVisits::default();
    let visit = book.visit(&owner, "main");
    for index in 0..4_000 {
        owner
            .cancel_work("main", &work(&visit, ReaderWorkKind::Page(index), 1, 0))
            .unwrap();
    }
    let measure = || {
        let mut values = Vec::new();
        for _ in 0..2_000 {
            let flag = Arc::new(AtomicBool::new(false));
            let start = Instant::now();
            let claim = book.repository.use_audio(&book.document, flag).unwrap();
            values.push(start.elapsed().as_nanos());
            drop(claim);
        }
        values.sort_unstable();
        (values[999], values[1899])
    };
    let idle = measure();
    let stop = AtomicBool::new(false);
    let started = AtomicBool::new(false);
    let concurrent = std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            let mut revision = 2;
            while !stop.load(Ordering::Acquire) {
                owner
                    .cancel_work(
                        "main",
                        &work(
                            &visit,
                            ReaderWorkKind::Page((revision % 4000) as u32),
                            revision,
                            0,
                        ),
                    )
                    .unwrap();
                revision += 1;
                started.store(true, Ordering::Release);
            }
        });
        while !started.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        let values = measure();
        stop.store(true, Ordering::Release);
        worker.join().unwrap();
        values
    });
    eprintln!("reader_page_control_unit_ns n=2000_each page_lanes=4000 idle_p50={} idle_p95={} concurrent_page_cancel_p50={} concurrent_page_cancel_p95={}; cached unit admission only; no rendering/inference/recording/paste/installed latency",idle.0,idle.1,concurrent.0,concurrent.1);
}
