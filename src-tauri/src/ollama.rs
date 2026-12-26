use crate::background::run_background;
use log::info;
use regex::Regex;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::sync::{atomic::AtomicBool, Arc};
use tauri::{AppHandle, Emitter};

mod pull;
pub(crate) mod runtime;
pub(crate) mod server;
pub(crate) use pull::Completion as PullCompletion;

/// The recommended tiny LLM models to surface in the UI
pub const RECOMMENDED_OLLAMA_MODELS: &[(&str, &str, &str)] = &[
    ("qwen2.5:0.5b", "Qwen 2.5 0.5B", "~0.4 GB — ultra-tiny"),
    (
        "smollm2:135m",
        "SmolLM2 135M",
        "~0.2 GB — tiniest footprint",
    ),
    ("smollm2:360m", "SmolLM2 360M", "~0.4 GB — tiny and fast"),
    (
        "tinyllama:1.1b",
        "TinyLlama 1.1B",
        "~0.7 GB — tiny general model",
    ),
    ("gemma3:1b", "Gemma 3 1B", "~1.0 GB — very lightweight"),
    (
        "llama3.2:1b",
        "Llama 3.2 1B",
        "~1.3 GB — fastest, lowest RAM",
    ),
    (
        "smollm2:1.7b",
        "SmolLM2 1.7B",
        "~1.1 GB — more capable tiny model",
    ),
    ("llama3.2:3b", "Llama 3.2 3B", "~2.0 GB — better quality"),
    (
        "phi4-mini",
        "Phi-4 Mini",
        "~2.5 GB — great instruction following",
    ),
    (
        "falcon3:1b",
        "Falcon 3 1B",
        "~0.7 GB — compact instruction model",
    ),
    (
        "granite3.1-dense:2b",
        "Granite 3.1 Dense 2B",
        "~1.6 GB — tiny enterprise model",
    ),
    (
        "granite3.1-moe:1b",
        "Granite 3.1 MoE 1B",
        "~0.9 GB — low-latency MoE",
    ),
    ("gemma2:2b", "Gemma 2 2B", "~1.6 GB — balanced tiny model"),
    (
        "openbmb/minicpm5-2b",
        "MiniCPM5 2B",
        "~1.6 GB — compact on-device reasoning model",
    ),
    (
        "codegemma:2b",
        "CodeGemma 2B",
        "~1.6 GB — lightweight coding",
    ),
    (
        "stable-code:3b",
        "Stable Code 3B",
        "~2.1 GB — code-focused 3B",
    ),
    (
        "orca-mini:3b",
        "Orca Mini 3B",
        "~2.0 GB — compact instruct model",
    ),
    ("phi3:mini", "Phi-3 Mini", "~2.2 GB — lightweight reasoning"),
    (
        "tinydolphin:1.1b",
        "TinyDolphin 1.1B",
        "~0.6 GB — tiny general model",
    ),
    (
        "mistral:7b-instruct-q2_K",
        "Mistral 7B Instruct Q2_K",
        "~2.7 GB — heavily quantized 7B instruct",
    ),
    (
        "deepseek-coder:1.3b",
        "DeepSeek Coder 1.3B",
        "~1.0 GB — tiny coding model",
    ),
];

const OLLAMA_REGISTRY_TAGS_URL: &str = "https://ollama.com/api/tags";
const SOFT_MAX_PARAMS_B: f64 = 11.0;
const SOFT_MAX_SIZE_BYTES: u64 = 11_000_000_000;
const HARD_MAX_PARAMS_B: f64 = 11.0;
const HARD_MAX_SIZE_BYTES: u64 = 11_000_000_000;
// Ollama management commands are launched from WebKit IPC callbacks in the
// model hub. Control work uses the shared standard blocking workers.

#[derive(Debug, Default, Serialize, Deserialize, Clone, Type)]
pub struct OllamaStatus {
    pub setup_download_bytes: u64,
    pub can_install: bool,
    pub can_start: bool,
    pub local_only: bool,
    pub issue: Option<String>,
    pub installed: bool,
    pub running: bool,
    pub models: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone, Type)]
