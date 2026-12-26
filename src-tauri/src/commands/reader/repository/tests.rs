use super::*;
use crate::commands::reader::{ReaderDocumentKind, ReaderDocumentSection};
use std::thread;
use tempfile::tempdir;
mod generations;

fn document(number: usize) -> ReaderDocument {
    ReaderDocument {
        id: format!("{number:016x}"),
        path: format!("/fixture/{number}.txt"),
        name: format!("{number}.txt"),
        kind: ReaderDocumentKind::Text,
        size_bytes: 12,
        source_modified_ms: Some(1),
        word_count: 2,
        page_count: 1,
        extraction_engine: "fixture".into(),
        thumbnail_data_url: None,
        text: format!("Document {number}"),
        pages: vec![],
        sections: vec![ReaderDocumentSection {
            index: 0,
            title: "Chapter".into(),
            text: format!("Document {number}"),
        }],
    }
}

fn save(repository: &Repository, number: usize) -> ReaderDocument {
    let document = document(number);
    let ticket = repository.begin(&document.id).unwrap();
    repository.save(&ticket, &document).unwrap();
    document
}

fn wait_for_cleanup(mut finished: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !finished() {
        assert!(
            std::time::Instant::now() < deadline,
            "background cleanup did not finish"
        );
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn construction_and_request_tickets_do_no_io_and_invalid_ids_never_escape() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("unopened");
    let repository = std::sync::Arc::new(Repository::new(root.clone()));
    let _ticket = repository.begin("0123456789abcdef").unwrap();
    assert!(!root.exists());
    for id in [
        "",
        "../other",
        "/absolute",
        "not-hex",
        "01234567890123456789012345678901234",
    ] {
        assert!(repository.begin(id).is_err());
        assert!(repository.document(id).is_err());
        assert!(repository.remove(id).is_err());
    }
    assert!(!root.exists());
}

#[tokio::test]
async fn cancellation_while_waiting_for_repository_control_never_supersedes_the_active_request() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("not-initialized");
    let repository = Arc::new(Repository::new(root.clone()));
    let active = repository.admit_read("abc").await.unwrap();
    let control = repository.state.lock().await;
    let flag = Arc::new(AtomicBool::new(false));
    let waiter = {
        let (repository, flag) = (repository.clone(), flag.clone());
        tokio::spawn(async move { repository.admit_read_with_flag("abc", flag).await })
    };
    tokio::task::yield_now().await;
    flag.store(true, Ordering::Release);
    drop(control);
    assert!(waiter.await.unwrap().is_err());
    active.check().unwrap();
    assert!(!root.exists());
}

#[test]
fn atomic_document_and_metadata_survive_restart_and_delete_converges_to_empty() {
    let dir = tempdir().unwrap();
    let repository = std::sync::Arc::new(Repository::new(dir.path().into()));
    let document = save(&repository, 1);
    assert_eq!(
        repository.list().unwrap()[0].word_count,
        document.word_count
    );
    drop(repository);
    let restarted = std::sync::Arc::new(Repository::new(dir.path().into()));
    assert_eq!(
        restarted
            .document(&document.id)
            .unwrap()
            .unwrap()
            .document
            .text,
        document.text
    );
    restarted.remove(&document.id).unwrap();
    drop(restarted);
    let restarted = std::sync::Arc::new(Repository::new(dir.path().into()));
    assert!(restarted.list().unwrap().is_empty());
    assert!(restarted.document(&document.id).unwrap().is_none());
}

#[test]
fn failed_transaction_rolls_back_both_document_and_metadata_and_retry_works() {
    let dir = tempdir().unwrap();
    let repository = std::sync::Arc::new(Repository::new(dir.path().into()));
    let original = save(&repository, 1);
    repository.state.blocking_lock().connection.as_ref().unwrap().execute_batch("CREATE TRIGGER reject_update BEFORE UPDATE ON reader_documents BEGIN SELECT RAISE(ABORT, 'controlled disk transaction failure'); END;").unwrap();
    let mut changed = original.clone();
    changed.text = "Replacement".into();
    changed.word_count = 99;
    let ticket = repository.begin(&changed.id).unwrap();
    assert!(repository
        .save(&ticket, &changed)
        .unwrap_err()
        .contains("controlled disk"));
    assert_eq!(
        repository.list().unwrap()[0].word_count,
        original.word_count
    );
    assert_eq!(
        repository
            .document(&original.id)
            .unwrap()
            .unwrap()
            .document
            .text,
        original.text
    );
    repository
        .state
        .blocking_lock()
        .connection
        .as_ref()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_update")
        .unwrap();
    repository.save(&ticket, &changed).unwrap();
    assert_eq!(repository.list().unwrap()[0].word_count, 99);
    assert_eq!(
        repository
            .document(&original.id)
            .unwrap()
            .unwrap()
            .document
            .text,
        "Replacement"
    );
}

