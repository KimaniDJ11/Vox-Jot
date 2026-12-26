use super::*;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

fn opened(repository: &Repository, number: usize) -> ReaderDocumentHandle {
    let book = document(number);
    let ticket = repository.begin(&book.id).unwrap();
    repository.save(&ticket, &book).unwrap();
    ticket.handle().unwrap()
}
fn audio(repository: &Repository, handle: &ReaderDocumentHandle) -> Arc<DocumentUse> {
    repository
        .use_audio(handle, Arc::new(AtomicBool::new(false)))
        .unwrap()
}
fn valid_wav(path: &std::path::Path) {
    let mut writer = hound::WavWriter::create(
        path,
        hound::WavSpec {
            channels: 1,
            sample_rate: 24000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for sample in [0i16, 100, -100, 0] {
        writer.write_sample(sample).unwrap();
    }
    writer.finalize().unwrap();
    assert_eq!(hound::WavReader::open(path).unwrap().duration(), 4);
}

#[test]
fn cached_handles_are_durable_but_require_an_open_in_the_current_process() {
    let root = tempdir().unwrap();
    let repository = Repository::new(root.path().into());
    let handle = opened(&repository, 1);
    let claim = audio(&repository, &handle);
    let path = claim.cache_dir().unwrap().join("fixture.wav");
    valid_wav(&path);
    drop(claim);
    let ticket = repository.begin(&document(1).id).unwrap();
    repository.cached(&ticket).unwrap().unwrap();
    repository.touch(&ticket).unwrap();
    assert_eq!(ticket.handle().unwrap(), handle);
    drop(ticket);
    drop(repository);
    let restarted = Repository::new(root.path().into());
    assert!(restarted
        .use_audio(&handle, Arc::new(AtomicBool::new(false)))
        .is_err());
    let ticket = restarted.begin(&document(1).id).unwrap();
    restarted.cached(&ticket).unwrap().unwrap();
    restarted.touch(&ticket).unwrap();
    assert_eq!(ticket.handle().unwrap(), handle);
    assert!(audio(&restarted, &handle)
        .cache_dir()
        .unwrap()
        .join("fixture.wav")
        .is_file());
}

#[tokio::test]
async fn replacing_content_cancels_old_uses_and_cleans_only_after_actual_drain() {
    let root = tempdir().unwrap();
    let repository = Arc::new(Repository::new(root.path().into()));
    let (old, claim) = {
        let repository = repository.clone();
        tokio::task::spawn_blocking(move || {
            let handle = opened(&repository, 1);
            let claim = audio(&repository, &handle);
            (handle, claim)
        })
        .await
        .unwrap()
    };
    let old_path = claim.cache_dir().unwrap().to_path_buf();
    valid_wav(&old_path.join("old.wav"));
    let next = {
        let repository = repository.clone();
        tokio::task::spawn_blocking(move || opened(&repository, 1))
            .await
            .unwrap()
    };
    assert_ne!(old, next);
    assert!(claim.check().is_err());
    assert!(repository
        .use_audio(&old, Arc::new(AtomicBool::new(false)))
        .is_err());
    assert!(old_path.is_dir());
    let new_claim = audio(&repository, &next);
    let new_path = new_claim.cache_dir().unwrap().to_path_buf();
    valid_wav(&new_path.join("new.wav"));
    drop(claim);
    tokio::time::timeout(Duration::from_secs(3), async {
        while old_path.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(new_path.join("new.wav").is_file());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deletion_retains_its_claim_through_a_real_late_writer_even_if_the_waiter_is_abandoned() {
    for abandoned in [false, true] {
        let root = tempdir().unwrap();
        let repository = Arc::new(Repository::new(root.path().into()));
        let (handle, claim) = {
            let repository = repository.clone();
            tokio::task::spawn_blocking(move || {
                let handle = opened(&repository, 1);
                let claim = audio(&repository, &handle);
                (handle, claim)
            })
            .await
            .unwrap()
        };
        let path = claim.cache_dir().unwrap().to_path_buf();
        let (release, hold) = std::sync::mpsc::channel();
        let (started, began) = tokio::sync::oneshot::channel();
        let late = path.join("late.wav");
        let worker = tokio::task::spawn_blocking(move || {
            started.send(()).unwrap();
            hold.recv_timeout(Duration::from_secs(5)).unwrap();
            valid_wav(&late);
            drop(claim);
        });
        began.await.unwrap();
        let removal = repository.admit_removal(&document(1).id).await.unwrap();
        let (done, mut completed) = tokio::sync::oneshot::channel();
        let (draining, pending) = tokio::sync::oneshot::channel();
        let waiting = tokio::spawn(async move {
            let drain = removal.complete(Duration::from_secs(3));
            tokio::pin!(drain);
            assert!(futures_util::poll!(drain.as_mut()).is_pending());
            draining.send(()).unwrap();
            let result = drain.await;
            done.send(result.clone()).unwrap();
            result
        });
        let waiting = if abandoned {
            drop(waiting);
            None
        } else {
            Some(waiting)
        };
        pending.await.unwrap();
        assert!(repository
            .use_audio(&handle, Arc::new(AtomicBool::new(false)))
            .is_err());
        {
            let repository = repository.clone();
            // Cleanup may briefly acquire the metadata mutex for a snapshot.
            // Prove independent work finishes while the real writer still holds
            // its claim, instead of requiring zero instantaneous contention.
            tokio::time::timeout(
                Duration::from_secs(2),
                tokio::task::spawn_blocking(move || {
                    save(&repository, 2);
                    assert_eq!(repository.list().unwrap().len(), 2);
                }),
            )
            .await
            .expect("unrelated repository work waited for the old audio drain")
            .unwrap();
        }
        assert!(matches!(
            completed.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));
        assert!(path.is_dir());
        release.send(()).unwrap();
        worker.await.unwrap();
        completed.await.unwrap().unwrap();
        if let Some(waiting) = waiting {
            waiting.await.unwrap().unwrap();
        }
        assert!(!path.exists());
        assert!(!root
            .path()
            .join("audio-cache")
            .join(document(1).id)
            .exists());
        {
            let repository = repository.clone();
            tokio::task::spawn_blocking(move || {
                assert_eq!(repository.list().unwrap()[0].id, document(2).id);
            })
            .await
            .unwrap();
        }
    }
}

#[test]
fn audio_admission_and_stale_rejection_do_not_wait_for_a_database_lock() {
    let root = tempdir().unwrap();
    let repository = Arc::new(Repository::new(root.path().into()));
    let handle = opened(&repository, 1);
    let stale = uuid::Uuid::new_v4().to_string();
    let held = repository.state.blocking_lock();
    let (sent, received) = std::sync::mpsc::channel();
    let worker = {
        let repository = repository.clone();
        std::thread::spawn(move || {
            sent.send((
                repository
                    .use_audio(&handle, Arc::new(AtomicBool::new(false)))
                    .is_ok(),
                repository
                    .use_audio(&stale, Arc::new(AtomicBool::new(false)))
                    .is_err(),
            ))
            .unwrap()
        })
    };
    let completed = received.recv_timeout(Duration::from_millis(200));
    drop(held);
    worker.join().unwrap();
    assert_eq!(completed.unwrap(), (true, true));
}

#[tokio::test]
async fn a_drain_timeout_keeps_the_document_and_does_not_release_the_actual_use() {
    let root = tempdir().unwrap();
    let repository = Arc::new(Repository::new(root.path().into()));
    let (handle, claim) = {
        let repository = repository.clone();
        tokio::task::spawn_blocking(move || {
            let handle = opened(&repository, 1);
            let claim = audio(&repository, &handle);
            (handle, claim)
        })
        .await
        .unwrap()
    };
    let path = claim.cache_dir().unwrap().to_path_buf();
    valid_wav(&path.join("prior.wav"));
    let removal = repository.admit_removal(&document(1).id).await.unwrap();
    let error = removal
        .complete(Duration::from_millis(20))
        .await
        .unwrap_err();
    assert!(error.contains("not removed"));
    assert!(claim.check().is_err());
    assert!(path.join("prior.wav").exists());
    assert!(repository
        .state
        .lock()
        .await
        .removing
        .values()
        .all(|p| p.strong_count() == 0));
    assert!(audio(&repository, &handle).check().is_ok());
    drop(claim);
    repository
        .admit_removal(&document(1).id)
        .await
        .unwrap()
        .complete(Duration::from_secs(2))
        .await
        .unwrap();
    assert!(!path.exists());
}

#[test]
fn an_explicit_reopen_repairs_an_externally_cleared_disposable_namespace() {
    let root = tempdir().unwrap();
    let repository = Repository::new(root.path().into());
    let handle = opened(&repository, 1);
    let path = audio(&repository, &handle)
        .cache_dir()
        .unwrap()
        .to_path_buf();
    fs::remove_dir_all(&path).unwrap();
    let ticket = repository.begin(&document(1).id).unwrap();
    repository.cached(&ticket).unwrap().unwrap();
    assert_eq!(ticket.handle().unwrap(), handle);
    assert!(audio(&repository, &handle).cache_dir().unwrap().is_dir());
}

#[test]
#[ignore = "explicit Reader cached-use timing; not installed/provider latency"]
fn reader_document_use_timing_under_library_contention() {
    use std::sync::atomic::Ordering;
    use std::time::Instant;
    let root = tempdir().unwrap();
    let repository = Arc::new(Repository::new(root.path().into()));
    let handle = opened(&repository, 1);
    let flag = Arc::new(AtomicBool::new(false));
    let measure = || {
        let mut samples = Vec::new();
        for _ in 0..2000 {
            let start = Instant::now();
            let claim = repository.use_audio(&handle, flag.clone()).unwrap();
            std::hint::black_box(claim.cache_dir().unwrap());
            drop(claim);
            samples.push(start.elapsed().as_nanos());
        }
        samples.sort_unstable();
        (samples[999], samples[1899])
    };
    let idle = measure();
    let running = Arc::new(AtomicBool::new(true));
    let load = {
        let repository = repository.clone();
        let running = running.clone();
        std::thread::spawn(move || {
            while running.load(Ordering::Acquire) {
                std::hint::black_box(repository.list().unwrap());
            }
        })
    };
    let concurrent = measure();
    running.store(false, Ordering::Release);
    load.join().unwrap();
    eprintln!("reader_document_use_ns samples=2000_each idle_p50={} idle_p95={} concurrent_library_queries_p50={} concurrent_library_queries_p95={}; cached version/use admission and drop only, no disk/db work in this path; not installed/provider/hardware latency",idle.0,idle.1,concurrent.0,concurrent.1);
}

#[test]
fn failed_deletion_repairs_audio_for_the_existing_handle_before_retry() {
    let root = tempdir().unwrap();
    let repository = Arc::new(Repository::new(root.path().into()));
    let handle = opened(&repository, 1);
    let claim = audio(&repository, &handle);
    let path = claim.cache_dir().unwrap().to_path_buf();
    valid_wav(&path.join("old.wav"));
    drop(claim);
    repository.state.blocking_lock().connection.as_ref().unwrap().execute_batch("CREATE TRIGGER reject_generation_delete BEFORE DELETE ON reader_documents BEGIN SELECT RAISE(ABORT,'controlled delete failure'); END;").unwrap();
    assert!(repository.remove(&document(1).id).is_err());
    let claim = audio(&repository, &handle);
    assert!(claim.cache_dir().unwrap().is_dir());
    assert!(!path.join("old.wav").exists());
    valid_wav(&path.join("new.wav"));
    drop(claim);
    repository
        .state
        .blocking_lock()
        .connection
        .as_ref()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_generation_delete;")
        .unwrap();
    repository.remove(&document(1).id).unwrap();
    assert!(repository.list().unwrap().is_empty());
    assert!(!path.exists());
}

#[test]
fn already_pruned_audio_does_not_block_deleting_the_stored_document() {
    let root = tempdir().unwrap();
    let repository = Arc::new(Repository::new(root.path().into()));
    let handle = opened(&repository, 1);
    let claim = audio(&repository, &handle);
    let directory = claim.cache_dir().unwrap().parent().unwrap().to_path_buf();
    drop(claim);
    fs::remove_dir_all(&directory).unwrap();
    repository.remove(&document(1).id).unwrap();
    assert!(repository.list().unwrap().is_empty());
    assert!(!directory.exists());
    repository.remove(&document(1).id).unwrap();
}

#[tokio::test]
async fn retention_retires_generation_audio_without_deleting_an_active_use_or_new_import() {
    let root = tempdir().unwrap();
    let repository = Arc::new(Repository::new(root.path().into()));
    let (old, claim) = {
        let repository = repository.clone();
        tokio::task::spawn_blocking(move || {
            let handle = opened(&repository, 0);
            let claim = audio(&repository, &handle);
            for number in 1..MAX_DOCUMENTS {
                save(&repository, number);
            }
            (handle, claim)
        })
        .await
        .unwrap()
    };
    let path = claim.cache_dir().unwrap().to_path_buf();
    valid_wav(&path.join("fixture.wav"));
    let current = {
        let repository = repository.clone();
        tokio::task::spawn_blocking(move || opened(&repository, MAX_DOCUMENTS))
            .await
            .unwrap()
    };
    assert!(claim.check().is_err());
    assert!(path.is_dir());
    assert!(repository
        .use_audio(&old, Arc::new(AtomicBool::new(false)))
        .is_err());
    assert!(audio(&repository, &current).cache_dir().unwrap().is_dir());
    drop(claim);
    tokio::time::timeout(Duration::from_secs(3), async {
        while path.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    {
        let repository = repository.clone();
        tokio::task::spawn_blocking(move || {
            assert_eq!(repository.list().unwrap().len(), MAX_DOCUMENTS)
        })
        .await
        .unwrap();
    }
}

fn version_one(root: &std::path::Path) {
    let repository = Repository::new(root.into());
    save(&repository, 1);
    drop(repository);
    let connection = Connection::open(root.join(DATABASE)).unwrap();
    connection
        .execute_batch(
            "ALTER TABLE reader_documents DROP COLUMN generation; PRAGMA user_version=1;",
        )
        .unwrap();
}

#[test]
fn schema_one_upgrades_atomically_and_keeps_its_payload_and_stable_generation() {
    let root = tempdir().unwrap();
    version_one(root.path());
    let repository = Repository::new(root.path().into());
    assert_eq!(repository.list().unwrap().len(), 1);
    let ticket = repository.begin(&document(1).id).unwrap();
    assert_eq!(
        repository.cached(&ticket).unwrap().unwrap().document.text,
        document(1).text
    );
    let first = ticket.handle().unwrap();
    drop(ticket);
    drop(repository);
    let repository = Repository::new(root.path().into());
    let ticket = repository.begin(&document(1).id).unwrap();
    repository.cached(&ticket).unwrap().unwrap();
    assert_eq!(ticket.handle().unwrap(), first);
    assert_eq!(
        repository
            .state
            .blocking_lock()
            .connection
            .as_ref()
            .unwrap()
            .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
            .unwrap(),
        2
    );
}

#[test]
fn failed_schema_upgrade_rolls_back_without_replacing_the_prior_archive() {
    let root = tempdir().unwrap();
    version_one(root.path());
    let connection = Connection::open(root.path().join(DATABASE)).unwrap();
    connection.execute_batch("CREATE TRIGGER reject_generation_update BEFORE UPDATE ON reader_documents BEGIN SELECT RAISE(ABORT,'controlled migration failure'); END;").unwrap();
    let repository = Repository::new(root.path().into());
    assert!(repository.list().is_err());
    assert_eq!(
        connection
            .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
            .unwrap(),
        1
    );
    connection
        .execute_batch("DROP TRIGGER reject_generation_update;")
        .unwrap();
    assert_eq!(repository.list().unwrap().len(), 1);
    let ticket = repository.begin(&document(1).id).unwrap();
    assert_eq!(
        repository.cached(&ticket).unwrap().unwrap().document.text,
        document(1).text
    );
}
