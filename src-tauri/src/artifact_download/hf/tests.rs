use super::*;
use crate::artifact_install::{read_receipt, DirectoryInstall};
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{atomic::Ordering, Mutex},
    thread,
    time::{Duration, Instant},
};

const REVISION: &str = "1111111111111111111111111111111111111111";
struct Reply {
    path: String,
    code: u16,
    body: Vec<u8>,
    length: Option<usize>,
}
fn reply(path: &str, body: &[u8]) -> Reply {
    Reply {
        path: path.to_string(),
        code: 200,
        body: body.to_vec(),
        length: None,
    }
}
fn file(path: &str, body: &[u8]) -> Reply {
    reply(&format!("/owner/model/resolve/{REVISION}/{path}"), body)
}
fn model(files: &[(&str, &[u8], bool)]) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({"sha": REVISION, "siblings":files.iter().map(|(path, bytes, lfs)| {
        if *lfs { serde_json::json!({"rfilename":path,"size":bytes.len(),"lfs":{"sha256":hex::encode(Sha256::digest(bytes)),"size":bytes.len()}}) }
        else { let mut digest = sha1::Sha1::new(); digest.update(format!("blob {}\0", bytes.len())); digest.update(bytes); serde_json::json!({"rfilename":path,"size":bytes.len(),"blobId":hex::encode(digest.finalize())}) }
    }).collect::<Vec<_>>()})).unwrap()
}
fn read_request(stream: &mut std::net::TcpStream) -> String {
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut data = Vec::new();
    while !data.windows(4).any(|w| w == b"\r\n\r\n") {
        let mut chunk = [0; 2048];
        let n = stream.read(&mut chunk).unwrap();
        assert!(n > 0);
        data.extend_from_slice(&chunk[..n]);
    }
    String::from_utf8(data).unwrap()
}
fn serve(replies: Vec<Reply>) -> (HfSource, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    let server = thread::spawn(move || {
        for reply in replies {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut stream = loop {
                match listener.accept() {
                    Ok((s, _)) => break s,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline, "missing request {}", reply.path);
                        thread::sleep(Duration::from_millis(3));
                    }
                    Err(e) => panic!("{e}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            let request = read_request(&mut stream);
            assert!(
                request.starts_with(&format!("GET {} HTTP/1.1", reply.path)),
                "{request}"
            );
            assert!(request
                .to_ascii_lowercase()
                .contains("authorization: bearer test-only-token"));
            let length = reply.length.unwrap_or(reply.body.len());
            write!(
                stream,
                "HTTP/1.1 {} Fixture\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n",
                reply.code
            )
            .unwrap();
            stream.write_all(&reply.body).unwrap();
        }
    });
    (
        HfSource {
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(4))
                .build()
                .unwrap(),
            origin,
            token: Some("test-only-token".into()),
        },
        server,
    )
}
fn prior(root: &Path) -> std::path::PathBuf {
    let p = root.join("installed");
    fs::create_dir(&p).unwrap();
    fs::write(p.join("working"), "prior").unwrap();
    p
}