#[test]
fn concurrent_imports_do_not_lose_rows_or_mix_payload_and_metadata() {
    let dir = tempdir().unwrap();
    let repository = Arc::new(Repository::new(dir.path().into()));
    thread::scope(|scope| {
        for worker in 0..8 {
            let repository = repository.clone();
            scope.spawn(move || {
                for item in 0..16 {
                    save(&repository, worker * 16 + item);
                }
            });
        }
    });
    let rows = repository.list().unwrap();
    assert_eq!(rows.len(), 128);
    for row in rows {
        let payload = repository.document(&row.id).unwrap().unwrap().document;
        assert_eq!(row.path, payload.path);
        assert_eq!(row.word_count, payload.word_count);
    }
}

#[test]
fn one_retention_rule_and_native_cached_open_recency_survive_restart() {
    let dir = tempdir().unwrap();
    let repository = std::sync::Arc::new(Repository::new(dir.path().into()));
    for number in 0..MAX_DOCUMENTS {
        save(&repository, number);
    }
    let ticket = repository.begin(&document(0).id).unwrap();
    repository.touch(&ticket).unwrap();
    save(&repository, MAX_DOCUMENTS);
    assert_eq!(repository.list().unwrap().len(), MAX_DOCUMENTS);
    assert!(repository.document(&document(0).id).unwrap().is_some());
    assert!(repository.document(&document(1).id).unwrap().is_none());
    drop(repository);
    let repository = std::sync::Arc::new(Repository::new(dir.path().into()));
    assert_eq!(repository.list().unwrap()[0].id, document(MAX_DOCUMENTS).id);
    assert_eq!(repository.list().unwrap()[1].id, document(0).id);
}

#[test]
fn deletion_or_newer_open_cancels_pending_import_without_blocking_another_document() {
    let dir = tempdir().unwrap();
    let repository = std::sync::Arc::new(Repository::new(dir.path().into()));
    let first = document(1);
    let pending = repository.begin(&first.id).unwrap();
    save(&repository, 2);
    let removal = repository.claim_removal(&first.id).unwrap();
    assert!(repository
        .save(&pending, &first)
        .unwrap_err()
        .contains("superseded"));
    drop(pending);
    removal.finish().unwrap();
    let older = repository.begin(&first.id).unwrap();
    let newer = repository.begin(&first.id).unwrap();
    assert!(repository.cached(&older).is_err());
    assert!(repository.save(&older, &first).is_err());
    repository.save(&newer, &first).unwrap();
    assert_eq!(repository.list().unwrap().len(), 2);
}

#[test]
fn failed_audio_cleanup_preserves_the_row_and_document_for_retry_and_restart() {
    let dir = tempdir().unwrap();
    let repository = std::sync::Arc::new(Repository::new(dir.path().into()));
    let document = save(&repository, 1);
    fs::remove_dir_all(dir.path().join("audio-cache")).unwrap();
    fs::write(dir.path().join("audio-cache"), "controlled non-directory").unwrap();
    assert!(repository.remove(&document.id).is_err());
    assert_eq!(repository.list().unwrap().len(), 1);
    drop(repository);
    let repository = std::sync::Arc::new(Repository::new(dir.path().into()));
    assert_eq!(
        repository
            .document(&document.id)
            .unwrap()
            .unwrap()
            .document
            .text,
        document.text
    );
    fs::remove_file(dir.path().join("audio-cache")).unwrap();
    repository.remove(&document.id).unwrap();
    assert!(repository.list().unwrap().is_empty());
}

#[test]
fn failed_delete_commit_leaves_the_document_usable_and_retryable() {
    let dir = tempdir().unwrap();
    let repository = std::sync::Arc::new(Repository::new(dir.path().into()));
    let document = save(&repository, 1);
    let audio = dir.path().join("audio-cache").join(&document.id);
    fs::create_dir_all(&audio).unwrap();
    fs::write(audio.join("clip.wav"), "disposable").unwrap();
    repository.state.blocking_lock().connection.as_ref().unwrap().execute_batch("CREATE TRIGGER reject_delete BEFORE DELETE ON reader_documents BEGIN SELECT RAISE(ABORT, 'controlled delete failure'); END;").unwrap();
    assert!(repository.remove(&document.id).is_err());
    assert!(audio.is_dir());
    assert!(!audio.join("clip.wav").exists());
    assert!(repository.document(&document.id).unwrap().is_some());
    assert_eq!(repository.list().unwrap().len(), 1);
    repository
        .state
        .blocking_lock()
        .connection
        .as_ref()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_delete")
        .unwrap();
    repository.remove(&document.id).unwrap();
    assert!(repository.list().unwrap().is_empty());
}

