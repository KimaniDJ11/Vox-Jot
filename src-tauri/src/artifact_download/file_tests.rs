use super::*;
use std::{
    io::{Read, Write},
    net::TcpListener,
    thread,
};

fn options(root: &Path, url: String) -> FileDownloadOptions {
    FileDownloadOptions {
        domain: "fixture".into(),
        artifact_id: "verified-file".into(),
        url,
        partial_path: root.join("download.partial"),
        final_path: root.join("installed"),
        expected_sha256: Some(hex::encode(Sha256::digest(b"weights"))),
        expected_size: Some(7),
        authorization: None,
        cancel_flag: None,
        progress: None,
    }
}
fn serve(response: String) -> (String, thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/model", listener.local_addr().unwrap());
    let task = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut request = Vec::new();
        while !request.windows(4).any(|w| w == b"\r\n\r\n") {
            let mut bytes = [0; 2048];
            let n = stream.read(&mut bytes).unwrap();
            assert!(n > 0);
            request.extend_from_slice(&bytes[..n]);
        }
        stream.write_all(response.as_bytes()).unwrap();
        String::from_utf8(request).unwrap()
    });
    (url, task)
}

#[test]
fn hub_authorization_is_bound_to_its_exact_https_origin() {
    let auth = DownloadAuthorization::hugging_face(Some("fixture-token".into())).unwrap();
    assert!(auth.applies_to("https://huggingface.co/owner/model/resolve/revision/model.bin"));
    for url in [
        "https://github.com/owner/repo/releases/download/v1/model.bin",
        "https://huggingface.co.other.test/model.bin",
        "http://huggingface.co/model.bin",
        "https://huggingface.co:8443/model.bin",
        "https://user@huggingface.co/model.bin",
    ] {
        assert!(!auth.applies_to(url), "{url}");
    }
}

#[tokio::test]
async fn actual_requests_send_credentials_only_to_the_issuing_origin() {
    for authorized in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let (url, server) = serve(
            "HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nweights".into(),
        );
        let origin = if authorized {
            url.clone()
        } else {
            "https://huggingface.co".into()
        };
        let mut options = options(root.path(), url);
        options.authorization =
            DownloadAuthorization::for_origin(&origin, Some("fixture-token".into()));
        download_file(options).await.unwrap();
        let request = server.join().unwrap().to_ascii_lowercase();
        assert_eq!(
            request.contains("authorization: bearer fixture-token"),
            authorized
        );
    }
}

#[tokio::test]
async fn ignored_and_correct_resume_ranges_both_produce_exact_verified_file() {
    for (status, range, body) in [
        ("200 OK", "", "weights"),
        (
            "206 Partial Content",
            "Content-Range: bytes 3-6/7\r\n",
            "ghts",
        ),
    ] {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("download.partial"), "wei").unwrap();
        std::fs::write(root.path().join("installed"), "prior").unwrap();
        let (url, server) = serve(format!(
            "HTTP/1.1 {status}\r\n{range}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ));
        download_file(options(root.path(), url)).await.unwrap();
        assert_eq!(
            std::fs::read(root.path().join("installed")).unwrap(),
            b"weights"
        );
        assert!(server
            .join()
            .unwrap()
            .to_ascii_lowercase()
            .contains("range: bytes=3-"));
    }
}

#[tokio::test]
async fn wrong_range_self_consistent_wrong_size_and_bad_digest_keep_existing_file() {
    for (status, header, body) in [
        (
            "206 Partial Content",
            "Content-Range: bytes 4-6/7\r\n",
            "hts",
        ),
        ("200 OK", "", "short"),
        ("200 OK", "", "CORRUPT"),
    ] {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("download.partial"), "wei").unwrap();
        std::fs::write(root.path().join("installed"), "prior").unwrap();
        let (url, server) = serve(format!(
            "HTTP/1.1 {status}\r\n{header}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ));
        assert!(download_file(options(root.path(), url)).await.is_err());
        assert_eq!(
            std::fs::read(root.path().join("installed")).unwrap(),
            b"prior"
        );
        server.join().unwrap();
    }
}

#[tokio::test]
async fn cancellation_closes_pending_body_and_preserves_final_file() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/model", listener.local_addr().unwrap());
    let (tx, ready) = tokio::sync::oneshot::channel();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut request = Vec::new();
        while !request.windows(4).any(|w| w == b"\r\n\r\n") {
            let mut bytes = [0; 2048];
            let n = stream.read(&mut bytes).unwrap();
            assert!(n > 0);
            request.extend_from_slice(&bytes[..n]);
        }
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\n")
            .unwrap();
        tx.send(()).unwrap();
        let mut byte = [0];
        assert_eq!(stream.read(&mut byte).unwrap(), 0);
    });
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("installed"), "prior").unwrap();
    let flag = Arc::new(AtomicBool::new(false));
    let mut opts = options(root.path(), url);
    opts.cancel_flag = Some(flag.clone());
    let task = tokio::spawn(download_file(opts));
    ready.await.unwrap();
    let started = Instant::now();
    flag.store(true, Ordering::Release);
    assert_eq!(task.await.unwrap().unwrap_err(), DOWNLOAD_CANCELLED_MESSAGE);
    assert!(started.elapsed() < Duration::from_millis(300));
    assert_eq!(
        std::fs::read(root.path().join("installed")).unwrap(),
        b"prior"
    );
    server.join().unwrap();
}

