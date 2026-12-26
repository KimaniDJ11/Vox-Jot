use super::*;
use crate::model_platform::ModelReadinessState;
use std::fs;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn session(root: &Path) -> Arc<Session> {
    fs::create_dir_all(root).unwrap();
    let path = root.join("fixture.gguf");
    fs::write(&path, "model metadata fixture").unwrap();
    Arc::new(Session {
        model_id: "gguf:fixture.gguf".into(),
        model: ResolvedGguf::inspect(&path).unwrap(),
        base_url: "http://127.0.0.1:1/v1".into(),
        key: uuid::Uuid::new_v4().to_string(),
        external: false,
        alive: Arc::new(AtomicBool::new(true)),
        claims: AtomicUsize::new(0),
        activity: Arc::new(AtomicUsize::new(0)),
        since: Instant::now(),
        last_released_ms: AtomicU64::new(0),
        ended: tokio::sync::Notify::new(),
    })
}
fn publish(owner: &Owner, session: &Arc<Session>) {
    owner.ready.store(Some(session.clone()));
    owner.readiness.activate_observed(
        &session.model_id,
        Some(Arc::downgrade(&session.alive)),
        Some(Arc::downgrade(&session.activity)),
    );
}
fn props(session: &Session) -> serde_json::Value {
    serde_json::json!({"build_info":"0.1.2-dev-b10516-b95502ba9", "model_alias":SERVER_ALIAS,
        "model_path": session.model.path, "total_slots":1, "default_generation_settings":{"n_ctx":4096},
        "endpoint_slots":true, "endpoint_props":false, "cors_proxy_enabled":false, "is_sleeping":false,
        "chat_template":"{{ messages }}"})
}

#[test]
fn cached_claims_are_revocable_and_prevent_replacement_until_the_last_claim_leaves() {
    let root = tempfile::tempdir().unwrap();
    let s = session(root.path());
    let owner = Owner::default();
    publish(&owner, &s);
    let first = owner.current(&s.model_id, &s.model).unwrap();
    let second = owner.current(&s.model_id, &s.model).unwrap();
    assert_eq!(
        owner.readiness.for_model(&s.model_id, true).state,
        ModelReadinessState::Ready
    );
    assert!(!owner.readiness.for_model(&s.model_id, true).active);
    assert!(!s.close_idle());
    drop(first);
    assert!(!s.close_idle());
    drop(second);
    assert!(s.close_idle());
    assert!(owner.current(&s.model_id, &s.model).is_none());
    assert_eq!(
        owner.readiness.for_model(&s.model_id, true).state,
        ModelReadinessState::Failed
    );
}

#[test]
fn warm_cache_rejects_atomic_model_replacement_and_is_bounded() {
    let root = tempfile::tempdir().unwrap();
    let s = session(root.path());
    let owner = Owner::default();
    publish(&owner, &s);
    let leases: Vec<_> = (0..MAX_CLAIMS)
        .map(|_| owner.current(&s.model_id, &s.model).unwrap())
        .collect();
    assert!(owner.current(&s.model_id, &s.model).is_none());
    drop(leases);
    let next = root.path().join("next.gguf");
    fs::copy(&s.model.path, &next).unwrap();
    fs::remove_file(&s.model.path).unwrap();
    fs::rename(next, &s.model.path).unwrap();
    let replacement = ResolvedGguf::inspect(&s.model.path).unwrap();
    assert_ne!(s.model.identity, replacement.identity);
    assert!(owner.current(&s.model_id, &replacement).is_none());
    assert!(owner.current("another", &s.model).is_none());
}

