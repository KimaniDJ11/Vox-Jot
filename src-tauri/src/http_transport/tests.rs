use super::*;

#[test]
fn privacy_policy_rejects_non_loopback_and_invalid_endpoints() {
    for value in [
        "https://provider.invalid/v1",
        "http://localhost.provider.invalid",
        "http://192.168.1.1",
        "http://[::]",
        "http://user@127.0.0.1",
        "file:///tmp/model",
        "http://127.0.0.1/#private",
    ] {
        assert!(
            Endpoint::parse(value, Access::LocalOnly).is_err(),
            "{value}"
        );
        assert!(!is_local_url(value), "{value}");
    }
    for value in [
        "http://localhost:1234/v1",
        "http://127.0.0.1:8888",
        "http://127.100.1.1",
        "http://[::1]:1234/v1",
        "http://2130706433",
    ] {
        assert!(Endpoint::parse(value, Access::LocalOnly).is_ok(), "{value}");
        assert!(is_local_url(value), "{value}");
    }
    assert!(Endpoint::parse("https://provider.invalid/v1", Access::SelectedProvider).is_ok());
    let endpoint = Endpoint::parse("http://127.0.0.1:1234/v1/", Access::LocalOnly).unwrap();
    assert_eq!(
        endpoint.operation("chat/completions").unwrap().path(),
        "/v1/chat/completions"
    );
    for path in [
        "//provider.invalid/private",
        "http://127.0.0.1:4321/private",
        "http://user@127.0.0.1:1234/private",
        "/private#fragment",
    ] {
        assert!(endpoint.operation(path).is_err(), "{path}");
    }
}

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::process::Command;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

struct Observed {
    peer: SocketAddr,
    line: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}
