use super::*;
use std::sync::atomic::Ordering;

struct Fixture {
    server: Server,
    requests: std::sync::mpsc::Receiver<(String, String, Vec<u8>)>,
    worker: std::thread::JoinHandle<()>,
}
fn fixture(responses: Vec<(u16, Vec<u8>)>) -> Fixture {
    let listener = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let mut provider = crate::settings::get_default_settings()
        .post_process_provider("ollama")
        .unwrap()
        .clone();
    provider.base_url = format!("http://{}/gateway/v1", listener.server_addr());
    let server = Server::new(provider, Access::LocalOnly, "fixture-management-key".into()).unwrap();
    let (send, requests) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        for (status, body) in responses {
            let mut request = listener
                .recv_timeout(Duration::from_secs(4))
                .unwrap()
                .expect("management request");
            assert_eq!(
                request
                    .headers()
                    .iter()
                    .find(|h| h.field.equiv("Authorization"))
                    .unwrap()
                    .value
                    .as_str(),
                "Bearer fixture-management-key"
            );
            let mut bytes = Vec::new();
            request.as_reader().read_to_end(&mut bytes).unwrap();
            send.send((
                request.method().as_str().to_string(),
                request.url().to_string(),
                bytes,
            ))
            .unwrap();
            let _ = request.respond(tiny_http::Response::from_data(body).with_status_code(status));
        }
    });
    Fixture {
        server,
        requests,
        worker,
    }
}
fn response(status: u16, body: &str) -> (u16, Vec<u8>) {
    (status, body.as_bytes().to_vec())
}
fn gguf(path: &Path, extra: u8) {
    let mut bytes = b"GGUF".to_vec();
    bytes.extend(3u32.to_le_bytes());
    bytes.extend(1u64.to_le_bytes());
    bytes.extend(1u64.to_le_bytes());
    bytes.extend([extra; 32]);
    std::fs::write(path, bytes).unwrap();
}

#[tokio::test]
async fn configured_authenticated_inventory_works_without_default_port_or_cli() {
    let f = fixture(vec![response(
        200,
        r#"{"models":[{"name":"demo"},{"name":"demo:latest"},{"name":"demo:other"}]}"#,
    )]);
    let models = f.server.inventory().await.unwrap();
    assert_eq!(models, vec!["demo", "demo:other"]);
    assert_eq!(f.requests.recv().unwrap().0, "GET");
    f.worker.join().unwrap();
}

#[tokio::test]
async fn empty_is_valid_but_malformed_auth_oversized_and_invalid_names_are_errors() {
    for (status, body, valid) in [
        (200, r#"{"models":[]}"#.into(), true),
        (200, r#"{"models":[{"name":""}]}"#.into(), false),
        (200, r#"{"wrong":[]}"#.into(), false),
        (200, "{".into(), false),
        (401, "private-fixture-detail".into(), false),
        (200, "x".repeat(1024 * 1024 + 1), false),
    ] {
        let f = fixture(vec![response(status, &body)]);
        let result = f.server.inventory().await;
        assert_eq!(result.is_ok(), valid);
        if let Err(error) = result {
            assert!(!error.to_string().contains("private-fixture-detail"));
        }
        let request = f.requests.recv().unwrap();
        assert_eq!(request.1, "/gateway/api/tags");
        f.worker.join().unwrap();
    }
}

#[tokio::test]
async fn delete_and_pull_share_the_captured_endpoint_credentials_and_model_contract() {
    let f = fixture(vec![
        response(200, ""),
        response(
            200,
            "{\"status\":\"pulling manifest\"}\n{\"status\":\"success\"}\n",
        ),
    ]);
    f.server.delete("demo:tag").await.unwrap();
    let mut updates = Vec::new();
    f.server
        .pull("demo:tag", None, |p| updates.push(p.status))
        .await
        .unwrap();
    assert_eq!(updates.last().unwrap(), "success");
    let deleted = f.requests.recv().unwrap();
    let pulled = f.requests.recv().unwrap();
    assert_eq!(
        (&*deleted.0, &*deleted.1),
        ("DELETE", "/gateway/api/delete")
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&deleted.2).unwrap(),
        serde_json::json!({"model":"demo:tag"})
    );
    assert_eq!((&*pulled.0, &*pulled.1), ("POST", "/gateway/api/pull"));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&pulled.2).unwrap(),
        serde_json::json!({"model":"demo:tag","stream":true})
    );
    f.worker.join().unwrap();
}

#[tokio::test]
async fn missing_delete_is_success_only_after_inventory_confirms_absence() {
    for absent in [true, false] {
        let inventory = if absent {
            r#"{"models":[]}"#
        } else {
            r#"{"models":[{"name":"demo:latest"}]}"#
        };
        let f = fixture(vec![
            response(404, "private-error"),
            response(200, inventory),
        ]);
        assert_eq!(f.server.delete("demo").await.is_ok(), absent);
        assert_eq!(f.requests.recv().unwrap().1, "/gateway/api/delete");
        assert_eq!(f.requests.recv().unwrap().1, "/gateway/api/tags");
        f.worker.join().unwrap();
    }
}

#[tokio::test]
async fn deletion_rejects_invalid_or_error_success_bodies_without_exposing_provider_content() {
    for body in ["false", "[]", "{", r#"{"error":"private-fixture-detail"}"#] {
        let f = fixture(vec![response(200, body)]);
        let issue = f.server.delete("demo").await.unwrap_err();
        assert!(!issue.contains("private-fixture-detail"));
        f.requests.recv().unwrap();
        f.worker.join().unwrap();
    }
}

