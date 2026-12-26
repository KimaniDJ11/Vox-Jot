//! Cold preparation of user-configured servers. A successful HTTP load/list
//! request is not an owned runtime lease and never advertises durable Ready.
//! Inference keeps its existing transport; observers only read cached attempts.
use crate::cancellation::Cancellation;
use crate::http_transport::Access;
use crate::model_platform::{ModelReadiness, ModelReadinessState as State};
use crate::settings::{PostProcessProvider, OLLAMA_PROVIDER_ID};
use arc_swap::ArcSwap;
use once_cell::sync::Lazy;
use serde::Deserialize;
use std::sync::{
    atomic::{AtomicBool, AtomicU8, Ordering},
    Arc, Mutex, OnceLock,
};
use std::time::Duration;

const PREPARING: u8 = 0;
const SUCCEEDED: u8 = 1;
const FAILED: u8 = 2;
const CANCELLED: u8 = 3;
const MAX_ATTEMPTS: usize = 64;
const PREPARATION_TIMEOUT: Duration = Duration::from_secs(180);
pub(crate) static PREPARATIONS: Lazy<Preparations> = Lazy::new(Preparations::default);

#[derive(Clone, Copy)]
pub(crate) enum PreparationIntent {
    StartupWarm,
    SelectionCheck,
}

pub(crate) struct PreparationProvider<'a> {
    provider: &'a PostProcessProvider,
    managed: Option<crate::ollama::runtime::Paths>,
}
impl<'a> PreparationProvider<'a> {
    pub(crate) fn configured(
        app: &tauri::AppHandle,
        provider: &'a PostProcessProvider,
    ) -> Result<Self, String> {
        Ok(Self {
            provider,
            managed: if crate::ollama::server::default_local(provider) {
                Some(crate::ollama::runtime::Paths::for_app(app)?)
            } else {
                None
            },
        })
    }
    #[cfg(test)]
    pub(crate) fn external(provider: &'a PostProcessProvider) -> Self {
        Self {
            provider,
            managed: None,
        }
    }
}

#[derive(Debug)]
pub(crate) enum PreparationError {
    Cancelled,
    Failed(String),
}
impl std::fmt::Display for PreparationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => {
                f.write_str("Model preparation cancelled. Your saved model was retained.")
            }
            Self::Failed(message) => f.write_str(message),
        }
    }
}

struct Attempt {
    provider_id: String,
    endpoint: String,
    model: String,
    phase: AtomicU8,
    leased: AtomicBool,
    issue: OnceLock<String>,
    cancellation: Cancellation,
}

#[derive(Default)]
pub(crate) struct Preparations {
    attempts: ArcSwap<Vec<Arc<Attempt>>>,
    // Only cold writers use this mutex; observers and inference never do.
    writers: Mutex<()>,
    shutdown: Cancellation,
}

struct Preparation(Arc<Attempt>);

/// Kept through the settings commit. A model mutation can invalidate a probe
/// that already returned, without a global queue or a lock across network I/O.
pub(crate) struct Prepared(Arc<Attempt>);
impl Prepared {
    pub(crate) fn is_current(&self) -> bool {
        !self.0.cancellation.is_cancelled() && self.0.phase.load(Ordering::Acquire) == SUCCEEDED
    }
}
impl std::fmt::Debug for Prepared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PreparedModelObservation")
    }
}
impl Drop for Prepared {
    fn drop(&mut self) {
        self.0.leased.store(false, Ordering::Release);
    }
}
impl Preparation {
    fn finish(&self, phase: u8, issue: Option<String>) {
        if let Some(issue) = issue {
            let _ = self.0.issue.set(issue);
        }
        // A model mutation may already have invalidated this attempt. Its
        // terminal state must win over a late successful network response.
        let _ =
            self.0
                .phase
                .compare_exchange(PREPARING, phase, Ordering::Release, Ordering::Acquire);
    }
}
impl Drop for Preparation {
    fn drop(&mut self) {
        if self.0.phase.load(Ordering::Acquire) == PREPARING {
            self.finish(
                CANCELLED,
                Some(
                    "Preparation cancelled. Your saved model was retained; retry to prepare it."
                        .into(),
                ),
            );
        }
    }
}

pub(crate) fn supports(provider: &str) -> bool {
    matches!(provider, OLLAMA_PROVIDER_ID | "lmstudio")
}

pub(crate) fn ollama_model_matches(installed: &[String], candidate: &str) -> bool {
    let candidate = candidate.trim();
    !candidate.is_empty()
        && installed.iter().map(|id| id.trim()).any(|id| {
            !id.is_empty()
                && (id == candidate
                    || id == format!("{candidate}:latest")
                    || candidate == format!("{id}:latest"))
        })
}