pub struct OllamaModelInfo {
    pub id: String,
    pub label: String,
    pub description: String,
    pub is_pulled: bool,
}

#[derive(Debug, Deserialize)]
struct OllamaRegistryTagsResponse {
    models: Vec<OllamaRegistryModel>,
}

#[derive(Debug, Deserialize)]
struct OllamaRegistryModel {
    name: String,
    #[serde(default)]
    modified_at: String,
    #[serde(default)]
    size: u64,
}

fn format_bytes_gb(size_bytes: u64) -> String {
    if size_bytes == 0 {
        return "size unknown".to_string();
    }
    let gb = size_bytes as f64 / 1_000_000_000_f64;
    format!("~{:.1} GB", gb)
}

fn looks_like_tiny_model(name: &str, size_bytes: u64) -> bool {
    let lower = name.to_lowercase();

    let excluded_keywords = [
        "embed",
        "rerank",
        "vision",
        "vl",
        "whisper",
        "tts",
        "diffusion",
        "sdxl",
        "clip",
    ];
    if excluded_keywords.iter().any(|k| lower.contains(k)) {
        return false;
    }

    if size_bytes > 0 && size_bytes <= SOFT_MAX_SIZE_BYTES {
        return true;
    }

    let size_token_re = Regex::new(r"(?i)(\d+(?:\.\d+)?)\s*([bm])").unwrap();
    for cap in size_token_re.captures_iter(&lower) {
        let value = cap
            .get(1)
            .and_then(|m| m.as_str().parse::<f64>().ok())
            .unwrap_or(999.0);
        let unit = cap.get(2).map(|m| m.as_str()).unwrap_or("b");
        if (unit == "m" && value <= SOFT_MAX_PARAMS_B * 1000.0)
            || (unit == "b" && value <= SOFT_MAX_PARAMS_B)
        {
            return true;
        }
    }

    let tiny_keywords = [
        "tiny", "mini", "small", "smol", "nano", "compact", "1b", "2b", "3b", "4b", "7b", "8b",
        "11b",
    ];
    tiny_keywords.iter().any(|k| lower.contains(k))
}

fn exceeds_hard_param_limit(name: &str, size_bytes: u64) -> bool {
    let lower = name.to_lowercase();
    let size_token_re = Regex::new(r"(?i)(\d+(?:\.\d+)?)\s*([bm])").unwrap();

    for cap in size_token_re.captures_iter(&lower) {
        let value = cap
            .get(1)
            .and_then(|m| m.as_str().parse::<f64>().ok())
            .unwrap_or(0.0);
        let unit = cap.get(2).map(|m| m.as_str()).unwrap_or("b");

        if (unit == "b" && value > HARD_MAX_PARAMS_B)
            || (unit == "m" && value > HARD_MAX_PARAMS_B * 1000.0)
        {
            return true;
        }
    }

    size_bytes > HARD_MAX_SIZE_BYTES
}

async fn fetch_registry_tiny_models() -> Vec<OllamaModelInfo> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .unwrap_or_default();

    let response = match client.get(OLLAMA_REGISTRY_TAGS_URL).send().await {
        Ok(resp) if resp.status().is_success() => resp,
        _ => return vec![],
    };

    let registry = match response.json::<OllamaRegistryTagsResponse>().await {
        Ok(data) => data,
        Err(_) => return vec![],
    };

    let mut tiny = registry
        .models
        .into_iter()
        .filter(|m| m.size > 0) // Skip models with unknown size
        .filter(|m| looks_like_tiny_model(&m.name, m.size))
        .filter(|m| !exceeds_hard_param_limit(&m.name, m.size))
        .collect::<Vec<_>>();

    tiny.sort_by(|a, b| {
        b.modified_at
            .cmp(&a.modified_at)
            .then_with(|| a.name.cmp(&b.name))
    });

    tiny.into_iter()
        .map(|m| OllamaModelInfo {
            id: m.name.clone(),
            label: m.name.clone(),
            description: format!(
                "{} — available from Ollama registry",
                format_bytes_gb(m.size)
            ),
            is_pulled: false,
        })
        .collect()
}