#[tokio::test]
async fn both_layouts_pin_revision_verify_git_and_lfs_then_publish_receipt_and_complete() {
    for prefix in ["", "model/"] {
        let root = tempfile::tempdir().unwrap();
        let target = prior(root.path());
        let manifest = model(&[
            ("config.json", b"{}", false),
            ("weights/model.bin", b"weights", true),
            ("empty.txt", b"", false),
        ]);
        let (source, server) = serve(vec![
            reply("/api/models/owner/model?blobs=true", &manifest),
            file("config.json", b"{}"),
            file("empty.txt", b""),
            file("weights/model.bin", b"weights"),
        ]);
        let mut files = source.files("owner/model", None, |_| true).await.unwrap();
        for file in &mut files {
            file.relative = format!("{prefix}{}", file.relative);
        }
        let events = Arc::new(Mutex::new(Vec::new()));
        let collected = events.clone();
        let target_at_event = target.clone();
        let callback = Arc::new(move |p: super::super::ArtifactProgress| {
            if p.phase == "complete" {
                assert!(read_receipt(&target_at_event).is_some());
                assert!(!target_at_event.join("working").exists());
            } else {
                assert!(target_at_event.join("working").exists());
            }
            collected.lock().unwrap().push(p);
        });
        let report = source
            .install(
                &target,
                "tts",
                "canonical-model",
                files,
                None,
                Some(callback),
                |_| Ok(()),
            )
            .await
            .unwrap();
        assert_eq!(report.files, 3);
        assert_eq!(report.bytes, 9);
        assert_eq!(read_receipt(&target).unwrap().files, 3);
        assert_eq!(
            fs::read(target.join(format!("{prefix}weights/model.bin"))).unwrap(),
            b"weights"
        );
        let events = events.lock().unwrap();
        assert_eq!(events.last().unwrap().phase, "complete");
        assert_eq!(events.iter().filter(|p| p.phase == "complete").count(), 1);
        server.join().unwrap();
    }
}

#[tokio::test]
async fn corrupt_same_size_download_keeps_prior_and_retry_reuses_verified_files() {
    let root = tempfile::tempdir().unwrap();
    let target = prior(root.path());
    let manifest = model(&[
        ("config.json", b"{}", false),
        ("model.bin", b"weights", true),
    ]);
    let (source, server) = serve(vec![
        reply("/api/models/owner/model?blobs=true", &manifest),
        file("config.json", b"{}"),
        file("model.bin", b"CORRUPT"),
        reply("/api/models/owner/model?blobs=true", &manifest),
        file("model.bin", b"weights"),
    ]);
    let files = source.files("owner/model", None, |_| true).await.unwrap();
    assert!(source
        .install(&target, "tts", "model", files, None, None, |_| Ok(()))
        .await
        .is_err());
    assert_eq!(fs::read(target.join("working")).unwrap(), b"prior");
    assert!(read_receipt(&target).is_none());
    let files = source.files("owner/model", None, |_| true).await.unwrap();
    source
        .install(&target, "tts", "model", files, None, None, |_| Ok(()))
        .await
        .unwrap();
    assert_eq!(fs::read(target.join("model.bin")).unwrap(), b"weights");
    server.join().unwrap();
}

#[tokio::test]
async fn empty_unsafe_unversioned_and_unauthorized_manifests_never_mutate_prior() {
    let root = tempfile::tempdir().unwrap();
    let target = prior(root.path());
    let mut denied = reply("/api/models/owner/model?blobs=true", b"private server body");
    denied.code = 403;
    let (source, server) = serve(vec![
        denied,
        reply("/api/models/owner/model?blobs=true", &model(&[])),
        reply(
            "/api/models/owner/model?blobs=true",
            &model(&[("../escape", b"bad", true)]),
        ),
        reply(
            "/api/models/owner/model?blobs=true",
            br#"{"sha":"main","siblings":[]}"#,
        ),
    ]);
    let error = source
        .files("owner/model", None, |_| true)
        .await
        .unwrap_err();
    assert!(error.contains("read token") && !error.contains("private server"));
    for _ in 0..3 {
        assert!(source.files("owner/model", None, |_| true).await.is_err());
    }
    assert_eq!(fs::read(target.join("working")).unwrap(), b"prior");
    assert!(read_receipt(&target).is_none());
    server.join().unwrap();
}

#[tokio::test]
async fn body_truncation_and_semantic_validation_failure_do_not_activate() {
    for bad_body in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let target = prior(root.path());
        let manifest = model(&[("model.bin", b"weights", true)]);
        let mut weights = file("model.bin", if bad_body { b"wei" } else { b"weights" });
        weights.length = Some(7);
        let (source, server) = serve(vec![
            reply("/api/models/owner/model?blobs=true", &manifest),
            weights,
        ]);
        let files = source.files("owner/model", None, |_| true).await.unwrap();
        assert!(source
            .install(&target, "tts", "model", files, None, None, |_| Err(
                "missing tokenizer".into()
            ))
            .await
            .is_err());
        assert!(target.join("working").exists());
        assert!(read_receipt(&target).is_none());
        server.join().unwrap();
    }
}

