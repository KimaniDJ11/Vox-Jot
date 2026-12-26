use super::*;
use crate::commands::reader::{read_reader_document_blocking, reader_document_id, Repository};
use tempfile::{tempdir, TempDir};

struct Fixture {
    repository: Arc<Repository>,
    root: TempDir,
}
impl Fixture {
    fn new() -> Self {
        let root = tempdir().unwrap();
        let repository = Arc::new(Repository::new(root.path().join("library")));
        Self { root, repository }
    }
    fn book(&self, name: &str) -> (String, String) {
        let source = self.root.path().join(name);
        fs::write(&source, format!("Read this document: {name}")).unwrap();
        let id = reader_document_id(&source);
        let ticket = self.repository.begin(&id).unwrap();
        read_reader_document_blocking(
            source.to_str().unwrap(),
            None,
            None,
            Some((&self.repository, &ticket)),
        )
        .unwrap();
        (id, ticket.handle().unwrap())
    }
    fn namespace(&self, id: &str, handle: &str) -> PathBuf {
        self.repository
            .root
            .join("audio-cache")
            .join(id)
            .join(handle)
    }
}
fn wav(path: &Path) {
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
}
fn stale(fixture: &Fixture, id: &str) -> PathBuf {
    // Publish a complete crash fixture atomically. An already-running sweep may
    // legitimately remove an orphan immediately after it becomes discoverable.
    let staged = tempfile::tempdir_in(fixture.root.path()).unwrap();
    wav(&staged.path().join("stale.wav"));
    let path = fixture.namespace(id, &uuid::Uuid::new_v4().to_string());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::rename(staged.path(), &path).unwrap();
    path
}

async fn until(mut check: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !check() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
}
async fn pass(owner: &Arc<Owner>) {
    let before = owner.passes.load(Ordering::Acquire);
    owner.request();
    until(|| owner.passes.load(Ordering::Acquire) > before).await;
}

#[tokio::test]
async fn cold_restart_scavenges_committed_old_generations_but_keeps_unopened_books_and_unknown_files(
) {
    let fixture = tokio::task::spawn_blocking(|| {
        let fixture = Fixture::new();
        let first = fixture.book("first.txt");
        let second = fixture.book("second.txt");
        wav(&fixture.namespace(&first.0, &first.1).join("first.wav"));
        wav(&fixture.namespace(&second.0, &second.1).join("second.wav"));
        (fixture, first, second)
    })
    .await
    .unwrap();
    let (fixture, mut first, second) = fixture;
    fixture.repository.cleanup.close();
    fixture.repository.cleanup.wait_stopped().await;
    let interrupted = fixture.namespace(&first.0, &first.1);
    first.1 = {
        let repository = fixture.repository.clone();
        let id = first.0.clone();
        tokio::task::spawn_blocking(move || {
            let ticket = repository.begin(&id).unwrap();
            let mut document = repository.document(&id).unwrap().unwrap().document;
            document.text.push_str(" committed replacement");
            repository.save(&ticket, &document).unwrap();
            ticket.handle().unwrap()
        })
        .await
        .unwrap()
    };
    assert!(
        interrupted.join("first.wav").is_file(),
        "simulate interruption after replacement commit and before cleanup"
    );
    wav(&fixture.namespace(&first.0, &first.1).join("first.wav"));
    let old = stale(&fixture, &first.0);
    let removed_book = stale(&fixture, "abcdef0123456789");
    let parent = fixture.repository.root.join("audio-cache").join(&first.0);
    let digest = "a".repeat(64);
    let legacy = parent.join(format!("{digest}.wav"));
    let words = parent.join(format!("{digest}.words.json"));
    fs::write(&legacy, "old").unwrap();
    fs::write(&words, "old").unwrap();
    let unknown = parent.join("keep.txt");
    fs::write(&unknown, "unknown").unwrap();
    let unknown_dir = parent.join("not-a-generation");
    fs::create_dir(&unknown_dir).unwrap();
    let wrong_kind = parent.join(format!("{}.wav", "b".repeat(64)));
    fs::create_dir(&wrong_kind).unwrap();
    let root = fixture.repository.root.clone();
    drop(fixture.repository);
    let repository = Arc::new(Repository::new(root.clone()));
    let library = {
        let repository = repository.clone();
        tokio::task::spawn_blocking(move || repository.list().unwrap())
            .await
            .unwrap()
    };
    assert_eq!(library.len(), 2);
    until(|| {
        !interrupted.exists()
            && !old.exists()
            && !removed_book.exists()
            && !legacy.exists()
            && !words.exists()
    })
    .await;
    assert!(unknown.is_file() && unknown_dir.is_dir() && wrong_kind.is_dir());
    for (id, handle, file) in [
        (first.0, first.1, "first.wav"),
        (second.0, second.1, "second.wav"),
    ] {
        let path = root.join("audio-cache").join(id).join(handle).join(file);
        assert_eq!(hound::WavReader::open(path).unwrap().duration(), 4);
    }
    assert!(
        root.join("audio-cache").join("abcdef0123456789").is_dir(),
        "stable parents avoid racing new activation"
    );
    drop(fixture.root);
}

