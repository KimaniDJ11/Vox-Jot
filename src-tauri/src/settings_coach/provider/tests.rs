use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn fixture(
    status: &str,
    body: Vec<u8>,
) -> (
    PostProcessProvider,
    tokio::task::JoinHandle<(String, serde_json::Value)>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let status = status.to_string();
    let worker = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut bytes = Vec::new();
        let mut buf = [0; 8192];
        let (header, payload) = loop {
            let n = socket.read(&mut buf).await.unwrap();
            assert!(n > 0);
            bytes.extend_from_slice(&buf[..n]);
            if let Some(end) = bytes.windows(4).position(|b| b == b"\r\n\r\n") {
                let header = String::from_utf8(bytes[..end].to_vec()).unwrap();
                let len: usize = header
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length: ")
                            .map(|n| n.parse().unwrap())
                    })
                    .unwrap();
                if bytes.len() >= end + 4 + len {
                    break (
                        header,
                        serde_json::from_slice(&bytes[end + 4..end + 4 + len]).unwrap(),
                    );
                }
            }
        };
        let response = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
        socket.write_all(response.as_bytes()).await.unwrap();
        let _ = socket.write_all(&body).await;
        (header, payload)
    });
    (
        PostProcessProvider {
            id: "custom".into(),
            label: "test".into(),
            base_url: format!("http://{address}/v1"),
            allow_base_url_edit: true,
            models_endpoint: None,
            supports_structured_output: false,
        },
        worker,
    )
}
fn messages() -> Vec<Message> {
    vec![
        Message {
            role: "system",
            content: "catalog instructions".into(),
        },
        Message {
            role: "user",
            content: "earlier".into(),
        },
        Message {
            role: "assistant",
            content: "earlier answer".into(),
        },
        Message {
            role: "user",
            content: "current once".into(),
        },
    ]
}

#[tokio::test]
async fn selected_openai_compatible_provider_receives_canonical_multiturn_body_and_auth() {
    let (provider, worker) = fixture(
        "200 OK",
        br#"{"choices":[{"message":{"content":"Open settings."}}]}"#.to_vec(),
    )
    .await;
    assert_eq!(
        http_answer(
            &provider,
            "fixture-credential",
            Access::LocalOnly,
            "model-id",
            messages()
        )
        .await
        .unwrap(),
        "Open settings."
    );
    let (headers, body) = worker.await.unwrap();
    assert!(headers.starts_with("POST /v1/chat/completions "));
    assert!(headers
        .to_ascii_lowercase()
        .contains("authorization: bearer fixture-credential"));
    assert_eq!(body["model"], "model-id");
    assert_eq!(body["messages"].as_array().unwrap().len(), 4);
    assert_eq!(body["messages"][3]["content"], "current once");
}

