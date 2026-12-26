use super::*;
use std::sync::atomic::AtomicBool;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Server {
    provider: PostProcessProvider,
    requests: tokio::sync::mpsc::UnboundedReceiver<String>,
    worker: tokio::task::JoinHandle<()>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.worker.abort();
    }
}
impl Server {
    async fn start(id: &str, response: &str, status: u16, stalled_model: &str) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider = PostProcessProvider {
            id: id.into(),
            label: id.into(),
            base_url: format!("http://{}/v1", listener.local_addr().unwrap()),
            allow_base_url_edit: true,
            models_endpoint: None,
            supports_structured_output: false,
        };
        let (sender, requests) = tokio::sync::mpsc::unbounded_channel();
        let response = response.to_string();
        let stalled_model = stalled_model.to_string();
        let worker = tokio::spawn(async move {
            let mut children = tokio::task::JoinSet::new();
            while let Ok((mut socket, _)) = listener.accept().await {
                let sender = sender.clone();
                let response = response.clone();
                let stalled_model = stalled_model.clone();
                children.spawn(async move {
                    let mut bytes = Vec::new();
                    loop {
                        let mut chunk = [0u8; 4096]; let count = socket.read(&mut chunk).await.unwrap();
                        if count == 0 { return; } bytes.extend_from_slice(&chunk[..count]);
                        if let Some(header_end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
                            let headers = String::from_utf8_lossy(&bytes[..header_end]);
                            let length = headers.lines().find_map(|line| line.to_lowercase().strip_prefix("content-length: ").and_then(|value| value.parse::<usize>().ok())).unwrap_or(0);
                            if bytes.len() >= header_end + 4 + length { break; }
                        }
                        assert!(bytes.len() < 8192);
                    }
                    let request = String::from_utf8(bytes).unwrap();
                    let stall = !stalled_model.is_empty() && request.contains(&format!("\"model\":\"{stalled_model}\""));
                    sender.send(request).unwrap();
                    if stall { tokio::time::sleep(Duration::from_secs(5)).await; }
                    let payload = format!("HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len());
                    let _ = socket.write_all(payload.as_bytes()).await;
                });
            }
        });
        Self {
            provider,
            requests,
            worker,
        }
    }
    async fn next(&mut self) -> String {
        tokio::time::timeout(Duration::from_secs(2), self.requests.recv())
            .await
            .unwrap()
            .unwrap()
    }
}
const WARM: &str = r#"{"model":"a:latest","done":true,"done_reason":"load"}"#;

#[tokio::test]
async fn model_mutation_invalidates_an_already_returned_observation_before_selection_commit() {
    let owner = Preparations::default();
    let server = Server::start("ollama", WARM, 200, "").await;
    let receipt = owner
        .prepare(
            PreparationProvider::external(&server.provider),
            Access::LocalOnly,
            String::new(),
            "a",
            PreparationIntent::StartupWarm,
            || false,
        )
        .await
        .unwrap();
    assert!(receipt.is_current());
    owner.invalidate(&server.provider, Some("unrelated"));
    assert!(receipt.is_current());
    owner.invalidate(&server.provider, Some("a:latest"));
    assert!(!receipt.is_current());
    assert_eq!(
        owner.readiness(&server.provider, "a", false).state,
        State::Blocked
    );
    let retry = owner
        .prepare(
            PreparationProvider::external(&server.provider),
            Access::LocalOnly,
            String::new(),
            "a",
            PreparationIntent::StartupWarm,
            || false,
        )
        .await
        .unwrap();
    assert!(retry.is_current());
    owner.observe_inventory(&server.provider, &[]);
    assert!(!retry.is_current());
    assert_eq!(
        owner.readiness(&server.provider, "a", false).state,
        State::Blocked
    );
    let selected = owner
        .prepare(
            PreparationProvider::external(&server.provider),
            Access::LocalOnly,
            String::new(),
            "a",
            PreparationIntent::StartupWarm,
            || false,
        )
        .await
        .unwrap();
    assert!(owner.cancel("ollama", "a"));
    assert!(
        !selected.is_current(),
        "cancellation must fence a completed probe whose selection has not committed"
    );
}