#[tokio::test]
async fn cancellation_closes_a_stalled_metadata_connection_without_waiting_for_timeout() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (ready_tx, ready) = tokio::sync::oneshot::channel();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        read_request(&mut stream);
        ready_tx.send(()).unwrap();
        let mut byte = [0];
        assert_eq!(stream.read(&mut byte).unwrap(), 0);
    });
    let source = HfSource {
        client: reqwest::Client::new(),
        origin,
        token: None,
    };
    let flag = Arc::new(AtomicBool::new(false));
    let task_flag = flag.clone();
    let task = tokio::spawn(async move {
        source
            .files("owner/model", Some(&task_flag), |_| true)
            .await
    });
    ready.await.unwrap();
    let started = Instant::now();
    flag.store(true, Ordering::Release);
    assert_eq!(
        task.await.unwrap().unwrap_err(),
        super::super::DOWNLOAD_CANCELLED_MESSAGE
    );
    assert!(started.elapsed() < Duration::from_millis(300));
    server.join().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn abandoned_waiter_cancels_actual_activation_worker_and_retains_its_reservation_until_drain()
{
    let root = tempfile::tempdir().unwrap();
    let target = prior(root.path());
    let manifest = model(&[("config.json", b"{}", false)]);
    let (source, server) = serve(vec![
        reply("/api/models/owner/model?blobs=true", &manifest),
        file("config.json", b"{}"),
    ]);
    let files = source.files("owner/model", None, |_| true).await.unwrap();
    let job = super::super::begin_download_job("hf-abandonment-fixture", "model").unwrap();
    let flag = job.flag();
    let task_target = target.clone();
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let worker_barrier = barrier.clone();
    let (entered_tx, entered) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        source
            .install(
                &task_target,
                "hf-abandonment-fixture",
                "model",
                files,
                Some(flag),
                None,
                move |_| {
                    entered_tx.send(()).unwrap();
                    worker_barrier.wait();
                    Ok(())
                },
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(3), entered)
        .await
        .unwrap()
        .unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    drop(job);
    assert_eq!(
        super::super::active_download_jobs("hf-abandonment-fixture"),
        vec!["model"]
    );
    assert!(super::super::begin_download_job("hf-abandonment-fixture", "model").is_err());
    let unrelated =
        super::super::begin_download_job("hf-abandonment-fixture", "other-model").unwrap();
    drop(unrelated);
    assert!(DirectoryInstall::begin(&target, "other", None).is_err());
    barrier.wait();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if DirectoryInstall::begin(&target, "retry", None).is_ok()
            && super::super::active_download_jobs("hf-abandonment-fixture").is_empty()
        {
            break;
        }
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(fs::read(target.join("working")).unwrap(), b"prior");
    assert!(read_receipt(&target).is_none());
    server.join().unwrap();
}

#[tokio::test]
async fn cancellation_at_full_download_never_emits_complete_or_replaces_prior() {
    let root = tempfile::tempdir().unwrap();
    let target = prior(root.path());
    let manifest = model(&[("config.json", b"{}", false)]);
    let (source, server) = serve(vec![
        reply("/api/models/owner/model?blobs=true", &manifest),
        file("config.json", b"{}"),
    ]);
    let files = source.files("owner/model", None, |_| true).await.unwrap();
    let flag = Arc::new(AtomicBool::new(false));
    let event_flag = flag.clone();
    let callback = Arc::new(move |p: super::super::ArtifactProgress| {
        assert_ne!(p.phase, "complete");
        if p.phase == "installing" {
            event_flag.store(true, Ordering::Release);
        }
    });
    assert_eq!(
        source
            .install(
                &target,
                "tts",
                "model",
                files,
                Some(flag),
                Some(callback),
                |_| Ok(())
            )
            .await
            .unwrap_err(),
        super::super::DOWNLOAD_CANCELLED_MESSAGE
    );
    assert_eq!(fs::read(target.join("working")).unwrap(), b"prior");
    assert!(read_receipt(&target).is_none());
    server.join().unwrap();
}