struct Server {
    url: String,
    requests: mpsc::UnboundedReceiver<Observed>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Server {
    async fn start(status: u16, extra_headers: String) -> Self {
        Self::respond(status, extra_headers, "ok".into(), Duration::ZERO).await
    }
    async fn respond(status: u16, extra_headers: String, body: String, delay: Duration) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let (tx, requests) = mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            loop {
                let (socket, peer) = listener.accept().await.unwrap();
                let tx = tx.clone();
                let extra_headers = extra_headers.clone();
                let body = body.clone();
                connections.spawn(async move {
                    socket.set_nodelay(true).unwrap();
                    let mut socket = BufReader::new(socket);
                    loop {
                        let request = tokio::time::timeout(
                            Duration::from_secs(5), read_request(&mut socket, peer),
                        ).await;
                        let Ok(Ok(Some(request))) = request else { break; };
                        if tx.send(request).is_err() {
                            break;
                        }
                        if !delay.is_zero() {
                            tokio::time::sleep(delay).await;
                        }
                        let response = format!(
                            "HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nContent-Type: application/json\r\n{extra_headers}\r\n{body}",
                            body.len(),
                        );
                        if socket.get_mut().write_all(response.as_bytes()).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });
        Self {
            url,
            requests,
            task,
        }
    }
    async fn next(&mut self) -> Observed {
        tokio::time::timeout(Duration::from_secs(5), self.requests.recv())
            .await
            .unwrap()
            .unwrap()
    }
}
async fn read_request(
    socket: &mut BufReader<TcpStream>,
    peer: SocketAddr,
) -> std::io::Result<Option<Observed>> {
    let mut line = String::new();
    if socket.read_line(&mut line).await? == 0 {
        return Ok(None);
    }
    let mut headers = HashMap::new();
    loop {
        let mut header = String::new();
        if socket.read_line(&mut header).await? == 0 {
            return Ok(None);
        }
        if header == "\r\n" {
            break;
        }
        let (key, value) = header.trim().split_once(':').unwrap();
        headers.insert(key.to_ascii_lowercase(), value.trim().to_string());
    }
    let size = headers
        .get("content-length")
        .map(|v| v.parse::<usize>().unwrap())
        .unwrap_or(0);
    assert!(size < 64 * 1024);
    let mut body = vec![0; size];
    socket.read_exact(&mut body).await?;
    Ok(Some(Observed {
        peer,
        line,
        headers,
        body,
    }))
}
fn provider(url: String) -> crate::settings::PostProcessProvider {
    crate::settings::PostProcessProvider {
        id: "fixture".into(),
        label: "Fixture".into(),
        base_url: url,
        allow_base_url_edit: true,
        models_endpoint: None,
        supports_structured_output: false,
    }
}
fn isolated(name: &str) -> bool {
    if std::env::var("VOX_JOT_TRANSPORT_TEST").as_deref() == Ok(name) {
        return false;
    }
    let result = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
        .env("VOX_JOT_TRANSPORT_TEST", name)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    true
}

#[tokio::test]
async fn reused_connections_keep_provider_credentials_and_owned_sessions_separate() {
    if isolated("http_transport::tests::reused_connections_keep_provider_credentials_and_owned_sessions_separate") { return; }
    let mut server = Server::start(200, String::new()).await;
    let mut provider = provider(server.url.clone());
    let mut peers = Vec::new();
    for (id, secret, expected_header) in [
        (
            "fixture",
            "fixture-key-a",
            Some(("authorization", "Bearer fixture-key-a")),
        ),
        (
            "anthropic",
            "fixture-key-b",
            Some(("x-api-key", "fixture-key-b")),
        ),
        ("fixture", "", None),
    ] {
        provider.id = id.into();
        let request = crate::llm_client::provider_request(
            &provider,
            secret,
            Access::LocalOnly,
            Method::POST,
            &server.url,
        )
        .unwrap()
        .json(&serde_json::json!({"text": "fixture-text"}))
        .build()
        .unwrap();
        let debug = format!("{request:?}");
        if !secret.is_empty() {
            assert!(!debug.contains(secret));
        }
        let client = async_client(Route::Direct, None).unwrap();
        assert_eq!(
            client.execute(request).await.unwrap().text().await.unwrap(),
            "ok"
        );
        let observed = server.next().await;
        peers.push(observed.peer);
        assert_eq!(observed.body, br#"{"text":"fixture-text"}"#);
        for header in ["authorization", "x-api-key"] {
            assert_eq!(
                observed.headers.get(header).map(String::as_str),
                expected_header
                    .filter(|(key, _)| *key == header)
                    .map(|(_, value)| value)
            );
        }
    }
    // Same shared pool, different authenticated children: the nonce/key must
    // belong to the request, never to a cached client or a previous session.
    let endpoint = Endpoint::parse(&server.url, Access::LocalOnly)
        .unwrap()
        .with_connect_timeout(Duration::from_secs(5));
    for nonce in ["owned-session-a", "owned-session-b"] {
        let mut value = reqwest::header::HeaderValue::from_str(nonce).unwrap();
        value.set_sensitive(true);
        endpoint
            .get()
            .unwrap()
            .header("x-vox-jot-runtime-session", value)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(
            server.next().await.headers["x-vox-jot-runtime-session"],
            nonce
        );
    }
    endpoint
        .get()
        .unwrap()
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let anonymous = server.next().await;
    assert!(!anonymous.headers.contains_key("authorization"));
    assert!(!anonymous.headers.contains_key("x-vox-jot-runtime-session"));
    assert!(
        peers.iter().all(|peer| *peer == peers[0]),
        "text requests did not reuse one TCP connection"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redirects_never_replay_text_audio_or_cli_credentials() {
    let destination = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let destination_url = format!("http://{}/escape", destination.local_addr().unwrap());
    for status in [301, 302, 303, 307, 308] {
        let mut source = Server::start(status, format!("Location: {destination_url}\r\n")).await;
        let endpoint = Endpoint::parse(&source.url, Access::LocalOnly).unwrap();
        let response = endpoint
            .post()
            .unwrap()
            .header("authorization", "Bearer fixture-secret")
            .body("fixture-private-text")
            .timeout(Duration::from_secs(3))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), status);
        let captured = source.next().await;
        assert_eq!(captured.body, b"fixture-private-text");
        assert_eq!(captured.headers["authorization"], "Bearer fixture-secret");
        let blocking = endpoint.clone();
        tokio::task::spawn_blocking(move || {
            let response = blocking
                .blocking_post(blocking.operation("audio").unwrap(), Duration::from_secs(3))
                .unwrap()
                .header("authorization", "Bearer fixture-secret")
                .send(b"fixture-private-audio")
                .unwrap();
            assert_eq!(response.status().as_u16(), status);
        })
        .await
        .unwrap();
        assert_eq!(source.next().await.body, b"fixture-private-audio");
        tokio::task::spawn_blocking(move || {
            let response = endpoint
                .blocking_request(Method::POST, endpoint.operation("cli").unwrap())
                .unwrap()
                .header("x-vox-jot-api-token", "fixture-cli-token")
                .body("fixture-cli-audio")
                .timeout(Duration::from_secs(3))
                .send()
                .unwrap();
            assert_eq!(response.status().as_u16(), status);
        })
        .await
        .unwrap();
        assert_eq!(
            source.next().await.headers["x-vox-jot-api-token"],
            "fixture-cli-token"
        );
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(75), destination.accept())
            .await
            .is_err(),
        "a redirected destination received a connection"
    );
}

#[test]
fn loopback_bypasses_environment_proxies_while_cloud_uses_selected_proxy() {
    const NAME: &str = "http_transport::tests::loopback_bypasses_environment_proxies_while_cloud_uses_selected_proxy";
    if std::env::var("VOX_JOT_TRANSPORT_TEST").as_deref() != Ok(NAME) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let proxy = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            let mut captured = Vec::new();
            while captured.len() < 2 && std::time::Instant::now() < deadline {
                let (mut socket, _) = match listener.accept() {
                    Ok(connection) => connection,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(error) => panic!("{error}"),
                };
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut reader = std::io::BufReader::new(&mut socket);
                let mut request = String::new();
                loop {
                    let mut line = String::new();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    request.push_str(&line);
                    if line == "\r\n" {
                        break;
                    }
                }
                if request.starts_with("CONNECT ") {
                    reader
                        .get_mut()
                        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                        .unwrap();
                    loop {
                        let mut line = String::new();
                        assert!(reader.read_line(&mut line).unwrap() > 0);
                        request.push_str(&line);
                        if line == "\r\n" {
                            break;
                        }
                    }
                }
                captured.push(request);
                reader
                    .get_mut()
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    )
                    .unwrap();
            }
            captured
        });
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME, "--nocapture", "--test-threads=1"])
            .env("VOX_JOT_TRANSPORT_TEST", NAME)
            .env("HTTP_PROXY", &proxy)
            .env("http_proxy", &proxy)
            .env("HTTPS_PROXY", &proxy)
            .env("https_proxy", &proxy)
            .env("ALL_PROXY", &proxy)
            .env("all_proxy", &proxy)
            .env("NO_PROXY", "")
            .env("no_proxy", "")
            .output()
            .unwrap();
        let captured = server.join().unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(captured.len(), 2);
        assert!(captured[0].starts_with("GET http://provider.invalid/explicit-cloud "));
        assert!(captured[1].starts_with("CONNECT provider.invalid:80 "));
        assert!(captured[1].contains("GET /explicit-cloud "));
        return;
    }
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let mut server = Server::start(200, String::new()).await;
            let endpoint = Endpoint::parse(&server.url, Access::LocalOnly).unwrap();
            endpoint
                .get()
                .unwrap()
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap();
            let blocking = endpoint.clone();
            tokio::task::spawn_blocking(move || {
                let mut response = blocking
                    .blocking_get(blocking.operation("owned").unwrap(), Duration::from_secs(3))
                    .unwrap()
                    .call()
                    .unwrap();
                assert_eq!(response.body_mut().read_to_string().unwrap(), "ok");
                let response = blocking
                    .blocking_request(Method::GET, blocking.operation("cli").unwrap())
                    .unwrap()
                    .timeout(Duration::from_secs(3))
                    .send()
                    .unwrap();
                assert_eq!(response.text().unwrap(), "ok");
            })
            .await
            .unwrap();
            for _ in 0..3 {
                assert!(server.next().await.line.starts_with("GET /"));
            }
            let local_named = Endpoint::parse(
                &server.url.replace("127.0.0.1", "localhost"),
                Access::LocalOnly,
            )
            .unwrap();
            local_named
                .get()
                .unwrap()
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap();
            server.next().await;
            tokio::task::spawn_blocking(move || {
                let mut response = local_named
                    .blocking_get(
                        local_named.operation("named-owned").unwrap(),
                        Duration::from_secs(3),
                    )
                    .unwrap()
                    .call()
                    .unwrap();
                assert_eq!(response.body_mut().read_to_string().unwrap(), "ok");
            })
            .await
            .unwrap();
            server.next().await;
            let cloud = Endpoint::parse(
                "http://provider.invalid/explicit-cloud",
                Access::SelectedProvider,
            )
            .unwrap();
            assert_eq!(
                cloud
                    .get()
                    .unwrap()
                    .timeout(Duration::from_secs(3))
                    .send()
                    .await
                    .unwrap()
                    .text()
                    .await
                    .unwrap(),
                "ok"
            );
            tokio::task::spawn_blocking(move || {
                let mut response = cloud
                    .blocking_get(
                        cloud.operation("explicit-cloud").unwrap(),
                        Duration::from_secs(3),
                    )
                    .unwrap()
                    .call()
                    .unwrap();
                assert_eq!(response.body_mut().read_to_string().unwrap(), "ok");
            })
            .await
            .unwrap();
        });
}