#[tokio::test]
async fn stale_worker_drain_does_not_block_independent_cleanup_and_never_deletes_a_current_generation(
) {
    let (fixture, id, old, claim) = tokio::task::spawn_blocking(|| {
        let fixture = Fixture::new();
        let (id, handle) = fixture.book("book.txt");
        let claim = fixture
            .repository
            .use_audio(&handle, Arc::new(AtomicBool::new(false)))
            .unwrap();
        let old = fixture.namespace(&id, &handle);
        wav(&old.join("active.wav"));
        let ticket = fixture.repository.begin(&id).unwrap();
        let mut document = fixture.repository.document(&id).unwrap().unwrap().document;
        document.text.push_str(" replacement");
        fixture.repository.save(&ticket, &document).unwrap();
        (fixture, id, old, claim)
    })
    .await
    .unwrap();
    assert!(claim.check().is_err());
    let independent = stale(&fixture, "0123456789abcdef");
    fixture.repository.cleanup.request();
    until(|| !independent.exists()).await;
    assert!(old.join("active.wav").is_file());
    let current = {
        let repository = fixture.repository.clone();
        let id = id.clone();
        tokio::task::spawn_blocking(move || {
            let ticket = repository.begin(&id).unwrap();
            repository.cached(&ticket).unwrap();
            ticket.handle().unwrap()
        })
        .await
        .unwrap()
    };
    assert!(fixture.namespace(&id, &current).is_dir());
    drop(claim);
    until(|| !old.exists()).await;
    assert!(fixture.namespace(&id, &current).is_dir());
}