fn fallback_tiny_models() -> Vec<OllamaModelInfo> {
    RECOMMENDED_OLLAMA_MODELS
        .iter()
        .filter(|(id, _, _)| !exceeds_hard_param_limit(id, 0))
        .map(|(id, label, desc)| OllamaModelInfo {
            id: id.to_string(),
            label: label.to_string(),
            description: desc.to_string(),
            is_pulled: false,
        })
        .collect()
}

/// Inventory and setup actions for the captured configured server. A reachable
/// server does not require a CLI on this host; malformed/auth failures stay visible.
pub async fn get_ollama_status(
    app: &AppHandle,
    settings: &crate::settings::AppSettings,
) -> OllamaStatus {
    let server = match server::Server::from_settings(settings) {
        Ok(server) => server,
        Err(issue) => {
            if let Some(provider) =
                settings.post_process_provider(crate::settings::OLLAMA_PROVIDER_ID)
            {
                crate::external_llm::PREPARATIONS.invalidate(provider, None);
            }
            return OllamaStatus {
                issue: Some(issue),
                ..Default::default()
            };
        }
    };
    let default_local = server::default_local(&server.provider);
    let local_installed =
        default_local && runtime::Paths::for_app(app).is_ok_and(|paths| runtime::installed(&paths));
    let probe = server
        .while_current(async { Ok(server.inventory().await) })
        .await
        .unwrap_or_else(|issue| Err(server::InventoryError::Failed(issue)));
    if probe.is_err() {
        crate::external_llm::PREPARATIONS.invalidate(&server.provider, None);
    }
    let mut status = status_from_probe(
        default_local,
        local_installed,
        crate::http_transport::is_local_url(&server.provider.base_url),
        probe,
    );
    status.setup_download_bytes = if status.can_install {
        runtime::download_bytes()
    } else {
        0
    };
    if status.can_install && status.setup_download_bytes == 0 {
        status.can_install = false;
        status.issue = Some("App-managed Ollama setup is unavailable for this platform. Configure an external server.".into());
    }
    status
}

fn status_from_probe(
    default_local: bool,
    local_installed: bool,
    local_only: bool,
    probe: Result<Vec<String>, server::InventoryError>,
) -> OllamaStatus {
    match probe {
        Ok(models) => OllamaStatus {
            installed: true,
            running: true,
            models,
            local_only,
            ..Default::default()
        },
        Err(error) => {
            let unavailable = matches!(error, server::InventoryError::Unavailable);
            OllamaStatus {
                installed: local_installed,
                setup_download_bytes: 0,
                running: false,
                models: vec![],
                can_install: default_local && !local_installed && unavailable,
                can_start: default_local && local_installed && unavailable,
                local_only,
                issue: Some(error.to_string()),
            }
        }
    }
}

/// Pull an Ollama model with the same scoped job identity used by Model Hub.
/// Its transfer completion does not imply Refine selection.
pub async fn pull_ollama_model_impl(app: &AppHandle, model_name: String) -> Result<(), String> {
    let settings = crate::settings::get_settings(app);
    let server = server::Server::from_settings(&settings)?;
    let job = crate::artifact_download::begin_download_job("refine", &model_name)?;
    let result = pull_ollama_model_with_cancel_impl(
        app,
        &server,
        model_name.clone(),
        Some(job.flag()),
        PullCompletion::Transfer,
    )
    .await;
    crate::refine_models::emit_refine_terminal(app, &model_name, &result);
    result
}