#[tokio::test]
async fn execution_is_exclusive_and_activity_tracks_the_full_response_future() {
    let root = tempfile::tempdir().unwrap();
    let s = session(root.path());
    let owner = Arc::new(Owner::default());
    publish(&owner, &s);
    let first = s.claim().unwrap();
    let other = s.claim().unwrap();
    let (started, observed) = tokio::sync::oneshot::channel();
    let (finish, wait) = tokio::sync::oneshot::channel();
    let running_owner = owner.clone();
    let task = tokio::spawn(async move {
        first
            .execute_owned(&running_owner, async {
                started.send(()).unwrap();
                wait.await.unwrap();
                Ok(())
            })
            .await
    });
    observed.await.unwrap();
    assert!(owner.readiness.for_model(&s.model_id, true).active);
    assert!(other
        .execute_owned(&owner, async {
            panic!("competing request must not dispatch");
            #[allow(unreachable_code)]
            Ok(())
        })
        .await
        .unwrap_err()
        .contains("in use"));
    assert!(!s.close_idle());
    finish.send(()).unwrap();
    task.await.unwrap().unwrap();
    assert!(!owner.readiness.for_model(&s.model_id, true).active);
    assert!(other.is_current());
    drop(other);
    assert_eq!(s.claims.load(Ordering::Acquire), 0);
}

#[tokio::test]
async fn dropping_or_failing_a_request_revokes_without_replay_or_new_dispatch() {
    let root = tempfile::tempdir().unwrap();
    let s = session(root.path());
    let owner = Arc::new(Owner::default());
    publish(&owner, &s);
    let lease = s.claim().unwrap();
    let other = s.claim().unwrap();
    let running_owner = owner.clone();
    let (started, observed) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        lease
            .execute_owned(&running_owner, async {
                started.send(()).unwrap();
                std::future::pending::<Result<(), String>>().await
            })
            .await
    });
    observed.await.unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(!other.is_current());
    assert!(owner.current(&s.model_id, &s.model).is_none());
    assert!(other
        .execute_owned(&owner, async {
            panic!("revoked request cannot dispatch");
            #[allow(unreachable_code)]
            Ok(())
        })
        .await
        .is_err());
    let deadline = Instant::now() + Duration::from_secs(2);
    while s.activity.load(Ordering::Acquire) > 0 {
        assert!(Instant::now() < deadline);
        tokio::task::yield_now().await;
    }
    let fresh = session(&root.path().join("new"));
    let claim = fresh.claim().unwrap();
    let error = claim
        .execute_owned(&owner, async {
            Err::<(), String>("provider body containing private prompt/credential".into())
        })
        .await
        .unwrap_err();
    assert!(!error.contains("private prompt"));
    assert!(!claim.is_current());
}

#[test]
fn properties_require_exact_protocol_build_model_and_supported_capabilities() {
    let root = tempfile::tempdir().unwrap();
    let s = session(root.path());
    let body = props(&s);
    validate_props(&body, &s.model.path, ADAPTER_PROTOCOL).unwrap();
    assert!(validate_props(&body, &s.model.path, 2).is_err());
    for (field, value) in [
        ("build_info", serde_json::json!("105160 b95502ba9 foreign")),
        ("model_alias", serde_json::json!("foreign")),
        ("model_path", serde_json::json!("other.gguf")),
        ("total_slots", serde_json::json!(2)),
        ("endpoint_slots", serde_json::json!(false)),
        ("endpoint_props", serde_json::json!(true)),
        ("cors_proxy_enabled", serde_json::json!(true)),
        ("is_sleeping", serde_json::json!(true)),
        ("chat_template", serde_json::json!("")),
    ] {
        let mut changed = body.clone();
        changed[field] = value;
        assert!(
            validate_props(&changed, &s.model.path, ADAPTER_PROTOCOL).is_err(),
            "accepted {field}"
        );
    }
}