#[tokio::test]
async fn pending_selection_observation_cannot_be_evicted_by_unrelated_cached_preparations() {
    let owner = Preparations::default();
    let server = Server::start("ollama", WARM, 200, "").await;
    let receipt = owner
        .prepare(
            PreparationProvider::external(&server.provider),
            Access::LocalOnly,
            String::new(),
            "a",
            PreparationIntent::StartupWarm,
            || false,
        )
        .await
        .unwrap();
    let mut provider = server.provider.clone();
    for index in 0..MAX_ATTEMPTS + 10 {
        provider.base_url = format!("http://127.0.0.1:{}/v1", 2000 + index);
        let cached = owner.begin(&provider, "unrelated").unwrap();
        cached.finish(SUCCEEDED, None);
    }
    owner.invalidate(&server.provider, Some("a"));
    assert!(
        !receipt.is_current(),
        "the pending commit must remain reachable by its mutation fence"
    );
    assert_eq!(owner.attempts.load().len(), MAX_ATTEMPTS);
}

#[tokio::test]
async fn ollama_load_validates_body_identity_and_retains_the_saved_configuration() {
    let owner = Preparations::default();
    let mut server = Server::start("ollama", WARM, 200, "").await;
    let mut settings = crate::settings::get_default_settings();
    settings.post_process_provider_id = "ollama".into();
    settings
        .post_process_models
        .insert("ollama".into(), "a".into());
    let before = serde_json::to_value(&settings).unwrap();
    owner
        .prepare(
            PreparationProvider::external(&server.provider),
            Access::LocalOnly,
            "fixture-prep-key".into(),
            "a",
            PreparationIntent::StartupWarm,
            || false,
        )
        .await
        .unwrap();
    let request = server.next().await;
    assert!(request.starts_with("POST /api/generate "));
    assert!(request.contains("authorization: Bearer fixture-prep-key"));
    let body: serde_json::Value =
        serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(
        body,
        serde_json::json!({"model":"a","keep_alive":"30m","stream":false})
    );
    assert_eq!(serde_json::to_value(&settings).unwrap(), before);
    let status = owner.readiness(&server.provider, "a:latest", true);
    assert_eq!(status.state, State::Installed);
    assert!(
        !status.active && status.issues.is_empty(),
        "A remote response is not an owned residency lease"
    );
}

