//! Managed Speech has one process owner. A port/health response is never an
//! identity. Startup exchanges credentials over private child pipes and checks
//! the owned child's version/capabilities once, outside per-chunk inference.

use serde::{Deserialize, Serialize};
use std::future::Future;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SESSION_HEADER: &str = "x-vox-jot-runtime-session";
const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_READY_BYTES: u64 = 16 * 1024;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct SpeechProtocol {
    pub adapter: String,
    pub adapter_version: String,
    pub protocol_version: u32,
    pub capabilities: Vec<String>,
}

pub fn speech_protocol() -> &'static SpeechProtocol {
    static PROTOCOL: std::sync::LazyLock<SpeechProtocol> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!("../../speech-runtime/protocol.json"))
            .expect("bundled Speech protocol must be valid")
    });
    &PROTOCOL
}

pub fn runtime_protocol_is_current(root: &std::path::Path) -> bool {
    std::fs::read_to_string(root.join("protocol.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<SpeechProtocol>(&text).ok())
        .is_some_and(|protocol| protocol == *speech_protocol())
}

pub fn managed_python_path(root: &std::path::Path) -> Option<std::path::PathBuf> {
    let path = if cfg!(windows) {
        root.join(".python/python.exe")
    } else {
        root.join(".python/bin/python3")
    };
    path.is_file().then_some(path)
}

#[derive(Debug, Deserialize)]
struct ReadyAnnouncement {
    #[serde(flatten)]
    protocol: SpeechProtocol,
    session_id: String,
    process_id: u32,
    port: u16,
    #[serde(default)]
    execution_device: Option<SpeechExecutionDevice>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SpeechExecutionDevice {
    Cpu,
    Cuda,
    Mps,
}

impl ReadyAnnouncement {
    fn validate(
        &self,
        session_id: &str,
        process_id: u32,
        expected: &SpeechProtocol,
    ) -> Result<(), String> {
        if self.session_id != session_id || self.process_id != process_id || self.port == 0 {
            return Err("Speech runtime did not identify the owned session and process.".into());
        }
        // Order is not meaningful for negotiated capabilities; no operation
        // falls back to guessing support or repairing a request on a 404.
        if self.protocol.adapter != expected.adapter
            || self.protocol.adapter_version != expected.adapter_version
            || self.protocol.protocol_version != expected.protocol_version
            || expected
                .capabilities
                .iter()
                .any(|capability| !self.protocol.capabilities.contains(capability))
        {
            return Err("Speech runtime protocol or required capabilities do not match this app. Reinstall the managed Speech runtime.".into());
        }
        if expected
            .capabilities
            .iter()
            .any(|value| value == "execution-device")
            && self.execution_device.is_none()
        {
            return Err("Speech runtime did not identify its execution resource.".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub enum SpeechOperation {
    Session,
    Catalog,
    Voices,
    Prepare,
    Synthesize,
    VoiceConversion,
}

impl SpeechOperation {
    fn path(self) -> &'static str {
        match self {
            Self::Session => "runtime/session",
            Self::Catalog => "listen/catalog",
            Self::Voices => "listen/voices",
            Self::Prepare => "listen/prepare",
            Self::Synthesize => "v1/audio/speech",
            Self::VoiceConversion => "v1/audio/voice-conversion",
        }
    }

    fn method(self) -> reqwest::Method {
        match self {
            Self::Session | Self::Catalog | Self::Voices => reqwest::Method::GET,
            _ => reqwest::Method::POST,
        }
    }
}

pub struct SpeechRuntimeSession {
    endpoint: crate::http_transport::Endpoint,
    headers: reqwest::header::HeaderMap,
    active: Arc<AtomicBool>,
    execution_device: Option<SpeechExecutionDevice>,
    next_preparation: AtomicU64,
    next_job: AtomicU64,
}

impl SpeechRuntimeSession {
    #[cfg(test)]
    pub(crate) fn controlled_test_session(port: u16) -> Arc<Self> {
        Arc::new(
            Self::new(
                port,
                "controlled-test",
                "controlled-test",
                Arc::new(AtomicBool::new(true)),
            )
            .unwrap(),
        )
    }
    pub(crate) fn next_job_revision(&self) -> u64 {
        self.next_job.fetch_add(1, Ordering::Relaxed) + 1
    }
    pub(crate) fn next_preparation_revision(&self) -> u64 {
        self.next_preparation.fetch_add(1, Ordering::Relaxed) + 1
    }
    #[cfg(not(feature = "ci-mock-transcription"))]
    pub(crate) fn execution_device(&self) -> Option<SpeechExecutionDevice> {
        self.execution_device
    }
    pub(crate) fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub(crate) fn readiness_signal(&self) -> std::sync::Weak<AtomicBool> {
        Arc::downgrade(&self.active)
    }

    fn new(
        port: u16,
        session_id: &str,
        token: &str,
        active: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        let endpoint = crate::http_transport::Endpoint::parse(
            &format!("http://127.0.0.1:{port}/"),
            crate::http_transport::Access::LocalOnly,
        )?
        .with_connect_timeout(Duration::from_secs(5));
        let mut authorization = reqwest::header::HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| "Invalid managed Speech credential.".to_string())?;
        authorization.set_sensitive(true);
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(reqwest::header::AUTHORIZATION, authorization);
        let mut session_header = reqwest::header::HeaderValue::from_str(session_id)
            .map_err(|_| "Invalid managed Speech session.".to_string())?;
        session_header.set_sensitive(true);
        headers.insert(SESSION_HEADER, session_header);
        Ok(Self {
            endpoint,
            headers,
            active,
            execution_device: None,
            next_preparation: AtomicU64::new(0),
            next_job: AtomicU64::new(0),
        })
    }

    pub fn request(
        &self,
        operation: SpeechOperation,
        timeout: Duration,
    ) -> Result<reqwest::RequestBuilder, String> {
        if !self.is_active() {
            return Err("The managed Speech session ended. Prepare the model again.".into());
        }
        Ok(self
            .endpoint
            .request(operation.method(), self.url(operation))?
            .headers(self.headers.clone())
            .timeout(timeout))
    }

    /// A negotiated adapter supplies its own closed set of operation paths.
    /// The credential and address remain private to this exact child session.
    pub(crate) fn blocking_post(
        &self,
        path: &str,
        timeout: Duration,
    ) -> Result<ureq::RequestBuilder<ureq::typestate::WithBody>, String> {
        if !self.is_active() {
            return Err("The owned speech session ended. Prepare the model again.".into());
        }
        let url = self.endpoint.operation(path)?;
        let mut request = self.endpoint.blocking_post(url, timeout)?;
        for (name, value) in &self.headers {
            request = request.header(name.clone(), value.clone());
        }
        Ok(request)
    }

    pub(crate) fn adapter_post(
        &self,
        path: &str,
        timeout: Duration,
    ) -> Result<reqwest::RequestBuilder, String> {
        if !self.is_active() {
            return Err("The owned speech session ended. Prepare the model again.".into());
        }
        let url = self.endpoint.operation(path)?;
        Ok(self
            .endpoint
            .request(reqwest::Method::POST, url)?
            .headers(self.headers.clone())
            .timeout(timeout))
    }

    #[cfg(any(test, not(feature = "ci-mock-transcription")))]
    pub(crate) fn websocket_request(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<tungstenite::http::Request<()>, String> {
        use tungstenite::client::IntoClientRequest;
        if !self.is_active() {
            return Err("The owned speech session ended. Prepare the model again.".into());
        }
        let mut url = self.endpoint.operation(path)?;
        url.set_scheme("ws")
            .map_err(|_| "Invalid owned websocket address.")?;
        url.query_pairs_mut().extend_pairs(query.iter().copied());
        let mut request = url
            .as_str()
            .into_client_request()
            .map_err(|_| "Invalid owned websocket request.")?;
        for (name, value) in &self.headers {
            request.headers_mut().insert(name.clone(), value.clone());
        }
        Ok(request)
    }

    fn url(&self, operation: SpeechOperation) -> reqwest::Url {
        self.endpoint
            .operation(operation.path())
            .expect("owned runtime operation paths are constant")
    }
}

/// Blocking model/output workers share a live IO executor. Recreating a Tokio
/// runtime for each chunk strands pooled connections on stopped/paused drivers.
/// Startup initializes this once, so chunk dispatch does not load a runtime.
pub fn speech_block_on<F: Future>(future: F) -> Result<F::Output, String> {
    static IO: std::sync::LazyLock<Result<tokio::runtime::Runtime, String>> =
        std::sync::LazyLock::new(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .thread_name("speech-http")
                .enable_all()
                .build()
                .map_err(|err| format!("Failed to start Speech transport: {err}"))
        });
    IO.as_ref()
        .map_err(Clone::clone)
        .map(|io| io.block_on(future))
}

#[derive(Default)]
struct OwnedTrees(std::sync::Mutex<std::collections::HashSet<u32>>);
impl OwnedTrees {
    fn observe(&self, line: &str) {
        let Some(payload) = line.strip_prefix("vox-jot-owned-tree:") else {
            return;
        };
        let Ok(payload) = serde_json::from_str::<serde_json::Value>(payload) else {
            return;
        };
        let Some(pid) = payload["pid"]
            .as_u64()
            .and_then(|pid| u32::try_from(pid).ok())
            .filter(|pid| *pid > 1 && *pid <= i32::MAX as u32)
        else {
            return;
        };
        let mut groups = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match payload["event"].as_str() {
            Some("started") => {
                groups.insert(pid);
            }
            Some("drained") => {
                groups.remove(&pid);
            }
            _ => {}
        }
    }
    fn drain(&self) {
        #[cfg(unix)]
        {
            let began = Instant::now();
            let mut warned = false;
            loop {
                let mut groups = self.0.lock().unwrap_or_else(|e| e.into_inner());
                groups.retain(|pid| {
                    // Probe only. A reused PID/group must never be killed.
                    let result = unsafe { libc::kill(-(*pid as i32), 0) };
                    result == 0
                        || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
                });
                if groups.is_empty() {
                    break;
                }
                drop(groups);
                if !warned && began.elapsed() > Duration::from_secs(5) {
                    log::error!("Owned Speech descendants have not drained; model and execution resources remain reserved.");
                    warned = true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

struct RunningRuntime {
    child: Child,
    session: Arc<SpeechRuntimeSession>,
    protocol: &'static SpeechProtocol,
    stdout_reader: Option<std::thread::JoinHandle<()>>,
    stderr_reader: Option<std::thread::JoinHandle<()>>,
    shutdown_grace: Duration,
    trees: Arc<OwnedTrees>,
}

impl Drop for RunningRuntime {
    fn drop(&mut self) {
        self.session.active.store(false, Ordering::Release);
        // Closing the parent pipe requests graceful shutdown. Reap this exact
        // child, including its owned worker group if it cannot drain promptly.
        self.child.stdin.take();
        let deadline = Instant::now() + self.shutdown_grace;
        while Instant::now() < deadline {
            if self
                .stdout_reader
                .as_ref()
                .is_none_or(|reader| reader.is_finished())
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        stop_owned_child(
            &mut self.child,
            self.stdout_reader.take(),
            self.stderr_reader.take(),
        );
        self.trees.drain();
    }
}

fn kill_owned_group(process_id: u32) {
    #[cfg(unix)]
    {
        // The owner never reaps the group leader until its pipe supervisor has
        // finished. Even after a crash, its PID cannot be reused while we kill
        // the private group. Never enumerate/kill a foreign port listener.
        unsafe { libc::kill(-(process_id as i32), libc::SIGKILL) };
    }
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &process_id.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn stop_owned_child(
    child: &mut Child,
    reader: Option<std::thread::JoinHandle<()>>,
    stderr_reader: Option<std::thread::JoinHandle<()>>,
) {
    kill_owned_group(child.id());
    let _ = child.kill();
    if let Some(reader) = reader {
        let _ = reader.join();
    }
    if let Some(reader) = stderr_reader {
        // Detached dependency watchdogs keep a private stderr lease. Do not
        // release model/install ownership merely because the adapter exited.
        let _ = reader.join();
    }
    let _ = child.wait();
}

#[derive(Default)]
pub struct OwnedSpeechRuntime {
    running: Mutex<Option<RunningRuntime>>,
    generation: AtomicU64,
    ready_generation: Arc<AtomicU64>,
    stop_revision: AtomicU64,
}

impl OwnedSpeechRuntime {
    pub fn process_id(&self) -> Option<u32> {
        let generation = self.ready_generation.load(Ordering::Acquire);
        (generation != 0).then_some(generation as u32)
    }
    pub fn is_running(&self) -> bool {
        self.ready_generation.load(Ordering::Acquire) != 0
    }

    /// Catalog observation never waits for preparation or starts a process.
    pub(crate) fn running_session(&self) -> Option<Arc<SpeechRuntimeSession>> {
        let running = self.running.try_lock().ok()?;
        let runtime = running.as_ref()?;
        runtime
            .session
            .active
            .load(Ordering::Acquire)
            .then(|| Arc::clone(&runtime.session))
    }

    /// Background installation/removal must distinguish a contended supervisor
    /// from an absent runtime. Wait for startup/reaping; catalog never waits.
    pub(crate) fn model_mutation_session(&self) -> Option<Arc<SpeechRuntimeSession>> {
        let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(runtime) = running
            .as_ref()
            .filter(|runtime| runtime.session.is_active())
        {
            return Some(runtime.session.clone());
        }
        // Drop/reap an inactive owned generation before permitting filesystem
        // mutation. A cached false readiness flag alone is insufficient.
        running.take();
        None
    }

    #[cfg(test)]
    pub fn ensure_started(
        &self,
        build_command: impl FnOnce() -> Result<Command, String>,
    ) -> Result<Arc<SpeechRuntimeSession>, String> {
        self.ensure_started_with_protocol(speech_protocol(), build_command)
    }

    #[cfg(any(test, not(feature = "ci-mock-transcription")))]
    pub(crate) fn ensure_started_with_protocol(
        &self,
        protocol: &'static SpeechProtocol,
        build_command: impl FnOnce() -> Result<Command, String>,
    ) -> Result<Arc<SpeechRuntimeSession>, String> {
        self.ensure_started_cancellable(protocol, None, build_command)
    }

    #[cfg(any(test, not(feature = "ci-mock-transcription")))]
    pub(crate) fn ensure_started_cancellable(
        &self,
        protocol: &'static SpeechProtocol,
        cancellation: Option<&crate::cancellation::Cancellation>,
        build_command: impl FnOnce() -> Result<Command, String>,
    ) -> Result<Arc<SpeechRuntimeSession>, String> {
        self.ensure_started_if(
            protocol,
            &|| cancellation.is_some_and(|token| token.is_cancelled()),
            build_command,
        )
    }

    pub(crate) fn ensure_started_if(
        &self,
        protocol: &'static SpeechProtocol,
        cancelled: &impl Fn() -> bool,
        build_command: impl FnOnce() -> Result<Command, String>,
    ) -> Result<Arc<SpeechRuntimeSession>, String> {
        // Only preparation takes this lock. Inference carries the immutable
        // session directly and never probes health or locks the supervisor.
        let stop_revision = self.stop_revision.load(Ordering::Acquire);
        let mut running = loop {
            if cancelled() || self.stop_revision.load(Ordering::Acquire) != stop_revision {
                return Err("Managed Speech preparation was cancelled.".into());
            }
            match self.running.try_lock() {
                Ok(guard) => break guard,
                Err(std::sync::TryLockError::Poisoned(error)) => break error.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => {
                    std::thread::sleep(Duration::from_millis(50))
                }
            }
        };
        if cancelled() || self.stop_revision.load(Ordering::Acquire) != stop_revision {
            return Err("Managed Speech preparation was cancelled.".into());
        }
        if let Some(runtime) = running.as_mut() {
            if runtime.session.active.load(Ordering::Acquire) {
                if runtime.protocol != protocol {
                    return Err("A different adapter already owns this runtime supervisor.".into());
                }
                return Ok(Arc::clone(&runtime.session));
            }
        }
        running.take();
        self.ready_generation.store(0, Ordering::Release);

        let mut command = build_command()?;
        if cancelled() || self.stop_revision.load(Ordering::Acquire) != stop_revision {
            return Err("Owned speech preparation was cancelled.".into());
        }
        // A bundled interpreter must not inherit a developer shell's module
        // path, virtual environment launcher or user-site package authority.
        for key in [
            "PYTHONHOME",
            "PYTHONPATH",
            "PYTHONUSERBASE",
            "__PYVENV_LAUNCHER__",
        ] {
            command.env_remove(key);
        }
        command
            .env("PYTHONNOUSERSITE", "1")
            .env("PYTHONDONTWRITEBYTECODE", "1");
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| format!("Failed to start managed Speech runtime: {err}"))?;
        let trees = Arc::new(OwnedTrees::default());
        let observed_trees = trees.clone();
        let (stderr_tail, mut stderr_reader) = match child.stderr.take() {
            Some(stderr) => match crate::utils::supervise_child_stderr_observed(
                "managed-speech",
                stderr,
                move |line| observed_trees.observe(line),
            ) {
                Ok((tail, reader)) => (tail, Some(reader)),
                Err(error) => {
                    stop_owned_child(&mut child, None, None);
                    return Err(format!(
                        "Cannot supervise the owned Speech error pipe: {error}"
                    ));
                }
            },
            None => (Default::default(), None),
        };
        let session_id = uuid::Uuid::new_v4().to_string();
        let token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let bootstrap = serde_json::json!({
            "session_id": session_id,
            "token": token,
            "protocol_version": protocol.protocol_version,
        });
        let sent = child
            .stdin
            .as_mut()
            .expect("piped stdin")
            .write_all(format!("{bootstrap}\n").as_bytes());
        if sent.is_err() {
            stop_owned_child(&mut child, None, stderr_reader.take());
            trees.drain();
            return Err("Failed to send private managed Speech bootstrap.".into());
        }

        let generation =
            ((self.generation.fetch_add(1, Ordering::Relaxed) + 1) << 32) | u64::from(child.id());
        let active = Arc::new(AtomicBool::new(true));
        let stdout = child.stdout.take().expect("piped stdout");
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
        let reader_active = Arc::clone(&active);
        let process_id = child.id();
        let ready_generation = Arc::clone(&self.ready_generation);
        let stdout_reader = std::thread::Builder::new()
            .name("managed-speech-pipe".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                let result = reader
                    .by_ref()
                    .take(MAX_READY_BYTES + 1)
                    .read_line(&mut line)
                    .map_err(|_| "Failed to read managed Speech startup.".to_string())
                    .and_then(|bytes| {
                        if bytes as u64 > MAX_READY_BYTES || !line.ends_with('\n') {
                            Err("Missing or oversized managed Speech announcement.".into())
                        } else {
                            serde_json::from_str::<ReadyAnnouncement>(&line)
                                .map_err(|_| "Invalid managed Speech announcement.".into())
                        }
                    });
                let _ = ready_tx.send(result);
                let _ = std::io::copy(&mut reader, &mut std::io::sink());
                kill_owned_group(process_id);
                reader_active.store(false, Ordering::Release);
                let _ = ready_generation.compare_exchange(
                    generation,
                    0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
            });
        let stdout_reader = match stdout_reader {
            Ok(reader) => reader,
            Err(err) => {
                active.store(false, Ordering::Release);
                stop_owned_child(&mut child, None, stderr_reader.take());
                trees.drain();
                return Err(format!("Failed to supervise managed Speech startup: {err}"));
            }
        };

        let deadline = Instant::now() + STARTUP_TIMEOUT;
        let ready = loop {
            if cancelled() || self.stop_revision.load(Ordering::Acquire) != stop_revision {
                break Err("Managed Speech preparation was cancelled.".to_string());
            }
            if Instant::now() >= deadline {
                break Err("Managed Speech startup timed out.".to_string());
            }
            match ready_rx.recv_timeout(Duration::from_millis(50)) {
                Ok(result) => break Ok(result),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => break Err("Managed Speech exited before announcing its session.".into()),
            }
        }
        .and_then(|result| result)
        .and_then(|ready| {
            ready.validate(&session_id, child.id(), protocol)?;
            Ok(ready)
        });
        let result = ready.and_then(|ready| {
            let mut session =
                SpeechRuntimeSession::new(ready.port, &session_id, &token, Arc::clone(&active))?;
            session.execution_device = ready.execution_device;
            let session = Arc::new(session);
            let handshake =
                async {
                    let mut response = session
                        .request(SpeechOperation::Session, Duration::from_secs(5))?
                        .send()
                        .await
                        .map_err(|err| format!("Managed Speech session handshake failed: {err}"))?
                        .error_for_status()
                        .map_err(|err| {
                            format!("Managed Speech session handshake was rejected: {err}")
                        })?;
                    let mut body = Vec::new();
                    while let Some(chunk) = response.chunk().await.map_err(|_| {
                        "Failed to read managed Speech session response.".to_string()
                    })? {
                        if body.len() + chunk.len() > MAX_READY_BYTES as usize {
                            return Err("Oversized managed Speech session response.".into());
                        }
                        body.extend_from_slice(&chunk);
                    }
                    let negotiated: ReadyAnnouncement = serde_json::from_slice(&body)
                        .map_err(|_| "Invalid managed Speech session response.".to_string())?;
                    negotiated.validate(&session_id, child.id(), protocol)?;
                    if negotiated.port != ready.port
                        || negotiated.execution_device != ready.execution_device
                    {
                        return Err("Managed Speech session address or execution resource changed during startup.".into());
                    }
                    Ok::<_, String>(())
                };
            speech_block_on(async {
                tokio::pin!(handshake);
                loop {
                    if cancelled() || self.stop_revision.load(Ordering::Acquire) != stop_revision {
                        return Err("Managed Speech preparation was cancelled.".to_string());
                    }
                    tokio::select! {
                        result = &mut handshake => return result,
                        _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                    }
                }
            })??;
            Ok(session)
        });
        match result {
            Ok(session) => {
                self.ready_generation.store(generation, Ordering::Release);
                if !active.load(Ordering::Acquire)
                    || cancelled()
                    || self.stop_revision.load(Ordering::Acquire) != stop_revision
                {
                    self.ready_generation.store(0, Ordering::Release);
                    stop_owned_child(&mut child, Some(stdout_reader), stderr_reader.take());
                    trees.drain();
                    return Err("Managed Speech exited during startup.".into());
                }
                *running = Some(RunningRuntime {
                    child,
                    session: Arc::clone(&session),
                    protocol,
                    stdout_reader: Some(stdout_reader),
                    stderr_reader,
                    shutdown_grace: Duration::from_secs(2),
                    trees,
                });
                Ok(session)
            }
            result => {
                active.store(false, Ordering::Release);
                stop_owned_child(&mut child, Some(stdout_reader), stderr_reader.take());
                trees.drain();
                let detail = crate::utils::child_stderr_tail_snapshot(&stderr_tail, 500);
                Err(format!(
                    "{}{}",
                    result
                        .err()
                        .unwrap_or_else(|| "Managed Speech exited during startup.".into()),
                    if detail.is_empty() {
                        String::new()
                    } else {
                        format!(" Runtime detail: {detail}")
                    }
                ))
            }
        }
    }

    pub fn stop(&self) {
        self.stop_revision.fetch_add(1, Ordering::AcqRel);
        self.running
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .take();
        self.ready_generation.store(0, Ordering::Release);
    }

    pub(crate) fn stop_session(&self, session: &Arc<SpeechRuntimeSession>) {
        self.stop_session_with_grace(session, Duration::from_secs(2));
    }

    pub(crate) fn preempt_session(&self, session: &Arc<SpeechRuntimeSession>) {
        self.stop_session_with_grace(session, Duration::ZERO);
    }

    fn stop_session_with_grace(&self, session: &Arc<SpeechRuntimeSession>, grace: Duration) {
        let mut running = self.running.lock().unwrap_or_else(|err| err.into_inner());
        if running
            .as_ref()
            .is_some_and(|runtime| Arc::ptr_eq(&runtime.session, session))
        {
            self.stop_revision.fetch_add(1, Ordering::AcqRel);
            running
                .as_mut()
                .expect("matching owned session")
                .shutdown_grace = grace;
            running.take();
            self.ready_generation.store(0, Ordering::Release);
        }
    }
}

impl Drop for OwnedSpeechRuntime {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn native_teardown_waits_for_detached_setup_stderr_keepalive_after_adapter_death() {
        use std::os::unix::process::CommandExt;
        let root = tempfile::tempdir().unwrap();
        let marker = root.path().join("helper-ready");
        let finished = root.path().join("helper-drained");
        let helper = r#"
import os, sys, time
from pathlib import Path
# Keep stderr independently of package code replacing its own logging stream.
lease = os.fdopen(os.dup(sys.stderr.fileno()), 'wb')
# Invalid UTF-8 and a line larger than the pipe cannot masquerade as EOF.
sys.stderr.buffer.write(b'\xff' + b'x' * (128 * 1024))
sys.stderr.flush()
Path(sys.argv[1]).touch()
sys.stdin.buffer.read(1)
time.sleep(0.15) # controlled drain, not a product delay
Path(sys.argv[2]).touch()
"#;
        let adapter = r#"
import subprocess, sys, time
p = subprocess.Popen([sys.executable, '-c', sys.argv[1], sys.argv[2], sys.argv[3]], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, start_new_session=True)
time.sleep(60)
"#;
        let mut child = Command::new("python3")
            .args(["-c", adapter, helper])
            .arg(&marker)
            .arg(&finished)
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (_tail, reader) = crate::utils::supervise_child_stderr(
            "controlled-detached-setup",
            child.stderr.take().unwrap(),
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !marker.exists() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        let started = Instant::now();
        stop_owned_child(&mut child, None, Some(reader));
        assert!(
            finished.exists(),
            "adapter exit released ownership before detached setup drained"
        );
        assert!(started.elapsed() >= Duration::from_millis(100));
        assert!(started.elapsed() < Duration::from_secs(3));
        println!(
            "controlled_native_setup_tree_reap_ms={:.3}",
            started.elapsed().as_secs_f64() * 1000.0
        );
    }

    #[cfg(unix)]
    #[test]
    fn native_parent_death_waits_for_announced_detached_engine_and_helper_groups() {
        use std::os::unix::process::CommandExt;
        let root = tempfile::tempdir().unwrap();
        let marker = root.path().join("worker-pid");
        let log = root.path().join("worker.log");
        let engine = r#"
import os, select, subprocess, sys, time
from pathlib import Path
from vox_jot_speech.worker_tree import supervise
def work():
    sys.stdin.readline()
    subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])
    marker = Path(sys.argv[1])
    pending = marker.with_suffix(".pending")
    pending.write_text(str(os.getpid()))
    pending.replace(marker)  # publish only a complete PID to the test observer
    time.sleep(60)
# Force a readable pipe before watcher registration; Darwin poll previously
# missed EOF after the engine consumed that already-buffered request.
assert select.select([sys.stdin], [], [], 3)[0]
supervise(work, sys.argv[2])
"#;
        let coordinator = r#"
import subprocess, sys, time
worker = subprocess.Popen([sys.executable, '-c', sys.argv[1], sys.argv[2], sys.argv[3]], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, start_new_session=True)
worker.stdin.write(b'{}\n'); worker.stdin.flush()
time.sleep(60)
"#;
        let child = Command::new("python3")
            .args(["-c", coordinator, engine])
            .arg(&marker)
            .arg(&log)
            .env(
                "PYTHONPATH",
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/python"),
            )
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let trees = Arc::new(OwnedTrees::default());
        let observed = trees.clone();
        let mut child = child;
        let (_, reader) = crate::utils::supervise_child_stderr_observed(
            "controlled-worker-tree",
            child.stderr.take().unwrap(),
            move |line| observed.observe(line),
        )
        .unwrap();
        let runtime = RunningRuntime {
            child,
            session: SpeechRuntimeSession::controlled_test_session(1),
            protocol: speech_protocol(),
            stdout_reader: None,
            stderr_reader: Some(reader),
            shutdown_grace: Duration::ZERO,
            trees: trees.clone(),
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while !marker.exists() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        let pid = std::fs::read_to_string(&marker)
            .unwrap()
            .parse::<u32>()
            .unwrap();
        while !trees.0.lock().unwrap().contains(&pid) {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        let started = Instant::now();
        drop(runtime);
        assert!(trees.0.lock().unwrap().is_empty());
        assert_eq!(unsafe { libc::kill(-(pid as i32), 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        println!(
            "controlled_detached_engine_tree_reap_ms={:.3}",
            started.elapsed().as_secs_f64() * 1000.0
        );
    }

    fn ready() -> ReadyAnnouncement {
        ReadyAnnouncement {
            protocol: speech_protocol().clone(),
            session_id: "owned".into(),
            process_id: 42,
            port: 12345,
            execution_device: None,
        }
    }

    #[test]
    fn rejects_health_only_and_mismatched_process_session_protocol_and_capabilities() {
        assert!(serde_json::from_str::<ReadyAnnouncement>(r#"{"status":"ok"}"#).is_err());
        assert!(ready().validate("owned", 42, speech_protocol()).is_ok());
        assert!(ready().validate("foreign", 42, speech_protocol()).is_err());
        assert!(ready().validate("owned", 43, speech_protocol()).is_err());
        let mut unsupported = ready();
        unsupported.protocol.protocol_version += 1;
        assert!(unsupported
            .validate("owned", 42, speech_protocol())
            .is_err());
        unsupported = ready();
        unsupported.protocol.adapter_version.push_str("-old");
        assert!(unsupported
            .validate("owned", 42, speech_protocol())
            .is_err());
        unsupported = ready();
        unsupported.protocol.capabilities.pop();
        assert!(unsupported
            .validate("owned", 42, speech_protocol())
            .is_err());
        unsupported = ready();
        unsupported.port = 0;
        assert!(unsupported
            .validate("owned", 42, speech_protocol())
            .is_err());
        unsupported = ready();
        unsupported.protocol.capabilities.reverse();
        assert!(unsupported.validate("owned", 42, speech_protocol()).is_ok());
    }

    #[test]
    fn advertised_execution_resource_is_required_and_typed_before_admission() {
        let protocol = crate::transformers_asr_runtime::protocol();
        let mut announcement = ready();
        announcement.protocol = protocol.clone();
        assert!(announcement.validate("owned", 42, protocol).is_err());
        for device in [
            SpeechExecutionDevice::Cpu,
            SpeechExecutionDevice::Cuda,
            SpeechExecutionDevice::Mps,
        ] {
            announcement.execution_device = Some(device);
            assert!(announcement.validate("owned", 42, protocol).is_ok());
        }
        assert!(
            serde_json::from_value::<SpeechExecutionDevice>(serde_json::json!("unknown")).is_err()
        );
    }

    #[test]
    fn old_runtime_install_does_not_satisfy_owned_protocol() {
        let root = tempfile::tempdir().unwrap();
        assert!(!runtime_protocol_is_current(root.path()));
        let legacy = root.path().join(".venv/bin");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("python"), "developer interpreter").unwrap();
        assert!(managed_python_path(root.path()).is_none());
        std::fs::write(
            root.path().join("protocol.json"),
            serde_json::to_string(speech_protocol()).unwrap(),
        )
        .unwrap();
        assert!(runtime_protocol_is_current(root.path()));
        let mut old = speech_protocol().clone();
        old.adapter_version = "legacy".into();
        std::fs::write(
            root.path().join("protocol.json"),
            serde_json::to_string(&old).unwrap(),
        )
        .unwrap();
        assert!(!runtime_protocol_is_current(root.path()));
    }

    #[test]
    fn adapter_transports_reject_foreign_origins_encode_queries_and_revoke_together() {
        let active = Arc::new(AtomicBool::new(true));
        let session =
            SpeechRuntimeSession::new(12345, "owned", "test-credential", Arc::clone(&active))
                .unwrap();
        for foreign in [
            "http://127.0.0.1:12346/leak",
            "https://example.com/leak",
            "//example.com/leak",
        ] {
            assert!(session
                .adapter_post(foreign, Duration::from_secs(1))
                .is_err());
            assert!(session
                .blocking_post(foreign, Duration::from_secs(1))
                .is_err());
            assert!(session.websocket_request(foreign, &[]).is_err());
        }
        let request = session
            .websocket_request(
                "v1/realtime",
                &[
                    ("model", "/local model & parameter"),
                    ("lease_id", "unique"),
                ],
            )
            .unwrap();
        let url = reqwest::Url::parse(&request.uri().to_string()).unwrap();
        assert_eq!(url.scheme(), "ws");
        assert_eq!(url.host_str(), Some("127.0.0.1"));
        assert_eq!(
            url.query_pairs().next().unwrap().1,
            "/local model & parameter"
        );
        assert!(!url.as_str().contains("test-credential"));
        assert_eq!(request.headers()["authorization"], "Bearer test-credential");
        assert_eq!(request.headers()[SESSION_HEADER], "owned");
        assert!(!format!("{:?}", request.headers()).contains("test-credential"));
        active.store(false, Ordering::Release);
        assert!(session
            .adapter_post("runtime/models", Duration::from_secs(1))
            .is_err());
        assert!(session
            .blocking_post("runtime/models", Duration::from_secs(1))
            .is_err());
        assert!(session.websocket_request("v1/realtime", &[]).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn parent_cancellation_interrupts_only_the_owned_adapter_startup() {
        let owner = Arc::new(OwnedSpeechRuntime::default());
        let cancellation = Arc::new(crate::cancellation::Cancellation::default());
        let starting = Arc::clone(&owner);
        let cancel = Arc::clone(&cancellation);
        let worker = std::thread::spawn(move || {
            starting.ensure_started_cancellable(
                crate::mlx_runtime::protocol(),
                Some(&cancel),
                || {
                    let mut command = Command::new("/bin/sh");
                    command.args(["-c", "read -r bootstrap; exec sleep 60"]);
                    Ok(command)
                },
            )
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while owner.generation.load(Ordering::Acquire) == 0 && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert_ne!(owner.generation.load(Ordering::Acquire), 0);
        let start = Instant::now();
        cancellation.cancel();
        assert!(worker.join().unwrap().err().unwrap().contains("cancelled"));
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(!owner.is_running());
        assert!(owner
            .ensure_started_cancellable(
                crate::mlx_runtime::protocol(),
                Some(&cancellation),
                || panic!("cancelled startup must not execute its factory")
            )
            .is_err());
    }

    #[cfg(unix)]
    #[test]
    fn stop_interrupts_unannounced_startup_without_blocking_status_reads() {
        let owner = Arc::new(OwnedSpeechRuntime::default());
        let starting = Arc::clone(&owner);
        let worker = std::thread::spawn(move || {
            starting.ensure_started(|| {
                let mut command = Command::new("/bin/sh");
                command.args(["-c", "read -r bootstrap; exec sleep 60"]);
                Ok(command)
            })
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while owner.generation.load(Ordering::Acquire) == 0 && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert_ne!(owner.generation.load(Ordering::Acquire), 0);
        let status_start = Instant::now();
        for _ in 0..10_000 {
            assert!(!owner.is_running());
            assert!(owner.process_id().is_none());
        }
        assert!(status_start.elapsed() < Duration::from_millis(250));
        let cancel_start = Instant::now();
        owner.stop();
        let result = worker.join().unwrap();
        assert!(result.err().unwrap().contains("cancelled"));
        assert!(cancel_start.elapsed() < Duration::from_secs(1));
        assert!(!owner.is_running());
    }

    #[test]
    fn queued_preparation_can_cancel_without_waiting_for_another_startup() {
        let owner = Arc::new(OwnedSpeechRuntime::default());
        let guard = owner.running.lock().unwrap();
        let cancellation = Arc::new(crate::cancellation::Cancellation::default());
        let starting = Arc::clone(&owner);
        let cancel = Arc::clone(&cancellation);
        let worker = std::thread::spawn(move || {
            starting.ensure_started_cancellable(
                crate::mlx_runtime::protocol(),
                Some(&cancel),
                || panic!("cancelled queued preparation must not start a child"),
            )
        });
        cancellation.cancel();
        let start = Instant::now();
        assert!(worker.join().unwrap().err().unwrap().contains("cancelled"));
        assert!(start.elapsed() < Duration::from_secs(1));
        drop(guard);
    }

    #[cfg(unix)]
    #[test]
    fn invalid_announcement_reaps_owned_child_and_preserves_foreign_listener() {
        let foreign = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = foreign.local_addr().unwrap();
        let state = tempfile::tempdir().unwrap();
        let pid_file = state.path().join("owned-pid");
        let owner = OwnedSpeechRuntime::default();
        let result = owner.ensure_started(|| {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", "printf '%s' \"$$\" > \"$1\"; read -r bootstrap; printf '%s\\n' '{\"status\":\"ok\"}'; exec sleep 60", "owned-runtime-test"]);
            command.arg(&pid_file);
            Ok(command)
        });
        assert!(result
            .err()
            .unwrap()
            .contains("Invalid managed Speech announcement"));
        assert!(owner.process_id().is_none());
        assert!(std::net::TcpListener::bind(address).is_err());
        // The child was reaped, rather than left running after negotiation failed.
        let pid: i32 = std::fs::read_to_string(pid_file).unwrap().parse().unwrap();
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
    }

    #[cfg(unix)]
    #[test]
    fn stop_interrupts_an_authenticated_handshake_with_a_pending_body() {
        use std::net::TcpListener;
        use std::sync::mpsc;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (sent, received) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut headers = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                headers.push_str(&line);
            }
            assert!(headers.contains("authorization: Bearer "));
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: 10000\r\nContent-Type: application/json\r\n\r\n").unwrap();
            stream.flush().unwrap();
            sent.send(()).unwrap();
            let _ = released.recv_timeout(Duration::from_secs(5));
        });
        let owner = Arc::new(OwnedSpeechRuntime::default());
        let starting = Arc::clone(&owner);
        let worker = std::thread::spawn(move || {
            starting.ensure_started(|| {
                let mut protocol = serde_json::to_string(speech_protocol()).unwrap();
                protocol.pop();
                let mut command = Command::new("/bin/sh");
                command.args([
                    "-c",
                    r#"read -r bootstrap
session=${bootstrap#*\"session_id\":\"}
session=${session%%\"*}
printf '%s,"session_id":"%s","process_id":%s,"port":%s}\n' "$2" "$session" "$$" "$1"
exec sleep 60"#,
                    "owned-handshake-test",
                    &port.to_string(),
                    &protocol,
                ]);
                Ok(command)
            })
        });
        received.recv_timeout(Duration::from_secs(3)).unwrap();
        let start = Instant::now();
        owner.stop();
        let result = worker.join().unwrap();
        release.send(()).unwrap();
        server.join().unwrap();
        assert!(result.err().unwrap().contains("cancelled"));
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(!owner.is_running());
    }

    #[test]
    fn ended_session_cannot_dispatch_or_enumerate_voices() {
        let active = Arc::new(AtomicBool::new(true));
        let session =
            SpeechRuntimeSession::new(12345, "owned", "test-credential", Arc::clone(&active))
                .unwrap();
        let request = session
            .request(SpeechOperation::Synthesize, Duration::from_secs(1))
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(request.url().host_str(), Some("127.0.0.1"));
        assert_eq!(request.url().port(), Some(12345));
        assert_eq!(session.headers[SESSION_HEADER], "owned");
        assert!(!format!("{:?}", session.headers).contains("test-credential"));
        let blocking = session
            .blocking_post("runtime/models", Duration::from_secs(1))
            .unwrap();
        assert!(blocking.headers_ref().unwrap()["authorization"].is_sensitive());
        assert!(blocking.headers_ref().unwrap()[SESSION_HEADER].is_sensitive());
        assert!(!format!("{:?}", blocking.headers_ref()).contains("test-credential"));
        active.store(false, Ordering::Release);
        assert!(session
            .request(SpeechOperation::Synthesize, Duration::from_secs(1))
            .is_err());
        assert!(session
            .request(SpeechOperation::Voices, Duration::from_secs(1))
            .is_err());
    }

    #[test]
    fn owned_transport_does_not_follow_redirects_or_forward_credentials() {
        use std::net::TcpListener;
        let source = TcpListener::bind("127.0.0.1:0").unwrap();
        let destination = TcpListener::bind("127.0.0.1:0").unwrap();
        destination.set_nonblocking(true).unwrap();
        let location = format!("http://{}/leak", destination.local_addr().unwrap());
        let source_port = source.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = source.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut headers = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                headers.push_str(&line);
            }
            assert!(headers.contains("authorization: Bearer test-credential"));
            assert!(headers.contains("x-vox-jot-runtime-session: owned"));
            write!(stream, "HTTP/1.1 307 Temporary Redirect\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        let session = SpeechRuntimeSession::new(
            source_port,
            "owned",
            "test-credential",
            Arc::new(AtomicBool::new(true)),
        )
        .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let response = runtime.block_on(async {
            session
                .request(SpeechOperation::Synthesize, Duration::from_secs(5))
                .unwrap()
                .send()
                .await
                .unwrap()
        });
        assert_eq!(response.status(), reqwest::StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(
            destination.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        server.join().unwrap();
    }

    #[test]
    #[ignore = "requires an extracted self-contained Speech artifact via VOX_JOT_OWNED_SPEECH_RUNTIME_DIR"]
    fn real_owned_server_handshake_reuse_restart_and_shutdown() {
        let root = std::path::PathBuf::from(
            std::env::var("VOX_JOT_OWNED_SPEECH_RUNTIME_DIR").expect("runtime directory"),
        );
        let state = tempfile::tempdir().unwrap();
        let command = || {
            let adapter = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("resources/python/vox_jot_speech");
            let mut command = crate::managed_speech_runtime::command(
                &root,
                &adapter,
                &state.path().join("models"),
                &state.path().join("state"),
                &state.path().join("profiles"),
            )?;
            command
                .env("PYTHONHOME", "/vox-jot-invalid-developer-python-home")
                .env("PYTHONPATH", "/vox-jot-invalid-developer-modules");
            Ok(command)
        };
        assert!(runtime_protocol_is_current(&root));
        let owner = OwnedSpeechRuntime::default();
        let cold_start = Instant::now();
        let session = owner
            .ensure_started_with_protocol(crate::managed_speech_runtime::protocol(), command)
            .unwrap();
        println!(
            "owned_runtime_cold_prepare_ms={}",
            cold_start.elapsed().as_millis()
        );
        let first_pid = owner.process_id().unwrap();
        assert!(owner.is_running());
        let same = owner
            .ensure_started_with_protocol(crate::managed_speech_runtime::protocol(), || {
                panic!("warm session must not spawn or prepare again")
            })
            .unwrap();
        assert!(Arc::ptr_eq(&session, &same));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let catalog = session
                .request(SpeechOperation::Catalog, Duration::from_secs(5))
                .unwrap()
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<serde_json::Value>()
                .await
                .unwrap();
            assert!(catalog["models"].as_array().unwrap().is_empty());
            let rejected = crate::http_transport::Endpoint::parse(
                session.url(SpeechOperation::Catalog).as_str(),
                crate::http_transport::Access::LocalOnly,
            )
            .unwrap()
            .get()
            .unwrap()
            .send()
            .await
            .unwrap();
            assert_eq!(rejected.status(), reqwest::StatusCode::UNAUTHORIZED);
        });
        // Diagnostic transport measurements, not recording/inference benchmarks.
        // Session requests read no models, disk or database state.
        let report = |name: &str, mut samples: Vec<u128>| {
            samples.sort_unstable();
            println!(
                "{name} n={} p50_ns={} p95_ns={} p99_ns={} max_ns={}",
                samples.len(),
                samples[samples.len() / 2],
                samples[samples.len() * 95 / 100],
                samples[samples.len() * 99 / 100],
                samples[samples.len() - 1]
            );
        };
        let mut dispatch_samples = Vec::with_capacity(5000);
        speech_block_on(async {
            for _ in 0..5000 {
                let start = Instant::now();
                let _ = std::hint::black_box(
                    session
                        .request(SpeechOperation::Synthesize, Duration::from_secs(5))
                        .unwrap(),
                );
                std::hint::black_box(owner.is_running());
                dispatch_samples.push(start.elapsed().as_nanos());
            }
        })
        .unwrap();
        report("cached_owned_dispatch", dispatch_samples);
        let roundtrip = |session: &SpeechRuntimeSession| {
            speech_block_on(async {
                session
                    .request(SpeechOperation::Session, Duration::from_secs(5))
                    .unwrap()
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap()
                    .json::<serde_json::Value>()
                    .await
                    .unwrap();
            })
            .unwrap();
        };
        let measure_http = || {
            (0..50)
                .map(|_| {
                    let start = Instant::now();
                    roundtrip(&session);
                    start.elapsed().as_nanos()
                })
                .collect::<Vec<_>>()
        };
        report("owned_http_uncontended", measure_http());
        let barrier = Arc::new(std::sync::Barrier::new(5));
        std::thread::scope(|scope| {
            for _ in 0..4 {
                let barrier = Arc::clone(&barrier);
                let roundtrip = &roundtrip;
                let session = &session;
                scope.spawn(move || {
                    barrier.wait();
                    for _ in 0..50 {
                        roundtrip(session);
                    }
                });
            }
            barrier.wait();
            report("owned_http_four_background_clients", measure_http());
        });
        // Simulate a crashed owned child. Its pipe revokes the cached session
        // before preparation starts a new process; stale callers cannot replay.
        owner
            .running
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .child
            .kill()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while session.active.load(Ordering::Acquire) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!session.active.load(Ordering::Acquire));
        let restarted = owner
            .ensure_started_with_protocol(crate::managed_speech_runtime::protocol(), command)
            .unwrap();
        assert_ne!(first_pid, owner.process_id().unwrap());
        assert!(!Arc::ptr_eq(&session, &restarted));
        assert!(session
            .request(SpeechOperation::Catalog, Duration::from_secs(1))
            .is_err());
        owner.stop();
        assert!(!owner.is_running());
        assert!(owner.process_id().is_none());
        assert!(restarted
            .request(SpeechOperation::Synthesize, Duration::from_secs(1))
            .is_err());
    }
}