#[tokio::test]
async fn anthropic_uses_messages_protocol_with_top_level_system_and_text_blocks() {
    let (mut provider, worker) = fixture("200 OK", br#"{"content":[{"type":"text","text":"First"},{"type":"thinking","thinking":"omit"},{"type":"text","text":"Second"}]}"#.to_vec()).await;
    provider.id = "anthropic".into();
    assert_eq!(
        http_answer(
            &provider,
            "fixture-credential",
            Access::LocalOnly,
            "model-id",
            messages()
        )
        .await
        .unwrap(),
        "First\nSecond"
    );
    let (headers, body) = worker.await.unwrap();
    assert!(headers.starts_with("POST /v1/messages "));
    assert!(headers
        .to_ascii_lowercase()
        .contains("x-api-key: fixture-credential"));
    assert!(!headers.to_ascii_lowercase().contains("authorization:"));
    assert_eq!(body["system"], "catalog instructions");
    assert_eq!(body["messages"].as_array().unwrap().len(), 3);
    assert_eq!(body["messages"][0]["role"], "user");
}

#[tokio::test]
async fn invalid_empty_oversized_and_http_failures_are_retryable_without_private_error_body() {
    for (status, body) in [
        ("200 OK", b"not json".to_vec()),
        ("200 OK", b"{}".to_vec()),
        ("200 OK", vec![b' '; 128 * 1024 + 1]),
        ("401 Unauthorized", b"PRIVATE_PROMPT_NOT_FOR_LOGS".to_vec()),
    ] {
        let (provider, worker) = fixture(status, body).await;
        let error = http_answer(&provider, "", Access::LocalOnly, "model", messages())
            .await
            .unwrap_err();
        assert!(!error.contains("PRIVATE_PROMPT_NOT_FOR_LOGS"));
        worker.await.unwrap();
    }
}

#[tokio::test]
async fn privacy_rejects_remote_provider_before_any_request() {
    let provider = PostProcessProvider {
        id: "custom".into(),
        label: "test".into(),
        base_url: "https://example.com/v1".into(),
        allow_base_url_edit: true,
        models_endpoint: None,
        supports_structured_output: false,
    };
    assert!(
        http_answer(&provider, "", Access::LocalOnly, "model", messages())
            .await
            .is_err()
    );
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[tokio::test]
#[ignore = "opt-in actual Apple FoundationModels inference, separate from installed UI acceptance"]
async fn real_builtin_apple_coach_answers_and_routes_from_actual_catalog() {
    let coach = SettingsCoach::default();
    let id = coach.open("main").unwrap();
    let catalog = super::super::catalog::catalog(&settings::get_default_settings());
    let started = std::time::Instant::now();
    let reply = coach.exchange("main", &id,
        "Where in Vox Jot can I change my keyboard shortcut? Give a short answer and link the correct settings section.".into(),
        &catalog, |messages, token| coach.native_answer(token, move || apple_answer(messages))).await.unwrap();
    assert!(!reply.answer.is_empty());
    assert!(
        reply.actions.iter().any(|a| a.section_id == "shortcuts"),
        "no canonical shortcut action: {reply:?}"
    );
    println!("actual built-in Apple Settings Coach completed in {:.3}s; answer_chars={}, canonical_action=shortcuts", started.elapsed().as_secs_f64(), reply.answer.chars().count());
    coach.close("main", &id);
    coach.shutdown_and_drain(Duration::from_secs(5)).unwrap();
}

#[tokio::test]
async fn closing_native_coach_view_drops_an_actual_pending_http_request() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (sent, entered) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut received = Vec::new();
        let mut buf = [0; 8192];
        loop {
            let n = socket.read(&mut buf).await.unwrap();
            assert!(n > 0);
            received.extend_from_slice(&buf[..n]);
            if let Some(end) = received.windows(4).position(|b| b == b"\r\n\r\n") {
                let header = String::from_utf8(received[..end].to_vec()).unwrap();
                let length: usize = header
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length: ")
                            .map(|n| n.parse().unwrap())
                    })
                    .unwrap();
                if received.len() >= end + 4 + length {
                    break;
                }
            }
        }
        let _ = sent.send(());
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), socket.read(&mut buf))
                .await
                .unwrap()
                .unwrap(),
            0
        );
    });
    let provider = PostProcessProvider {
        id: "custom".into(),
        label: "test".into(),
        base_url: format!("http://{address}/v1"),
        allow_base_url_edit: true,
        models_endpoint: None,
        supports_structured_output: false,
    };
    let coach = Arc::new(SettingsCoach::default());
    let id = coach.open("main").unwrap();
    let request = {
        let coach = coach.clone();
        tokio::spawn(async move {
            coach
                .exchange("main", &id, "question".into(), &[], |messages, _| {
                    http_answer(&provider, "", Access::LocalOnly, "model", messages)
                })
                .await
        })
    };
    entered.await.unwrap();
    let started = std::time::Instant::now();
    coach.end_window("main");
    assert!(tokio::time::timeout(Duration::from_millis(100), request)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err()
        .contains("cancelled"));
    server.await.unwrap();
    println!(
        "actual pending Coach HTTP cancellation/drain: {}us",
        started.elapsed().as_micros()
    );
}
