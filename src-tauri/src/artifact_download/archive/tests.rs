use super::*;
use std::{fs, sync::atomic::Ordering, time::Duration};

fn fixture(root: &Path) -> (PathBuf, VerifiedSource) {
    use sha2::{Digest, Sha256};
    let path = root.join("payload.tar.gz");
    let file = fs::File::create(&path).unwrap();
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
        file,
        flate2::Compression::default(),
    ));
    let mut header = tar::Header::new_gnu();
    header.set_size(2);
    header.set_mode(0o644);
    header.set_cksum();
    tar.append_data(&mut header, "config.json", &b"{}"[..])
        .unwrap();
    tar.into_inner().unwrap().finish().unwrap();
    let bytes = fs::read(&path).unwrap();
    let source = VerifiedSource::new(
        "https://publisher.test/payload.tar.gz".into(),
        hex::encode(Sha256::digest(&bytes)),
        bytes.len() as u64,
    )
    .unwrap();
    (path, source)
}

fn options(root: &Path) -> ArchiveInstall {
    let (local, source) = fixture(root);
    let target = root.join("installed");
    fs::create_dir(&target).unwrap();
    fs::write(target.join("prior"), "working").unwrap();
    ArchiveInstall {
        domain: "runtime-test".into(),
        id: "runtime-fixture".into(),
        target,
        downloads: root.join("downloads"),
        source,
        checksum: None,
        local_archive: Some(local),
        token: None,
        cancel: None,
        progress: None,
        contents: Contents::RegularFiles,
    }
}

#[tokio::test]
async fn bundled_archive_publishes_receipt_before_complete_and_late_cancel_is_committed() {
    let root = tempfile::tempdir().unwrap();
    let mut options = options(root.path());
    let target = options.target.clone();
    let event_target = target.clone();
    let flag = Arc::new(AtomicBool::new(false));
    let event_flag = flag.clone();
    options.cancel = Some(flag.clone());
    options.progress = Some(Arc::new(move |p| {
        if p.phase == "complete" {
            assert!(crate::artifact_install::read_receipt(&event_target).is_some());
            assert_eq!(fs::read(event_target.join("config.json")).unwrap(), b"{}");
            event_flag.store(true, Ordering::Release);
        }
    }));
    let receipt = install(options, |_| Ok(())).await.unwrap();
    assert_eq!(receipt.artifact_id, "runtime-fixture");
    assert!(flag.load(Ordering::Acquire));
    assert!(!target.join("prior").exists());
}

#[tokio::test]
async fn semantic_failure_or_cancel_after_transfer_preserves_prior() {
    for cancel in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let mut options = options(root.path());
        let target = options.target.clone();
        let flag = Arc::new(AtomicBool::new(false));
        let event_flag = flag.clone();
        options.cancel = Some(flag);
        options.progress = Some(Arc::new(move |p| {
            assert_ne!(p.phase, "complete");
            if cancel && p.phase == "installing" {
                event_flag.store(true, Ordering::Release);
            }
        }));
        assert!(
            install(options, |_| Err("required interpreter is missing".into()))
                .await
                .is_err()
        );
        assert_eq!(fs::read(target.join("prior")).unwrap(), b"working");
        assert!(crate::artifact_install::read_receipt(&target).is_none());
    }
}

#[tokio::test]
async fn bad_cached_checksum_is_rejected_even_when_both_files_match_publisher_digests() {
    use sha2::{Digest, Sha256};
    let root = tempfile::tempdir().unwrap();
    let mut options = options(root.path());
    let target = options.target.clone();
    let checksum_text = format!("{} payload.tar.gz\n", "0".repeat(64));
    let checksum = VerifiedSource::new(
        "https://publisher.test/payload.sha256".into(),
        hex::encode(Sha256::digest(checksum_text.as_bytes())),
        checksum_text.len() as u64,
    )
    .unwrap();
    fs::create_dir(&options.downloads).unwrap();
    fs::write(
        options
            .downloads
            .join(format!("{}-payload.sha256", checksum.cache_key())),
        checksum_text,
    )
    .unwrap();
    options.checksum = Some(checksum);
    assert!(install(options, |_| Ok(()))
        .await
        .unwrap_err()
        .contains("checksum"));
    assert_eq!(fs::read(target.join("prior")).unwrap(), b"working");
}

#[tokio::test]
async fn corrupt_local_archive_falls_back_to_real_verified_http_and_reuses_cached_bytes() {
    use std::io::{BufRead, Write};
    let root = tempfile::tempdir().unwrap();
    let mut options = options(root.path());
    let body = fs::read(options.local_archive.as_ref().unwrap()).unwrap();
    fs::write(options.local_archive.as_ref().unwrap(), "corrupt").unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    options.source.url = format!("http://{}/payload.tar.gz", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut reader = std::io::BufReader::new(&mut stream);
        let mut bytes = 0;
        loop {
            let mut line = String::new();
            let read = reader.read_line(&mut line).unwrap();
            assert!(read > 0);
            bytes += read;
            assert!(bytes < 8192);
            if line == "\r\n" {
                break;
            }
        }
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .unwrap();
        stream.write_all(&body).unwrap();
    });
    let cached = options
        .downloads
        .join(format!("{}-payload.tar.gz", options.source.cache_key()));
    install(options, |_| Ok(())).await.unwrap();
    server.join().unwrap();
    assert!(cached.is_file());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn abandoned_archive_waiter_cancels_actual_worker_and_reservation_lives_through_drain() {
    let root = tempfile::tempdir().unwrap();
    let options = options(root.path());
    let target = options.target.clone();
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let worker_barrier = barrier.clone();
    let (entered_tx, entered) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        install(options, move |_| {
            entered_tx.send(()).unwrap();
            worker_barrier.wait();
            Ok(())
        })
        .await
    });
    tokio::time::timeout(Duration::from_secs(3), entered)
        .await
        .unwrap()
        .unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(DirectoryInstall::begin(&target, "peer", None).is_err());
    barrier.wait();
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        if DirectoryInstall::begin(&target, "retry", None).is_ok() {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(fs::read(target.join("prior")).unwrap(), b"working");
}
