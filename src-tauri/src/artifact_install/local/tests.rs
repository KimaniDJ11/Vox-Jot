use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
fn options(source: &Path, target: &Path) -> LocalInstall {
    LocalInstall {
        domain: "ocr-fixture".into(),
        id: "fixture".into(),
        source: source.into(),
        target: target.into(),
        replace_existing: true,
        cancel: Arc::new(AtomicBool::new(false)),
        progress: None,
    }
}
fn source(root: &Path, bytes: &[u8]) {
    fs::create_dir_all(root).unwrap();
    fs::write(root.join("config.json"), b"{}").unwrap();
    fs::write(root.join("weights.safetensors"), bytes).unwrap();
}
#[test]
fn local_snapshot_is_atomic_independent_and_has_explicit_per_file_provenance() {
    let temp = tempfile::tempdir().unwrap();
    let src = temp.path().join("source");
    let dst = temp.path().join("installed");
    source(&src, b"old snapshot");
    fs::write(src.join("._weights"), b"metadata").unwrap();
    fs::create_dir(src.join("__MACOSX")).unwrap();
    fs::write(src.join("__MACOSX/a"), b"metadata").unwrap();
    fs::create_dir(src.join(".cache")).unwrap();
    fs::write(src.join(".cache/a"), b"cache").unwrap();
    let receipt = import_directory(options(&src, &dst), |_| Ok(()), || Ok(())).unwrap();
    assert!(receipt.sources.is_empty());
    assert_eq!(receipt.files, 2);
    let origin = receipt.local_import.unwrap();
    assert_eq!(origin.source_dir, src.canonicalize().unwrap());
    assert_eq!(origin.files.len(), 2);
    assert!(origin.files.iter().all(|f| f.sha256.len() == 64));
    assert!(!fs::symlink_metadata(&dst).unwrap().file_type().is_symlink());
    assert!(!dst.join("__MACOSX").exists());
    fs::write(src.join("weights.safetensors"), b"changed user folder").unwrap();
    assert_eq!(
        fs::read(dst.join("weights.safetensors")).unwrap(),
        b"old snapshot"
    );
    assert!(super::super::read_receipt(&dst)
        .unwrap()
        .local_import
        .is_some());
}
#[test]
fn failed_validation_cancelled_copy_and_denied_commit_preserve_prior_and_allow_retry() {
    let temp = tempfile::tempdir().unwrap();
    let src = temp.path().join("source");
    let dst = temp.path().join("installed");
    source(&src, b"old");
    import_directory(options(&src, &dst), |_| Ok(()), || Ok(())).unwrap();
    let generation = super::super::read_receipt(&dst).unwrap().generation;
    source(&src, b"replacement");
    assert!(import_directory(
        options(&src, &dst),
        |_| Err("format invalid".into()),
        || Ok(())
    )
    .is_err());
    let mut cancelled = options(&src, &dst);
    let cancel = cancelled.cancel.clone();
    cancelled.progress = Some(Arc::new(move |_| cancel.store(true, Ordering::Release)));
    assert!(import_directory(cancelled, |_| Ok(()), || Ok(()))
        .unwrap_err()
        .contains("cancelled"));
    assert!(import_directory(
        options(&src, &dst),
        |_| Ok(()),
        || Err::<(), _>("model in use".into())
    )
    .is_err());
    assert_eq!(
        super::super::read_receipt(&dst).unwrap().generation,
        generation
    );
    import_directory(options(&src, &dst), |_| Ok(()), || Ok(())).unwrap();
    assert_eq!(
        fs::read(dst.join("weights.safetensors")).unwrap(),
        b"replacement"
    );
}
#[test]
fn changed_source_invalid_manifest_and_source_destination_overlap_do_not_activate() {
    let temp = tempfile::tempdir().unwrap();
    let src = temp.path().join("source");
    let dst = temp.path().join("installed");
    source(&src, b"before");
    let mut opts = options(&src, &dst);
    let changed = src.join("weights.safetensors");
    opts.progress = Some(Arc::new(move |_| {
        fs::write(&changed, b"mutated while copying").unwrap();
    }));
    assert!(import_directory(opts, |_| Ok(()), || Ok(())).is_err());
    assert!(!dst.exists());
    assert!(import_directory(options(temp.path(), &dst), |_| Ok(()), || Ok(())).is_err());
    source(&src, b"okay");
    let receipt = import_directory(options(&src, &dst), |_| Ok(()), || Ok(())).unwrap();
    let tx = DirectoryInstall::begin(&dst, "fixture", None).unwrap();
    source(tx.stage(), b"tampered");
    let mut provenance = receipt.local_import.unwrap();
    provenance.files[0].sha256 = "0".repeat(64);
    assert!(tx
        .activate_import(provenance, |_| Ok(()), || Ok(()))
        .is_err());
    assert_eq!(fs::read(dst.join("weights.safetensors")).unwrap(), b"okay");
}
#[test]
fn same_directory_import_copies_before_replacing_and_never_copies_old_receipt() {
    let temp = tempfile::tempdir().unwrap();
    let src = temp.path().join("source");
    let dst = temp.path().join("installed");
    source(&src, b"original");
    import_directory(options(&src, &dst), |_| Ok(()), || Ok(())).unwrap();
    import_directory(options(&dst, &dst), |_| Ok(()), || Ok(())).unwrap();
    assert_eq!(
        fs::read(dst.join("weights.safetensors")).unwrap(),
        b"original"
    );
    assert_eq!(super::super::read_receipt(&dst).unwrap().files, 2);
}
#[cfg(unix)]
#[test]
fn confined_and_real_hf_snapshot_links_materialize_but_escapes_cycles_and_special_files_fail() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let cache = temp.path().join("cache");
    let src = cache.join("snapshots").join("a".repeat(40));
    let dst = temp.path().join("installed");
    source(&src, b"weights");
    fs::create_dir_all(cache.join("blobs")).unwrap();
    let blob = cache.join("blobs").join("b".repeat(64));
    fs::write(&blob, b"external cache blob").unwrap();
    symlink(
        format!("../../blobs/{}", "b".repeat(64)),
        src.join("tokenizer.json"),
    )
    .unwrap();
    symlink("weights.safetensors", src.join("alias.safetensors")).unwrap();
    import_directory(options(&src, &dst), |_| Ok(()), || Ok(())).unwrap();
    assert_eq!(
        fs::read(dst.join("tokenizer.json")).unwrap(),
        b"external cache blob"
    );
    assert!(!fs::symlink_metadata(dst.join("alias.safetensors"))
        .unwrap()
        .file_type()
        .is_symlink());
    symlink(temp.path(), src.join("escape")).unwrap();
    assert!(import_directory(options(&src, &dst), |_| Ok(()), || Ok(())).is_err());
    fs::remove_file(src.join("escape")).unwrap();
    symlink("cycle", src.join("cycle")).unwrap();
    assert!(import_directory(options(&src, &dst), |_| Ok(()), || Ok(())).is_err());
    fs::remove_file(src.join("cycle")).unwrap();
    use std::ffi::CString;
    let fifo = CString::new(src.join("fifo").as_os_str().as_encoded_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    assert!(import_directory(options(&src, &dst), |_| Ok(()), || Ok(())).is_err());
}
#[cfg(not(windows))]
#[test]
fn case_colliding_paths_are_rejected_before_destination_mutation() {
    let temp = tempfile::tempdir().unwrap();
    let src = temp.path().join("source");
    let dst = temp.path().join("installed");
    source(&src, b"weights");
    fs::write(src.join("Config.json"), b"{}").unwrap();
    // Case-insensitive volumes represent these as one file; exercise collision
    // rejection only when the filesystem can represent both names.
    if fs::read_dir(&src).unwrap().count() == 3 {
        assert!(import_directory(options(&src, &dst), |_| Ok(()), || Ok(())).is_err());
        assert!(!dst.exists());
    }
}

