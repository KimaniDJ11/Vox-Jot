//! Cold preparation owns its request, cancellation acknowledgment and model
//! lease through actual drain. No request/observer is added to a warm chunk.
use super::ModelLease;
use crate::owned_speech_runtime::{SpeechOperation, SpeechRuntimeSession};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;

use super::drain::DrainFence;

pub(in crate::tts) struct CaptureGuard(Option<tokio::sync::oneshot::Sender<()>>);

impl CaptureGuard {
    pub(in crate::tts) fn begin(
        policy: Arc<crate::audio_policy::AudioPolicy>,
        cancelled: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        // Subscribe before inspecting admission; a capture that starts and
        // ends before notification remains visible through the epoch.
        let mut updates = policy.cancellation_updates();
        let initial = policy.snapshot();
        if initial.recording || initial.closed {
            cancelled.store(true, Ordering::Release);
            return Err("Speech preparation was cancelled by recording or shutdown. Select the model again after recording stops.".into());
        }
        let (finished, mut finish) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            loop {
                if !matches!(
                    finish.try_recv(),
                    Err(tokio::sync::oneshot::error::TryRecvError::Empty)
                ) {
                    break;
                }
                let current = policy.snapshot();
                if current.closed
                    || current.recording
                    || current.interruption_epoch != initial.interruption_epoch
                {
                    cancelled.store(true, Ordering::Release);
                    break;
                }
                tokio::select! {
                    _ = &mut finish => break,
                    changed = updates.changed() => if changed.is_err() { break; },
                }
            }
        });
        Ok(Self(Some(finished)))
    }
}
impl Drop for CaptureGuard {
    fn drop(&mut self) {
        // Closing this sender ends only the background observer.
        if let Some(finished) = self.0.take() {
            let _ = finished.send(());
        }
    }
}

