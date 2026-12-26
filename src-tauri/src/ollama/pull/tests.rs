use super::*;
use crate::http_transport::{Access, Endpoint};
use std::{
    io::{Read, Write},
    sync::atomic::Ordering,
    time::Duration,
};

#[test]
fn fragmented_utf8_json_records_are_decoded_once_and_require_a_success_record() {
    let wire = "{\"status\":\"pulling résumé\",\"total\":100,\"completed\":50}\n{\"status\":\"success\"}\n".as_bytes();
    for split in 1..wire.len() {
        let mut parser = Records::default();
        let mut events = Vec::new();
        assert!(!parser
            .feed(&wire[..split], &mut |p| events.push(p))
            .unwrap());
        assert!(parser
            .feed(&wire[split..], &mut |p| events.push(p))
            .unwrap());
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].status, "pulling résumé");
        assert_eq!(events[0].percent, 50);
        assert_eq!(events[1].status, "success");
    }
}

#[test]
fn complete_final_record_without_newline_is_accepted_but_empty_or_unconfirmed_eof_is_not() {
    for wire in [
        b"".as_slice(),
        b"{\"status\":\"pulling manifest\"}\n",
        b"{\"status\":\"succ",
    ] {
        let mut parser = Records::default();
        parser.feed(wire, &mut |_| {}).unwrap();
        assert!(parser.finish(&mut |_| {}).is_err());
    }
    let mut parser = Records::default();
    assert!(!parser
        .feed(b"{\"status\":\"success\"}", &mut |_| {})
        .unwrap());
    parser.finish(&mut |_| {}).unwrap();
}

#[test]
fn invalid_json_provider_errors_and_invalid_counts_never_publish_success() {
    for wire in [
        b"not-json\n".as_slice(),
        b"{\"error\":\"download denied\"}\n",
        b"{}\n",
        b"{\"status\":\"success\",\"completed\":-1}\n",
    ] {
        let mut parser = Records::default();
        let mut published = false;
        assert!(parser.feed(wire, &mut |_| published = true).is_err());
        assert!(!published);
    }
    let mut parser = Records::default();
    assert!(parser
        .feed(&vec![b'x'; 1024 * 1024 + 1], &mut |_| {})
        .is_err());
    assert!(parser.pending.is_empty());
}

fn server(status: u16, bytes: Vec<u8>) -> (Endpoint, std::thread::JoinHandle<()>) {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let endpoint = Endpoint::parse(
        &format!("http://{}", server.server_addr()),
        Access::LocalOnly,
    )
    .unwrap();
    let worker = std::thread::spawn(move || {
        let mut request = server
            .recv_timeout(Duration::from_secs(4))
            .unwrap()
            .unwrap();
        assert_eq!(request.url(), "/api/pull");
        assert_eq!(request.method(), &tiny_http::Method::Post);
        let mut body = String::new();
        request.as_reader().read_to_string(&mut body).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({"model":"demo:model","stream":true})
        );
        // A bounded error reader may close the connection before a large
        // response finishes writing. That must not orphan this fixture server.
        let _ = request.respond(tiny_http::Response::from_data(bytes).with_status_code(status));
    });
    (endpoint, worker)
}

fn request(endpoint: &Endpoint) -> reqwest::RequestBuilder {
    endpoint
        .request(
            reqwest::Method::POST,
            endpoint.operation("api/pull").unwrap(),
        )
        .unwrap()
        .json(&serde_json::json!({"model":"demo:model","stream":true}))
}

#[tokio::test]
async fn actual_local_request_uses_documented_model_field_and_only_confirms_explicit_success() {
    for confirmed in [false, true] {
        let body = if confirmed {
            b"{\"status\":\"pulling manifest\"}\n{\"status\":\"success\"}".to_vec()
        } else {
            b"{\"status\":\"pulling manifest\"}\n".to_vec()
        };
        let (endpoint, server) = server(200, body);
        let mut progress = Vec::new();
        let result = transfer(request(&endpoint), None, |p| progress.push(p.status)).await;
        assert_eq!(result.is_ok(), confirmed);
        assert_eq!(
            progress.last().unwrap(),
            if confirmed {
                "success"
            } else {
                "pulling manifest"
            }
        );
        server.join().unwrap();
    }
}

#[tokio::test]
async fn http_error_bodies_are_bounded_and_do_not_turn_into_transfer_success() {
    let (endpoint, server) = server(500, vec![b'x'; 20 * 1024]);
    let error = transfer(request(&endpoint), None, |_| {
        panic!("error response published progress")
    })
    .await
    .unwrap_err();
    assert!(error.contains("500"));
    assert!(error.len() < 17 * 1024);
    server.join().unwrap();
}

#[tokio::test]
async fn cancellation_wakes_stalled_headers_and_body_without_waiting_for_the_provider() {
    for headers in [false, true] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = Endpoint::parse(
            &format!("http://{}", listener.local_addr().unwrap()),
            Access::LocalOnly,
        )
        .unwrap();
        let (entered, ready) = tokio::sync::oneshot::channel();
        let (finish, exit) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut bytes = [0_u8; 8192];
            assert!(stream.read(&mut bytes).unwrap() > 0);
            if headers {
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n{\"status\":\"pulling",
                    )
                    .unwrap();
            }
            entered.send(()).unwrap();
            let _ = exit.recv_timeout(Duration::from_secs(4));
        });
        let flag = Arc::new(AtomicBool::new(false));
        let cancel = flag.clone();
        let worker =
            tokio::spawn(async move { transfer(request(&endpoint), Some(&cancel), |_| {}).await });
        tokio::time::timeout(Duration::from_secs(3), ready)
            .await
            .unwrap()
            .unwrap();
        flag.store(true, Ordering::Release);
        let error = tokio::time::timeout(Duration::from_millis(400), worker)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert!(artifact_download::is_cancelled_error(&error));
        finish.send(()).unwrap();
        server.join().unwrap();
    }
}