fn native_archive(repository: &Repository) {
    let document = save(repository, 1);
    let metadata = repository.list().unwrap();
    let cache = repository.document(&document.id).unwrap().unwrap();
    // Publish an old archive fixture only after the live reconciler has drained.
    repository
        .shutdown_and_drain(Duration::from_secs(3))
        .unwrap();
    fs::create_dir_all(repository.root.join("documents")).unwrap();
    fs::write(
        repository.root.join("library.json"),
        serde_json::to_vec(&serde_json::json!({"documents": metadata})).unwrap(),
    )
    .unwrap();
    fs::write(
        repository
            .root
            .join("documents")
            .join(format!("{}.json", document.id)),
        serde_json::to_vec(&cache).unwrap(),
    )
    .unwrap();
}

#[test]
fn existing_native_archive_bootstraps_once_and_retired_files_cannot_resurrect_rows() {
    let source = tempdir().unwrap();
    let repository = std::sync::Arc::new(Repository::new(source.path().into()));
    native_archive(&repository);
    let target = tempdir().unwrap();
    fs::create_dir_all(target.path().join("documents")).unwrap();
    fs::copy(
        source.path().join("library.json"),
        target.path().join("library.json"),
    )
    .unwrap();
    let payload = format!("{}.json", document(1).id);
    fs::copy(
        source.path().join("documents").join(&payload),
        target.path().join("documents").join(&payload),
    )
    .unwrap();
    fs::write(target.path().join("documents/unrelated.txt"), "keep").unwrap();
    let imported = std::sync::Arc::new(Repository::new(target.path().into()));
    assert_eq!(imported.list().unwrap().len(), 1);
    assert_eq!(
        imported
            .document(&document(1).id)
            .unwrap()
            .unwrap()
            .document
            .text,
        document(1).text
    );
    wait_for_cleanup(|| {
        !target.path().join("library.json").exists()
            && !target.path().join("documents").join(&payload).exists()
    });
    assert!(!target.path().join("library.json").exists());
    assert!(!target.path().join("documents").join(&payload).exists());
    assert!(target.path().join("documents/unrelated.txt").exists());
    imported.remove(&document(1).id).unwrap();
    drop(imported);
    // An old leftover/restore cannot become a second authoritative library.
    fs::copy(
        source.path().join("library.json"),
        target.path().join("library.json"),
    )
    .unwrap();
    assert!(std::sync::Arc::new(Repository::new(target.path().into()))
        .list()
        .unwrap()
        .is_empty());
}

#[test]
fn corrupt_native_index_never_becomes_an_empty_success_or_gets_overwritten() {
    let dir = tempdir().unwrap();
    let bytes = b"{broken native archive";
    fs::write(dir.path().join("library.json"), bytes).unwrap();
    let repository = std::sync::Arc::new(Repository::new(dir.path().into()));
    assert!(repository.list().is_err());
    let ticket = repository.begin(&document(1).id).unwrap();
    assert!(repository.save(&ticket, &document(1)).is_err());
    assert_eq!(fs::read(dir.path().join("library.json")).unwrap(), bytes);
    fs::write(dir.path().join("library.json"), b"{\"unexpected\":[]}").unwrap();
    assert!(repository.list().is_err());
    fs::write(dir.path().join("library.json"), b"{\"documents\":[]}").unwrap();
    assert!(repository.list().unwrap().is_empty());
    repository.save(&ticket, &document(1)).unwrap();
}

#[test]
fn corrupt_database_is_reported_and_never_rebuilt_from_inert_native_files() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join(DATABASE), "controlled invalid database").unwrap();
    fs::write(dir.path().join("library.json"), "{\"documents\":[]}").unwrap();
    let repository = std::sync::Arc::new(Repository::new(dir.path().into()));
    assert!(repository.list().is_err());
    assert_eq!(
        fs::read_to_string(dir.path().join(DATABASE)).unwrap(),
        "controlled invalid database"
    );
    assert!(dir.path().join("library.json").exists());
}