async fn http_fixture(
    body: serde_json::Value,
    initial_status: u16,
) -> (u16, tokio::task::JoinHandle<Vec<String>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = tokio::spawn(async move {
        let mut requests = Vec::new();
        for index in 0..if initial_status == 401 { 2 } else { 1 } {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut byte = [0u8; 1];
            while !request.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).await.unwrap();
                request.push(byte[0]);
                assert!(request.len() < 8192);
            }
            requests.push(String::from_utf8(request).unwrap());
            let status = if index == 0 { initial_status } else { 200 };
            let bytes = if index == 0 {
                "{}".into()
            } else {
                body.to_string()
            };
            stream.write_all(format!("HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{bytes}", bytes.len()).as_bytes()).await.unwrap();
        }
        requests
    });
    (port, handle)
}
#[tokio::test]
async fn handshake_requires_credential_enforcement_then_exact_authenticated_properties() {
    let root = tempfile::tempdir().unwrap();
    let mut s = session(root.path());
    let (port, server) = http_fixture(props(&s), 401).await;
    Arc::get_mut(&mut s).unwrap().base_url = format!("http://127.0.0.1:{port}/v1");
    handshake(&s).await.unwrap();
    let requests = server.await.unwrap();
    assert!(!requests[0].to_lowercase().contains("authorization"));
    assert!(requests[1].contains(&format!("Bearer {}", s.key)));
    let (port, server) = http_fixture(props(&s), 200).await;
    Arc::get_mut(&mut s).unwrap().base_url = format!("http://127.0.0.1:{port}/v1");
    assert!(handshake(&s).await.unwrap_err().contains("enforce"));
    let requests = server.await.unwrap();
    assert_eq!(requests.len(), 1);
    assert!(
        !requests[0].contains(&s.key),
        "foreign health-only listener must not receive the credential"
    );
}