pub(crate) async fn pull_ollama_model_with_cancel_impl(
    app: &AppHandle,
    server: &server::Server,
    model_name: String,
    cancel_flag: Option<Arc<AtomicBool>>,
    completion: PullCompletion,
) -> Result<(), String> {
    let selection_pending = matches!(completion, PullCompletion::RefineSelection);
    app.emit("ollama-pull-progress", serde_json::json!({
        "model": model_name, "status": "starting", "percent": 0, "selection_pending": selection_pending,
    })).ok();
    let result = server
        .while_current(server.pull(&model_name, cancel_flag.as_ref(), |p| {
            app.emit("ollama-pull-progress", serde_json::json!({
            "model": model_name, "status": p.status, "percent": p.percent,
            "total": p.total, "completed": p.completed, "selection_pending": selection_pending,
        })).ok();
        }))
        .await;
    match &result {
        Ok(()) => {
            app.emit("ollama-pull-complete", &model_name).ok();
            info!(
                "Ollama confirmed that model {} was pulled successfully.",
                model_name
            );
        }
        Err(error) if crate::artifact_download::is_cancelled_error(error) => {
            app.emit(
                "ollama-pull-progress",
                serde_json::json!({
                    "model": model_name, "status": "cancelled", "percent": 0,
                    "selection_pending": selection_pending,
                }),
            )
            .ok();
        }
        Err(_) => {}
    }
    result
}

// ─── Tauri Commands ───────────────────────────────────────────────────────────

#[tauri::command]
#[specta::specta]
pub async fn check_ollama_status(app: AppHandle) -> OllamaStatus {
    run_background("check-ollama-status", move || async move {
        Ok(get_ollama_status(&app, &crate::settings::get_settings(&app)).await)
    })
    .await
    .unwrap_or_else(|_| OllamaStatus {
        issue: Some("Cannot check the configured Ollama server. Retry model status.".into()),
        ..Default::default()
    })
}

#[tauri::command]
#[specta::specta]
pub async fn pull_ollama_model(
    app: AppHandle,
    model_name: String,
) -> Result<crate::refine_models::RefineInstallOutcome, String> {
    let result = run_background("pull-ollama-model", move || async move {
        pull_ollama_model_impl(&app, model_name).await
    })
    .await;
    crate::refine_models::install_outcome(result)
}

#[tauri::command]
#[specta::specta]
pub async fn delete_ollama_model(app: AppHandle, model_name: String) -> Result<(), String> {
    run_background("delete-ollama-model", move || async move {
        crate::refine_models::delete_refine_model_impl(
            &app,
            crate::settings::OLLAMA_PROVIDER_ID.into(),
            model_name,
        )
        .await
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn get_recommended_ollama_models() -> Vec<OllamaModelInfo> {
    run_background("get-recommended-ollama-models", || async {
        Ok(get_recommended_ollama_models_impl().await)
    })
    .await
    .unwrap_or_else(|err| {
        log::warn!("Failed to load recommended Ollama models on command thread: {err}");
        fallback_tiny_models()
    })
}

pub async fn get_recommended_ollama_models_impl() -> Vec<OllamaModelInfo> {
    let mut dynamic = fetch_registry_tiny_models().await;

    let fallback = fallback_tiny_models();
    for model in fallback {
        if dynamic.iter().any(|m| m.id == model.id) {
            continue;
        }
        dynamic.push(model);
    }

    dynamic
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn setup_actions_require_default_local_connection_failure() {
        for installed in [false, true] {
            let remote = status_from_probe(
                false,
                installed,
                false,
                Err(server::InventoryError::Unavailable),
            );
            assert!(!remote.can_install && !remote.can_start);
            let auth = status_from_probe(
                true,
                installed,
                true,
                Err(server::InventoryError::Failed("HTTP 401".into())),
            );
            assert!(!auth.can_install && !auth.can_start);
            let local = status_from_probe(
                true,
                installed,
                true,
                Err(server::InventoryError::Unavailable),
            );
            assert_eq!(local.can_install, !installed);
            assert_eq!(local.can_start, installed);
        }
        let reachable = status_from_probe(false, false, true, Ok(vec!["fixture".into()]));
        assert!(reachable.running && reachable.installed);
        assert!(!reachable.can_start && !reachable.can_install);
    }
}