#[test]
fn document_removal_scope_keeps_other_library_work_independent_and_releases_on_error() {
    let dir = tempdir().unwrap();
    let repository = std::sync::Arc::new(Repository::new(dir.path().into()));
    let book = save(&repository, 1);
    let pending = repository.begin(&book.id).unwrap();
    let removal = repository.claim_removal(&book.id).unwrap();
    assert!(repository.cached(&pending).is_err());
    assert!(repository.begin(&book.id).is_err());
    assert!(repository.document(&book.id).is_err());
    assert!(repository.remove(&book.id).is_err());
    // The per-document cleanup lease does not retain the repository mutex.
    save(&repository, 2);
    assert_eq!(repository.list().unwrap().len(), 2);
    drop(removal); // includes a failed filesystem/transaction exit.
    drop(pending);
    assert!(repository.document(&book.id).unwrap().is_some());
    repository.remove(&book.id).unwrap();
    assert_eq!(repository.list().unwrap()[0].id, document(2).id);
}

#[test]
fn retention_cannot_evict_pending_removals_or_silently_drop_a_new_import() {
    let dir = tempdir().unwrap();
    let repository = std::sync::Arc::new(Repository::new(dir.path().into()));
    for number in 0..MAX_DOCUMENTS {
        save(&repository, number);
    }
    let removals: Vec<_> = (0..MAX_DOCUMENTS)
        .map(|number| repository.claim_removal(&document(number).id).unwrap())
        .collect();
    let newest = document(MAX_DOCUMENTS);
    let ticket = repository.begin(&newest.id).unwrap();
    assert!(repository
        .save(&ticket, &newest)
        .unwrap_err()
        .contains("removals are in progress"));
    assert_eq!(repository.list().unwrap().len(), MAX_DOCUMENTS);
    assert!(repository.document(&newest.id).unwrap().is_none());
    drop(removals);
    repository.save(&ticket, &newest).unwrap();
    assert_eq!(repository.list().unwrap()[0].id, newest.id);
}

#[test]
#[ignore = "component timing with filesystem/SQLite; explicit opt-in, no inference claim"]
fn reader_repository_control_timing() {
    use std::time::Instant;
    let dir = tempdir().unwrap();
    let repository = Arc::new(Repository::new(dir.path().into()));
    for number in 0..MAX_DOCUMENTS {
        save(&repository, number);
    }
    let mut book = document(999);
    book.text = "Reader word. ".repeat(4000);
    let ticket = repository.begin(&book.id).unwrap();
    repository.save(&ticket, &book).unwrap();
    let before_path = dir.path().join("source-before-cache.json");
    fs::write(
        &before_path,
        serde_json::to_vec_pretty(&repository.cached(&ticket).unwrap().unwrap()).unwrap(),
    )
    .unwrap();
    let measure = |mode: usize| {
        let mut samples = Vec::new();
        for _ in 0..200 {
            let start = Instant::now();
            if mode == 0 {
                let document: ReaderDocumentCacheEnvelope =
                    serde_json::from_slice(&fs::read(&before_path).unwrap()).unwrap();
                std::hint::black_box(document);
            } else {
                std::hint::black_box(repository.cached(&ticket).unwrap());
                if mode == 2 {
                    repository.touch(&ticket).unwrap();
                }
            }
            samples.push(start.elapsed().as_nanos());
        }
        samples.sort();
        (samples[100], samples[190])
    };
    let before = measure(0);
    let read = measure(1);
    let open = measure(2);
    let running = Arc::new(AtomicBool::new(true));
    let load = {
        let repository = repository.clone();
        let running = running.clone();
        thread::spawn(move || {
            while running.load(Ordering::Acquire) {
                std::hint::black_box(repository.list().unwrap());
                thread::yield_now();
            }
        })
    };
    let concurrent = measure(2);
    running.store(false, Ordering::Release);
    load.join().unwrap();
    eprintln!("reader_repository_control_ns samples=200_each retained_rows=200 payload_text_chars={} before_file_cache_p50={} before_file_cache_p95={} sqlite_cache_p50={} sqlite_cache_p95={} sqlite_cache_plus_durable_recency_p50={} sqlite_cache_plus_durable_recency_p95={} concurrent_library_list_open_p50={} concurrent_library_list_open_p95={}; explicit Reader control only, no recording/inference/output or installed-app measurement", book.text.len(), before.0,before.1,read.0,read.1,open.0,open.1,concurrent.0,concurrent.1);
}

