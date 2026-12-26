//! Versioned Vox Jot adapter for pinned llama.cpp. Only this owner may publish
//! readiness, grant claims, replace/retire a child or admit native inference.
use super::process::ManagedChild;
use super::{ResolvedGguf, RUNTIME_IDLE_TIMEOUT, SERVER_ALIAS};
use crate::http_transport::{Access, Endpoint};
use crate::model_readiness::{EngineReadiness, Preparation};
use arc_swap::ArcSwapOption;
use futures_util::StreamExt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    Arc, Mutex, Weak,
};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

const CLOSED: usize = 1 << (usize::BITS - 1);
const MAX_CLAIMS: usize = 64;
const ADAPTER_PROTOCOL: u32 = 1;
const MAX_EXECUTION: Duration = Duration::from_secs(10 * 60);
const BUSY: &str = "Vox Jot Local is in use or finishing cancellation. Wait for it to finish, then retry this model.";

pub(super) struct Owner {
    ready: ArcSwapOption<Session>,
    process: Mutex<Option<Process>>,
    control: Arc<tokio::sync::Mutex<()>>,
    shutdown: AtomicBool,
    generation: AtomicU64,
    preparations: Mutex<Vec<Registration>>,
    pub(super) readiness: Arc<EngineReadiness>,
}
impl Default for Owner {
    fn default() -> Self {
        Self {
            ready: ArcSwapOption::empty(),
            process: Mutex::new(None),
            control: Arc::new(tokio::sync::Mutex::new(())),
            shutdown: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            preparations: Mutex::new(Vec::new()),
            readiness: Arc::new(EngineReadiness::default()),
        }
    }
}
struct Process {
    child: ManagedChild,
    generation: u64,
    session: Option<Arc<Session>>,
}
struct Registration {
    flag: Weak<AtomicBool>,
    external: bool,
}
struct Session {
    model_id: String,
    model: ResolvedGguf,
    base_url: String,
    key: String,
    external: bool,
    // No Debug/Serialize implementation can expose this session credential.
    alive: Arc<AtomicBool>,
    claims: AtomicUsize,
    activity: Arc<AtomicUsize>,
    since: Instant,
    last_released_ms: AtomicU64,
    ended: tokio::sync::Notify,
}
impl Session {
    fn revoke(&self) {
        self.claims.fetch_or(CLOSED, Ordering::AcqRel);
        self.alive.store(false, Ordering::Release);
        self.ended.notify_waiters();
    }
    fn claim(self: &Arc<Self>) -> Option<Lease> {
        self.claims
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < MAX_CLAIMS && self.alive.load(Ordering::Acquire)).then(|| n + 1)
            })
            .ok()?;
        let claim = Lease {
            session: self.clone(),
        };
        claim.is_current().then_some(claim)
    }
    fn close_idle(&self) -> bool {
        if self
            .claims
            .compare_exchange(0, CLOSED, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        self.alive.store(false, Ordering::Release);
        self.ended.notify_waiters();
        true
    }
}