fn same_model(provider: &str, left: &str, right: &str) -> bool {
    if provider == OLLAMA_PROVIDER_ID {
        ollama_model_matches(&[left.into()], right)
    } else {
        left == right
    }
}

impl Preparations {
    fn begin(&self, provider: &PostProcessProvider, model: &str) -> Result<Preparation, String> {
        if self.shutdown.is_cancelled() {
            return Err("Model preparation is shutting down.".into());
        }
        let guard = self
            .writers
            .lock()
            .map_err(|_| "Model preparation is unavailable.")?;
        let mut next = self.attempts.load_full().as_ref().clone();
        let mut superseded = Vec::new();
        next.retain(|old| {
            let same_endpoint = old.provider_id == provider.id && old.endpoint == provider.base_url;
            if same_endpoint
                && (old.phase.load(Ordering::Acquire) == PREPARING
                    || same_model(&provider.id, &old.model, model))
            {
                superseded.push(old.clone());
            }
            !(same_endpoint && same_model(&provider.id, &old.model, model))
        });
        while next.len() >= MAX_ATTEMPTS {
            if let Some(index) = next.iter().position(|a| {
                a.phase.load(Ordering::Acquire) != PREPARING && !a.leased.load(Ordering::Acquire)
            }) {
                next.remove(index);
            } else {
                return Err(
                    "Too many model preparations are running. Wait for one to finish, then retry."
                        .into(),
                );
            }
        }
        let attempt = Arc::new(Attempt {
            provider_id: provider.id.clone(),
            endpoint: provider.base_url.clone(),
            model: model.into(),
            phase: AtomicU8::new(PREPARING),
            leased: AtomicBool::new(false),
            issue: OnceLock::new(),
            cancellation: Cancellation::default(),
        });
        next.push(attempt.clone());
        self.attempts.store(Arc::new(next));
        drop(guard);
        for old in superseded {
            old.cancellation.cancel();
        }
        Ok(Preparation(attempt))
    }

    pub(crate) fn readiness(
        &self,
        provider: &PostProcessProvider,
        model: &str,
        listed: bool,
    ) -> ModelReadiness {
        let attempts = self.attempts.load();
        let attempt = attempts.iter().rev().find(|a| {
            a.provider_id == provider.id
                && a.endpoint == provider.base_url
                && same_model(&provider.id, &a.model, model)
        });
        let (state, issues) = match attempt {
            Some(a) if a.phase.load(Ordering::Acquire) == PREPARING => (State::Preparing, vec![]),
            Some(a) if a.phase.load(Ordering::Acquire) == FAILED => (State::Failed, a.issue.get().cloned().into_iter().collect()),
            Some(a) if a.phase.load(Ordering::Acquire) == CANCELLED && !listed => (State::Blocked, a.issue.get().cloned().into_iter().collect()),
            Some(a) => (State::Installed, a.issue.get().cloned().into_iter().collect()),
            None if listed => (State::Installed, vec![]),
            None => (State::Blocked, vec!["The saved model has not been confirmed in the current server inventory. Your choice is retained; retry or choose another model.".into()]),
        };
        ModelReadiness {
            state,
            active: false,
            issues,
        }
    }

    pub(crate) fn shutdown(&self) {
        self.shutdown.cancel();
        for attempt in self.attempts.load().iter() {
            attempt.cancellation.cancel();
        }
    }

    pub(crate) fn cancel(&self, provider_id: &str, model: &str) -> bool {
        let mut cancelled = false;
        for attempt in self.attempts.load().iter().filter(|attempt| {
            attempt.provider_id == provider_id
                && same_model(provider_id, &attempt.model, model)
                && (attempt.phase.load(Ordering::Acquire) == PREPARING
                    || attempt.leased.load(Ordering::Acquire))
        }) {
            attempt.cancellation.cancel();
            if attempt.leased.load(Ordering::Acquire) {
                let _ = attempt.issue.set(
                    "Model selection cancelled. Your saved choice was retained; retry when ready."
                        .into(),
                );
                let _ = attempt.phase.compare_exchange(
                    SUCCEEDED,
                    CANCELLED,
                    Ordering::Release,
                    Ordering::Acquire,
                );
            }
            cancelled = true;
        }
        cancelled
    }

    pub(crate) fn failed(&self, provider: &PostProcessProvider, model: &str, issue: String) {
        if let Ok(attempt) = self.begin(provider, model) {
            attempt.finish(FAILED, Some(issue));
        }
    }