#[cfg(unix)]
#[test]
fn removal_rejects_a_linked_cache_directory_and_unlinks_leaf_aliases_without_following() {
    use std::os::unix::fs::symlink;
    let dir = tempdir().unwrap();
    let outside = tempdir().unwrap();
    let repository = std::sync::Arc::new(Repository::new(dir.path().into()));
    let book = save(&repository, 1);
    let protected = outside.path().join(&book.id);
    fs::create_dir(&protected).unwrap();
    fs::write(protected.join("keep.txt"), "unrelated data").unwrap();
    let audio = dir.path().join("audio-cache");
    fs::remove_dir_all(&audio).unwrap();
    symlink(outside.path(), &audio).unwrap();
    assert!(repository
        .remove(&book.id)
        .unwrap_err()
        .contains("symbolic link"));
    assert_eq!(
        fs::read_to_string(protected.join("keep.txt")).unwrap(),
        "unrelated data"
    );
    assert_eq!(repository.list().unwrap().len(), 1);
    fs::remove_file(&audio).unwrap();
    fs::create_dir(&audio).unwrap();
    symlink(&protected, audio.join(&book.id)).unwrap();
    repository.remove(&book.id).unwrap();
    assert!(repository.list().unwrap().is_empty());
    assert!(!audio.join(&book.id).exists());
    assert_eq!(
        fs::read_to_string(protected.join("keep.txt")).unwrap(),
        "unrelated data"
    );
}

#[cfg(unix)]
#[test]
fn native_bootstrap_never_deletes_payloads_through_a_linked_retired_directory() {
    use std::os::unix::fs::symlink;
    let outside = tempdir().unwrap();
    let source = std::sync::Arc::new(Repository::new(outside.path().into()));
    native_archive(&source);
    let dir = tempdir().unwrap();
    fs::copy(
        outside.path().join("library.json"),
        dir.path().join("library.json"),
    )
    .unwrap();
    symlink(
        outside.path().join("documents"),
        dir.path().join("documents"),
    )
    .unwrap();
    let repository = std::sync::Arc::new(Repository::new(dir.path().into()));
    assert_eq!(repository.list().unwrap().len(), 1);
    assert_eq!(
        repository
            .document(&document(1).id)
            .unwrap()
            .unwrap()
            .document
            .text,
        document(1).text
    );
    assert!(outside
        .path()
        .join("documents")
        .join(format!("{}.json", document(1).id))
        .is_file());
    wait_for_cleanup(|| !dir.path().join("library.json").exists());
    assert!(!dir.path().join("library.json").exists());
}

#[test]
fn real_async_admission_has_no_filesystem_work_and_abandoned_scopes_release() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("not-initialized");
    let repository = Arc::new(Repository::new(root.clone()));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let read = repository.admit_read(&document(1).id).await.unwrap();
        let removal = repository.admit_removal(&document(1).id).await.unwrap();
        assert!(read.check().is_err());
        assert!(repository.admit_read(&document(1).id).await.is_err());
        drop(removal); // Aborted before submission; no transaction ran.
        assert!(repository.admit_read(&document(1).id).await.is_ok());
    });
    assert!(!root.exists());
}

#[test]
fn queued_read_cannot_resurrect_a_deletion_even_when_the_delete_waiter_is_abandoned() {
    use std::sync::mpsc;
    use std::time::Duration;
    for abandoned in [false, true] {
        let dir = tempdir().unwrap();
        let repository = Arc::new(Repository::new(dir.path().into()));
        let book = save(&repository, 1);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (entered, started) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let blocker = runtime.spawn_blocking(move || {
            entered.send(()).unwrap();
            released.recv_timeout(Duration::from_secs(5)).unwrap();
        });
        started.recv_timeout(Duration::from_secs(2)).unwrap();
        runtime.block_on(async {
            // Exactly the production ordering: admit, then queue the worker.
            let ticket = repository.admit_read(&book.id).await.unwrap();
            let old = {
                let repository = repository.clone();
                let book = book.clone();
                tokio::task::spawn_blocking(move || {
                    ticket.check()?;
                    repository.save(&ticket, &book)
                })
            };
            let removal = repository.admit_removal(&book.id).await.unwrap();
            let (completed, completion) = mpsc::channel();
            let mut delete = Some(tokio::task::spawn_blocking(move || {
                let result = removal.finish();
                completed.send(result.clone()).unwrap();
                result
            }));
            if abandoned {
                drop(delete.take());
            } else {
                assert!(!delete.as_ref().unwrap().is_finished());
            }
            assert!(repository.admit_read(&book.id).await.is_err());
            release.send(()).unwrap();
            assert!(old.await.unwrap().unwrap_err().contains("superseded"));
            if let Some(delete) = delete {
                delete.await.unwrap().unwrap();
            }
            completion
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .unwrap();
            blocker.await.unwrap();
            assert!(repository.admit_read(&book.id).await.is_ok());
        });
        assert!(repository.list().unwrap().is_empty());
        assert!(repository.document(&book.id).unwrap().is_none());
    }
}