/// A preparation claim is retained through selection commit or execution. There
/// is no unleased endpoint and no separate "begin request" race.
pub(crate) struct Lease {
    session: Arc<Session>,
}
impl Lease {
    pub(crate) fn base_url(&self) -> &str {
        &self.session.base_url
    }
    pub(crate) fn key(&self) -> &str {
        &self.session.key
    }
    pub(crate) fn model_alias(&self) -> &'static str {
        SERVER_ALIAS
    }
    pub(crate) fn is_current(&self) -> bool {
        self.session.alive.load(Ordering::Acquire)
            && self.session.claims.load(Ordering::Acquire) & CLOSED == 0
    }
    /// No new normal-path I/O or queued inference. One request owns the model's
    /// single slot; unrelated local/cloud resources have separate admission.
    pub(crate) async fn execute<T>(
        &self,
        work: impl Future<Output = Result<T, String>>,
    ) -> Result<T, String> {
        self.execute_owned(&super::OWNER, work).await
    }
    pub(crate) async fn execute_retaining<T>(
        &self,
        work: impl Future<Output = Result<T, String>>,
        retained: Arc<dyn Send + Sync>,
    ) -> Result<T, String> {
        self.execute_retained(&super::OWNER, work, MAX_EXECUTION, Some(retained))
            .await
    }
    async fn execute_owned<T>(
        &self,
        owner: &Arc<Owner>,
        work: impl Future<Output = Result<T, String>>,
    ) -> Result<T, String> {
        self.execute_until(owner, work, MAX_EXECUTION).await
    }
    async fn execute_until<T>(
        &self,
        owner: &Arc<Owner>,
        work: impl Future<Output = Result<T, String>>,
        deadline: Duration,
    ) -> Result<T, String> {
        self.execute_retained(owner, work, deadline, None).await
    }
    async fn execute_retained<T>(
        &self,
        owner: &Arc<Owner>,
        work: impl Future<Output = Result<T, String>>,
        deadline: Duration,
        retained: Option<Arc<dyn Send + Sync>>,
    ) -> Result<T, String> {
        let execution = self
            .session
            .claim()
            .ok_or("The prepared local LLM session ended. Select it to retry.")?;
        self.session
            .activity
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| BUSY)?;
        let mut running = Execution {
            claim: Some(execution),
            owner: owner.clone(),
            completed: false,
            retained,
        };
        // Arm the notification before checking liveness so shutdown cannot slip
        // between the check and subscription. No await precedes the HTTP work.
        let ended = self.session.ended.notified();
        tokio::pin!(ended);
        ended.as_mut().enable();
        let result = if self.is_current() {
            tokio::select! {
                biased;
                _ = &mut ended => Err("Vox Jot Local stopped during this request. Select the model and retry; nothing was replayed.".into()),
                _ = tokio::time::sleep(deadline) => Err("Vox Jot Local exceeded its ten-minute request limit. The model was stopped; select it and retry. Nothing was replayed.".into()),
                result = work => result.map_err(|_| "Vox Jot Local did not complete this request. Check the model's status and retry; nothing was replayed.".into()),
            }
        } else {
            Err("The prepared local LLM session ended. Select it to retry.".into())
        };
        running.completed = result.is_ok();
        result
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        // Idle observation is background-only. A monotonic timestamp is kept
        // only when the final claim leaves, not on every streamed chunk.
        if self.session.claims.fetch_sub(1, Ordering::AcqRel) & !CLOSED == 1 {
            self.session.last_released_ms.store(
                self.session.since.elapsed().as_millis() as u64,
                Ordering::Release,
            );
        }
    }
}
struct Execution {
    claim: Option<Lease>,
    owner: Arc<Owner>,
    completed: bool,
    retained: Option<Arc<dyn Send + Sync>>,
}
impl Drop for Execution {
    fn drop(&mut self) {
        let Some(claim) = self.claim.take() else {
            return;
        };
        if self.completed {
            claim.session.activity.store(0, Ordering::Release);
        } else {
            // A dropped HTTP future is not proof of native cancellation/drain.
            // Revoke immediately, then reap this exact generation. The claim
            // remains held through actual cleanup; retries never replay work.
            claim.session.revoke();
            let owner = self.owner.clone();
            let retained = self.retained.take();
            tokio::spawn(async move {
                let mut reported = false;
                while let Err(issue) = owner.retire(&claim.session, false).await {
                    if !reported {
                        log::error!(
                            "{issue} Retaining cancelled execution until cleanup succeeds."
                        );
                        reported = true;
                    }
                    // A failed kill/reap is not drain. Keep actual claims and
                    // retry cleanup only; never replay the model request.
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                claim.session.activity.store(0, Ordering::Release);
                drop(claim);
                drop(retained);
            });
        }
    }
}

struct CancelOnDrop(Arc<AtomicBool>);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
struct Published {
    ticket: Preparation,
    app: Option<AppHandle>,
}
impl Published {
    fn emit(&self) {
        if let Some(app) = &self.app {
            let _ = app.emit("local-llm-state-changed", ());
        }
    }
}
impl Drop for Published {
    fn drop(&mut self) {
        self.ticket.cancelled();
        self.emit();
    }
}

// Child/flag/control lifetime travels together through abandoned blocking work.
// Drop never waits on an async/UI thread, and admission returns after reap.
struct Pending {
    owner: Arc<Owner>,
    generation: u64,
    armed: bool,
    flag: Arc<AtomicBool>,
    job_cancel: Option<Arc<AtomicBool>>,
    control: Option<tokio::sync::OwnedMutexGuard<()>>,
}
impl Drop for Pending {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let owner = self.owner.clone();
        let generation = self.generation;
        let flag = self.flag.clone();
        let job_cancel = self.job_cancel.clone();
        let control = self.control.take();
        crate::artifact_download::spawn_preparation(job_cancel, move || {
            if let Err(issue) = owner.stop_generation(Some(generation)) {
                log::error!("{issue}");
            }
            drop(control);
            drop(flag);
        });
    }
}