#[tokio::test]
async fn cleanup_does_not_change_metadata_or_discard_cache_after_a_failed_save_or_removal() {
    let (fixture, id, handle) = tokio::task::spawn_blocking(|| {
        let fixture=Fixture::new();let (id,handle)=fixture.book("book.txt");
        wav(&fixture.namespace(&id,&handle).join("kept.wav"));
        fixture.repository.state.blocking_lock().connection.as_ref().unwrap().execute_batch("CREATE TRIGGER fail_save BEFORE UPDATE ON reader_documents BEGIN SELECT RAISE(ABORT, 'controlled save failure'); END;").unwrap();
        let ticket=fixture.repository.begin(&id).unwrap();let mut document=fixture.repository.document(&id).unwrap().unwrap().document;document.text="replacement".into();
        assert!(fixture.repository.save(&ticket,&document).is_err());
        (fixture,id,handle)
    }).await.unwrap();
    pass(&fixture.repository.cleanup).await;
    assert!(fixture.namespace(&id, &handle).join("kept.wav").is_file());
    let (count, text) = {
        let repository = fixture.repository.clone();
        let id = id.clone();
        tokio::task::spawn_blocking(move || {
            (
                repository.list().unwrap().len(),
                repository.document(&id).unwrap().unwrap().document.text,
            )
        })
        .await
        .unwrap()
    };
    assert_eq!(count, 1);
    assert!(text.contains("book.txt"));
    {
        let repository = fixture.repository.clone();
        let id = id.clone();
        tokio::task::spawn_blocking(move || {
            repository.state.blocking_lock().connection.as_ref().unwrap().execute_batch("DROP TRIGGER fail_save; CREATE TRIGGER fail_remove BEFORE DELETE ON reader_documents BEGIN SELECT RAISE(ABORT, 'controlled delete failure'); END;").unwrap();
            assert!(repository.remove(&id).is_err());
            assert_eq!(repository.list().unwrap().len(), 1);
        }).await.unwrap();
    }
    pass(&fixture.repository.cleanup).await;
    let claim = fixture
        .repository
        .use_audio(&handle, Arc::new(AtomicBool::new(false)))
        .unwrap();
    let restored = claim.cache_dir().unwrap().to_path_buf();
    wav(&restored.join("retry.wav"));
    drop(claim);
    pass(&fixture.repository.cleanup).await;
    assert!(restored.join("retry.wav").is_file());
    let repository = fixture.repository.clone();
    tokio::task::spawn_blocking(move || {
        repository
            .state
            .blocking_lock()
            .connection
            .as_ref()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_remove")
            .unwrap();
        repository.remove(&id).unwrap();
        assert!(repository.list().unwrap().is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn unknown_schema_or_failed_bootstrap_never_starts_destructive_cleanup() {
    let fixture = Fixture::new();
    let path = stale(&fixture, "abcdef");
    fs::create_dir_all(&fixture.repository.root).unwrap();
    fs::write(
        fixture.repository.root.join("library.json"),
        "invalid native archive",
    )
    .unwrap();
    let repository = fixture.repository.clone();
    assert!(tokio::task::spawn_blocking(move || repository.list())
        .await
        .unwrap()
        .is_err());
    assert_eq!(fixture.repository.cleanup.passes.load(Ordering::Acquire), 0);
    assert!(path.exists());
    fs::remove_file(fixture.repository.root.join("library.json")).unwrap();
    let db = rusqlite::Connection::open(fixture.repository.root.join("library.sqlite3")).unwrap();
    db.pragma_update(None, "user_version", 99).unwrap();
    drop(db);
    let repository = fixture.repository.clone();
    assert!(tokio::task::spawn_blocking(move || repository.list())
        .await
        .unwrap()
        .is_err());
    assert_eq!(fixture.repository.cleanup.passes.load(Ordering::Acquire), 0);
    assert!(path.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn linked_ancestors_and_unknown_paths_are_retained_and_stale_leaf_aliases_are_unlinked() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    let outside = tempdir().unwrap();
    let outside_namespace = outside
        .path()
        .join("abc")
        .join(uuid::Uuid::new_v4().to_string());
    fs::create_dir_all(&outside_namespace).unwrap();
    wav(&outside_namespace.join("keep.wav"));
    fs::create_dir_all(&fixture.repository.root).unwrap();
    let outside_payload = outside.path().join("abc.json");
    fs::write(&outside_payload, "unrelated payload").unwrap();
    symlink(outside.path(), fixture.repository.root.join("documents")).unwrap();
    symlink(outside.path(), fixture.repository.root.join("audio-cache")).unwrap();
    let repository = fixture.repository.clone();
    tokio::task::spawn_blocking(move || repository.list().unwrap())
        .await
        .unwrap();
    until(|| fixture.repository.cleanup.failures.load(Ordering::Acquire) > 0).await;
    assert!(outside_namespace.join("keep.wav").is_file());
    fs::remove_file(fixture.repository.root.join("audio-cache")).unwrap();
    let parent = fixture.repository.root.join("audio-cache").join("abc");
    fs::create_dir_all(&parent).unwrap();
    let staged = tempfile::tempdir_in(fixture.root.path()).unwrap();
    symlink(&outside_namespace, staged.path().join("nested-alias")).unwrap();
    let nested = parent.join(uuid::Uuid::new_v4().to_string());
    fs::rename(staged.path(), &nested).unwrap();
    let alias = parent.join(uuid::Uuid::new_v4().to_string());
    symlink(&outside_namespace, &alias).unwrap();
    let unknown = parent.join("unknown");
    symlink(&outside_namespace, &unknown).unwrap();
    let id_alias = fixture.repository.root.join("audio-cache").join("deadbeef");
    symlink(outside.path(), &id_alias).unwrap();
    let repository = fixture.repository.clone();
    tokio::task::spawn_blocking(move || repository.list().unwrap())
        .await
        .unwrap();
    until(|| fs::symlink_metadata(&alias).is_err() && !nested.exists()).await;
    pass(&fixture.repository.cleanup).await;
    assert_eq!(
        fs::read_to_string(&outside_payload).unwrap(),
        "unrelated payload"
    );
    assert!(fs::symlink_metadata(&unknown)
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(fs::symlink_metadata(&id_alias)
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(outside_namespace.join("keep.wav").is_file());
}

#[cfg(unix)]
#[tokio::test]
async fn transient_filesystem_failure_retries_without_another_user_action() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    let stale = stale(&fixture, "abc");
    struct Restore(PathBuf);
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
        }
    }
    let restore = Restore(stale.clone());
    fs::set_permissions(&stale, fs::Permissions::from_mode(0o0)).unwrap();
    let repository = fixture.repository.clone();
    tokio::task::spawn_blocking(move || repository.list().unwrap())
        .await
        .unwrap();
    until(|| fixture.repository.cleanup.failures.load(Ordering::Acquire) > 0).await;
    assert!(stale.exists());
    fs::set_permissions(&stale, fs::Permissions::from_mode(0o700)).unwrap();
    until(|| !stale.exists()).await;
    drop(restore);
}

#[tokio::test]
async fn repeated_requests_coalesce_and_shutdown_cancels_drain_waits_without_touching_current_audio(
) {
    let (fixture, id, handle) = tokio::task::spawn_blocking(|| {
        let fixture = Fixture::new();
        let (id, handle) = fixture.book("book.txt");
        (fixture, id, handle)
    })
    .await
    .unwrap();
    pass(&fixture.repository.cleanup).await;
    let before = fixture.repository.cleanup.passes.load(Ordering::Acquire);
    {
        let repository = fixture.repository.clone();
        tokio::task::spawn_blocking(move || {
            let _held = repository.state.blocking_lock();
            for _ in 0..10_000 {
                repository.cleanup.request();
            }
        })
        .await
        .unwrap();
    }
    pass(&fixture.repository.cleanup).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(
        fixture.repository.cleanup.passes.load(Ordering::Acquire) - before <= 4,
        "requests must coalesce, not create one pass per event"
    );
    let claim = fixture
        .repository
        .use_audio(&handle, Arc::new(AtomicBool::new(false)))
        .unwrap();
    let old_path = fixture.namespace(&id, &handle);
    wav(&old_path.join("old.wav"));
    let current = {
        let repository = fixture.repository.clone();
        let id = id.clone();
        tokio::task::spawn_blocking(move || {
            let ticket = repository.begin(&id).unwrap();
            let mut document = repository.document(&id).unwrap().unwrap().document;
            document.text.push_str(" replacement");
            repository.save(&ticket, &document).unwrap();
            ticket.handle().unwrap()
        })
        .await
        .unwrap()
    };
    pass(&fixture.repository.cleanup).await;
    assert!(
        old_path.is_dir(),
        "cleanup waits for the actual retired use"
    );
    let path = fixture.namespace(&id, &current);
    wav(&path.join("current.wav"));
    let repository = fixture.repository.clone();
    let error = tokio::task::spawn_blocking(move || {
        repository.shutdown_and_drain(Duration::from_millis(20))
    })
    .await
    .unwrap()
    .unwrap_err();
    assert!(error.contains("draining"));
    assert!(path.join("current.wav").exists());
    drop(claim);
    let repository = fixture.repository.clone();
    tokio::task::spawn_blocking(move || repository.shutdown_and_drain(Duration::from_secs(2)))
        .await
        .unwrap()
        .unwrap();
    assert!(!fixture.repository.cleanup.running.load(Ordering::Acquire));
    assert!(path.join("current.wav").exists());
    fixture.repository.cleanup.request();
    assert!(!fixture.repository.cleanup.running.load(Ordering::Acquire));
}

#[tokio::test]
async fn owner_drop_stops_idle_background_work_and_uninitialized_requests_do_no_io() {
    let fixture = Fixture::new();
    let owner = fixture.repository.cleanup.clone();
    pass(&owner).await;
    assert!(!fixture.repository.root.exists());
    drop(fixture.repository);
    tokio::time::timeout(Duration::from_secs(2), owner.wait_stopped())
        .await
        .unwrap();
    assert!(!owner.running.load(Ordering::Acquire));
}

#[tokio::test]
async fn confirmed_removal_owns_its_directory_until_it_completes_and_other_cleanup_continues() {
    let (fixture, id, removal) = tokio::task::spawn_blocking(|| {
        let fixture = Fixture::new();
        let (id, _) = fixture.book("book.txt");
        let removal = fixture.repository.claim_removal(&id).unwrap();
        (fixture, id, removal)
    })
    .await
    .unwrap();
    let legacy = fixture
        .repository
        .root
        .join("audio-cache")
        .join(&id)
        .join(format!("{}.wav", "a".repeat(64)));
    fs::write(&legacy, "held").unwrap();
    let other = stale(&fixture, "0123456789abcdef");
    pass(&fixture.repository.cleanup).await;
    until(|| !other.exists()).await;
    assert!(legacy.is_file());
    drop(removal);
    until(|| !legacy.exists()).await;
    let repository = fixture.repository.clone();
    assert_eq!(
        tokio::task::spawn_blocking(move || repository.list().unwrap().len())
            .await
            .unwrap(),
        1
    );
}

#[tokio::test]
async fn committed_retention_cleanup_is_reconciled_after_a_restart() {
    let (fixture, old, id) = tokio::task::spawn_blocking(|| {
        let fixture = Fixture::new();
        let (id, handle) = fixture.book("first.txt");
        let old = fixture.namespace(&id, &handle);
        wav(&old.join("retained.wav"));
        (fixture, old, id)
    })
    .await
    .unwrap();
    fixture.repository.cleanup.close();
    fixture.repository.cleanup.wait_stopped().await;
    let fixture = tokio::task::spawn_blocking(move || {
        for index in 0..super::super::MAX_DOCUMENTS {
            fixture.book(&format!("{index}.txt"));
        }
        assert!(fixture.repository.document(&id).unwrap().is_none());
        assert!(old.join("retained.wav").is_file());
        (fixture, old)
    })
    .await
    .unwrap();
    let (fixture, old) = fixture;
    let root = fixture.repository.root.clone();
    drop(fixture.repository);
    let repository = Arc::new(Repository::new(root));
    let list = repository.clone();
    assert_eq!(
        tokio::task::spawn_blocking(move || list.list().unwrap().len())
            .await
            .unwrap(),
        super::super::MAX_DOCUMENTS
    );
    until(|| !old.exists()).await;
}

#[test]
#[ignore = "controlled native cached-unit admission under actual background namespace cleanup; not installed/provider/end-to-end latency"]
fn cached_admission_during_reconciliation_timing() {
    use std::time::Instant;
    let fixture = Fixture::new();
    let (id, handle) = fixture.book("book.txt");
    let owner = &fixture.repository.cleanup;
    let deadline = Instant::now() + Duration::from_secs(5);
    while owner.passes.load(Ordering::Acquire) == 0 {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    let paths: Vec<_> = (0..600).map(|_| stale(&fixture, &id)).collect();
    let measure = || {
        let mut values = Vec::new();
        for _ in 0..2000 {
            let flag = Arc::new(AtomicBool::new(false));
            let start = Instant::now();
            let claim = fixture.repository.use_audio(&handle, flag).unwrap();
            values.push(start.elapsed().as_nanos());
            drop(claim);
        }
        values.sort_unstable();
        (values[999], values[1899])
    };
    let idle = measure();
    owner.request();
    while paths.iter().all(|path| path.exists()) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    let concurrent = measure();
    while paths.iter().any(|path| path.exists()) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(fixture.namespace(&id, &handle).is_dir());
    eprintln!("reader_reconciliation_unit_ns samples=2000_each stale_namespaces=600 idle_p50={} idle_p95={} concurrent_cleanup_p50={} concurrent_cleanup_p95={}; cached admission with actual background FS cleanup; excludes model/device/IPC/installed/end-to-end latency",idle.0,idle.1,concurrent.0,concurrent.1);
}

#[tokio::test]
async fn abandoned_cleanup_waiter_cannot_release_its_actual_blocking_pass_before_drain() {
    let fixture = Fixture::new();
    let owner = fixture.repository.cleanup.clone();
    let lease = PassLease::new(owner.clone());
    let (started, observed) = tokio::sync::oneshot::channel();
    let (release, hold) = std::sync::mpsc::channel();
    let waiter = tokio::spawn(async move {
        tokio::task::spawn_blocking(move || {
            let _lease = lease;
            started.send(()).unwrap();
            hold.recv_timeout(Duration::from_secs(3)).unwrap();
        })
        .await
    });
    observed.await.unwrap();
    waiter.abort();
    assert!(waiter.await.unwrap_err().is_cancelled());
    owner.close();
    assert!(
        tokio::time::timeout(Duration::from_millis(20), owner.wait_stopped())
            .await
            .is_err()
    );
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(2), owner.wait_stopped())
        .await
        .unwrap();
    assert_eq!(owner.active.load(Ordering::Acquire), 0);
}

#[tokio::test]
async fn never_polled_cleanup_supervisor_relinquishes_its_slot_and_shutdown_does_no_io() {
    let fixture = Fixture::new();
    let owner = fixture.repository.cleanup.clone();
    let lease = WorkerLease::begin(&owner).unwrap();
    let pending = async move {
        let _lease = lease;
        std::future::pending::<()>().await;
    };
    drop(pending);
    assert!(!owner.running.load(Ordering::Acquire));
    pass(&owner).await;
    owner.close();
    tokio::time::timeout(Duration::from_secs(2), owner.wait_stopped())
        .await
        .unwrap();
    assert!(!fixture.repository.root.exists());
}

#[tokio::test]
async fn invalid_stored_generations_block_scavenging_without_guessing_a_current_namespace() {
    let fixture = tokio::task::spawn_blocking(|| {
        let fixture = Fixture::new();
        fixture.book("book.txt");
        fixture
    })
    .await
    .unwrap();
    fixture.repository.cleanup.close();
    fixture.repository.cleanup.wait_stopped().await;
    let orphan = stale(&fixture, "abcdef");
    let root = fixture.repository.root.clone();
    {
        let repository = fixture.repository.clone();
        tokio::task::spawn_blocking(move || {
            repository
                .state
                .blocking_lock()
                .connection
                .as_ref()
                .unwrap()
                .execute("UPDATE reader_documents SET generation='invalid'", [])
                .unwrap()
        })
        .await
        .unwrap();
    }
    drop(fixture.repository);
    let repository = Arc::new(Repository::new(root));
    let reader = repository.clone();
    assert_eq!(
        tokio::task::spawn_blocking(move || reader.list().unwrap().len())
            .await
            .unwrap(),
        1
    );
    until(|| repository.cleanup.failures.load(Ordering::Acquire) > 0).await;
    assert!(orphan.join("stale.wav").is_file());
    let owner = repository.cleanup.clone();
    let report = tokio::task::spawn_blocking(move || owner.sweep())
        .await
        .unwrap();
    assert!(
        !report.retry,
        "invalid metadata is blocked; retry on normal control, not a disk loop"
    );
    assert!(report
        .issues
        .iter()
        .any(|issue| issue.contains("Invalid stored Reader generation")));
}

#[tokio::test]
async fn retiring_an_unopened_stored_book_requests_cleanup_without_a_frontend_library_refresh() {
    let (fixture, old) = tokio::task::spawn_blocking(|| {
        let fixture = Fixture::new();
        let (id, handle) = fixture.book("first.txt");
        let old = fixture.namespace(&id, &handle);
        wav(&old.join("old.wav"));
        (fixture, old)
    })
    .await
    .unwrap();
    fixture.repository.cleanup.close();
    fixture.repository.cleanup.wait_stopped().await;
    let (root, old) = tokio::task::spawn_blocking(move || {
        for index in 1..super::super::MAX_DOCUMENTS {
            fixture.book(&format!("{index}.txt"));
        }
        drop(fixture.repository);
        (fixture.root, old)
    })
    .await
    .unwrap();
    let repository = Arc::new(Repository::new(root.path().join("library")));
    let reader = repository.clone();
    tokio::task::spawn_blocking(move || reader.list().unwrap())
        .await
        .unwrap();
    pass(&repository.cleanup).await;
    let before = repository.cleanup.passes.load(Ordering::Acquire);
    let fixture = Fixture { repository, root };
    let fixture = tokio::task::spawn_blocking(move || {
        fixture.book("new.txt");
        fixture
    })
    .await
    .unwrap();
    // No list/refresh/request follows the actual native save: retirement itself
    // must notify the single owner even though that old book was never opened.
    until(|| !old.exists()).await;
    assert!(fixture.repository.cleanup.passes.load(Ordering::Acquire) > before);
}

#[tokio::test]
async fn a_generation_published_after_the_initial_snapshot_is_never_misclassified_as_an_orphan() {
    let fixture = tokio::task::spawn_blocking(|| {
        let fixture = Fixture::new();
        fixture.book("first.txt");
        fixture
    })
    .await
    .unwrap();
    let repository = fixture.repository.clone();
    let source = fixture.root.path().join("concurrent.txt");
    let (published, observed) = tokio::sync::oneshot::channel();
    *fixture.repository.cleanup.after_snapshot.lock().unwrap() = Some(Box::new(move || {
        fs::write(&source, "Concurrent Reader import").unwrap();
        let id = reader_document_id(&source);
        let ticket = repository.begin(&id).unwrap();
        read_reader_document_blocking(
            source.to_str().unwrap(),
            None,
            None,
            Some((&repository, &ticket)),
        )
        .unwrap();
        let handle = ticket.handle().unwrap();
        let path = repository
            .use_audio(&handle, Arc::new(AtomicBool::new(false)))
            .unwrap()
            .cache_dir()
            .unwrap()
            .join("current.wav");
        wav(&path);
        published.send((handle, path)).unwrap();
    }));
    fixture.repository.cleanup.request();
    let (handle, path) = tokio::time::timeout(Duration::from_secs(5), observed)
        .await
        .unwrap()
        .unwrap();
    pass(&fixture.repository.cleanup).await;
    assert_eq!(hound::WavReader::open(&path).unwrap().duration(), 4);
    fixture
        .repository
        .use_audio(&handle, Arc::new(AtomicBool::new(false)))
        .unwrap()
        .check()
        .unwrap();
}