pub(in crate::tts) async fn prepare<F>(
    session: Arc<SpeechRuntimeSession>,
    model: ModelLease,
    cancelled: Arc<AtomicBool>,
    stop: F,
) -> Result<(), String>
where
    F: FnOnce(Arc<SpeechRuntimeSession>) + Send + 'static,
{
    let mut waiter = crate::artifact_download::DownloadScope::new(Some(cancelled.clone()));
    let fence = DrainFence {
        session: session.clone(),
        model: Some(model),
        stop: Some(Box::new(stop)),
        retained: None,
        admission: Some(crate::artifact_download::retain_preparation(Some(
            &cancelled,
        ))),
    };
    let worker = tokio::spawn(async move {
        let mut fence = fence;
        let revision = session.next_preparation_revision();
        let mut body = serde_json::to_value(fence.binding()).expect("managed preparation binding");
        let binding = fence.binding().clone();
        body["preparation_revision"] = revision.into();
        let requesting_session = session.clone();
        let request = async move {
            let response = requesting_session
                .request(SpeechOperation::Prepare, Duration::from_secs(600))?
                .json(&body)
                .send()
                .await
                .map_err(|error| format!("Speech preparation request failed: {error}"))?;
            let status = response.status();
            let body = response.text().await.map_err(|error| error.to_string())?;
            if !status.is_success() {
                return Err(format!(
                    "Speech preparation failed: {}",
                    crate::tts::sidecar::sidecar_error_detail(&body)
                ));
            }
            let result: serde_json::Value = serde_json::from_str(&body)
                .map_err(|_| "Invalid Speech preparation acknowledgment.")?;
            super::resources::acknowledge(&result, &binding, revision)?;
            Ok::<_, String>(())
        };
        tokio::pin!(request);
        let result = loop {
            if cancelled.load(Ordering::Acquire) {
                break Err("Speech model preparation was cancelled.".into());
            }
            tokio::select! {
                result = &mut request => break result,
                _ = tokio::time::sleep(Duration::from_millis(50)) => {},
            }
        };
        let result = result.and_then(|()| {
            if cancelled.load(Ordering::Acquire) {
                Err("Speech model preparation was cancelled.".into())
            } else {
                Ok(())
            }
        });
        if result.is_err() {
            // An error or abandoned HTTP waiter is not a drain acknowledgment.
            // The watermark also rejects preparation arriving after cancellation.
            let cancel_body = serde_json::json!({
                "provider_id": fence.binding().provider_id,
                "model_id": fence.binding().model_id,
                "preparation_revision": revision,
            });
            let drained = async {
                let response = session
                    .adapter_post("listen/cancel-preparation", Duration::from_secs(15))?
                    .json(&cancel_body)
                    .send()
                    .await
                    .map_err(|error| error.to_string())?
                    .error_for_status()
                    .map_err(|error| error.to_string())?
                    .json::<serde_json::Value>()
                    .await
                    .map_err(|error| error.to_string())?;
                if response["status"] == "drained" && response["preparation_revision"] == revision {
                    Ok(())
                } else {
                    Err("Invalid Speech preparation drain acknowledgment.".to_string())
                }
            }
            .await;
            if drained.is_err() {
                // Fail closed on lost/uncertain control transport. Reap only
                // this exact owned session, retaining the model through reap.
                fence.reap(cancelled).await?;
            } else {
                fence.acknowledged();
            }
        } else {
            fence.acknowledged();
        }
        result
    });
    let result = worker
        .await
        .map_err(|_| "Speech preparation supervision stopped.".to_string())?;
    waiter.finish();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc;

    fn request(stream: &mut TcpStream) -> (String, serde_json::Value) {
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let path = line.split_whitespace().nth(1).unwrap().to_string();
        let mut length = 0;
        let mut authenticated = false;
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            if header == "\r\n" {
                break;
            }
            if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse::<usize>().unwrap();
            }
            authenticated |= header
                .to_ascii_lowercase()
                .starts_with("authorization: bearer controlled-test");
        }
        assert!(authenticated && length < 65536);
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        (path, serde_json::from_slice(&body).unwrap())
    }

    fn respond(stream: &mut TcpStream, body: serde_json::Value) {
        let body = serde_json::to_vec(&body).unwrap();
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
        stream.write_all(&body).unwrap();
    }

    fn model_fixture() -> (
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
            std::fs::write(file, "controlled structural fixture, not weights").unwrap();
        }
        for dir in definition.layout.required_dirs {
            let dir = checkpoint.join(dir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("fixture"), "controlled payload").unwrap();
        }
        let cache = super::super::RootCache::default();
        let model = cache
            .discover(definition, root.path(), root.path())
            .unwrap()
            .unwrap();
        (root, cache, definition, model)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ready_requires_exact_graph_resources_and_bad_ack_drains_before_return() {
        for valid in [true, false] {
            let (root, cache, definition, model) = model_fixture();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let session = SpeechRuntimeSession::controlled_test_session(
                listener.local_addr().unwrap().port(),
            );
            let server = std::thread::spawn(move || {
                let (mut preparing, _) = listener.accept().unwrap();
                let (_, body) = request(&mut preparing);
                let mut binding = body.clone();
                binding
                    .as_object_mut()
                    .unwrap()
                    .remove("preparation_revision");
                let mut acknowledgment = serde_json::json!({"status":"ready", "preparation_revision":body["preparation_revision"], "provider_id":body["provider_id"], "model_id":body["model_id"], "model_binding":binding, "worker_id":uuid::Uuid::new_v4().to_string(), "resources":{"schema_version":1, "revision":1, "components":[{"component":"model", "backend":"cpu", "device_index":null, "evidence":"torch-parameter"}]}});
                if !valid {
                    acknowledgment["resources"]["components"][0]["evidence"] =
                        "configured-device".into();
                }
                respond(&mut preparing, acknowledgment);
                if !valid {
                    let (mut cancelling, _) = listener.accept().unwrap();
                    let (path, cancel) = request(&mut cancelling);
                    assert_eq!(path, "/listen/cancel-preparation");
                    assert_eq!(cancel["preparation_revision"], body["preparation_revision"]);
                    respond(
                        &mut cancelling,
                        serde_json::json!({"status":"drained", "preparation_revision":body["preparation_revision"]}),
                    );
                }
            });
            let result = prepare(session, model, Arc::new(AtomicBool::new(false)), |_| {
                panic!("Exact acknowledgment should avoid session reap")
            })
            .await;
            assert_eq!(result.is_ok(), valid);
            assert!(cache.begin_mutation(definition, root.path(), None).is_ok());
            server.join().unwrap();
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_or_abandoned_request_keeps_files_until_exact_drain_ack() {
        for abandon in [false, true] {
            let (root, cache, definition, model) = model_fixture();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let session = SpeechRuntimeSession::controlled_test_session(
                listener.local_addr().unwrap().port(),
            );
            let (entered, start) = mpsc::channel();
            let (cancelling, cancel) = mpsc::channel();
            let (release, drain) = mpsc::channel();
            let server = std::thread::spawn(move || {
                let (mut preparing, _) = listener.accept().unwrap();
                let (path, body) = request(&mut preparing);
                assert_eq!(path, "/listen/prepare");
                entered.send(()).unwrap();
                let (mut cancellation, _) = listener.accept().unwrap();
                let (path, cancellation_body) = request(&mut cancellation);
                assert_eq!(path, "/listen/cancel-preparation");
                assert_eq!(
                    body["preparation_revision"],
                    cancellation_body["preparation_revision"]
                );
                assert_eq!(body["provider_id"], cancellation_body["provider_id"]);
                cancelling.send(()).unwrap();
                drain.recv_timeout(Duration::from_secs(5)).unwrap();
                respond(
                    &mut cancellation,
                    serde_json::json!({"status":"drained", "preparation_revision":body["preparation_revision"]}),
                );
            });
            let cancelled = Arc::new(AtomicBool::new(false));
            let fallback = Arc::new(AtomicBool::new(false));
            let fallback_used = fallback.clone();
            let waiter = tokio::spawn(prepare(session, model, cancelled.clone(), move |_| {
                fallback_used.store(true, Ordering::Release);
            }));
            tokio::task::spawn_blocking(move || {
                start.recv_timeout(Duration::from_secs(5)).unwrap()
            })
            .await
            .unwrap();
            if abandon {
                waiter.abort();
            } else {
                cancelled.store(true, Ordering::Release);
            }
            tokio::task::spawn_blocking(move || {
                cancel.recv_timeout(Duration::from_secs(5)).unwrap()
            })
            .await
            .unwrap();
            assert!(cache.begin_mutation(definition, root.path(), None).is_err());
            release.send(()).unwrap();
            if abandon {
                assert!(waiter.await.unwrap_err().is_cancelled());
            } else {
                assert!(waiter.await.unwrap().unwrap_err().contains("cancelled"));
            }
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    if cache.begin_mutation(definition, root.path(), None).is_ok() {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            server.join().unwrap();
            assert!(!fallback.load(Ordering::Acquire));
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn uncertain_control_reaps_exact_session_before_releasing_its_model() {
        let (root, cache, definition, model) = model_fixture();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let session =
            SpeechRuntimeSession::controlled_test_session(listener.local_addr().unwrap().port());
        let expected = session.clone();
        let (entered, start) = mpsc::channel();
        let (stopping, stop) = mpsc::channel();
        let (release, drain) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut preparing, _) = listener.accept().unwrap();
            request(&mut preparing);
            entered.send(()).unwrap();
            let (mut cancellation, _) = listener.accept().unwrap();
            request(&mut cancellation);
            respond(
                &mut cancellation,
                serde_json::json!({"status":"health-only"}),
            );
        });
        let cancelled = Arc::new(AtomicBool::new(false));
        let waiter = tokio::spawn(prepare(
            session,
            model,
            cancelled.clone(),
            move |observed| {
                assert!(Arc::ptr_eq(&observed, &expected));
                stopping.send(()).unwrap();
                drain.recv_timeout(Duration::from_secs(5)).unwrap();
            },
        ));
        tokio::task::spawn_blocking(move || start.recv_timeout(Duration::from_secs(5)).unwrap())
            .await
            .unwrap();
        cancelled.store(true, Ordering::Release);
        tokio::task::spawn_blocking(move || stop.recv_timeout(Duration::from_secs(5)).unwrap())
            .await
            .unwrap();
        assert!(cache.begin_mutation(definition, root.path(), None).is_err());
        release.send(()).unwrap();
        assert!(waiter.await.unwrap().is_err());
        assert!(cache.begin_mutation(definition, root.path(), None).is_ok());
        server.join().unwrap();
    }

    #[tokio::test]
    async fn dropped_fence_reaps_in_background_and_retains_files_through_teardown() {
        let (root, cache, definition, model) = model_fixture();
        let (stopping, stop) = mpsc::channel();
        let (release, drain) = mpsc::channel();
        let key = uuid::Uuid::new_v4().to_string();
        let job = crate::artifact_download::begin_download_job("tts-fence-test", &key).unwrap();
        let flag = job.flag();
        let fence = DrainFence {
            retained: None,
            admission: Some(crate::artifact_download::retain_preparation(Some(&flag))),
            session: SpeechRuntimeSession::controlled_test_session(12345),
            model: Some(model),
            stop: Some(Box::new(move |_| {
                stopping.send(()).unwrap();
                drain.recv_timeout(Duration::from_secs(5)).unwrap();
            })),
        };
        drop(job);
        drop(fence);
        assert!(crate::artifact_download::job_has_live_workers(&flag));
        assert!(crate::artifact_download::begin_download_job("tts-fence-test", &key).is_err());
        stop.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(cache.begin_mutation(definition, root.path(), None).is_err());
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while crate::artifact_download::job_has_live_workers(&flag)
                || cache.begin_mutation(definition, root.path(), None).is_err()
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn capture_cancels_background_preparation_without_waiting_for_drain() {
        let policy = Arc::new(crate::audio_policy::AudioPolicy::default());
        let flag = Arc::new(AtomicBool::new(false));
        let _guard = CaptureGuard::begin(policy.clone(), flag.clone()).unwrap();
        let recording = policy.begin_recording(true).unwrap();
        drop(recording); // A short capture still permanently invalidates setup.
        policy.publish_cancellations();
        tokio::time::timeout(Duration::from_secs(1), async {
            while !flag.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn active_capture_rejects_setup_and_finished_observer_does_not_cancel_later_work() {
        let policy = Arc::new(crate::audio_policy::AudioPolicy::default());
        let recording = policy.begin_recording(true).unwrap();
        let flag = Arc::new(AtomicBool::new(false));
        assert!(CaptureGuard::begin(policy.clone(), flag.clone()).is_err());
        assert!(flag.load(Ordering::Acquire));
        drop(recording);
        let flag = Arc::new(AtomicBool::new(false));
        let guard = CaptureGuard::begin(policy.clone(), flag.clone()).unwrap();
        drop(guard);
        tokio::task::yield_now().await;
        let _recording = policy.begin_recording(true).unwrap();
        policy.publish_cancellations();
        tokio::task::yield_now().await;
        assert!(!flag.load(Ordering::Acquire));
    }
}