    pub(crate) fn invalidate(&self, provider: &PostProcessProvider, model: Option<&str>) {
        for attempt in self.attempts.load().iter().filter(|attempt| {
            attempt.provider_id == provider.id
                && attempt.endpoint == provider.base_url
                && model.is_none_or(|model| same_model(&provider.id, &attempt.model, model))
        }) {
            attempt.cancellation.cancel();
            let _ = attempt.issue.set("The model changed or could not be confirmed in the configured server. Your saved choice is retained; refresh and retry.".into());
            attempt.phase.store(CANCELLED, Ordering::Release);
        }
    }

    pub(crate) fn observe_inventory(&self, provider: &PostProcessProvider, models: &[String]) {
        for attempt in self.attempts.load().iter().filter(|attempt| {
            attempt.provider_id == provider.id
                && attempt.endpoint == provider.base_url
                && attempt.phase.load(Ordering::Acquire) == SUCCEEDED
                && !models
                    .iter()
                    .any(|model| same_model(&provider.id, &attempt.model, model))
        }) {
            attempt.cancellation.cancel();
            let _ = attempt.issue.set("The previously checked model is absent from the current server inventory. Your saved choice is retained; refresh and retry.".into());
            attempt.phase.store(CANCELLED, Ordering::Release);
        }
    }

    pub(crate) async fn prepare(
        &self,
        target: PreparationProvider<'_>,
        access: Access,
        api_key: String,
        model: &str,
        intent: PreparationIntent,
        interrupted: impl Fn() -> bool,
    ) -> Result<Prepared, PreparationError> {
        self.prepare_with_budget(
            target,
            access,
            api_key,
            model,
            intent,
            interrupted,
            PREPARATION_TIMEOUT,
        )
        .await
    }

    async fn prepare_with_budget(
        &self,
        target: PreparationProvider<'_>,
        access: Access,
        api_key: String,
        model: &str,
        intent: PreparationIntent,
        interrupted: impl Fn() -> bool,
        budget: Duration,
    ) -> Result<Prepared, PreparationError> {
        let provider = target.provider;
        if !supports(&provider.id) || model.trim().is_empty() {
            return Err(PreparationError::Failed(
                "Select a configured external model before preparing it.".into(),
            ));
        }
        if interrupted() {
            return Err(PreparationError::Cancelled);
        }
        let preparation = self
            .begin(provider, model)
            .map_err(PreparationError::Failed)?;
        let monitor = async {
            loop {
                if interrupted() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        };
        let work = async {
            match probe(provider, access, &api_key, model, intent).await {
                Err(ProbeError::Unavailable) if crate::ollama::server::default_local(provider) => {
                    // Never launch a local server for a configured remote/custom endpoint
                    // or in response to auth/protocol/model errors.
                    let paths = target.managed.as_ref().ok_or_else(|| {
                        ProbeError::Failed(
                            "Start the configured external Ollama server and retry.".into(),
                        )
                    })?;
                    let scope = crate::artifact_download::DownloadScope::new(None);
                    crate::ollama::runtime::start(paths, scope.flag())
                        .await
                        .map_err(ProbeError::Failed)?;
                    // Keeping the guard armed cancels/reaps pending startup on
                    // abandoned preparation; a published service has its owner.
                    drop(scope);
                    probe(provider, access, &api_key, model, intent).await
                }
                result => result,
            }
        };
        let result = tokio::select! {
            biased;
            _ = self.shutdown.cancelled() => Err(PreparationError::Cancelled),
            _ = preparation.0.cancellation.cancelled() => Err(PreparationError::Cancelled),
            _ = monitor => Err(PreparationError::Cancelled),
            result = tokio::time::timeout(budget, work) => match result {
                Ok(result) => result.map_err(|error| PreparationError::Failed(error.to_string())),
                Err(_) => Err(PreparationError::Failed("Model preparation timed out. Your saved model was retained; retry when the server is available.".into())),
            },
        };
        if self.shutdown.is_cancelled()
            || preparation.0.cancellation.is_cancelled()
            || interrupted()
        {
            return Err(PreparationError::Cancelled);
        }
        if result.is_ok() {
            preparation.0.leased.store(true, Ordering::Release);
        }
        match &result {
            Ok(()) => preparation.finish(SUCCEEDED, None),
            Err(PreparationError::Failed(issue)) => preparation.finish(FAILED, Some(issue.clone())),
            Err(PreparationError::Cancelled) => {}
        }
        if result.is_ok()
            && (preparation.0.cancellation.is_cancelled()
                || preparation.0.phase.load(Ordering::Acquire) != SUCCEEDED)
        {
            preparation.0.leased.store(false, Ordering::Release);
            return Err(PreparationError::Cancelled);
        }
        result.map(|()| Prepared(preparation.0.clone()))
    }
}

enum ProbeError {
    Unavailable,
    Failed(String),
}
impl std::fmt::Display for ProbeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable => f.write_str("The configured model server is not reachable. Start it and retry; your saved model is retained."),
            Self::Failed(message) => f.write_str(message),
        }
    }
}