#[cfg(unix)]
fn slow_binary(root: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = root.join("slow-server");
    fs::write(
        &path,
        "#!/bin/sh\necho $$ > started.pid.tmp\nmv started.pid.tmp started.pid\nexec sleep 30\n",
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}
#[cfg(unix)]
async fn started(root: &Path) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !root.join("started.pid").exists() {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    fs::read_to_string(root.join("started.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}
#[cfg(unix)]
#[tokio::test]
async fn abandoned_cold_start_retains_admission_until_the_exact_child_is_reaped() {
    let root = tempfile::tempdir().unwrap();
    let s = session(root.path());
    let owner = Arc::new(Owner::default());
    let binary = slow_binary(root.path());
    let work = owner.clone();
    let model = s.model.clone();
    let id = s.model_id.clone();
    let task = tokio::spawn(async move {
        work.prepare(None, &id, model, binary, None)
            .await
            .map(|_| ())
    });
    let pid = started(root.path()).await;
    assert!(owner.control.try_lock().is_err());
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    let _next = tokio::time::timeout(Duration::from_secs(3), owner.control.lock())
        .await
        .unwrap();
    assert_eq!(unsafe { libc::kill(pid as i32, 0) }, -1);
    assert!(owner.ready.load().is_none());
    assert_eq!(
        owner.readiness.for_model(&s.model_id, true).state,
        ModelReadinessState::Installed
    );
}
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_cancels_queued_and_running_preparations_and_fences_future_publication() {
    let root = tempfile::tempdir().unwrap();
    let s = session(root.path());
    let owner = Arc::new(Owner::default());
    let binary = slow_binary(root.path());
    let mut tasks = Vec::new();
    for _ in 0..2 {
        let work = owner.clone();
        let model = s.model.clone();
        let id = s.model_id.clone();
        let binary = binary.clone();
        tasks.push(tokio::spawn(async move {
            work.prepare(None, &id, model, binary, None)
                .await
                .map(|_| ())
        }));
    }
    let pid = started(root.path()).await;
    let stopping = owner.clone();
    tokio::task::spawn_blocking(move || stopping.shutdown())
        .await
        .unwrap()
        .unwrap();
    for task in tasks {
        assert!(task.await.unwrap().is_err());
    }
    assert!(owner
        .prepare(None, &s.model_id, s.model.clone(), binary, None)
        .await
        .is_err());
    assert_eq!(unsafe { libc::kill(pid as i32, 0) }, -1);
    assert!(owner.ready.load().is_none());
}

#[test]
fn cached_admission_and_readiness_do_not_take_the_process_or_preparation_lock() {
    let root = tempfile::tempdir().unwrap();
    let s = session(root.path());
    let owner = Arc::new(Owner::default());
    publish(&owner, &s);
    let _process = owner.process.lock().unwrap();
    let _registration = owner.preparations.lock().unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let flag = done.clone();
    let observing = owner.clone();
    let id = s.model_id.clone();
    let observer = std::thread::spawn(move || {
        while !flag.load(Ordering::Acquire) {
            std::hint::black_box(observing.readiness.for_model(&id, true));
        }
    });
    let mut samples = Vec::new();
    for _ in 0..10_000 {
        let start = Instant::now();
        let claim = owner.current(&s.model_id, &s.model).unwrap();
        std::hint::black_box(claim);
        samples.push(start.elapsed().as_nanos() as u64);
    }
    done.store(true, Ordering::Release);
    observer.join().unwrap();
    samples.sort_unstable();
    eprintln!(
        "LOCAL_LLM_CACHED_ADMISSION_JSON={}",
        serde_json::json!({"samples":samples.len(),"p50_ns":samples[samples.len()/2],"p95_ns":samples[samples.len()*95/100],"scope":"unoptimized cached claim/drop under concurrent catalog observation; excludes existing model metadata lookup and actual inference"})
    );
}

#[cfg(unix)]
fn tracked_fixture(owner: &Arc<Owner>, s: &Arc<Session>) {
    let mut command = std::process::Command::new("sh");
    command.args(["-c", "exec sleep 30"]);
    *owner.process.lock().unwrap() = Some(Process {
        child: ManagedChild::fixture(command).unwrap(),
        generation: owner.generation.fetch_add(1, Ordering::AcqRel) + 1,
        session: Some(s.clone()),
    });
    publish(owner, s);
}
#[cfg(unix)]
#[tokio::test]
async fn stale_cleanup_never_revokes_a_replacement_and_idle_returns_to_installed() {
    let root = tempfile::tempdir().unwrap();
    let old = session(root.path());
    let owner = Arc::new(Owner::default());
    let fresh = session(&root.path().join("fresh"));
    tracked_fixture(&owner, &fresh);
    owner.retire(&old, false).await.unwrap();
    assert!(owner.running());
    assert!(fresh.alive.load(Ordering::Acquire));
    let claim = fresh.claim().unwrap();
    assert!(!fresh.close_idle());
    drop(claim);
    assert!(fresh.close_idle());
    owner.retire(&fresh, true).await.unwrap();
    assert!(!owner.running());
    assert!(owner.process.lock().unwrap().is_none());
    assert_eq!(
        owner.readiness.for_model(&fresh.model_id, true).state,
        ModelReadinessState::Installed
    );
}
#[cfg(unix)]
#[tokio::test]
async fn cancelled_request_drains_its_actual_child_before_releasing_execution_claim() {
    let root = tempfile::tempdir().unwrap();
    let s = session(root.path());
    let owner = Arc::new(Owner::default());
    tracked_fixture(&owner, &s);
    let claim = s.claim().unwrap();
    let work_owner = owner.clone();
    let (started, observed) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        claim
            .execute_owned(&work_owner, async {
                started.send(()).unwrap();
                std::future::pending::<Result<(), String>>().await
            })
            .await
    });
    observed.await.unwrap();
    assert!(owner
        .prepare(
            None,
            "other-model",
            s.model.clone(),
            PathBuf::from("must-not-spawn"),
            None
        )
        .await
        .err()
        .unwrap()
        .contains("in use"));
    assert!(owner
        .process
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .child
        .is_running()
        .unwrap());
    let control = owner.control.lock().await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(!s.alive.load(Ordering::Acquire));
    assert_eq!(s.activity.load(Ordering::Acquire), 1);
    assert!(owner
        .process
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .child
        .is_running()
        .unwrap());
    drop(control);
    let deadline = Instant::now() + Duration::from_secs(3);
    while s.activity.load(Ordering::Acquire) > 0 {
        assert!(Instant::now() < deadline);
        tokio::task::yield_now().await;
    }
    assert!(owner.process.lock().unwrap().is_none());
    assert!(!owner.running());
    assert_eq!(s.claims.load(Ordering::Acquire) & !CLOSED, 0);
}

#[cfg(unix)]
#[tokio::test]
async fn execution_deadline_revokes_and_drains_a_stalled_owned_request() {
    let root = tempfile::tempdir().unwrap();
    let s = session(root.path());
    let owner = Arc::new(Owner::default());
    tracked_fixture(&owner, &s);
    let claim = s.claim().unwrap();
    assert!(claim
        .execute_until(
            &owner,
            std::future::pending::<Result<(), String>>(),
            Duration::from_millis(1)
        )
        .await
        .is_err());
    assert!(!claim.is_current());
    let deadline = Instant::now() + Duration::from_secs(3);
    while s.activity.load(Ordering::Acquire) > 0 {
        assert!(Instant::now() < deadline);
        tokio::task::yield_now().await;
    }
    assert!(owner.process.lock().unwrap().is_none());
}
#[test]
fn drive_loss_cancels_only_registered_external_preparations() {
    let owner = Arc::new(Owner::default());
    let external = Arc::new(AtomicBool::new(false));
    let local = Arc::new(AtomicBool::new(false));
    owner.register(&external, true).unwrap();
    owner.register(&local, false).unwrap();
    owner.stop_external();
    assert!(external.load(Ordering::Acquire));
    assert!(!local.load(Ordering::Acquire));
}

#[cfg(unix)]
#[tokio::test]
async fn storage_watcher_thread_can_revoke_and_drain_an_external_session() {
    let root = tempfile::tempdir().unwrap();
    let mut s = session(root.path());
    Arc::get_mut(&mut s).unwrap().external = true;
    let owner = Arc::new(Owner::default());
    tracked_fixture(&owner, &s);
    let watcher = owner.clone();
    std::thread::spawn(move || watcher.stop_external())
        .join()
        .unwrap();
    assert!(!s.alive.load(Ordering::Acquire));
    let deadline = Instant::now() + Duration::from_secs(3);
    while owner.process.lock().unwrap().is_some() {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn installation_job_registration_survives_abandoned_native_preparation_until_reap() {
    let root = tempfile::tempdir().unwrap();
    let s = session(root.path());
    let owner = Arc::new(Owner::default());
    let binary = slow_binary(root.path());
    let id = uuid::Uuid::new_v4().to_string();
    let job = crate::artifact_download::begin_download_job("llm-owner-test", &id).unwrap();
    let cancel = job.flag();
    let work = owner.clone();
    let model = s.model.clone();
    let model_id = s.model_id.clone();
    let task = tokio::spawn(async move {
        work.prepare(None, &model_id, model, binary, Some(&cancel))
            .await
            .map(|_| ())
    });
    let pid = started(root.path()).await;
    drop(job);
    task.abort();
    let _ = task.await;
    if let Ok(next) = crate::artifact_download::begin_download_job("llm-owner-test", &id) {
        assert_eq!(
            unsafe { libc::kill(pid as i32, 0) },
            -1,
            "job admission returned before the child was reaped"
        );
        drop(next);
    }
    {
        let _drained = tokio::time::timeout(Duration::from_secs(3), owner.control.lock())
            .await
            .unwrap();
    }
    assert_eq!(unsafe { libc::kill(pid as i32, 0) }, -1);
    // Worker/lifetime final drops may follow the mutex release by one scheduler
    // turn. Duplicate admission is always safe; wait for that final removal.
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Ok(next) = crate::artifact_download::begin_download_job("llm-owner-test", &id) {
            drop(next);
            break;
        }
        assert!(Instant::now() < deadline);
        tokio::task::yield_now().await;
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "downloads pinned publisher runtime and 105 MB GGUF into disposable stores; real authenticated chat/schema/restart checks, no installed app or rankings"]
async fn real_publisher_runtime_negotiates_authenticates_executes_and_restarts() {
    let root = tempfile::tempdir().unwrap();
    let runtime = root.path().join("runtime");
    super::super::install_runtime_bundle(
        &runtime,
        &root.path().join("downloads"),
        super::super::runtime_bundle().unwrap(),
        Arc::new(AtomicBool::new(false)),
        None,
    )
    .await
    .unwrap();
    let binary = super::super::verified_runtime_at(&runtime).unwrap();
    let target = crate::refine_models::gguf::install_directory(
        &root.path().join("llm"),
        "diagnostic-smollm2-135m",
    )
    .unwrap();
    let path = crate::refine_models::gguf::install(
        &target,
        "diagnostic-smollm2-135m",
        "bartowski/SmolLM2-135M-Instruct-GGUF",
        Some("SmolLM2-135M-Instruct-Q4_K_M.gguf"),
        Arc::new(AtomicBool::new(false)),
        None,
    )
    .await
    .unwrap();
    let runtime_receipt = crate::artifact_install::read_receipt(&runtime).unwrap();
    let model_receipt = crate::artifact_install::read_receipt(&target).unwrap();
    assert_eq!(model_receipt.files, 1);
    use sha2::{Digest, Sha256};
    let executable_sha256 = hex::encode(Sha256::digest(fs::read(&binary).unwrap()));
    let mut pending_dirs = vec![runtime.clone(), target.clone()];
    while let Some(dir) = pending_dirs.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            assert!(!name.starts_with("._") && name != "__MACOSX");
            if entry.file_type().unwrap().is_dir() {
                pending_dirs.push(entry.path());
            }
        }
    }
    eprintln!(
        "LOCAL_LLM_REAL_ARTIFACTS_JSON={}",
        serde_json::json!({"runtime_files":runtime_receipt.files,"runtime_bytes":runtime_receipt.bytes,"runtime_archive_sha256":runtime_receipt.sources[0].sha256(),"executable_sha256":executable_sha256,"model_files":model_receipt.files,"model_bytes":model_receipt.bytes,"model_sha256":model_receipt.sources[0].sha256(),"macos_metadata_absent":true})
    );
    let owner = Arc::new(Owner::default());
    let model = ResolvedGguf::inspect(&path).unwrap();
    let loading = Instant::now();
    let lease = owner
        .prepare(
            None,
            "diagnostic-smollm2-135m",
            model.clone(),
            binary.clone(),
            None,
        )
        .await
        .unwrap();
    let loaded_ms = loading.elapsed().as_secs_f64() * 1000.0;
    let endpoint = Endpoint::parse(lease.base_url(), Access::LocalOnly).unwrap();
    let unauthorized=endpoint.request(reqwest::Method::POST,endpoint.operation("v1/chat/completions").unwrap()).unwrap().json(&serde_json::json!({"model":SERVER_ALIAS,"messages":[{"role":"user","content":"READY"}]})).send().await.unwrap();
    assert_eq!(unauthorized.status(), reqwest::StatusCode::UNAUTHORIZED);
    for schema in [false, true] {
        let mut payload = serde_json::json!({"model":SERVER_ALIAS,"messages":[{"role":"user","content":if schema {"Return JSON with status READY."}else{"Reply with exactly READY."}}],"max_tokens":32,"temperature":0});
        if schema {
            payload["response_format"] = serde_json::json!({"type":"json_schema","json_schema":{"name":"probe","strict":true,"schema":{"type":"object","properties":{"status":{"type":"string","enum":["READY"]}},"required":["status"],"additionalProperties":false}}});
        }
        let started = Instant::now();
        let body = lease
            .execute_owned(
                &owner,
                bounded_json(
                    endpoint
                        .request(
                            reqwest::Method::POST,
                            endpoint.operation("v1/chat/completions").unwrap(),
                        )
                        .unwrap()
                        .bearer_auth(lease.key())
                        .json(&payload),
                ),
            )
            .await
            .unwrap();
        let content = body["choices"][0]["message"]["content"].as_str().unwrap();
        assert!(!content.trim().is_empty());
        if schema {
            let parsed: serde_json::Value = serde_json::from_str(content).unwrap();
            assert_eq!(parsed["status"], "READY");
        }
        eprintln!(
            "LOCAL_LLM_REAL_INFERENCE_JSON={}",
            serde_json::json!({"schema":schema,"ms":started.elapsed().as_secs_f64()*1000.0,"text":content,"model":"diagnostic-smollm2-135m","scope":"direct native source adapter, not installed Tauri app or benchmark ranking"})
        );
    }
    let mut timings = Vec::new();
    for _ in 0..1000 {
        let start = Instant::now();
        let resolved = ResolvedGguf::inspect(&path).unwrap();
        drop(owner.current("diagnostic-smollm2-135m", &resolved).unwrap());
        timings.push(start.elapsed().as_nanos() as u64);
    }
    timings.sort_unstable();
    eprintln!(
        "LOCAL_LLM_REAL_PREPARATION_JSON={}",
        serde_json::json!({"loaded_ms":loaded_ms,"warm_with_existing_metadata_p50_ns":timings[500],"warm_with_existing_metadata_p95_ns":timings[950],"warm_samples":1000})
    );
    // Compare the removed metadata+health round trip with the same metadata
    // lookup plus cached claim. Both run while real inference is in flight.
    let busy_owner = owner.clone();
    let busy = lease.session.claim().unwrap();
    let busy_endpoint = Endpoint::parse(lease.base_url(), Access::LocalOnly).unwrap();
    let in_flight = tokio::spawn(async move {
        busy.execute_owned(&busy_owner,bounded_json(busy_endpoint.request(reqwest::Method::POST,busy_endpoint.operation("v1/chat/completions").unwrap()).unwrap().bearer_auth(busy.key()).json(&serde_json::json!({"model":SERVER_ALIAS,"messages":[{"role":"user","content":"Write a detailed story about a boat and a lighthouse."}],"max_tokens":512,"temperature":0})))).await
    });
    tokio::task::yield_now().await;
    let health = Endpoint::parse(
        &format!("{}/health", lease.base_url().strip_suffix("/v1").unwrap()),
        Access::LocalOnly,
    )
    .unwrap();
    let mut prior_samples = Vec::new();
    let mut busy_samples = Vec::new();
    for _ in 0..100 {
        if in_flight.is_finished() {
            break;
        }
        let start = Instant::now();
        let resolved = ResolvedGguf::inspect(&path).unwrap();
        drop(owner.current("diagnostic-smollm2-135m", &resolved).unwrap());
        busy_samples.push(start.elapsed().as_nanos() as u64);
        let start = Instant::now();
        std::hint::black_box(ResolvedGguf::inspect(&path).unwrap());
        assert!(health
            .get()
            .unwrap()
            .send()
            .await
            .unwrap()
            .status()
            .is_success());
        prior_samples.push(start.elapsed().as_nanos() as u64);
    }
    in_flight.await.unwrap().unwrap();
    assert!(!busy_samples.is_empty());
    prior_samples.sort_unstable();
    busy_samples.sort_unstable();
    eprintln!(
        "LOCAL_LLM_REAL_CONCURRENT_LATENCY_JSON={}",
        serde_json::json!({"samples":busy_samples.len(),"old_metadata_health_p50_ns":prior_samples[prior_samples.len()/2],"old_metadata_health_p95_ns":prior_samples[prior_samples.len()*95/100],"new_metadata_claim_p50_ns":busy_samples[busy_samples.len()/2],"new_metadata_claim_p95_ns":busy_samples[busy_samples.len()*95/100],"scope":"unoptimized direct-source warm admission while actual model inference is pending; not whole dictation or installed-app latency"})
    );

    // Cancel after a real streaming response starts. Holding the dropped HTTP
    // future never substitutes for proof that this owned native child drained.
    let cancelled = lease.session.claim().unwrap();
    let cancelling_owner = owner.clone();
    let cancel_endpoint = Endpoint::parse(lease.base_url(), Access::LocalOnly).unwrap();
    let (partial, observed) = tokio::sync::oneshot::channel();
    let streaming = tokio::spawn(async move {
        cancelled.execute_owned(&cancelling_owner,async {
        let response=cancel_endpoint.request(reqwest::Method::POST,cancel_endpoint.operation("v1/chat/completions").unwrap()).unwrap().bearer_auth(cancelled.key()).json(&serde_json::json!({"model":SERVER_ALIAS,"messages":[{"role":"user","content":"Write a long story about a lighthouse."}],"max_tokens":2048,"stream":true})).send().await.map_err(|_|"stream request failed".to_string())?.error_for_status().map_err(|_|"stream rejected".to_string())?;
        let mut chunks=response.bytes_stream(); let chunk=chunks.next().await.ok_or("empty stream")?.map_err(|_|"stream failed")?;
        assert!(!chunk.is_empty()); partial.send(()).unwrap();
        std::future::pending::<Result<(),String>>().await
    }).await
    });
    tokio::time::timeout(Duration::from_secs(10), observed)
        .await
        .unwrap()
        .unwrap();
    streaming.abort();
    assert!(streaming.await.unwrap_err().is_cancelled());
    assert!(!lease.is_current());
    let deadline = Instant::now() + Duration::from_secs(3);
    while owner.process.lock().unwrap().is_some() {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    {
        let _drained = owner.control.lock().await;
    }
    let old_key_after_cancel = lease.key().to_string();
    drop(lease);
    let lease = owner
        .prepare(
            None,
            "diagnostic-smollm2-135m",
            model.clone(),
            binary.clone(),
            None,
        )
        .await
        .unwrap();
    assert_ne!(lease.key(), old_key_after_cancel);
    eprintln!(
        "LOCAL_LLM_REAL_CANCELLATION_JSON={}",
        serde_json::json!({"stream_response_began":true,"revoked_on_drop":true,"actual_child_reaped_before_retry":true,"new_key_after_cancel":true,"automatic_replays":0})
    );
    let old_port = lease.base_url().to_string();
    let old_key = lease.key().to_string();
    drop(lease);
    // Stop the exact tracked native child and observe failure without health.
    owner
        .process
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .child
        .stop()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while owner.running() {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        owner
            .readiness
            .for_model("diagnostic-smollm2-135m", true)
            .state,
        ModelReadinessState::Failed
    );
    {
        let _drained = owner.control.lock().await;
    }
    let retry = owner
        .prepare(None, "diagnostic-smollm2-135m", model, binary, None)
        .await
        .unwrap();
    assert_ne!(retry.key(), old_key);
    assert!(retry.is_current());
    let stopped = owner.clone();
    tokio::task::spawn_blocking(move || stopped.shutdown())
        .await
        .unwrap()
        .unwrap();
    assert!(!retry.is_current());
    assert!(!owner.running());
    eprintln!(
        "LOCAL_LLM_REAL_LIFETIME_JSON={}",
        serde_json::json!({"protocol":ADAPTER_PROTOCOL,"unauthenticated_chat_rejected":true,"new_key_after_restart":true,"crash_observed_without_http":true,"shutdown_revoked":true,"old_port":old_port,"new_port":retry.base_url()})
    );
}

#[tokio::test]
async fn cancelled_execution_retains_reader_resources_until_actual_retirement_finishes() {
    let root = tempfile::tempdir().unwrap();
    let s = session(root.path());
    let owner = Arc::new(Owner::default());
    publish(&owner, &s);
    let control = owner.control.lock().await;
    let retained = Arc::new(());
    let weak = Arc::downgrade(&retained);
    let lease = s.claim().unwrap();
    let running_owner = owner.clone();
    let (started, observed) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        lease
            .execute_retained(
                &running_owner,
                async {
                    started.send(()).unwrap();
                    std::future::pending::<Result<(), String>>().await
                },
                MAX_EXECUTION,
                Some(retained),
            )
            .await
    });
    observed.await.unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(!s.alive.load(Ordering::Acquire));
    assert!(weak.upgrade().is_some(), "HTTP drop is not native drain");
    drop(control);
    tokio::time::timeout(Duration::from_secs(2), async {
        while weak.upgrade().is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(s.activity.load(Ordering::Acquire), 0);
}

#[tokio::test]
async fn repeated_retirement_prunes_dead_cleanup_observers_and_preserves_live_preparations() {
    let root = tempfile::tempdir().unwrap();
    let session = session(root.path());
    let owner = Arc::new(Owner::default());
    let live = Arc::new(AtomicBool::new(false));
    owner.register(&live, true).unwrap();
    for _ in 0..200 {
        owner.retire(&session, false).await.unwrap();
        let pending = owner.preparations.lock().unwrap();
        assert_eq!(
            pending.len(),
            2,
            "cleanup retries must not accumulate dead registrations"
        );
        assert!(pending.iter().any(|registration| registration.external
            && registration.flag.ptr_eq(&Arc::downgrade(&live))));
    }
    assert!(!live.load(Ordering::Acquire));
    drop(live);
    owner.retire(&session, false).await.unwrap();
    assert_eq!(owner.preparations.lock().unwrap().len(), 1);
}