#[test]
fn download_registration_rejects_duplicates_and_stale_guard_cannot_clear_successor() {
    let id = uuid::Uuid::new_v4().to_string();
    let job = begin_download_job("test", &id).unwrap();
    assert!(begin_download_job("test", &id).is_err());
    let original = job.flag();
    let successor_flag = Arc::new(AtomicBool::new(false));
    let successor = Arc::new(JobLifetime {
        key: download_job_key("test", &id),
        flag: successor_flag.clone(),
    });
    DOWNLOAD_JOBS.lock().unwrap().insert(
        download_job_key("test", &id),
        JobRegistration {
            flag: successor_flag.clone(),
            lifetime: Arc::downgrade(&successor),
            accepting_cancel: true,
            downloading: true,
        },
    );
    drop(job);
    assert!(original.load(Ordering::Acquire));
    assert!(!successor_flag.load(Ordering::Acquire));
    assert!(cancel_download_job("test", &id));
    assert!(successor_flag.load(Ordering::Acquire));
    drop(successor);
}

#[test]
fn abandoning_scope_cancels_exact_worker_flag_but_normal_error_can_retry() {
    let flag = Arc::new(AtomicBool::new(false));
    {
        let _scope = DownloadScope::new(Some(flag.clone()));
    }
    assert!(flag.load(Ordering::Acquire));
    let other = Arc::new(AtomicBool::new(false));
    {
        let mut scope = DownloadScope::new(Some(other.clone()));
        scope.finish();
    }
    assert!(!other.load(Ordering::Acquire));
}

#[test]
fn completion_seals_the_accepted_cancellation_before_a_caller_can_select() {
    for cancelled in [false, true] {
        let id = uuid::Uuid::new_v4().to_string();
        let job = begin_download_job("completion-test", &id).unwrap();
        if cancelled {
            assert!(cancel_download_job("completion-test", &id));
        }
        assert_eq!(job.close_for_completion(), cancelled);
        assert!(!cancel_download_job("completion-test", &id));
        assert_eq!(job.flag().load(Ordering::Acquire), cancelled);
        assert!(begin_download_job("completion-test", &id).is_err());
        drop(job);
        assert!(begin_download_job("completion-test", &id).is_ok());
    }
}

#[test]
fn mutation_reserves_the_same_model_without_exposing_a_cancellable_download() {
    let id = uuid::Uuid::new_v4().to_string();
    let mutation = begin_mutation_job("mutation-test", &id).unwrap();
    assert!(!active_download_jobs("mutation-test").contains(&id));
    assert!(!cancel_download_job("mutation-test", &id));
    assert!(begin_download_job("mutation-test", &id).is_err());
    drop(mutation);
    assert!(begin_download_job("mutation-test", &id).is_ok());
}