#[tokio::test]
async fn case_collisions_cannot_enter_an_installation() {
    let root = tempfile::tempdir().unwrap();
    let target = prior(root.path());
    let manifest = model(&[
        ("config.json", b"{}", false),
        ("CONFIG.json", b"bad", false),
    ]);
    let (source, server) = serve(vec![reply("/api/models/owner/model?blobs=true", &manifest)]);
    assert!(source.files("owner/model", None, |_| true).await.is_err());
    server.join().unwrap();
    assert_eq!(fs::read(target.join("working")).unwrap(), b"prior");
}

#[tokio::test]
async fn derived_recipe_retry_keeps_verified_downloads_and_discards_only_declared_private_output() {
    let tmp = tempfile::tempdir().unwrap();
    let target = prior(tmp.path());
    let payload = b"verified source bytes";
    let metadata = model(&[("model.bin", payload, true)]);
    let (source, server) = serve(vec![
        reply("/api/models/owner/model?blobs=true", &metadata),
        file("model.bin", payload),
    ]);
    let files = source.files("owner/model", None, |_| true).await.unwrap();
    let first = source
        .install_prepared_guarded(
            &target,
            "tts",
            "derived-fixture",
            files.clone(),
            None,
            None,
            &["runner"],
            |stage| {
                fs::create_dir(stage.join("runner")).unwrap();
                fs::write(stage.join("runner/old-derived"), "not a publisher download").unwrap();
                Ok(())
            },
            || Err::<(), String>("active native reader".into()),
        )
        .await;
    assert!(first.is_err());
    assert!(target.join("working").is_file());
    server.join().unwrap();
    // No further HTTP request exists: the verified source remains resumable.
    let next = source
        .install_prepared_guarded(
            &target,
            "tts",
            "derived-fixture",
            files,
            None,
            None,
            &["runner"],
            |stage| {
                assert_eq!(
                    fs::read(stage.join("model.bin")).unwrap(),
                    b"verified source bytes"
                );
                assert!(!stage.join("runner").exists());
                fs::create_dir(stage.join("runner")).unwrap();
                fs::write(stage.join("runner/new-derived"), "current recipe output").unwrap();
                Ok(())
            },
            || Ok(()),
        )
        .await
        .unwrap();
    assert_eq!(next.sources.len(), 1);
    assert!(target.join("runner/new-derived").is_file());
    assert!(!target.join("runner/old-derived").exists());
}

#[test]
fn derived_cleanup_preserves_manifest_files_and_rejects_other_extras_and_links() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("model.bin"), "source").unwrap();
    fs::create_dir(tmp.path().join("runner")).unwrap();
    fs::write(tmp.path().join("runner/old"), "derived").unwrap();
    discard_derived(tmp.path(), &["runner"]).unwrap();
    assert_eq!(fs::read(tmp.path().join("model.bin")).unwrap(), b"source");
    let expected = HashSet::from(["model.bin"]);
    verify_tree(tmp.path(), tmp.path(), &expected).unwrap();
    fs::write(tmp.path().join("unexpected"), "unknown").unwrap();
    assert!(verify_tree(tmp.path(), tmp.path(), &expected).is_err());
    #[cfg(unix)]
    {
        let external = tempfile::tempdir().unwrap();
        fs::write(external.path().join("keep"), "external").unwrap();
        std::os::unix::fs::symlink(external.path(), tmp.path().join("runner")).unwrap();
        assert!(discard_derived(tmp.path(), &["runner"]).is_err());
        assert!(external.path().join("keep").exists());
    }
}