#[derive(Deserialize)]
struct WarmResponse {
    model: String,
    done: bool,
    done_reason: Option<String>,
    error: Option<String>,
}

async fn probe(
    provider: &PostProcessProvider,
    access: Access,
    api_key: &str,
    model: &str,
    intent: PreparationIntent,
) -> Result<(), ProbeError> {
    // Selection retains its existing list-only cost. Only the background
    // startup request loads weights; selecting during dictation cannot add a load.
    let warm =
        provider.id == OLLAMA_PROVIDER_ID && matches!(intent, PreparationIntent::StartupWarm);
    let (method, url) = if warm {
        (
            reqwest::Method::POST,
            format!(
                "{}/api/generate",
                provider
                    .base_url
                    .trim_end_matches('/')
                    .trim_end_matches("/v1")
            ),
        )
    } else {
        (
            reqwest::Method::GET,
            format!("{}/models", provider.base_url.trim_end_matches('/')),
        )
    };
    let mut request = crate::llm_client::provider_request(provider, api_key, access, method, &url)
        .map_err(ProbeError::Failed)?;
    if warm {
        request =
            request.json(&serde_json::json!({"model":model,"keep_alive":"30m","stream":false}));
    }
    let mut response = request.send().await.map_err(|error| {
        if error.is_connect() {
            ProbeError::Unavailable
        } else {
            ProbeError::Failed(
                "Model preparation request failed. Retry the configured server.".into(),
            )
        }
    })?;
    if !response.status().is_success() {
        return Err(ProbeError::Failed(format!("{} model preparation failed (HTTP {}). Your saved model is retained; check the server and retry.", provider.label, response.status().as_u16())));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| {
        ProbeError::Failed("Model preparation response was interrupted. Retry the server.".into())
    })? {
        if bytes.len() + chunk.len() > 64 * 1024 {
            return Err(ProbeError::Failed(
                "Model preparation response exceeded its size limit.".into(),
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    if warm {
        let response: WarmResponse = serde_json::from_slice(&bytes).map_err(|_| {
            ProbeError::Failed(
                "Ollama returned an invalid preparation response. Retry after checking the server."
                    .into(),
            )
        })?;
        if !response.done
            || response.error.is_some()
            || response
                .done_reason
                .as_deref()
                .is_some_and(|reason| reason != "load")
            || !ollama_model_matches(&[response.model], model)
        {
            return Err(ProbeError::Failed("Ollama did not confirm loading the selected model. Your choice is retained; retry or select an installed model.".into()));
        }
    } else {
        #[derive(Deserialize)]
        struct Model {
            id: String,
        }
        #[derive(Deserialize)]
        struct Models {
            data: Vec<Model>,
        }
        let response: Models = serde_json::from_slice(&bytes).map_err(|_| {
            ProbeError::Failed(
                "The configured server returned an invalid model inventory. Check it and retry."
                    .into(),
            )
        })?;
        let present = if provider.id == OLLAMA_PROVIDER_ID {
            ollama_model_matches(
                &response
                    .data
                    .iter()
                    .map(|candidate| candidate.id.clone())
                    .collect::<Vec<_>>(),
                model,
            )
        } else {
            response.data.iter().any(|candidate| candidate.id == model)
        };
        if !present {
            return Err(ProbeError::Failed("The configured server does not expose the selected model. Your choice is retained; install or load it in that server and retry.".into()));
        }
    }
    Ok(())
}

pub(crate) fn configuration_matches(
    current: &crate::settings::AppSettings,
    captured: &crate::settings::AppSettings,
    provider: &PostProcessProvider,
    model: &str,
    startup: bool,
) -> bool {
    current.local_privacy_mode == captured.local_privacy_mode
        && current.post_process_enabled == captured.post_process_enabled
        && current
            .post_process_provider(&provider.id)
            .is_some_and(|p| p.base_url == provider.base_url)
        && if startup {
            current.post_process_enabled
                && current.post_process_provider_id == provider.id
                && current
                    .post_process_models
                    .get(&provider.id)
                    .is_some_and(|selected| same_model(&provider.id, selected, model))
        } else {
            // An explicit prospective selection starts with the old saved choice.
            // Direct settings edits must supersede it just like another catalog click.
            current.post_process_provider_id == captured.post_process_provider_id
                && current.post_process_models.get(&provider.id)
                    == captured.post_process_models.get(&provider.id)
        }
}

#[cfg(test)]
mod tests;