#[tokio::test]
async fn success_status_with_wrong_truncated_error_or_unload_response_never_succeeds() {
    for body in [
        "ok",
        "{",
        r#"{"model":"other","done":true}"#,
        r#"{"model":"a","done":false}"#,
        r#"{"model":"a","done":true,"error":"private-provider-detail"}"#,
        r#"{"model":"a","done":true,"done_reason":"unload"}"#,
    ] {
        let owner = Preparations::default();
        let server = Server::start("ollama", body, 200, "").await;
        let error = owner
            .prepare(
                PreparationProvider::external(&server.provider),
                Access::LocalOnly,
                String::new(),
                "a",
                PreparationIntent::StartupWarm,
                || false,
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(!error.contains("private-provider-detail"));
        assert_eq!(
            owner.readiness(&server.provider, "a", true).state,
            State::Failed
        );
    }
}

#[tokio::test]
async fn lmstudio_checks_the_exact_endpoint_model_and_credential_without_claiming_residency() {
    let owner = Preparations::default();
    let mut server = Server::start("lmstudio", r#"{"data":[{"id":"a"}]}"#, 200, "").await;
    owner
        .prepare(
            PreparationProvider::external(&server.provider),
            Access::LocalOnly,
            "fixture-lm-key".into(),
            "a",
            PreparationIntent::StartupWarm,
            || false,
        )
        .await
        .unwrap();
    let request = server.next().await;
    assert!(request.starts_with("GET /v1/models "));
    assert!(request.contains("authorization: Bearer fixture-lm-key"));
    assert_eq!(
        owner.readiness(&server.provider, "a", true).state,
        State::Installed
    );
    assert!(owner
        .prepare(
            PreparationProvider::external(&server.provider),
            Access::LocalOnly,
            String::new(),
            "absent",
            PreparationIntent::StartupWarm,
            || false
        )
        .await
        .is_err());
    assert_eq!(
        owner.readiness(&server.provider, "absent", false).state,
        State::Failed
    );
}

#[tokio::test]
async fn auth_errors_and_empty_inventory_remain_retryable_and_do_not_autostart() {
    for (id, response, status) in [
        ("ollama", "private-provider-detail", 401),
        ("lmstudio", r#"{"data":[]}"#, 200),
    ] {
        let owner = Preparations::default();
        let server = Server::start(id, response, status, "").await;
        let error = owner
            .prepare(
                PreparationProvider::external(&server.provider),
                Access::LocalOnly,
                String::new(),
                "a",
                PreparationIntent::StartupWarm,
                || false,
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(!error.contains("private-provider-detail"));
        assert_eq!(
            owner.readiness(&server.provider, "a", false).state,
            State::Failed
        );
        assert!(!crate::ollama::server::default_local(&server.provider));
    }
}

#[tokio::test]
async fn superseding_one_endpoint_does_not_cancel_or_serialize_another_endpoint() {
    let owner = Arc::new(Preparations::default());
    let mut stalled = Server::start("ollama", WARM, 200, "a").await;
    let task = {
        let owner = owner.clone();
        let provider = stalled.provider.clone();
        tokio::spawn(async move {
            owner
                .prepare(
                    PreparationProvider::external(&provider),
                    Access::LocalOnly,
                    String::new(),
                    "a",
                    PreparationIntent::StartupWarm,
                    || false,
                )
                .await
        })
    };
    stalled.next().await;
    let independent = Server::start("ollama", WARM, 200, "").await;
    tokio::time::timeout(
        Duration::from_millis(300),
        owner.prepare(
            PreparationProvider::external(&independent.provider),
            Access::LocalOnly,
            String::new(),
            "a",
            PreparationIntent::StartupWarm,
            || false,
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!task.is_finished());
    assert_eq!(
        owner.readiness(&stalled.provider, "a", true).state,
        State::Preparing
    );
    // Same endpoint, new model: its own request cancels the old wait promptly.
    let error = owner
        .prepare(
            PreparationProvider::external(&stalled.provider),
            Access::LocalOnly,
            String::new(),
            "b",
            PreparationIntent::StartupWarm,
            || false,
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("selected model"));
    assert!(tokio::time::timeout(Duration::from_millis(300), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err()
        .to_string()
        .contains("cancelled"));
    assert_eq!(
        owner.readiness(&independent.provider, "a", true).state,
        State::Installed
    );
}

#[tokio::test]
async fn abandoned_timeout_interrupt_and_shutdown_are_distinct_terminal_results() {
    let owner = Arc::new(Preparations::default());
    let mut server = Server::start("ollama", WARM, 200, "a").await;
    let task = {
        let owner = owner.clone();
        let provider = server.provider.clone();
        tokio::spawn(async move {
            owner
                .prepare(
                    PreparationProvider::external(&provider),
                    Access::LocalOnly,
                    String::new(),
                    "a",
                    PreparationIntent::StartupWarm,
                    || false,
                )
                .await
        })
    };
    server.next().await;
    task.abort();
    let _ = task.await;
    let status = owner.readiness(&server.provider, "a", true);
    assert_eq!(status.state, State::Installed);
    assert!(status.issues.join(" ").contains("cancelled"));
    assert!(owner
        .prepare_with_budget(
            PreparationProvider::external(&server.provider),
            Access::LocalOnly,
            String::new(),
            "a",
            PreparationIntent::StartupWarm,
            || false,
            Duration::from_millis(100)
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("timed out"));
    assert_eq!(
        owner.readiness(&server.provider, "a", true).state,
        State::Failed
    );
    server.next().await; // consume the timed-out request before awaiting the next admission
    let interrupted = Arc::new(AtomicBool::new(false));
    let task = {
        let owner = owner.clone();
        let provider = server.provider.clone();
        let interrupted = interrupted.clone();
        tokio::spawn(async move {
            owner
                .prepare(
                    PreparationProvider::external(&provider),
                    Access::LocalOnly,
                    String::new(),
                    "a",
                    PreparationIntent::StartupWarm,
                    || interrupted.load(Ordering::Acquire),
                )
                .await
        })
    };
    server.next().await;
    interrupted.store(true, Ordering::Release);
    assert!(task
        .await
        .unwrap()
        .unwrap_err()
        .to_string()
        .contains("cancelled"));
    assert_eq!(
        owner.readiness(&server.provider, "a", true).state,
        State::Installed
    );
    let task = {
        let owner = owner.clone();
        let provider = server.provider.clone();
        tokio::spawn(async move {
            owner
                .prepare(
                    PreparationProvider::external(&provider),
                    Access::LocalOnly,
                    String::new(),
                    "a",
                    PreparationIntent::StartupWarm,
                    || false,
                )
                .await
        })
    };
    server.next().await;
    owner.shutdown();
    assert!(task
        .await
        .unwrap()
        .unwrap_err()
        .to_string()
        .contains("cancelled"));
    assert!(owner
        .prepare(
            PreparationProvider::external(&server.provider),
            Access::LocalOnly,
            String::new(),
            "a",
            PreparationIntent::StartupWarm,
            || false
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("shutting down"));
}

#[test]
fn late_completion_cannot_replace_retry_or_different_endpoint_state_and_observers_do_not_lock() {
    let owner = Arc::new(Preparations::default());
    let mut provider = crate::settings::get_default_settings()
        .post_process_provider("ollama")
        .unwrap()
        .clone();
    let old = owner.begin(&provider, "a").unwrap();
    let retry = owner.begin(&provider, "a").unwrap();
    retry.finish(SUCCEEDED, None);
    old.finish(FAILED, Some("stale failure".into()));
    assert_eq!(
        owner.readiness(&provider, "a", true).state,
        State::Installed
    );
    assert!(owner.readiness(&provider, "a", true).issues.is_empty());
    provider.base_url = "http://127.0.0.1:9999/v1".into();
    assert_eq!(owner.readiness(&provider, "a", false).state, State::Blocked);
    let _guard = owner.writers.lock().unwrap();
    let (send, recv) = std::sync::mpsc::channel();
    let thread = {
        let owner = owner.clone();
        std::thread::spawn(move || {
            send.send(owner.readiness(&provider, "a", true).state)
                .unwrap()
        })
    };
    assert_eq!(
        recv.recv_timeout(Duration::from_millis(300)).unwrap(),
        State::Installed
    );
    thread.join().unwrap();
}

#[test]
fn cache_is_bounded_and_cannot_evict_running_requests() {
    let owner = Preparations::default();
    let mut provider = crate::settings::get_default_settings()
        .post_process_provider("ollama")
        .unwrap()
        .clone();
    let mut running = Vec::new();
    for index in 0..MAX_ATTEMPTS {
        provider.base_url = format!("http://127.0.0.1:{}/v1", 2000 + index);
        running.push(owner.begin(&provider, "a").unwrap());
    }
    provider.base_url = "http://127.0.0.1:9999/v1".into();
    assert!(owner.begin(&provider, "a").is_err());
    assert_eq!(owner.attempts.load().len(), MAX_ATTEMPTS);
    drop(running);
    assert!(owner.begin(&provider, "a").is_ok());
    assert_eq!(owner.attempts.load().len(), MAX_ATTEMPTS);
}

#[test]
fn startup_config_guard_only_observes_relevant_changes_and_never_replaces_a_missing_model() {
    let mut captured = crate::settings::get_default_settings();
    captured.post_process_enabled = true;
    captured.post_process_provider_id = "ollama".into();
    captured
        .post_process_models
        .insert("ollama".into(), "missing".into());
    let provider = captured.post_process_provider("ollama").unwrap().clone();
    let mut current = captured.clone();
    current.show_tray_icon = !current.show_tray_icon;
    assert!(configuration_matches(
        &current, &captured, &provider, "missing", true
    ));
    current
        .post_process_models
        .insert("ollama".into(), "newer".into());
    assert!(!configuration_matches(
        &current, &captured, &provider, "missing", true
    ));
    assert!(!configuration_matches(
        &current, &captured, &provider, "missing", false
    ));
    assert!(configuration_matches(
        &captured,
        &captured,
        &provider,
        "prospective-new-model",
        false
    ));
    current.local_privacy_mode = !captured.local_privacy_mode;
    assert!(!configuration_matches(
        &current, &captured, &provider, "missing", false
    ));
    assert_eq!(captured.post_process_models["ollama"], "missing");
}

#[test]
fn cancellation_is_provider_scoped_even_for_equal_model_names() {
    let owner = Preparations::default();
    let settings = crate::settings::get_default_settings();
    let a = settings.post_process_provider("ollama").unwrap();
    let b = settings.post_process_provider("lmstudio").unwrap();
    let first = owner.begin(a, "same").unwrap();
    let second = owner.begin(b, "same").unwrap();
    assert!(owner.cancel("ollama", "same"));
    assert!(first.0.cancellation.is_cancelled());
    assert!(!second.0.cancellation.is_cancelled());
}

#[tokio::test]
async fn large_or_remote_disallowed_responses_fail_closed_without_exposing_provider_data() {
    let owner = Preparations::default();
    let server = Server::start("ollama", &"x".repeat(70 * 1024), 200, "").await;
    assert!(owner
        .prepare(
            PreparationProvider::external(&server.provider),
            Access::LocalOnly,
            String::new(),
            "a",
            PreparationIntent::StartupWarm,
            || false
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("size limit"));
    let mut provider = server.provider.clone();
    provider.base_url = "http://external.invalid/v1".into();
    assert!(owner
        .prepare(
            PreparationProvider::external(&provider),
            Access::LocalOnly,
            String::new(),
            "a",
            PreparationIntent::StartupWarm,
            || false
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("privacy"));
}

#[test]
fn cancelling_an_unconfirmed_model_does_not_make_it_installed() {
    let owner = Preparations::default();
    let settings = crate::settings::get_default_settings();
    let provider = settings.post_process_provider("ollama").unwrap();
    let attempt = owner.begin(provider, "unconfirmed-fixture").unwrap();
    drop(attempt);
    let status = owner.readiness(provider, "unconfirmed-fixture", false);
    assert_eq!(status.state, State::Blocked);
    assert!(status.issues.join(" ").contains("cancelled"));
}

#[test]
#[ignore = "opt-in cached metadata observation timing; excludes IPC, actual loading, inference and the installed app"]
fn cached_observation_timing_under_preparation_load() {
    use std::time::Instant;
    let owner = Arc::new(Preparations::default());
    let provider = crate::settings::get_default_settings()
        .post_process_provider("ollama")
        .unwrap()
        .clone();
    let record = owner.begin(&provider, "observed-fixture").unwrap();
    record.finish(SUCCEEDED, None);
    let measure = || {
        (0..10_000)
            .map(|_| {
                let start = Instant::now();
                std::hint::black_box(owner.readiness(&provider, "observed-fixture", true));
                start.elapsed().as_nanos() as u64
            })
            .collect::<Vec<_>>()
    };
    let report = |name: &str, mut times: Vec<u64>| {
        times.sort_unstable();
        println!(
            "{name} samples={} p50_ns={} p95_ns={}",
            times.len(),
            times[times.len() / 2],
            times[times.len() * 95 / 100]
        );
    };
    report("cached_external_readiness", measure());
    let stop = Arc::new(AtomicBool::new(false));
    let workers = (0..4)
        .map(|index| {
            let owner = owner.clone();
            let stop = stop.clone();
            let mut provider = provider.clone();
            provider.base_url = format!("http://127.0.0.1:{}/v1", 2000 + index);
            std::thread::spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    let attempt = owner.begin(&provider, "worker-fixture").unwrap();
                    attempt.finish(SUCCEEDED, None);
                }
            })
        })
        .collect::<Vec<_>>();
    report("cached_external_readiness_four_cold_writers", measure());
    stop.store(true, Ordering::Release);
    for worker in workers {
        worker.join().unwrap();
    }
}

#[tokio::test]
async fn selection_checks_the_configured_inventory_without_loading_model_weights() {
    let owner = Preparations::default();
    let mut server = Server::start("ollama", r#"{"data":[{"id":"a:latest"}]}"#, 200, "").await;
    owner
        .prepare(
            PreparationProvider::external(&server.provider),
            Access::LocalOnly,
            "fixture-selection-key".into(),
            "a",
            PreparationIntent::SelectionCheck,
            || false,
        )
        .await
        .unwrap();
    let request = server.next().await;
    assert!(request.starts_with("GET /v1/models "));
    assert!(request.contains("authorization: Bearer fixture-selection-key"));
    assert!(!request.contains("keep_alive"));
    assert_eq!(
        owner.readiness(&server.provider, "a", true).state,
        State::Installed
    );
}