#[test]
fn unconfirmed_existing_install_never_enters_copy_or_removes_the_prior_generation() {
    let temp = tempfile::tempdir().unwrap();
    let src = temp.path().join("source");
    let dst = temp.path().join("installed");
    source(&src, b"prior");
    import_directory(options(&src, &dst), |_| Ok(()), || Ok(())).unwrap();
    let prior = super::super::read_receipt(&dst).unwrap().generation;
    source(&src, b"replacement");
    let mut request = options(&src, &dst);
    request.replace_existing = false;
    request.progress = Some(Arc::new(|_| {
        panic!("An unconfirmed replacement must not start copying.")
    }));
    assert!(import_directory(request, |_| Ok(()), || Ok(()))
        .unwrap_err()
        .contains("confirm"));
    assert_eq!(super::super::read_receipt(&dst).unwrap().generation, prior);
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn abandoned_import_waiter_retains_native_admission_until_actual_copy_worker_drains() {
    use std::sync::{mpsc, Barrier};
    let temp = tempfile::tempdir().unwrap();
    let src = temp.path().join("source");
    let dst = temp.path().join("installed");
    source(&src, b"prior");
    import_directory(options(&src, &dst), |_| Ok(()), || Ok(())).unwrap();
    let prior = super::super::read_receipt(&dst).unwrap().generation;
    source(&src, &vec![9; 1024 * 1024]);
    let id = uuid::Uuid::new_v4().to_string();
    let job = crate::artifact_download::begin_download_job("ocr-import-drain-test", &id).unwrap();
    let flag = job.flag();
    let mut request = options(&src, &dst);
    request.cancel = flag.clone();
    let barrier = Arc::new(Barrier::new(2));
    let blocked = barrier.clone();
    let (tx, rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let once = AtomicBool::new(false);
    request.progress = Some(Arc::new(move |_| {
        if !once.swap(true, Ordering::SeqCst) {
            tx.send(()).unwrap();
            blocked.wait();
        }
    }));
    let worker = crate::artifact_download::spawn_preparation(Some(flag.clone()), move || {
        let result = import_directory(request, |_| Ok(()), || Ok(()));
        let _ = done_tx.send(result);
    });
    let waiting = tokio::spawn(async move {
        let _job = job;
        let _ = worker.await;
    });
    tokio::task::spawn_blocking(move || {
        rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap()
    })
    .await
    .unwrap();
    waiting.abort();
    let _ = waiting.await;
    assert!(flag.load(Ordering::Acquire));
    assert!(crate::artifact_download::begin_download_job("ocr-import-drain-test", &id).is_err());
    let peer = crate::artifact_download::begin_download_job(
        "ocr-import-drain-test",
        &format!("{id}-peer"),
    )
    .unwrap();
    drop(peer);
    barrier.wait();
    let result = tokio::task::spawn_blocking(move || {
        done_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap()
    })
    .await
    .unwrap();
    assert!(result.unwrap_err().contains("cancelled"));
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while crate::artifact_download::active_download_jobs("ocr-import-drain-test").contains(&id)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(super::super::read_receipt(&dst).unwrap().generation, prior);
}