impl Owner {
    fn current(&self, model_id: &str, model: &ResolvedGguf) -> Option<Lease> {
        if self.shutdown.load(Ordering::Acquire) || crate::app_shutdown_started() {
            return None;
        }
        let session = self.ready.load_full()?;
        if session.model_id != model_id
            || session.model.path != model.path
            || session.model.identity != model.identity
        {
            return None;
        }
        let claim = session.claim()?;
        if self.shutdown.load(Ordering::Acquire) || crate::app_shutdown_started() {
            return None;
        }
        Some(claim)
    }
    fn register(&self, flag: &Arc<AtomicBool>, external: bool) -> Result<(), String> {
        let mut pending = self.preparations.lock().unwrap_or_else(|e| e.into_inner());
        if self.shutdown.load(Ordering::Acquire) || crate::app_shutdown_started() {
            return Err(crate::artifact_download::DOWNLOAD_CANCELLED_MESSAGE.into());
        }
        pending.retain(|p| p.flag.strong_count() > 0);
        if pending.len() >= MAX_CLAIMS {
            return Err(BUSY.into());
        }
        pending.push(Registration {
            flag: Arc::downgrade(flag),
            external,
        });
        Ok(())
    }
    pub(super) fn register_install(
        &self,
        flag: &Arc<AtomicBool>,
        target: &Path,
    ) -> Result<(), String> {
        self.register(flag, is_external(target))
    }
    pub(super) fn running(&self) -> bool {
        self.ready
            .load()
            .as_ref()
            .is_some_and(|s| s.alive.load(Ordering::Acquire))
    }
    pub(super) async fn acquire(
        self: &Arc<Self>,
        app: &AppHandle,
        model_id: &str,
        external_cancel: Option<&Arc<AtomicBool>>,
    ) -> Result<Lease, String> {
        crate::artifact_download::ensure_download_not_cancelled(external_cancel)?;
        let model = super::resolve_model(app, model_id)?;
        if let Some(claim) = self.current(model_id, &model) {
            return Ok(claim);
        }
        // Receipt/file discovery belongs only to cold preparation, never warm
        // inference. Models/runtimes still come through the app-managed flow.
        let binary = super::runtime_executable(app).map(|(p, _)| p).ok_or(
            "Set up the verified Vox Jot Local runtime from Model Hub before using this model.",
        )?;
        self.prepare(Some(app.clone()), model_id, model, binary, external_cancel)
            .await
    }
    async fn prepare(
        self: &Arc<Self>,
        app: Option<AppHandle>,
        model_id: &str,
        model: ResolvedGguf,
        binary: PathBuf,
        external_cancel: Option<&Arc<AtomicBool>>,
    ) -> Result<Lease, String> {
        let flag = Arc::new(AtomicBool::new(false));
        let external = is_external(&model.path);
        self.register(&flag, external)?;
        let _cancel = CancelOnDrop(flag.clone());
        let published = Published {
            ticket: self.readiness.begin(model_id),
            app: app.clone(),
        };
        published.emit();
        let work = self.prepare_inner(
            app,
            model_id,
            model,
            binary,
            flag.clone(),
            external_cancel.cloned(),
        );
        let result = crate::artifact_download::cancellable(external_cancel, work)
            .await
            .and_then(|r| r);
        match &result {
            Ok(_) => published.ticket.succeeded(),
            Err(error) if error == crate::artifact_download::DOWNLOAD_CANCELLED_MESSAGE => {
                published.ticket.cancelled();
            }
            Err(error) => published.ticket.failed(error.clone()),
        }
        result
    }
    async fn prepare_inner(
        self: &Arc<Self>,
        app: Option<AppHandle>,
        model_id: &str,
        model: ResolvedGguf,
        binary: PathBuf,
        flag: Arc<AtomicBool>,
        job_cancel: Option<Arc<AtomicBool>>,
    ) -> Result<Lease, String> {
        let control =
            crate::artifact_download::cancellable(Some(&flag), self.control.clone().lock_owned())
                .await?;
        if let Some(claim) = self.current(model_id, &model) {
            return Ok(claim);
        }
        if let Some(previous) = self.ready.load_full() {
            if !previous.close_idle() {
                return Err(BUSY.into());
            }
        }
        self.ready.store(None);
        self.readiness.remove();
        let generation = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let task_flag = flag.clone();
        let owner = self.clone();
        let model_path = model.path.clone();
        let key = uuid::Uuid::new_v4().to_string();
        let task_key = key.clone();
        let mut pending =
            crate::artifact_download::spawn_preparation(job_cancel.clone(), move || {
                let pending = Pending {
                    owner: owner.clone(),
                    generation,
                    armed: true,
                    flag: task_flag,
                    job_cancel,
                    control: Some(control),
                };
                // A failed drain retains its exact child in the same owner.
                // A retry finishes that cleanup before any replacement spawn.
                owner.stop_generation(None)?;
                crate::artifact_download::ensure_download_not_cancelled(Some(&pending.flag))?;
                let mut process = owner.process.lock().unwrap_or_else(|e| e.into_inner());
                *process = Some(Process {
                    child: ManagedChild::server(&binary, &model_path, &task_key)?,
                    generation,
                    session: None,
                });
                let port = process
                    .as_ref()
                    .unwrap()
                    .child
                    .wait_listener(&pending.flag)?;
                drop(process);
                Ok::<_, String>((pending, port))
            })
            .await
            .map_err(|_| "The local LLM preparation worker failed.")??;
        let port = pending.1;
        let external = is_external(&model.path);
        let session = Arc::new(Session {
            model_id: model_id.into(),
            model,
            base_url: format!("http://127.0.0.1:{port}/v1"),
            key,
            external,
            alive: Arc::new(AtomicBool::new(true)),
            claims: AtomicUsize::new(0),
            activity: Arc::new(AtomicUsize::new(0)),
            since: Instant::now(),
            last_released_ms: AtomicU64::new(0),
            ended: tokio::sync::Notify::new(),
        });
        crate::artifact_download::cancellable(Some(&flag), handshake(&session)).await??;
        crate::artifact_download::ensure_download_not_cancelled(Some(&flag))?;
        // Cold-only revalidation: never publish a model that was atomically
        // replaced while mmap/loading/handshake was in flight.
        if !ResolvedGguf::inspect(&session.model.path)
            .is_some_and(|model| model.identity == session.model.identity)
        {
            return Err("The local GGUF changed during preparation. Your saved choice was retained; select the current model to retry.".into());
        }
        let mut process = self.process.lock().unwrap_or_else(|e| e.into_inner());
        // This publication lock is also held by shutdown's final child drain.
        if self.shutdown.load(Ordering::Acquire)
            || crate::app_shutdown_started()
            || !process
                .as_ref()
                .filter(|p| p.generation == generation)
                .is_some_and(|p| p.child.is_running().unwrap_or(false))
        {
            session.revoke();
            return Err("Vox Jot Local stopped before model preparation finished. Retry when the app is running.".into());
        }
        let claim = session
            .claim()
            .ok_or("The local model session was revoked.")?;
        process.as_mut().expect("owned generation").session = Some(session.clone());
        self.readiness.activate_observed(
            model_id,
            Some(Arc::downgrade(&session.alive)),
            Some(Arc::downgrade(&session.activity)),
        );
        self.ready.store(Some(session.clone()));
        pending.0.armed = false;
        drop(process);
        self.supervise(session, app);
        Ok(claim)
    }
    fn supervise(self: &Arc<Self>, session: Arc<Session>, app: Option<AppHandle>) {
        let owner = self.clone();
        tokio::spawn(async move {
            let mut idle = false;
            loop {
                tokio::time::sleep(Duration::from_millis(100)).await;
                if !session.alive.load(Ordering::Acquire) {
                    break;
                }
                let running = {
                    let process = owner.process.lock().unwrap_or_else(|e| e.into_inner());
                    process
                        .as_ref()
                        .filter(|p| {
                            p.session
                                .as_ref()
                                .is_some_and(|current| Arc::ptr_eq(current, &session))
                        })
                        .is_some_and(|p| p.child.is_running().unwrap_or(false))
                };
                if !running {
                    session.revoke();
                    break;
                }
                if session.claims.load(Ordering::Acquire) == 0
                    && (session.since.elapsed().as_millis() as u64)
                        .saturating_sub(session.last_released_ms.load(Ordering::Acquire))
                        >= RUNTIME_IDLE_TIMEOUT.as_millis() as u64
                    && session.close_idle()
                {
                    idle = true;
                    break;
                }
            }
            if let Err(issue) = owner.retire(&session, idle).await {
                log::error!("{issue}");
            }
            if let Some(app) = app {
                let _ = app.emit("local-llm-state-changed", ());
            }
        });
    }
    async fn retire(self: &Arc<Self>, session: &Arc<Session>, idle: bool) -> Result<(), String> {
        let flag = Arc::new(AtomicBool::new(false));
        // Cleanup remains registered through actual reap even during shutdown.
        {
            let mut pending = self.preparations.lock().unwrap_or_else(|e| e.into_inner());
            // Failed cleanup can retry; dead observations must not accumulate.
            // Keep every still-live preparation, including external storage work.
            pending.retain(|registration| registration.flag.strong_count() > 0);
            pending.push(Registration {
                flag: Arc::downgrade(&flag),
                external: session.external,
            });
        }
        let guard = self.control.clone().lock_owned().await;
        let generation = {
            let mut process = self.process.lock().unwrap_or_else(|e| e.into_inner());
            if !process.as_ref().is_some_and(|p| {
                p.session
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, session))
            }) {
                return Ok(());
            }
            session.revoke();
            self.ready.store(None);
            if idle {
                self.readiness.remove();
            }
            // Keep a failed observation after a crash/cancel until an explicit
            // retry or another model actually replaces this generation.
            process.as_mut().unwrap().generation
        };
        let owner = self.clone();
        tokio::task::spawn_blocking(move || {
            let result = owner.stop_generation(Some(generation));
            drop(guard);
            drop(flag);
            result
        })
        .await
        .map_err(|_| "The owned local LLM cleanup worker failed.")?
    }
    fn stop_generation(&self, generation: Option<u64>) -> Result<(), String> {
        let mut process = self.process.lock().unwrap_or_else(|e| e.into_inner());
        let Some(current) = process
            .as_mut()
            .filter(|p| generation.is_none_or(|g| p.generation == g))
        else {
            return Ok(());
        };
        if let Some(session) = &current.session {
            session.revoke();
        }
        current.child.stop()?;
        *process = None;
        Ok(())
    }
    pub(super) fn stop_external(self: &Arc<Self>) {
        for registration in self
            .preparations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|r| r.external)
        {
            if let Some(flag) = registration.flag.upgrade() {
                flag.store(true, Ordering::Release);
            }
        }
        if let Some(session) = self.ready.load_full().filter(|s| s.external) {
            session.revoke();
            let owner = self.clone();
            // Drive notifications also originate on the native storage watcher
            // thread, which has no entered Tokio runtime.
            tauri::async_runtime::spawn(async move {
                if let Err(issue) = owner.retire(&session, false).await {
                    log::error!("{issue}");
                }
            });
        }
    }
    /// Called on the existing blocking shutdown worker, never a UI/hot thread.
    pub(super) fn shutdown(&self) -> Result<(), String> {
        self.shutdown.store(true, Ordering::Release);
        for flag in self
            .preparations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter_map(|r| r.flag.upgrade())
        {
            flag.store(true, Ordering::Release);
        }
        if let Some(session) = self.ready.swap(None) {
            session.revoke();
        }
        let stopped = self.stop_generation(None);
        let deadline = Instant::now() + Duration::from_secs(5);
        while self
            .preparations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|p| p.flag.strong_count() > 0)
        {
            if Instant::now() >= deadline {
                return Err("Local LLM preparation/cancellation is still draining. Retry quitting after it stops.".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        stopped
    }
}

fn is_external(path: &Path) -> bool {
    crate::external_model_storage::cached_external_root().is_some_and(|root| path.starts_with(root))
        || ["/Volumes", "/media", "/mnt"]
            .iter()
            .any(|root| path.starts_with(root))
}

async fn bounded_json(request: reqwest::RequestBuilder) -> Result<serde_json::Value, String> {
    let response = request
        .timeout(Duration::from_secs(3))
        .send()
        .await
        .map_err(|_| "The owned local LLM handshake failed. Retry model preparation.")?;
    if !response.status().is_success() {
        return Err("The owned local LLM rejected its authenticated handshake.".into());
    }
    let mut chunks = response.bytes_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|_| "Cannot read the local LLM handshake.")?;
        if bytes.len().saturating_add(chunk.len()) > 256 * 1024 {
            return Err("The local LLM handshake exceeded its size limit.".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| "Invalid local LLM handshake.".into())
}
async fn handshake(session: &Session) -> Result<(), String> {
    let root = session.base_url.strip_suffix("/v1").expect("owned URL");
    let props = Endpoint::parse(&format!("{root}/props"), Access::LocalOnly)?;
    let denied = props
        .get()?
        .timeout(Duration::from_secs(3))
        .send()
        .await
        .map_err(|_| "Cannot authenticate the owned llama.cpp session.")?;
    if denied.status() != reqwest::StatusCode::UNAUTHORIZED {
        return Err("The local LLM endpoint did not enforce its session credential. No foreign listener was adopted.".into());
    }
    drop(denied);
    let body = bounded_json(props.get()?.bearer_auth(&session.key)).await?;
    validate_props(&body, &session.model.path, ADAPTER_PROTOCOL)
}
fn validate_props(body: &serde_json::Value, path: &Path, protocol: u32) -> Result<(), String> {
    let build = body["build_info"].as_str().unwrap_or_default();
    let build_parts: Vec<_> = build.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    if protocol != ADAPTER_PROTOCOL
        || !build_parts
            .iter()
            .any(|part| matches!(*part, "b10516" | "10516"))
        || !build_parts.contains(&"b95502ba9")
        || body["model_alias"] != SERVER_ALIAS
        || body["model_path"].as_str() != path.to_str()
        || body["total_slots"] != 1
        || body["default_generation_settings"]["n_ctx"] != 4096
        || body["endpoint_slots"] != true
        || body["endpoint_props"] != false
        || body["cors_proxy_enabled"] != false
        || body["is_sleeping"] != false
        || body["chat_template"]
            .as_str()
            .is_none_or(|template| template.trim().is_empty())
    {
        return Err("The owned llama.cpp build, model or chat capabilities did not match adapter protocol 1. Retry setup/model preparation.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