#[tokio::test]
async fn transfer_eof_and_provider_error_cannot_become_success_or_leak_a_raw_error() {
    for body in [
        "{\"status\":\"pulling manifest\"}\n",
        "{\"error\":\"private-fixture-detail\"}\n",
    ] {
        let f = fixture(vec![response(200, body)]);
        let error = f.server.pull("demo", None, |_| {}).await.unwrap_err();
        assert!(!error.contains("private-fixture-detail"));
        f.requests.recv().unwrap();
        f.worker.join().unwrap();
    }
}

#[tokio::test]
async fn gguf_import_uploads_every_split_file_then_creates_only_from_content_digests() {
    use sha2::{Digest, Sha256};
    let folder = tempfile::tempdir().unwrap();
    let paths = (1..=2)
        .map(|n| folder.path().join(format!("model-{n:05}-of-00002.gguf")))
        .collect::<Vec<_>>();
    for (n, path) in paths.iter().enumerate() {
        gguf(path, n as u8);
    }
    let f = fixture(vec![
        response(404, ""),
        response(201, ""),
        response(200, ""),
        response(200, "{\"status\":\"success\"}\n"),
    ]);
    let cancel = Arc::new(AtomicBool::new(false));
    f.server
        .import(&paths[0], "imported", &cancel, |_| {})
        .await
        .unwrap();
    let first = f.requests.recv().unwrap();
    let upload = f.requests.recv().unwrap();
    let second = f.requests.recv().unwrap();
    let create = f.requests.recv().unwrap();
    let first_bytes = std::fs::read(&paths[0]).unwrap();
    let second_bytes = std::fs::read(&paths[1]).unwrap();
    let one = format!("sha256:{}", hex::encode(Sha256::digest(&first_bytes)));
    let two = format!("sha256:{}", hex::encode(Sha256::digest(&second_bytes)));
    assert_eq!(
        (&*first.0, first.1.as_str()),
        ("HEAD", format!("/gateway/api/blobs/{one}").as_str())
    );
    assert_eq!(upload.0, "POST");
    assert_eq!(upload.1, first.1);
    assert_eq!(upload.2, first_bytes);
    assert_eq!(second.0, "HEAD");
    assert_eq!(second.1, format!("/gateway/api/blobs/{two}"));
    assert_eq!((&*create.0, &*create.1), ("POST", "/gateway/api/create"));
    let body = serde_json::from_slice::<serde_json::Value>(&create.2).unwrap();
    assert_eq!(
        body,
        serde_json::json!({"model":"imported","files":{"model-00001-of-00002.gguf":one,"model-00002-of-00002.gguf":two},"stream":true})
    );
    assert!(!String::from_utf8(create.2)
        .unwrap()
        .contains(folder.path().to_str().unwrap()));
    f.worker.join().unwrap();
}

#[tokio::test]
async fn failed_blob_upload_stops_before_model_create_and_is_retryable() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("model.gguf");
    gguf(&path, 1);
    let f = fixture(vec![
        response(404, ""),
        response(400, "private-digest-detail"),
    ]);
    let error = f
        .server
        .import(&path, "imported", &Arc::new(AtomicBool::new(false)), |_| {})
        .await
        .unwrap_err();
    assert!(!error.contains("private-digest-detail"));
    assert!(error.contains("400"));
    f.requests.recv().unwrap();
    f.requests.recv().unwrap();
    f.worker.join().unwrap();
}

#[tokio::test]
async fn current_config_guard_stops_pending_work_and_fences_late_completion() {
    let changed = AtomicBool::new(false);
    let work = async {
        changed.store(true, Ordering::Release);
        tokio::time::sleep(Duration::from_secs(5)).await;
        Ok::<_, String>(())
    };
    let result = tokio::time::timeout(
        Duration::from_millis(300),
        observe(
            || {
                if changed.load(Ordering::Acquire) {
                    Err("changed".into())
                } else {
                    Ok(())
                }
            },
            work,
        ),
    )
    .await
    .unwrap();
    assert_eq!(result.unwrap_err(), "changed");
    assert!(observe(|| Err("changed".into()), async {
        panic!("stale work polled");
        #[allow(unreachable_code)]
        Ok::<_, String>(())
    })
    .await
    .is_err());
    assert!(observe(|| Ok(()), async { Ok::<_, String>(()) })
        .await
        .is_ok());
}

#[test]
fn endpoint_and_privacy_changes_are_distinct_from_unrelated_settings() {
    let mut settings = crate::settings::get_default_settings();
    let provider = settings.post_process_provider("ollama").unwrap().clone();
    let server = Server::new(
        provider,
        Access::from_privacy(settings.local_privacy_mode),
        String::new(),
    )
    .unwrap();
    settings.show_tray_icon = !settings.show_tray_icon;
    assert!(server.matches(&settings));
    settings.local_privacy_mode = !settings.local_privacy_mode;
    assert!(!server.matches(&settings));
    let mut provider = server.provider.clone();
    provider.base_url = "http://remote.invalid/v1".into();
    assert!(Server::new(provider, Access::LocalOnly, String::new()).is_err());
    let mut provider = server.provider.clone();
    provider.base_url = "http://127.0.0.1:1234/v1?secret=fixture".into();
    assert!(Server::new(provider, Access::LocalOnly, String::new()).is_err());
}
