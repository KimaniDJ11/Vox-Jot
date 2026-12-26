//! A prepared job keeps its model and execution slot through actual server drain.
use super::{drain::DrainFence, ModelLease};
use crate::owned_speech_runtime::{SpeechOperation, SpeechRuntimeSession};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::Duration;

pub(crate) struct Drained(u64);

pub(crate) struct Job {
    revision: u64,
    confirmed: AtomicBool,
    session: Arc<SpeechRuntimeSession>,
    fence: Mutex<Option<DrainFence>>,
    runtime: tokio::runtime::Handle,
}

impl Job {
    pub(crate) fn new<F>(
        session: Arc<SpeechRuntimeSession>,
        model: ModelLease,
        retained: Option<Box<dyn Send>>,
        runtime: tokio::runtime::Handle,
        stop: F,
    ) -> Arc<Self>
    where
        F: FnOnce(Arc<SpeechRuntimeSession>) + Send + 'static,
    {
        Arc::new(Self {
            revision: session.next_job_revision(),
            confirmed: AtomicBool::new(false),
            session: session.clone(),
            runtime,
            fence: Mutex::new(Some(DrainFence {
                session,
                model: Some(model),
                stop: Some(Box::new(stop)),
                admission: None,
                retained,
            })),
        })
    }
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }
    pub(crate) fn drain_proof(&self, headers: &reqwest::header::HeaderMap) -> Option<Drained> {
        headers
            .get("x-vox-jot-job-drained")?
            .to_str()
            .ok()?
            .parse::<u64>()
            .ok()
            .map(Drained)
    }
    pub(crate) fn confirm_drained(&self, proof: Option<Drained>) -> bool {
        if proof.is_some_and(|proof| proof.0 == self.revision) {
            self.confirmed.store(true, Ordering::Release);
            true
        } else {
            false
        }
    }

    /// Inventory can install dependencies/load models, so its actual execution
    /// uses the same model/drain fence as synthesis. Control work only: never
    /// called by a recording/inference chunk.
    pub(crate) async fn voices<T: serde::de::DeserializeOwned>(
        &self,
        binding: &super::ModelBinding,
        cancelled: &AtomicBool,
    ) -> Result<T, String> {
        let request = async {
            let response = self
                .session
                .request(SpeechOperation::Voices, Duration::from_secs(600))?
                .query(binding)
                .query(&[("job_revision", self.revision)])
                .send()
                .await
                .map_err(|error| format!("Speech voice listing failed: {error}"))?;
            let status = response.status();
            let proof = self.drain_proof(response.headers());
            let body = response
                .text()
                .await
                .map_err(|error| format!("Invalid Speech voice inventory: {error}"))?;
            if !status.is_success() {
                return Err(format!(
                    "Speech voice listing failed: {}",
                    crate::tts::sidecar::sidecar_error_detail(&body)
                ));
            }
            let voices = serde_json::from_str::<T>(&body)
                .map_err(|error| format!("Invalid Speech voice inventory: {error}"))?;
            if !self.confirm_drained(proof) {
                return Err(
                    "The Speech voice inventory did not acknowledge this exact job's drain.".into(),
                );
            }
            Ok(voices)
        };
        tokio::pin!(request);
        loop {
            if cancelled.load(Ordering::Acquire) {
                return Err("Speech voice listing was cancelled.".into());
            }
            tokio::select! {
                result = &mut request => {
                    if cancelled.load(Ordering::Acquire) {
                        return Err("Speech voice listing was cancelled.".into());
                    }
                    return result;
                },
                _ = tokio::time::sleep(Duration::from_millis(50)) => {},
            }
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        let Some(mut fence) = self
            .fence
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        else {
            return;
        };
        if self.confirmed.load(Ordering::Acquire) {
            fence.acknowledged();
            return; // final response proved drain; ordinary scope release only.
        }
        let revision = self.revision;
        let session = self.session.clone();
        // Only abandoned/failed jobs need a background control request.
        // The fence owns all resources if this cleanup future is abandoned.
        self.runtime.spawn(async move {
            let drained = async {
                let response = session
                    .adapter_post("listen/close-job", Duration::from_secs(15))?
                    .json(&serde_json::json!({"job_revision": revision}))
                    .send()
                    .await
                    .map_err(|e| e.to_string())?
                    .error_for_status()
                    .map_err(|e| e.to_string())?
                    .json::<serde_json::Value>()
                    .await
                    .map_err(|e| e.to_string())?;
                if response["status"] == "drained" && response["job_revision"] == revision {
                    Ok(())
                } else {
                    Err("Invalid Speech job drain acknowledgment.".to_string())
                }
            }
            .await;
            if drained.is_ok() {
                fence.acknowledged();
            } else if let Err(error) = fence.reap(Arc::new(AtomicBool::new(true))).await {
                log::error!("Speech job teardown retained its resources: {error}");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{atomic::Ordering, mpsc};

    struct Retained(Arc<AtomicBool>);
    impl Drop for Retained {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }

    fn fixture() -> (
        tempfile::TempDir,
        super::super::RootCache,
        &'static crate::tts::catalog::ManagedRuntimeModelDefinition,
        ModelLease,
    ) {
        let root = tempfile::tempdir().unwrap();
        let definition = super::super::definition("kokoro", "kokoro-82m-v1.0").unwrap();
        let checkpoint = root.path().join(definition.layout.checkpoint_dirs[0]);
        for file in definition.layout.required_files {
            let file = checkpoint.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "structural fixture, not weights").unwrap();
        }
        for directory in definition.layout.required_dirs {
            let directory = checkpoint.join(directory);
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(directory.join("fixture"), "controlled").unwrap();
        }
        let cache = super::super::RootCache::default();
        let model = cache
            .discover(definition, root.path(), root.path())
            .unwrap()
            .unwrap();
        (root, cache, definition, model)
    }

    fn inventory_request(stream: &mut std::net::TcpStream) -> (String, serde_json::Value) {
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        let mut first = String::new();
        reader.read_line(&mut first).unwrap();
        let mut length = 0;
        let mut authenticated = false;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(!line.is_empty(), "incomplete controlled request");
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse::<usize>().unwrap();
            }
            authenticated |= line
                .to_ascii_lowercase()
                .starts_with("authorization: bearer controlled-test");
        }
        assert!(authenticated && length < 4096);
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        (
            first,
            if length == 0 {
                serde_json::Value::Null
            } else {
                serde_json::from_slice(&body).unwrap()
            },
        )
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn inventory_requires_exact_final_proof_and_failure_keeps_model_until_close_ack() {
        for case in ["valid", "wrong", "missing", "provider-error"] {
            let (root, cache, definition, model) = fixture();
            let binding = model.binding().clone();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let session = SpeechRuntimeSession::controlled_test_session(
                listener.local_addr().unwrap().port(),
            );
            let released = Arc::new(AtomicBool::new(false));
            let (closing, closed) = mpsc::channel();
            let (release, allowed) = mpsc::channel();
            let job = Job::new(
                session,
                model,
                Some(Box::new(Retained(released.clone()))),
                tokio::runtime::Handle::current(),
                |_| panic!("controlled inventory failed exact drain"),
            );
            let revision = job.revision();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let (request, _) = inventory_request(&mut stream);
                let target = request.split_whitespace().nth(1).unwrap();
                let url = reqwest::Url::parse(&format!("http://127.0.0.1{target}")).unwrap();
                assert_eq!(url.path(), "/listen/voices");
                let query = url
                    .query_pairs()
                    .into_owned()
                    .collect::<std::collections::HashMap<_, _>>();
                assert_eq!(query["job_revision"], revision.to_string());
                assert_eq!(query["provider_id"], "kokoro");
                assert_eq!(query["model_id"], "kokoro-82m-v1.0");
                assert!(query.contains_key("model_generation") && query.contains_key("model_root"));
                let body = if case == "provider-error" {
                    r#"{"detail":"Controlled dependency setup failed. Retry preparation."}"#
                } else {
                    r#"[{"id":"actual-controlled","label":"Controlled voice"}]"#
                };
                let status = if case == "provider-error" {
                    "500 Internal Server Error"
                } else {
                    "200 OK"
                };
                let header = match case {
                    "valid" => format!("x-vox-jot-job-drained: {revision}\r\n"),
                    "wrong" => format!("x-vox-jot-job-drained: {}\r\n", revision + 1),
                    _ => String::new(),
                };
                write!(stream,"HTTP/1.1 {status}\r\n{header}Content-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
                if case != "valid" {
                    let (mut close, _) = listener.accept().unwrap();
                    let (request, body) = inventory_request(&mut close);
                    assert!(request.starts_with("POST /listen/close-job "));
                    assert_eq!(body["job_revision"], revision);
                    closing.send(()).unwrap();
                    allowed.recv_timeout(Duration::from_secs(5)).unwrap();
                    let body =
                        serde_json::json!({"status":"drained","job_revision":revision}).to_string();
                    write!(close,"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
                }
                listener
            });
            let result = job
                .voices::<Vec<serde_json::Value>>(&binding, &AtomicBool::new(false))
                .await;
            if case == "valid" {
                assert_eq!(result.unwrap()[0]["id"], "actual-controlled");
            } else if case == "provider-error" {
                assert!(result
                    .unwrap_err()
                    .contains("Controlled dependency setup failed"));
            } else {
                assert!(result.unwrap_err().contains("exact job's drain"));
            }
            drop(job);
            if case != "valid" {
                closed.recv_timeout(Duration::from_secs(5)).unwrap();
                assert!(!released.load(Ordering::Acquire));
                assert!(cache.begin_mutation(definition, root.path(), None).is_err());
                release.send(()).unwrap();
                tokio::time::timeout(Duration::from_secs(2), async {
                    while !released.load(Ordering::Acquire) {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .unwrap();
            }
            assert!(released.load(Ordering::Acquire));
            assert!(cache.begin_mutation(definition, root.path(), None).is_ok());
            let listener = server.join().unwrap();
            listener.set_nonblocking(true).unwrap();
            assert!(
                matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn recording_and_abandoned_inventory_cancel_http_but_retain_files_through_drain() {
        for abandon in [false, true] {
            let (root, cache, definition, model) = fixture();
            let binding = model.binding().clone();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let session = SpeechRuntimeSession::controlled_test_session(
                listener.local_addr().unwrap().port(),
            );
            let released = Arc::new(AtomicBool::new(false));
            let policy = Arc::new(crate::audio_policy::AudioPolicy::default());
            let cancelled = Arc::new(AtomicBool::new(false));
            let (entered, began) = mpsc::channel();
            let (closing, closed) = mpsc::channel();
            let (release, allowed) = mpsc::channel();
            let server = std::thread::spawn(move || {
                let (mut original, _) = listener.accept().unwrap();
                let (request, _) = inventory_request(&mut original);
                assert!(request.starts_with("GET /listen/voices?"));
                entered.send(()).unwrap();
                let (mut close, _) = listener.accept().unwrap();
                let (request, body) = inventory_request(&mut close);
                assert!(request.starts_with("POST /listen/close-job "));
                closing.send(()).unwrap();
                allowed.recv_timeout(Duration::from_secs(5)).unwrap();
                let body =
                    serde_json::json!({"status":"drained","job_revision":body["job_revision"]})
                        .to_string();
                write!(close,"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            });
            let job = Job::new(
                session,
                model,
                Some(Box::new(Retained(released.clone()))),
                tokio::runtime::Handle::current(),
                |_| panic!("controlled inventory lost exact acknowledgment"),
            );
            let task_policy = policy.clone();
            let task_cancelled = cancelled.clone();
            let task = tokio::spawn(async move {
                let _capture = super::super::preparation::CaptureGuard::begin(
                    task_policy,
                    task_cancelled.clone(),
                )
                .unwrap();
                job.voices::<Vec<serde_json::Value>>(&binding, &task_cancelled)
                    .await
            });
            began.recv_timeout(Duration::from_secs(5)).unwrap();
            let started = std::time::Instant::now();
            let recording = if abandon {
                task.abort();
                assert!(task.await.unwrap_err().is_cancelled());
                None
            } else {
                let recording = policy.begin_recording(true).unwrap();
                assert!(started.elapsed() < Duration::from_millis(100));
                // The app's existing off-capture observer publishes this. The
                // isolated policy fixture has no app-lifetime observer thread.
                policy.publish_cancellations();
                assert!(tokio::time::timeout(Duration::from_secs(1), task)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap_err()
                    .contains("cancelled"));
                Some(recording)
            };
            closed.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(!released.load(Ordering::Acquire));
            assert!(cache.begin_mutation(definition, root.path(), None).is_err());
            release.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(2), async {
                while !released.load(Ordering::Acquire) {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert!(cache.begin_mutation(definition, root.path(), None).is_ok());
            println!(
                "controlled_inventory_cancel_to_drain_ms={:.3} abandoned={abandon}",
                started.elapsed().as_secs_f64() * 1000.0
            );
            drop(recording);
            server.join().unwrap();
        }
    }

    #[tokio::test]
    async fn final_response_proof_releases_without_a_control_round_trip() {
        let (root, cache, definition, model) = fixture();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let session =
            SpeechRuntimeSession::controlled_test_session(listener.local_addr().unwrap().port());
        let released = Arc::new(AtomicBool::new(false));
        let job = Job::new(
            session,
            model,
            Some(Box::new(Retained(released.clone()))),
            tokio::runtime::Handle::current(),
            |_| panic!("confirmed job attempted session teardown"),
        );
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            "x-vox-jot-job-drained",
            job.revision().to_string().parse().unwrap(),
        );
        job.confirm_drained(job.drain_proof(&headers));
        drop(job);
        assert!(released.load(Ordering::Acquire));
        assert!(cache.begin_mutation(definition, root.path(), None).is_ok());
        assert!(
            matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dropped_jobs_keep_model_and_execution_resources_through_ack_or_exact_reap() {
        for valid in [true, false] {
            let (root, cache, definition, model) = fixture();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let session = SpeechRuntimeSession::controlled_test_session(
                listener.local_addr().unwrap().port(),
            );
            let expected = session.clone();
            let released = Arc::new(AtomicBool::new(false));
            let marker = released.clone();
            let (entered, start) = mpsc::channel();
            let (allow, allowed) = mpsc::channel();
            let (reaping, reap) = mpsc::channel();
            let (finish, finished) = mpsc::channel();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                assert!(first.starts_with("POST /listen/close-job "));
                let mut length = 0;
                let mut authenticated = false;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse::<usize>().unwrap();
                    }
                    authenticated |= line
                        .to_ascii_lowercase()
                        .starts_with("authorization: bearer controlled-test");
                }
                assert!(authenticated && length < 1024);
                let mut payload = vec![0; length];
                reader.read_exact(&mut payload).unwrap();
                let revision = serde_json::from_slice::<serde_json::Value>(&payload).unwrap()
                    ["job_revision"]
                    .clone();
                entered.send(()).unwrap();
                allowed.recv_timeout(Duration::from_secs(5)).unwrap();
                let body=serde_json::json!({"status":if valid {"drained"} else {"uncertain"},"job_revision":revision}).to_string();
                write!(stream,"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
            });
            let job = Job::new(
                session,
                model,
                Some(Box::new(Retained(marker))),
                tokio::runtime::Handle::current(),
                move |actual| {
                    assert!(Arc::ptr_eq(&actual, &expected));
                    reaping.send(()).unwrap();
                    finished.recv_timeout(Duration::from_secs(5)).unwrap();
                },
            );
            drop(job); // No inference or synchronous cleanup request here.
            start.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(cache.begin_mutation(definition, root.path(), None).is_err());
            assert!(!released.load(Ordering::Acquire));
            allow.send(()).unwrap();
            if !valid {
                reap.recv_timeout(Duration::from_secs(5)).unwrap();
                assert!(cache.begin_mutation(definition, root.path(), None).is_err());
                assert!(!released.load(Ordering::Acquire));
                finish.send(()).unwrap();
            }
            tokio::time::timeout(Duration::from_secs(2), async {
                while !released.load(Ordering::Acquire) {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert!(cache.begin_mutation(definition, root.path(), None).is_ok());
            server.join().unwrap();
        }
    }
}
