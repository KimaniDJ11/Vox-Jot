use super::*;

#[tokio::test]
async fn cancelled_page_never_dispatches_and_late_success_cannot_publish() {
    assert!(run_owned::<()>(Arc::new(AtomicBool::new(true)), || panic!(
        "cancelled page dispatched"
    ))
    .await
    .is_err());
    let flag = Arc::new(AtomicBool::new(false));
    let worker = flag.clone();
    assert!(run_owned(flag, move || {
        worker.store(true, Ordering::Release);
        Ok("late page")
    })
    .await
    .is_err());
    assert_eq!(
        run_owned(Arc::new(AtomicBool::new(false)), || Ok("current page"))
            .await
            .unwrap(),
        "current page"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropped_page_waiter_cancels_without_releasing_the_actual_worker_resource() {
    let flag = Arc::new(AtomicBool::new(false));
    let resource = Arc::new(());
    let weak = Arc::downgrade(&resource);
    let (started, observed) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let task = tokio::spawn(run_owned(flag.clone(), move || {
        let _resource = resource;
        started.send(()).unwrap();
        wait.recv().unwrap();
        Ok(())
    }));
    observed.await.unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(flag.load(Ordering::Acquire));
    assert!(weak.upgrade().is_some());
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while weak.upgrade().is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropped_page_waiter_stops_real_helper_and_keeps_document_through_actual_drain() {
    let (root, repository, document) = tokio::task::spawn_blocking(|| {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("book.txt");
        fs::write(&source, "Reader page process ownership.").unwrap();
        let repository = Arc::new(Repository::new(root.path().join("library")));
        let ticket = repository.begin(&reader_document_id(&source)).unwrap();
        read_reader_document_blocking(
            source.to_str().unwrap(),
            None,
            None,
            Some((&repository, &ticket)),
        )
        .unwrap();
        let document = ticket.handle().unwrap();
        (root, repository, document)
    })
    .await
    .unwrap();
    let visits = ReaderVisits::default();
    let visit = visits.reserve("main").unwrap();
    visits
        .admit_open("main", &visit)
        .unwrap()
        .publish(document.clone())
        .unwrap();
    let flag = Arc::new(AtomicBool::new(false));
    let claim = visits
        .admit(
            &repository,
            "main",
            &ReaderWorkIntent {
                visit,
                kind: ReaderWorkKind::Page(0),
                revision: 1,
                audio_revision: 0,
            },
            ReaderWorkKind::Page(0),
            &document,
            flag.clone(),
        )
        .unwrap();
    let weak = Arc::downgrade(&claim);
    let marker = root.path().join("helper-started");
    let marker_worker = marker.clone();
    let worker_flag = flag.clone();
    let (reaped, observed_reap) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let task = tokio::spawn(run_owned(flag.clone(), move || {
        let _document = claim;
        let mut command = Command::new("/bin/sh");
        command
            .arg("-c")
            .arg("printf started > \"$1\"; sleep 60 & wait")
            .arg("reader-page-test")
            .arg(marker_worker);
        let result =
            run_reader_subprocess_capped(command, Duration::from_secs(15), 1024, &worker_flag)
                .map(|_| ())
                .map_err(|e| e.to_string());
        reaped.send(()).unwrap();
        wait.recv().unwrap();
        result
    }));
    tokio::time::timeout(Duration::from_secs(3), async {
        while !marker.exists() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    tokio::time::timeout(Duration::from_secs(3), observed_reap)
        .await
        .unwrap()
        .unwrap();
    assert!(weak.upgrade().is_some());
    assert!(flag.load(Ordering::Acquire));
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while weak.upgrade().is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[test]
fn page_identity_mismatch_is_rejected_after_actual_helper_execution() {
    let python = fixture_reader_python().expect("Python fixture for native helper test");
    let root = tempfile::tempdir().unwrap();
    let helper = root.path().join("page.py");
    fs::write(&helper, "print('{\"index\":1,\"width\":10,\"height\":20,\"scale\":2,\"image\":{\"mime_type\":\"image/png\",\"base64\":\"fixture\"},\"words\":[]}')").unwrap();
    let error = render_reader_page_blocking(
        Python::Fixture(&python),
        &helper,
        root.path(),
        0,
        2.0,
        &AtomicBool::new(false),
    )
    .unwrap_err();
    assert!(error.contains("different page"));
}

#[test]
fn changed_or_missing_original_cannot_render_as_the_cached_document_generation() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("book.txt");
    fs::write(&path, "Original document.").unwrap();
    let document = read_reader_document_blocking(path.to_str().unwrap(), None, None, None).unwrap();
    let envelope = ReaderDocumentCacheEnvelope {
        source_path: document.path.clone(),
        source_size: document.size_bytes,
        source_modified_ms: document.source_modified_ms,
        cached_at_ms: 0,
        document,
    };
    assert_eq!(matching_source(&envelope).unwrap(), path);
    fs::write(&path, "A different document with a different length.").unwrap();
    assert!(matching_source(&envelope).unwrap_err().contains("changed"));
    fs::write(&path, "Original document.").unwrap();
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_times(
            std::fs::FileTimes::new().set_modified(SystemTime::now() + Duration::from_secs(2)),
        )
        .unwrap();
    assert!(matching_source(&envelope).unwrap_err().contains("changed"));
    fs::remove_file(path).unwrap();
    assert!(matching_source(&envelope)
        .unwrap_err()
        .contains("no longer available"));
}