#[test]
fn clients_follow_runtime_lifetimes_without_unbounded_driver_retention() {
    for _ in 0..12 {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let mut server = Server::start(200, String::new()).await;
                let endpoint = Endpoint::parse(&server.url, Access::LocalOnly).unwrap();
                for _ in 0..2 {
                    assert_eq!(
                        endpoint
                            .get()
                            .unwrap()
                            .send()
                            .await
                            .unwrap()
                            .text()
                            .await
                            .unwrap(),
                        "ok"
                    );
                    server.next().await;
                }
                assert!(CLIENTS.load().as_ref().unwrap().len() <= MAX_POOLS);
            });
    }
}

#[tokio::test]
async fn text_schema_streaming_warmup_and_catalog_keep_their_operation_contracts() {
    let mut chat = Server::respond(
        200,
        String::new(),
        r#"{"choices":[{"message":{"content":"fixture-result"}}]}"#.into(),
        Duration::ZERO,
    )
    .await;
    let chat_provider = provider(format!("{}v1", chat.url));
    let result = crate::llm_client::send_chat_completion_with_schema(
        None,
        &chat_provider,
        Access::LocalOnly,
        "fixture-key".into(),
        "fixture-model",
        "fixture-private-input".into(),
        Some("fixture-system".into()),
        Some(serde_json::json!({"type":"object"})),
    )
    .await
    .unwrap();
    assert_eq!(result.as_deref(), Some("fixture-result"));
    let request = chat.next().await;
    assert!(request.line.starts_with("POST /v1/chat/completions "));
    assert_eq!(request.headers["authorization"], "Bearer fixture-key");
    let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(body["model"], "fixture-model");
    assert_eq!(body["messages"][0]["content"], "fixture-system");
    assert_eq!(body["messages"][1]["content"], "fixture-private-input");
    assert_eq!(
        body["response_format"]["json_schema"]["schema"]["type"],
        "object"
    );

    let mut ollama = Server::respond(200, String::new(), "{\"message\":{\"content\":\"fixture-\"},\"done\":false}\n{\"message\":{\"content\":\"stream\"},\"done\":true}\n".into(), Duration::ZERO).await;
    let mut local = provider(format!("{}v1", ollama.url));
    local.id = crate::settings::OLLAMA_PROVIDER_ID.into();
    let (chunks, mut updates) = mpsc::channel(8);
    let result = crate::llm_client::send_chat_completion_with_schema_streaming(
        None,
        &local,
        Access::LocalOnly,
        String::new(),
        "fixture-model",
        "fixture-input".into(),
        None,
        None,
        Some(chunks),
    )
    .await
    .unwrap();
    assert_eq!(result.as_deref(), Some("fixture-stream"));
    assert_eq!(updates.recv().await.as_deref(), Some("fixture-"));
    assert_eq!(updates.recv().await.as_deref(), Some("fixture-stream"));
    assert!(ollama.next().await.line.starts_with("POST /api/chat "));
    let mut warm = Server::respond(
        200,
        String::new(),
        r#"{"model":"fixture-model","done":true,"done_reason":"load"}"#.into(),
        Duration::ZERO,
    )
    .await;
    local.base_url = format!("{}v1", warm.url);
    crate::external_llm::Preparations::default()
        .prepare(
            crate::external_llm::PreparationProvider::external(&local),
            Access::LocalOnly,
            String::new(),
            "fixture-model",
            crate::external_llm::PreparationIntent::StartupWarm,
            || false,
        )
        .await
        .unwrap();
    let request = warm.next().await;
    assert!(request.line.starts_with("POST /api/generate "));
    let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(body["keep_alive"], "30m");
    assert_eq!(body["stream"], false);

    let mut catalog = Server::respond(
        200,
        String::new(),
        r#"{"data":[{"id":"fixture-model"}]}"#.into(),
        Duration::ZERO,
    )
    .await;
    let custom = provider(format!("{}v1", catalog.url));
    assert_eq!(
        crate::llm_client::fetch_models(&custom, Access::LocalOnly, String::new())
            .await
            .unwrap(),
        vec!["fixture-model"]
    );
    assert!(catalog.next().await.line.starts_with("GET /v1/models "));

    let remote = provider("http://provider.invalid/v1".into());
    assert!(crate::llm_client::send_chat_completion(
        None,
        &remote,
        Access::LocalOnly,
        String::new(),
        "fixture-model",
        "private".into()
    )
    .await
    .unwrap_err()
    .contains("privacy"));
    assert!(
        crate::llm_client::fetch_models(&remote, Access::LocalOnly, String::new())
            .await
            .unwrap_err()
            .contains("privacy")
    );
    let mut remote = remote;
    remote.id = crate::settings::OLLAMA_PROVIDER_ID.into();
    assert!(crate::external_llm::Preparations::default()
        .prepare(
            crate::external_llm::PreparationProvider::external(&remote),
            Access::LocalOnly,
            String::new(),
            "fixture-model",
            crate::external_llm::PreparationIntent::StartupWarm,
            || false
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("privacy"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stalled_model_does_not_serialize_unrelated_model_requests() {
    let mut stalled =
        Server::respond(200, String::new(), "ok".into(), Duration::from_secs(2)).await;
    let slow = Endpoint::parse(&stalled.url, Access::LocalOnly).unwrap();
    let waiting = tokio::spawn(async move { slow.get().unwrap().send().await });
    stalled.next().await;
    let mut ready = Server::start(200, String::new()).await;
    let endpoint = Endpoint::parse(&ready.url, Access::LocalOnly).unwrap();
    let response = tokio::time::timeout(Duration::from_millis(500), endpoint.get().unwrap().send())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(response.text().await.unwrap(), "ok");
    ready.next().await;
    waiting.abort();
    assert!(waiting.await.unwrap_err().is_cancelled());
    assert_eq!(
        endpoint
            .get()
            .unwrap()
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "ok"
    );
    ready.next().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "opt-in source HTTP transport timing; excludes actual inference, IPC, devices and installed app"]
async fn warm_transport_timing() {
    let mut server = Server::start(200, String::new()).await;
    let endpoint = Endpoint::parse(&server.url, Access::LocalOnly).unwrap();
    endpoint
        .get()
        .unwrap()
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    server.next().await;
    fn report(name: &str, mut values: Vec<std::time::Duration>) {
        values.sort();
        println!(
            "{name} samples={} p50_us={:.3} p95_us={:.3}",
            values.len(),
            values[values.len() / 2].as_secs_f64() * 1e6,
            values[values.len() * 95 / 100].as_secs_f64() * 1e6
        );
    }
    let mut cached = Vec::new();
    let mut previous = Vec::new();
    for _ in 0..200 {
        let start = std::time::Instant::now();
        std::hint::black_box(endpoint.get().unwrap().build().unwrap());
        cached.push(start.elapsed());
        let start = std::time::Instant::now();
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        std::hint::black_box(client.get(&server.url).build().unwrap());
        previous.push(start.elapsed());
    }
    report("cached_request_build", cached);
    report("prior_per_request_client_build", previous);
    let mut http = Vec::new();
    let mut peers = std::collections::HashSet::new();
    for _ in 0..200 {
        let start = std::time::Instant::now();
        endpoint
            .get()
            .unwrap()
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        http.push(start.elapsed());
        peers.insert(server.next().await.peer);
    }
    assert_eq!(peers.len(), 1);
    report("local_warm_http", http);
    let mut slow_server =
        Server::respond(200, String::new(), "ok".into(), Duration::from_secs(3)).await;
    let slow = Endpoint::parse(&slow_server.url, Access::LocalOnly).unwrap();
    let pending = tokio::spawn(async move { slow.get().unwrap().send().await });
    slow_server.next().await;
    let mut concurrent = Vec::new();
    for _ in 0..200 {
        let start = std::time::Instant::now();
        endpoint
            .get()
            .unwrap()
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        concurrent.push(start.elapsed());
        server.next().await;
    }
    pending.abort();
    let _ = pending.await;
    report("local_warm_http_while_other_model_stalled", concurrent);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ipv6_loopback_remains_usable_for_async_and_blocking_owned_control() {
    let listener = TcpListener::bind("[::1]:0").await.unwrap();
    let endpoint = Endpoint::parse(
        &format!("http://{}/", listener.local_addr().unwrap()),
        Access::LocalOnly,
    )
    .unwrap();
    let server = tokio::spawn(async move {
        let router =
            axum::Router::new().route("/", axum::routing::get(|| async { "ipv6-fixture" }));
        axum::serve(listener, router).await.unwrap();
    });
    assert_eq!(
        endpoint
            .get()
            .unwrap()
            .timeout(Duration::from_secs(3))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "ipv6-fixture"
    );
    tokio::task::spawn_blocking(move || {
        let mut response = endpoint
            .blocking_get(endpoint.operation("/").unwrap(), Duration::from_secs(3))
            .unwrap()
            .call()
            .unwrap();
        assert_eq!(
            response.body_mut().read_to_string().unwrap(),
            "ipv6-fixture"
        );
    })
    .await
    .unwrap();
    server.abort();
}
