use crate::background::run_background;
use crate::external_llm::ollama_model_matches;
use crate::llm_client;
use crate::ollama;
use crate::settings::{
    self, APPLE_INTELLIGENCE_PROVIDER_ID, OLLAMA_PROVIDER_ID, VOX_JOT_LOCAL_PROVIDER_ID,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex as StdMutex,
};
use std::time::Duration;
use tauri::{AppHandle, Emitter};
pub(crate) mod gguf;

struct RefineSelectionGate {
    generation: AtomicU64,
    commit: StdMutex<()>,
}

impl RefineSelectionGate {
    const fn new() -> Self {
        Self {
            generation: AtomicU64::new(0),
            commit: StdMutex::new(()),
        }
    }

    fn begin(&self) -> Result<u64, String> {
        let _guard = self
            .commit
            .lock()
            .map_err(|_| "Refine model selection state is unavailable.".to_string())?;
        Ok(self.generation.fetch_add(1, Ordering::SeqCst) + 1)
    }

    fn commit_if_current<T>(
        &self,
        request_generation: u64,
        cancel: Option<&Arc<AtomicBool>>,
        commit: impl FnOnce() -> T,
    ) -> Result<Option<T>, String> {
        let _guard = self
            .commit
            .lock()
            .map_err(|_| "Refine model selection state is unavailable.".to_string())?;
        crate::artifact_download::ensure_download_not_cancelled(cancel)?;
        if self.generation.load(Ordering::SeqCst) != request_generation {
            return Ok(None);
        }
        Ok(Some(commit()))
    }

    /// Only the explicit selection/preparation path polls this generation.
    /// Dropping superseded work cancels its owned child; inference has no timer.
    async fn prepare_current<T>(
        &self,
        request_generation: u64,
        cancel: Option<&Arc<AtomicBool>>,
        work: impl std::future::Future<Output = Result<T, String>>,
    ) -> Result<T, String> {
        let current = || -> Result<(), String> {
            crate::artifact_download::ensure_download_not_cancelled(cancel)?;
            if self.generation.load(Ordering::SeqCst) != request_generation
                || crate::app_shutdown_started()
            {
                return Err("A newer Refine choice superseded or cancelled this preparation. Your saved choice was retained.".into());
            }
            Ok(())
        };
        current()?;
        tokio::pin!(work);
        loop {
            tokio::select! {
                biased;
                _ = tokio::time::sleep(Duration::from_millis(25)) => current()?,
                result = &mut work => { current()?; return result; }
            }
        }
    }
}

static REFINE_SELECTION_GATE: RefineSelectionGate = RefineSelectionGate::new();

// Refine catalog/download commands can run under WebKit's URL-scheme callback.
// Keep large Ollama/Hugging Face work off that stack on macOS.

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RefineModelSourceKind {
    Ollama,
    LmStudio,
    HuggingFace,
    VoxJotLocal,
    ManagedProvider,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct RefineProviderStatus {
    pub id: String,
    pub label: String,
    pub available: bool,
    pub local_only: bool,
    pub installed: bool,
    pub running: bool,
    pub can_install: bool,
    pub can_start: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct RefineModelDescriptor {
    pub id: String,
    pub title: String,
    pub description: String,
    pub source_kind: RefineModelSourceKind,
    pub source_label: String,
    pub runtime_provider_id: String,
    pub runtime_model_id: String,
    pub runtime_label: String,
    pub installed: bool,
    pub selected: bool,
    pub can_select: bool,
    pub can_prepare: bool,
    pub readiness_status: Option<crate::model_platform::ModelReadinessState>,
    pub readiness_issues: Vec<String>,
    pub downloadable: bool,
    pub requires_api_key: bool,
    pub source_repo_id: Option<String>,
    pub source_file_name: Option<String>,
    pub source_url: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct RefineModelCatalog {
    pub providers: Vec<RefineProviderStatus>,
    pub models: Vec<RefineModelDescriptor>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum RefineInstallOutcome {
    Succeeded,
    Cancelled,
}

pub(crate) fn install_outcome(result: Result<(), String>) -> Result<RefineInstallOutcome, String> {
    match result {
        Ok(()) => Ok(RefineInstallOutcome::Succeeded),
        Err(issue) if crate::artifact_download::is_cancelled_error(&issue) => {
            Ok(RefineInstallOutcome::Cancelled)
        }
        Err(issue) => Err(issue),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct RefineReadinessQuery {
    pub id: String,
    pub provider_id: String,
    pub model_id: String,
    /// Last native catalog observation, advisory only; never authorizes execution.
    pub listed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct RefineReadinessObservation {
    pub readiness: crate::model_platform::ModelReadiness,
    pub selected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct RefineReadinessSnapshot {
    pub selected_provider_id: String,
    pub selected_model_id: String,
    pub models: std::collections::HashMap<String, RefineReadinessObservation>,
}

#[tauri::command]
#[specta::specta]
pub async fn get_refine_model_readiness(
    queries: Vec<RefineReadinessQuery>,
) -> Result<RefineReadinessSnapshot, String> {
    run_background("refine-model-readiness", move || async move {
        let _ = crate::local_llm::runtime_running();
        // Release the short cache read before projecting rows. A catalog status
        // request must not hold settings writers behind a whole model list.
        let settings = settings::with_cached_llm_settings(Clone::clone)?;
        project_refine_readiness(&settings, queries)
    })
    .await
}

fn project_refine_readiness(
    settings: &settings::AppSettings,
    queries: Vec<RefineReadinessQuery>,
) -> Result<RefineReadinessSnapshot, String> {
    let mut models = std::collections::HashMap::new();
    for query in queries {
        let readiness = if query.provider_id == VOX_JOT_LOCAL_PROVIDER_ID {
            crate::local_llm::cached_catalog_readiness(&query.model_id).1
        } else if crate::external_llm::supports(&query.provider_id) {
            external_readiness(settings, &query.provider_id, &query.model_id, query.listed)
        } else {
            return Err("This provider has no preparation observer.".into());
        };
        if models
            .insert(
                query.id,
                RefineReadinessObservation {
                    selected: is_selected_model(settings, &query.provider_id, &query.model_id),
                    readiness,
                },
            )
            .is_some()
        {
            return Err("Duplicate model status identity.".into());
        }
    }
    Ok(RefineReadinessSnapshot {
        selected_provider_id: settings.post_process_provider_id.clone(),
        selected_model_id: crate::llm_provider_policy::configured_model(
            settings,
            &settings.post_process_provider_id,
        ),
        models,
    })
}

fn external_readiness(
    settings: &settings::AppSettings,
    provider_id: &str,
    model_id: &str,
    listed: bool,
) -> crate::model_platform::ModelReadiness {
    let Some(provider) = find_provider(settings, provider_id) else {
        return crate::model_platform::ModelReadiness {
            state: crate::model_platform::ModelReadinessState::Blocked,
            active: false,
            issues: vec!["Configure this model server before retrying.".into()],
        };
    };
    let eligibility = crate::llm_provider_policy::evaluate(settings, provider, model_id, false);
    if !eligibility.can_select() {
        return eligibility.readiness;
    }
    crate::external_llm::PREPARATIONS.readiness(provider, model_id, listed)
}

#[derive(Debug, Clone)]
struct HfImportSpec {
    id: &'static str,
    title: &'static str,
    description: &'static str,
    repo_id: &'static str,
    file_name: &'static str,
    runtime_model_id: &'static str,
}

const HF_COLLECTION_SLUG_ENV: &str = "VOXJOT_HF_COLLECTION_SLUG";
const HF_DEFAULT_COLLECTION_SLUG: &str = "IrieDinamik/vox-jot-llm-verified";
const HF_DYNAMIC_SEARCH_QUERY: &str = "bartowski GGUF instruct";
const HF_DYNAMIC_SEARCH_LIMIT: usize = 24;
const HF_DYNAMIC_SEARCH_MAX_RESULTS: usize = 8;
const HF_DYNAMIC_COLLECTION_MAX_RESULTS: usize = 32;
const HF_DYNAMIC_MAX_PARAMETER_BILLIONS: f32 = 4.0;

const HF_IMPORT_SPECS: &[HfImportSpec] = &[
    // Benchmark v2 refine models. `file_name` is pinned to the exact Q4_K_M
    // artifact that was benchmarked, so an install reproduces the measured
    // quantization instead of whichever GGUF the repo happens to list first.
    // `runtime_model_id` matches an alias in `llmEvaluationResults.ts` so the
    // Testing rank resolves for the installed model.
    HfImportSpec {
        id: "hf:qwen-3.5-4b",
        title: "Qwen3.5 4B",
        description: "Highest-scoring refine model in the v2 suite: 46/46 dictation cases at 135 ms p50.",
        repo_id: "unsloth/Qwen3.5-4B-GGUF",
        file_name: "Qwen3.5-4B-Q4_K_M.gguf",
        runtime_model_id: "qwen3.5-4b-q4km",
    },
    HfImportSpec {
        id: "hf:minicpm5-2b",
        title: "MiniCPM5 2B",
        description: "Dense OpenBMB on-device model with a 128K context window for local dictation cleanup.",
        repo_id: "openbmb/MiniCPM5-2B-GGUF",
        file_name: "MiniCPM5-2B-Q4_K_M.gguf",
        runtime_model_id: "minicpm5-2b-q4km",
    },
    HfImportSpec {
        id: "hf:qwen-3.5-2b",
        title: "Qwen3.5 2B",
        description: "Balanced pick for dictation cleanup: 44/46 cases at 68 ms p50.",
        repo_id: "unsloth/Qwen3.5-2B-GGUF",
        file_name: "Qwen3.5-2B-Q4_K_M.gguf",
        runtime_model_id: "qwen3.5-2b-q4km",
    },
    HfImportSpec {
        id: "hf:qwen-3.5-0.8b",
        title: "Qwen3.5 0.8B",
        description: "Lowest-memory Qwen3.5 option at roughly 530 MB, 45 ms p50 for simple cleanup.",
        repo_id: "unsloth/Qwen3.5-0.8B-GGUF",
        file_name: "Qwen3.5-0.8B-Q4_K_M.gguf",
        runtime_model_id: "qwen3.5-0.8b-q4km",
    },
    HfImportSpec {
        id: "hf:deepseek-r1-distill-1.5b",
        title: "DeepSeek R1 Distill Qwen 1.5B",
        description: "Reasoning-distilled 1.5B model for structured dictation formatting.",
        repo_id: "bartowski/DeepSeek-R1-Distill-Qwen-1.5B-GGUF",
        file_name: "DeepSeek-R1-Distill-Qwen-1.5B-Q4_K_M.gguf",
        runtime_model_id: "deepseek-r1-distill-qwen-1.5b",
    },
    HfImportSpec {
        id: "hf:granite-4.0-micro",
        title: "IBM Granite 4.0 Micro",
        description: "IBM's Apache-2.0 instruction model with the highest zero-drift purity in the suite.",
        repo_id: "ibm-granite/granite-4.0-micro-GGUF",
        file_name: "granite-4.0-micro-Q4_K_M.gguf",
        runtime_model_id: "granite-4.0-micro-3b",
    },
    HfImportSpec {
        id: "hf:smollm3-3b",
        title: "SmolLM3 3B (128K)",
        description: "Compact multilingual model with a 128K context for long dictation passages.",
        repo_id: "unsloth/SmolLM3-3B-128K-GGUF",
        file_name: "SmolLM3-3B-128K-Q4_K_M.gguf",
        runtime_model_id: "smollm3-3b-q4km",
    },
    HfImportSpec {
        id: "hf:lfm2.5-2.6b",
        title: "Liquid AI LFM2.5 2.6B",
        description: "Liquid AI edge model tuned for fast on-device cleanup at 82 ms p50.",
        repo_id: "LiquidAI/LFM2.5-2.6B-GGUF",
        file_name: "LFM2.5-2.6B-Q4_K_M.gguf",
        runtime_model_id: "lfm2.5-2.6b-q4km",
    },
    HfImportSpec {
        id: "hf:llama-3.2-3b",
        title: "Llama 3.2 3B Instruct",
        description: "Best balance of speed and intelligence. Excellent instruction-following for dictation cleanup.",
        repo_id: "bartowski/Llama-3.2-3B-Instruct-GGUF",
        file_name: "",
        runtime_model_id: "llama-3.2-3b-instruct-q4_k_m",
    },
    HfImportSpec {
        id: "hf:llama-3.2-1b",
        title: "Llama 3.2 1B Instruct",
        description: "Fastest responses from Meta. Perfect for getting nearly instant grammar fixes.",
        repo_id: "bartowski/Llama-3.2-1B-Instruct-GGUF",
        file_name: "",
        runtime_model_id: "llama-3.2-1b-instruct-q4_k_m",
    },
    HfImportSpec {
        id: "hf:qwen-2.5-1.5b",
        title: "Qwen 2.5 1.5B Instruct",
        description: "Highly capable model from Alibaba punching above its weight class for language tasks.",
        repo_id: "bartowski/Qwen2.5-1.5B-Instruct-GGUF",
        file_name: "",
        runtime_model_id: "qwen2.5-1.5b-instruct-q4_k_m",
    },
    HfImportSpec {
        id: "hf:qwen-2.5-0.5b",
        title: "Qwen 2.5 0.5B Instruct",
        description: "The absolute minimum RAM option. Blazing fast, handles simple dictation cleanup reliably.",
        repo_id: "bartowski/Qwen2.5-0.5B-Instruct-GGUF",
        file_name: "",
        runtime_model_id: "qwen2.5-0.5b-instruct-q4_k_m",
    },
    HfImportSpec {
        id: "hf:phi-4-mini",
        title: "Phi-4 Mini Instruct",
        description: "Microsoft's Phi-4 Mini is an overachiever for grammar, focusing heavily on text quality and reasoning.",
        repo_id: "bartowski/microsoft_Phi-4-mini-instruct-GGUF",
        file_name: "",
        runtime_model_id: "phi-4-mini-instruct-q4_k_m",
    },
    HfImportSpec {
        id: "hf:lfm2-1.2b-tool",
        title: "LFM2 1.2B Tool",
        description: "Liquid AI edge model tuned for tool use and structured output. Fast dictation cleanup.",
        repo_id: "LiquidAI/LFM2-1.2B-Tool-GGUF",
        file_name: "LFM2-1.2B-Tool-Q4_K_M.gguf",
        runtime_model_id: "lfm2-1.2b-tool-q4_k_m",
    },
];

pub(crate) fn runtime_model_id_for_hf_file_name(file_name: &str) -> Option<&'static str> {
    HF_IMPORT_SPECS
        .iter()
        .find(|spec| spec.file_name.eq_ignore_ascii_case(file_name))
        .map(|spec| spec.runtime_model_id)
}

#[derive(Debug, Deserialize)]
struct HfSearchModel {
    id: String,
    #[serde(default)]
    downloads: u64,
    pipeline_tag: Option<String>,
}

#[derive(Debug, Deserialize)]
struct HfCollectionItem {
    id: String,
}

#[derive(Debug, Deserialize)]
struct HfCollectionInfo {
    #[serde(default)]
    items: Vec<HfCollectionItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HfDiscoverySource {
    Collection,
    Search,
}

fn find_provider<'a>(
    settings: &'a settings::AppSettings,
    provider_id: &str,
) -> Option<&'a settings::PostProcessProvider> {
    settings
        .post_process_providers
        .iter()
        .find(|provider| provider.id == provider_id)
}

fn provider_detail(
    provider: &settings::PostProcessProvider,
    eligibility: &crate::llm_provider_policy::Eligibility,
) -> String {
    if !eligibility.readiness.issues.is_empty() {
        return eligibility.readiness.issues.join(" ");
    }
    if provider.id == APPLE_INTELLIGENCE_PROVIDER_ID {
        return "Built into macOS on supported Apple Silicon Macs.".to_string();
    }
    if provider.id == VOX_JOT_LOCAL_PROVIDER_ID {
        return "Managed llama.cpp runtime; model weights stay in Vox Jot's local or external LLM folder."
            .to_string();
    }
    format!(
        "Configured endpoint: {}. Availability is checked when a request runs.",
        provider.base_url
    )
}

fn make_managed_provider_status(
    settings: &settings::AppSettings,
    provider: &settings::PostProcessProvider,
    apple_available: bool,
) -> RefineProviderStatus {
    let model = crate::llm_provider_policy::configured_model(settings, &provider.id);
    let eligibility =
        crate::llm_provider_policy::evaluate(settings, provider, &model, apple_available);
    RefineProviderStatus {
        id: provider.id.clone(),
        label: provider.label.clone(),
        available: eligibility.can_select(),
        local_only: eligibility.local_only,
        installed: eligibility.installed,
        running: provider.id == APPLE_INTELLIGENCE_PROVIDER_ID
            && eligibility.readiness.state == crate::model_platform::ModelReadinessState::Ready,
        can_install: false,
        can_start: false,
        detail: provider_detail(provider, &eligibility),
    }
}

fn make_managed_provider_model(
    settings: &settings::AppSettings,
    provider: &settings::PostProcessProvider,
    apple_available: bool,
) -> Option<RefineModelDescriptor> {
    let runtime_model_id = crate::llm_provider_policy::configured_model(settings, &provider.id);
    let eligibility = crate::llm_provider_policy::evaluate(
        settings,
        provider,
        &runtime_model_id,
        apple_available,
    );
    let is_selected = is_selected_model(settings, &provider.id, &runtime_model_id);

    if runtime_model_id.trim().is_empty() && !is_selected {
        return None;
    }

    let title =
        if provider.id == APPLE_INTELLIGENCE_PROVIDER_ID || runtime_model_id.trim().is_empty() {
            provider.label.clone()
        } else {
            runtime_model_id.clone()
        };

    let description = if provider.id == APPLE_INTELLIGENCE_PROVIDER_ID {
        "Built-in Apple Intelligence cleanup and refinement on supported Macs.".to_string()
    } else if runtime_model_id.trim().is_empty() {
        format!(
            "Select a model for {} in Settings → Models & AI to configure cleanup.",
            provider.label
        )
    } else {
        format!("Current configured model for {}.", provider.label)
    };

    Some(RefineModelDescriptor {
        id: format!("provider:{}", provider.id),
        title,
        description,
        source_kind: RefineModelSourceKind::ManagedProvider,
        source_label: if provider.base_url.trim().is_empty() {
            "Managed provider".to_string()
        } else {
            provider.base_url.clone()
        },
        runtime_provider_id: provider.id.clone(),
        runtime_model_id,
        runtime_label: format!("{} runtime", provider.label),
        installed: eligibility.installed,
        selected: is_selected,
        can_select: eligibility.can_select(),
        can_prepare: false,
        readiness_status: Some(eligibility.readiness.state),
        readiness_issues: eligibility.readiness.issues,
        downloadable: false,
        requires_api_key: eligibility.missing_api_key,
        source_repo_id: None,
        source_file_name: None,
        source_url: None,
        note: (eligibility.readiness.state
            == crate::model_platform::ModelReadinessState::Installed)
            .then(|| {
                "Configured for requests. Provider availability has not been verified.".into()
            }),
    })
}

fn is_selected_model(
    settings: &settings::AppSettings,
    provider_id: &str,
    runtime_model_id: &str,
) -> bool {
    let selected = crate::llm_provider_policy::configured_model(settings, provider_id);
    settings.post_process_provider_id == provider_id
        && if provider_id == OLLAMA_PROVIDER_ID {
            ollama_model_matches(&[selected], runtime_model_id)
        } else {
            selected == runtime_model_id
        }
}

fn ollama_model_ids_equivalent(left: &str, right: &str) -> bool {
    ollama_model_matches(&[left.to_string()], right)
        || ollama_model_matches(&[right.to_string()], left)
}

fn ollama_model_page_url(model_id: &str) -> String {
    let trimmed = model_id.trim();
    let untagged = trimmed
        .rsplit_once(':')
        .filter(|(name, tag)| !name.is_empty() && !tag.is_empty())
        .map(|(name, _)| name)
        .unwrap_or(trimmed);

    if untagged.contains('/') {
        format!("https://ollama.com/{untagged}")
    } else {
        format!("https://ollama.com/library/{untagged}")
    }
}

fn remove_local_ollama_rows_shadowed_by_installed_hf_imports(
    models: &mut Vec<RefineModelDescriptor>,
    hf_models: &[RefineModelDescriptor],
) {
    let installed_hf_ollama_model_ids = hf_models
        .iter()
        .filter(|model| {
            model.runtime_provider_id == OLLAMA_PROVIDER_ID
                && model.installed
                && matches!(model.source_kind, RefineModelSourceKind::HuggingFace)
        })
        .map(|model| model.runtime_model_id.clone())
        .collect::<Vec<_>>();

    models.retain(|model| {
        if model.runtime_provider_id != OLLAMA_PROVIDER_ID
            || !matches!(model.source_kind, RefineModelSourceKind::Ollama)
        {
            return true;
        }

        !installed_hf_ollama_model_ids
            .iter()
            .any(|hf_model_id| ollama_model_ids_equivalent(&model.runtime_model_id, hf_model_id))
    });
}

#[cfg(test)]
mod tests {
    use super::{install_outcome, RefineInstallOutcome};
    use super::{
        ollama_model_ids_equivalent, ollama_model_matches, ollama_model_page_url,
        remove_local_ollama_rows_shadowed_by_installed_hf_imports,
        runtime_model_id_for_hf_file_name, RefineModelDescriptor, RefineModelSourceKind,
        RefineSelectionGate, OLLAMA_PROVIDER_ID,
    };
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    #[test]
    fn install_rpc_outcomes_keep_cancellation_distinct_from_success_and_failure() {
        assert_eq!(install_outcome(Ok(())), Ok(RefineInstallOutcome::Succeeded));
        assert_eq!(
            install_outcome(Err(
                crate::artifact_download::DOWNLOAD_CANCELLED_MESSAGE.into()
            )),
            Ok(RefineInstallOutcome::Cancelled)
        );
        let issue = "Could not cancel the download request.".to_string();
        assert_eq!(install_outcome(Err(issue.clone())), Err(issue));
    }

    #[test]
    fn every_ollama_catalog_source_uses_the_configured_server_issue() {
        let status = crate::ollama::OllamaStatus {
            issue: Some("Configured custom server requires authentication.".into()),
            ..Default::default()
        };
        let settings = crate::settings::get_default_settings();
        let mut rows = super::build_hf_fallback_models(&settings, &status);
        rows.extend(super::build_dynamic_hf_models(
            &settings,
            &status,
            &["owner/model".into()],
            super::HfDiscoverySource::Search,
        ));
        assert!(!rows.is_empty());
        assert!(rows.iter().all(|row| row.note == status.issue));
        assert_eq!(super::ollama_management_note(&status), status.issue);
        let running = crate::ollama::OllamaStatus {
            running: true,
            ..status
        };
        assert_eq!(super::ollama_management_note(&running), None);
    }

    fn refine_model(
        source_kind: RefineModelSourceKind,
        runtime_model_id: &str,
        installed: bool,
    ) -> RefineModelDescriptor {
        RefineModelDescriptor {
            id: format!("{source_kind:?}:{runtime_model_id}"),
            title: runtime_model_id.to_string(),
            description: String::new(),
            source_kind,
            source_label: String::new(),
            runtime_provider_id: OLLAMA_PROVIDER_ID.to_string(),
            runtime_model_id: runtime_model_id.to_string(),
            runtime_label: String::new(),
            installed,
            selected: false,
            can_select: installed,
            can_prepare: false,
            readiness_status: None,
            readiness_issues: vec![],
            downloadable: !installed,
            requires_api_key: false,
            source_repo_id: None,
            source_file_name: None,
            source_url: None,
            note: None,
        }
    }

    #[test]
    fn confirmed_deletion_clears_only_the_deleted_alias_and_never_substitutes_a_model() {
        let mut settings = crate::settings::get_default_settings();
        settings
            .post_process_models
            .insert("ollama".into(), "deleted:latest".into());
        settings
            .post_process_models
            .insert("lmstudio".into(), "retained".into());
        super::clear_deleted_ollama_choice(&mut settings, "deleted");
        assert_eq!(settings.post_process_models["ollama"], "");
        assert_eq!(settings.post_process_models["lmstudio"], "retained");
        settings
            .post_process_models
            .insert("ollama".into(), "newer-choice".into());
        super::clear_deleted_ollama_choice(&mut settings, "deleted");
        assert_eq!(settings.post_process_models["ollama"], "newer-choice");
    }

    #[test]
    fn external_observer_separates_equal_names_and_matches_only_latest_alias() {
        use super::{project_refine_readiness, RefineReadinessQuery};
        let mut settings = crate::settings::get_default_settings();
        settings.post_process_provider_id = "ollama".into();
        settings
            .post_process_models
            .insert("ollama".into(), "readiness-fixture".into());
        let queries = vec![
            RefineReadinessQuery {
                id: "ollama-row".into(),
                provider_id: "ollama".into(),
                model_id: "readiness-fixture:latest".into(),
                listed: true,
            },
            RefineReadinessQuery {
                id: "lmstudio-row".into(),
                provider_id: "lmstudio".into(),
                model_id: "readiness-fixture:latest".into(),
                listed: true,
            },
        ];
        let snapshot = project_refine_readiness(&settings, queries.clone()).unwrap();
        assert!(snapshot.models["ollama-row"].selected);
        assert!(!snapshot.models["lmstudio-row"].selected);
        assert!(snapshot.models.values().all(|row| row.readiness.state
            == crate::model_platform::ModelReadinessState::Installed
            && !row.readiness.active));
        let mut duplicate = queries.clone();
        duplicate[1].id = duplicate[0].id.clone();
        assert!(project_refine_readiness(&settings, duplicate)
            .unwrap_err()
            .contains("Duplicate"));
    }

    #[test]
    fn empty_discovery_preserves_a_visible_retryable_saved_external_row() {
        let mut settings = crate::settings::get_default_settings();
        settings.post_process_provider_id = "ollama".into();
        settings
            .post_process_models
            .insert("ollama".into(), "retained-fixture".into());
        let before = serde_json::to_value(&settings).unwrap();
        let mut rows = Vec::new();
        super::retain_saved_external_choice(&settings, &mut rows);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].selected && rows[0].can_prepare && rows[0].can_select);
        assert!(!rows[0].installed && !rows[0].downloadable);
        super::retain_saved_external_choice(&settings, &mut rows);
        assert_eq!(rows.len(), 1);
        assert_eq!(serde_json::to_value(&settings).unwrap(), before);
    }

    #[test]
    fn selected_cloud_configuration_survives_a_missing_credential() {
        let mut settings = crate::settings::get_default_settings();
        let provider = settings
            .post_process_providers
            .iter()
            .find(|provider| provider.id == "openai")
            .unwrap()
            .clone();
        settings.post_process_provider_id = provider.id.clone();
        settings
            .post_process_models
            .insert(provider.id.clone(), "configured-cloud-model".into());
        settings
            .post_process_api_key_status
            .insert(provider.id.clone(), false);
        let model = super::make_managed_provider_model(&settings, &provider, false).unwrap();
        assert!(model.selected && model.requires_api_key);
        assert!(model.installed && !model.can_select);
        assert_eq!(
            model.readiness_status,
            Some(crate::model_platform::ModelReadinessState::Blocked)
        );
        assert!(model.readiness_issues.join(" ").contains("API key"));
        assert_eq!(model.runtime_model_id, "configured-cloud-model");
    }

    #[test]
    fn managed_configuration_is_not_running_and_selection_rechecks_current_policy() {
        use crate::model_platform::ModelReadinessState as State;
        let mut settings = crate::settings::get_default_settings();
        let provider = super::find_provider(&settings, "openai").unwrap().clone();
        settings.post_process_provider_id = provider.id.clone();
        settings
            .post_process_models
            .insert(provider.id.clone(), "model".into());
        settings
            .post_process_api_key_status
            .insert(provider.id.clone(), true);
        let model = super::make_managed_provider_model(&settings, &provider, false).unwrap();
        let status = super::make_managed_provider_status(&settings, &provider, false);
        assert!(model.selected && model.installed && model.can_select);
        assert_eq!(model.readiness_status, Some(State::Installed));
        assert!(status.available && !status.running);
        assert!(status.detail.contains("Configured"));
        assert!(
            super::validate_refine_selection_policy(&settings, "openai", "model", false).is_ok()
        );

        settings
            .post_process_api_key_status
            .insert(provider.id.clone(), false);
        assert!(
            super::validate_refine_selection_policy(&settings, "openai", "model", false)
                .unwrap_err()
                .contains("API key")
        );
        settings
            .post_process_api_key_status
            .insert(provider.id.clone(), true);
        settings.local_privacy_mode = true;
        assert!(
            super::validate_refine_selection_policy(&settings, "openai", "model", false)
                .unwrap_err()
                .contains("privacy")
        );
        settings.local_privacy_mode = false;
        settings
            .post_process_providers
            .iter_mut()
            .find(|p| p.id == "openai")
            .unwrap()
            .base_url = "invalid".into();
        assert!(
            super::validate_refine_selection_policy(&settings, "openai", "model", false)
                .unwrap_err()
                .contains("endpoint")
        );
        assert!(
            super::validate_refine_selection_policy(&settings, "unknown", "model", false).is_err()
        );
    }

    #[test]
    fn managed_apple_default_and_empty_selection_remain_visible_with_honest_status() {
        use crate::model_platform::ModelReadinessState as State;
        let mut settings = crate::settings::get_default_settings();
        let apple = super::find_provider(&settings, super::APPLE_INTELLIGENCE_PROVIDER_ID)
            .unwrap()
            .clone();
        settings.post_process_provider_id = apple.id.clone();
        settings.post_process_models.remove(&apple.id);
        for available in [false, true] {
            let model = super::make_managed_provider_model(&settings, &apple, available).unwrap();
            assert!(model.selected && model.installed);
            assert_eq!(model.can_select, available);
            assert_eq!(
                model.readiness_status,
                Some(if available {
                    State::Ready
                } else {
                    State::Blocked
                })
            );
            assert_eq!(
                super::validate_refine_selection_policy(
                    &settings,
                    &apple.id,
                    &model.runtime_model_id,
                    available
                )
                .is_ok(),
                available
            );
        }
        settings
            .post_process_models
            .insert(apple.id.clone(), "".into());
        let missing = super::make_managed_provider_model(&settings, &apple, true).unwrap();
        assert!(missing.selected && !missing.can_select && !missing.installed);
        assert_eq!(missing.readiness_status, Some(State::Missing));
    }

    #[test]
    fn local_readiness_never_changes_selected_configuration_or_cold_admission() {
        use crate::model_platform::{ModelReadiness, ModelReadinessState as State};
        let mut local = refine_model(RefineModelSourceKind::VoxJotLocal, "a", true);
        local.runtime_provider_id = super::VOX_JOT_LOCAL_PROVIDER_ID.into();
        local.selected = true;
        let other = refine_model(RefineModelSourceKind::Ollama, "b", true);
        let mut models = vec![local, other];
        for state in [
            State::Installed,
            State::Preparing,
            State::Ready,
            State::Failed,
        ] {
            super::apply_local_readiness(&mut models, |id, installed| {
                assert_eq!(id, "a");
                assert!(installed);
                ModelReadiness {
                    state,
                    active: false,
                    issues: if state == State::Failed {
                        vec!["Owned runtime failed".into()]
                    } else {
                        vec![]
                    },
                }
            });
            assert!(models[0].selected && models[0].can_select);
            assert_eq!(models[0].readiness_status, Some(state));
            assert_eq!(
                models[0].readiness_issues.is_empty(),
                state != State::Failed
            );
            assert!(models[1].readiness_status.is_none());
        }
        let wire = serde_json::to_value(&models[0]).unwrap();
        assert!(wire.get("active").is_none() && wire.get("runnable").is_none());
        assert_eq!(wire["selected"], true);
        assert_eq!(wire["can_select"], true);
    }

    #[test]
    fn ollama_model_matches_exact_tags_without_cross_tag_bleed() {
        let installed = vec!["smollm2:1.7b".to_string()];

        assert!(ollama_model_matches(&installed, "smollm2:1.7b"));
        assert!(!ollama_model_matches(&installed, "smollm2:360m"));
        assert!(!ollama_model_matches(&installed, "smollm2:135m"));
    }

    #[test]
    fn ollama_model_matches_latest_tag_alias_only() {
        assert!(ollama_model_matches(
            &["llama3.2:latest".to_string()],
            "llama3.2",
        ));
        assert!(ollama_model_matches(
            &["llama3.2".to_string()],
            "llama3.2:latest",
        ));
        assert!(!ollama_model_matches(
            &["llama3.2:3b".to_string()],
            "llama3.2:1b",
        ));
    }

    #[test]
    fn ollama_model_ids_equivalent_handles_hf_import_latest_alias() {
        assert!(ollama_model_ids_equivalent(
            "smollm2-1.7b-instruct-gguf-q4_k_m",
            "smollm2-1.7b-instruct-gguf-q4_k_m:latest",
        ));
        assert!(!ollama_model_ids_equivalent("smollm2:1.7b", "smollm2:360m",));
    }

    #[test]
    fn ollama_model_page_url_handles_library_and_namespaced_models() {
        assert_eq!(
            ollama_model_page_url("smollm2:135m"),
            "https://ollama.com/library/smollm2"
        );
        assert_eq!(
            ollama_model_page_url("llama3.2"),
            "https://ollama.com/library/llama3.2"
        );
        assert_eq!(
            ollama_model_page_url("openbmb/minicpm5-2b:2b"),
            "https://ollama.com/openbmb/minicpm5-2b"
        );
        assert_eq!(
            ollama_model_page_url("openbmb/minicpm5-2b"),
            "https://ollama.com/openbmb/minicpm5-2b"
        );
    }

    #[test]
    fn installed_hf_imports_hide_duplicate_local_ollama_rows() {
        let mut local_models = vec![
            refine_model(
                RefineModelSourceKind::Ollama,
                "smollm2-1.7b-instruct-gguf-q4_k_m:latest",
                true,
            ),
            refine_model(RefineModelSourceKind::Ollama, "mistral:7b", true),
            refine_model(RefineModelSourceKind::Ollama, "qwen2.5:0.5b", true),
        ];
        let hf_models = vec![
            refine_model(
                RefineModelSourceKind::HuggingFace,
                "smollm2-1.7b-instruct-gguf-q4_k_m",
                true,
            ),
            refine_model(RefineModelSourceKind::HuggingFace, "qwen2.5:0.5b", false),
        ];

        remove_local_ollama_rows_shadowed_by_installed_hf_imports(&mut local_models, &hf_models);

        let remaining = local_models
            .iter()
            .map(|model| model.runtime_model_id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(remaining, vec!["mistral:7b", "qwen2.5:0.5b"]);
    }

    #[test]
    fn known_external_gguf_names_resolve_to_canonical_catalog_ids() {
        assert_eq!(
            runtime_model_id_for_hf_file_name("qWeN3.5-0.8b-q4_k_m.GGUF"),
            Some("qwen3.5-0.8b-q4km")
        );
        assert_eq!(
            runtime_model_id_for_hf_file_name("granite-4.0-micro-Q4_K_M.gguf"),
            Some("granite-4.0-micro-3b")
        );
        assert_eq!(
            runtime_model_id_for_hf_file_name("MiniCPM5-2B-Q4_K_M.gguf"),
            Some("minicpm5-2b-q4km")
        );
        assert_eq!(runtime_model_id_for_hf_file_name("custom.gguf"), None);
    }

    #[test]
    fn refine_selection_gate_only_commits_the_latest_request() {
        let gate = RefineSelectionGate::new();
        let older = gate.begin().expect("older request");
        let newer = gate.begin().expect("newer request");

        let older_result = gate
            .commit_if_current(older, None, || "older")
            .expect("older commit check");
        let newer_result = gate
            .commit_if_current(newer, None, || "newer")
            .expect("newer commit check");

        assert_eq!(older_result, None);
        assert_eq!(newer_result, Some("newer"));
    }

    #[tokio::test]
    async fn superseded_local_selection_drops_queued_or_running_preparation() {
        struct Dropped(Arc<AtomicBool>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }
        let gate = Arc::new(RefineSelectionGate::new());
        let generation = gate.begin().unwrap();
        let dropped = Arc::new(AtomicBool::new(false));
        let flag = dropped.clone();
        let preparing = gate.clone();
        let (started, observed) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            preparing
                .prepare_current(generation, None, async {
                    let _drop = Dropped(flag);
                    started.send(()).unwrap();
                    std::future::pending::<Result<(), String>>().await
                })
                .await
        });
        observed.await.unwrap();
        gate.begin().unwrap();
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(1), task)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err()
                .contains("superseded")
        );
        assert!(dropped.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn cancellation_during_preparation_withholds_selection_after_actual_drain() {
        let gate = Arc::new(RefineSelectionGate::new());
        let generation = gate.begin().unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_gate = gate.clone();
        let worker_cancel = cancel.clone();
        let committed = Arc::new(AtomicBool::new(false));
        let worker_committed = committed.clone();
        let (finish, drain) = tokio::sync::oneshot::channel();
        let worker = tokio::spawn(async move {
            drain.await.unwrap();
            worker_gate.commit_if_current(generation, Some(&worker_cancel), || {
                worker_committed.store(true, Ordering::Release);
            })
        });
        cancel.store(true, Ordering::Release);
        assert!(
            !worker.is_finished(),
            "preparation must retain its owner through drain"
        );
        finish.send(()).unwrap();
        assert!(crate::artifact_download::is_cancelled_error(
            &worker.await.unwrap().unwrap_err()
        ));
        assert!(!committed.load(Ordering::Acquire));
    }
}

fn sanitize_runtime_model_id(value: &str) -> String {
    let mut sanitized = String::with_capacity(value.len());
    let mut previous_was_dash = false;

    for ch in value.chars() {
        let normalized = ch.to_ascii_lowercase();
        let keep = normalized.is_ascii_alphanumeric() || matches!(normalized, '.' | '_' | '-');
        if keep {
            sanitized.push(normalized);
            previous_was_dash = false;
        } else if !previous_was_dash {
            sanitized.push('-');
            previous_was_dash = true;
        }
    }

    sanitized.trim_matches('-').to_string()
}

fn format_file_size(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.2} GB", bytes as f64 / GIB)
    } else {
        format!("{:.1} MB", bytes as f64 / MIB)
    }
}

fn parse_parameter_billions(repo_id: &str) -> Option<f32> {
    let lower = repo_id.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }

        let start = i;
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }

        if i < bytes.len() && bytes[i] == b'.' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
        }

        if i < bytes.len() && bytes[i] == b'b' {
            if let Ok(value) = lower[start..i].parse::<f32>() {
                return Some(value);
            }
        }
    }

    None
}

fn is_hf_repo_safe_candidate(repo_id: &str) -> bool {
    let lower = repo_id.to_ascii_lowercase();
    if !lower.contains("gguf") || !lower.contains("instruct") {
        return false;
    }

    if let Some(param_size) = parse_parameter_billions(&lower) {
        return param_size <= HF_DYNAMIC_MAX_PARAMETER_BILLIONS;
    }

    lower.contains("mini") || lower.contains("smol") || lower.contains("tiny")
}

fn make_dynamic_hf_runtime_model_id(repo_id: &str) -> String {
    let repo_name = repo_id.split('/').nth(1).unwrap_or(repo_id);
    let base = sanitize_runtime_model_id(repo_name);
    if base.ends_with("q4_k_m") {
        base
    } else {
        format!("{base}-q4_k_m")
    }
}

fn make_dynamic_hf_title(repo_id: &str) -> String {
    let repo_name = repo_id.split('/').nth(1).unwrap_or(repo_id);
    repo_name
        .replace("-GGUF", "")
        .replace("-gguf", "")
        .replace('_', " ")
}

fn normalize_collection_slug(value: &str) -> String {
    let trimmed = value.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return String::new();
    }

    if let Some(path) = trimmed.strip_prefix("https://huggingface.co/collections/") {
        return path.to_string();
    }
    if let Some(path) = trimmed.strip_prefix("http://huggingface.co/collections/") {
        return path.to_string();
    }
    if let Some(path) = trimmed.strip_prefix("collections/") {
        return path.to_string();
    }

    trimmed.to_string()
}

async fn fetch_dynamic_hf_repo_ids(
    client: &reqwest::Client,
) -> Result<(Vec<String>, HfDiscoverySource), String> {
    let env_slug = std::env::var(HF_COLLECTION_SLUG_ENV).unwrap_or_default();
    let collection_slug = normalize_collection_slug(if env_slug.trim().is_empty() {
        HF_DEFAULT_COLLECTION_SLUG
    } else {
        &env_slug
    });

    if !collection_slug.is_empty() {
        let collection_url = format!("https://huggingface.co/api/collections/{collection_slug}");
        let collection: HfCollectionInfo = client
            .get(&collection_url)
            .send()
            .await
            .map_err(|err| {
                format!(
                    "Failed to query Hugging Face collection '{}': {err}",
                    collection_slug
                )
            })?
            .json()
            .await
            .map_err(|err| {
                format!(
                    "Failed to parse Hugging Face collection '{}': {err}",
                    collection_slug
                )
            })?;

        let mut seen = HashSet::new();
        let mut repo_ids = Vec::new();
        for item in collection.items {
            let repo_id = item.id.trim();
            if repo_id.is_empty() || !seen.insert(repo_id.to_string()) {
                continue;
            }
            // Trust the curated collection — every entry is one the user has
            // explicitly verified for Vox Jot. The size/keyword heuristics in
            // `is_hf_repo_safe_candidate` are only useful for the open
            // search-discovery fallback.
            repo_ids.push(repo_id.to_string());
            if repo_ids.len() >= HF_DYNAMIC_COLLECTION_MAX_RESULTS {
                break;
            }
        }

        if !repo_ids.is_empty() {
            return Ok((repo_ids, HfDiscoverySource::Collection));
        }

        log::warn!(
            "Hugging Face collection '{}' returned no items; falling back to search.",
            collection_slug
        );
    }

    let query_params = vec![
        ("search".to_string(), HF_DYNAMIC_SEARCH_QUERY.to_string()),
        ("sort".to_string(), "downloads".to_string()),
        ("direction".to_string(), "-1".to_string()),
        ("limit".to_string(), HF_DYNAMIC_SEARCH_LIMIT.to_string()),
    ];

    let models: Vec<HfSearchModel> = client
        .get("https://huggingface.co/api/models")
        .query(&query_params)
        .send()
        .await
        .map_err(|err| format!("Failed to query Hugging Face model search: {err}"))?
        .json()
        .await
        .map_err(|err| format!("Failed to parse Hugging Face model search: {err}"))?;

    let mut seen = HashSet::new();
    let mut repo_ids = Vec::new();
    for model in models {
        if let Some(tag) = model.pipeline_tag.as_deref() {
            if tag != "text-generation" {
                continue;
            }
        }

        let repo_id = model.id.trim();
        if repo_id.is_empty() || !seen.insert(repo_id.to_string()) {
            continue;
        }
        if !is_hf_repo_safe_candidate(repo_id) {
            continue;
        }
        if model.downloads == 0 {
            continue;
        }

        repo_ids.push(repo_id.to_string());
        if repo_ids.len() >= HF_DYNAMIC_SEARCH_MAX_RESULTS {
            break;
        }
    }

    if repo_ids.is_empty() {
        return Err("Hugging Face search returned no safe GGUF instruct models.".to_string());
    }

    Ok((repo_ids, HfDiscoverySource::Search))
}

async fn fetch_lmstudio_models(
    settings: &settings::AppSettings,
) -> (RefineProviderStatus, Vec<RefineModelDescriptor>) {
    let Some(provider) = find_provider(settings, "lmstudio") else {
        return (
            RefineProviderStatus {
                id: "lmstudio".to_string(),
                label: "LM Studio".to_string(),
                available: false,
                local_only: true,
                installed: true,
                running: false,
                can_install: false,
                can_start: false,
                detail: "LM Studio is not configured in this build.".to_string(),
            },
            Vec::new(),
        );
    };

    let discovered = async {
        let key = crate::secret_store::get_post_process_api_key(&provider.id)
            .map_err(|_| {
                "Cannot read the LM Studio server credential from secure storage.".to_string()
            })?
            .unwrap_or_default();
        llm_client::fetch_models(provider, crate::http_transport::Access::LocalOnly, key).await
    }
    .await;
    match discovered {
        Ok(models) => {
            let descriptors = models
                .into_iter()
                .map(|model_id| RefineModelDescriptor {
                    id: format!("lmstudio:{model_id}"),
                    title: model_id.clone(),
                    description: "Exposed by LM Studio's local OpenAI-compatible server."
                        .to_string(),
                    source_kind: RefineModelSourceKind::LmStudio,
                    source_label: "LM Studio".to_string(),
                    runtime_provider_id: "lmstudio".to_string(),
                    runtime_model_id: model_id.clone(),
                    runtime_label: "LM Studio runtime".to_string(),
                    installed: true,
                    selected: is_selected_model(settings, "lmstudio", &model_id),
                    can_select: true,
                    can_prepare: false,
                    readiness_status: None,
                    readiness_issues: vec![],
                    downloadable: false,
                    requires_api_key: false,
                    source_repo_id: None,
                    source_file_name: None,
                    source_url: Some("http://localhost:1234".to_string()),
                    note: None,
                })
                .collect();

            (
                RefineProviderStatus {
                    id: "lmstudio".to_string(),
                    label: "LM Studio".to_string(),
                    available: true,
                    local_only: true,
                    installed: true,
                    running: true,
                    can_install: false,
                    can_start: false,
                    detail: "Configured server reachable. Listed models are not an owned prepared-runtime lease."
                        .to_string(),
                },
                descriptors,
            )
        }
        Err(err) => (
            RefineProviderStatus {
                id: "lmstudio".to_string(),
                label: "LM Studio".to_string(),
                available: false,
                local_only: true,
                installed: true,
                running: false,
                can_install: false,
                can_start: false,
                detail: format!("Start LM Studio's local server to use its models. {err}"),
            },
            Vec::new(),
        ),
    }
}

fn make_ollama_provider_status(status: &ollama::OllamaStatus) -> RefineProviderStatus {
    RefineProviderStatus {
        id: OLLAMA_PROVIDER_ID.to_string(),
        label: "Ollama".to_string(),
        available: status.running,
        local_only: status.local_only,
        installed: status.installed,
        running: status.running,
        can_install: status.can_install,
        can_start: status.can_start,
        detail: if status.can_install {
            format!(
                "{} App-managed runtime download: {}. Model download is separate.",
                status
                    .issue
                    .as_deref()
                    .unwrap_or("Set up the local Ollama runtime."),
                format_file_size(status.setup_download_bytes)
            )
        } else {
            status.issue.clone().unwrap_or_else(|| {
                format!(
                    "Configured Ollama server reachable. {} model{} listed.",
                    status.models.len(),
                    if status.models.len() == 1 { "" } else { "s" }
                )
            })
        },
    }
}

fn ollama_management_note(status: &ollama::OllamaStatus) -> Option<String> {
    (!status.running).then(|| {
        status
            .issue
            .clone()
            .unwrap_or_else(|| "Check the configured Ollama server and retry model status.".into())
    })
}

fn build_local_ollama_models(
    settings: &settings::AppSettings,
    status: &ollama::OllamaStatus,
) -> Vec<RefineModelDescriptor> {
    status
        .models
        .iter()
        .map(|model_id| RefineModelDescriptor {
            id: format!("ollama:local:{model_id}"),
            title: model_id.clone(),
            description: "Already installed in Ollama.".to_string(),
            source_kind: RefineModelSourceKind::Ollama,
            source_label: "Ollama".to_string(),
            runtime_provider_id: OLLAMA_PROVIDER_ID.to_string(),
            runtime_model_id: model_id.clone(),
            runtime_label: "Ollama runtime".to_string(),
            installed: true,
            selected: is_selected_model(settings, OLLAMA_PROVIDER_ID, model_id),
            can_select: status.running,
            can_prepare: false,
            readiness_status: None,
            readiness_issues: vec![],
            downloadable: false,
            requires_api_key: false,
            source_repo_id: None,
            source_file_name: None,
            source_url: Some("https://ollama.com/library".to_string()),
            note: ollama_management_note(status),
        })
        .collect()
}

fn build_hf_fallback_models(
    settings: &settings::AppSettings,
    ollama_status: &ollama::OllamaStatus,
) -> Vec<RefineModelDescriptor> {
    HF_IMPORT_SPECS
        .iter()
        .map(|spec| RefineModelDescriptor {
            id: spec.id.to_string(),
            title: spec.title.to_string(),
            description: spec.description.to_string(),
            source_kind: RefineModelSourceKind::HuggingFace,
            source_label: "Hugging Face".to_string(),
            runtime_provider_id: OLLAMA_PROVIDER_ID.to_string(),
            runtime_model_id: spec.runtime_model_id.to_string(),
            runtime_label: "Imported into Ollama".to_string(),
            installed: ollama_model_matches(&ollama_status.models, spec.runtime_model_id),
            selected: is_selected_model(settings, OLLAMA_PROVIDER_ID, spec.runtime_model_id),
            can_select: ollama_status.installed && ollama_status.running,
            can_prepare: false,
            readiness_status: None,
            readiness_issues: vec![],
            downloadable: true,
            requires_api_key: false,
            source_repo_id: Some(spec.repo_id.to_string()),
            source_file_name: Some(spec.file_name.to_string()),
            source_url: Some(format!("https://huggingface.co/{}", spec.repo_id)),
            note: ollama_management_note(ollama_status),
        })
        .collect()
}

fn build_dynamic_hf_models(
    settings: &settings::AppSettings,
    ollama_status: &ollama::OllamaStatus,
    repo_ids: &[String],
    source: HfDiscoverySource,
) -> Vec<RefineModelDescriptor> {
    repo_ids
        .iter()
        .map(|repo_id| {
            let runtime_model_id = make_dynamic_hf_runtime_model_id(repo_id);
            let title = make_dynamic_hf_title(repo_id);
            let description = match source {
                HfDiscoverySource::Collection => {
                    "Auto-listed from your verified Hugging Face collection. GGUF file is resolved automatically during import.".to_string()
                }
                HfDiscoverySource::Search => {
                    "Auto-discovered top-downloaded small GGUF instruct model. GGUF file is resolved automatically during import.".to_string()
                }
            };

            RefineModelDescriptor {
                id: format!("hf:auto:{runtime_model_id}"),
                title,
                description,
                source_kind: RefineModelSourceKind::HuggingFace,
                source_label: "Hugging Face".to_string(),
                runtime_provider_id: OLLAMA_PROVIDER_ID.to_string(),
                runtime_model_id: runtime_model_id.clone(),
                runtime_label: "Imported into Ollama".to_string(),
                installed: ollama_model_matches(&ollama_status.models, &runtime_model_id),
                selected: is_selected_model(settings, OLLAMA_PROVIDER_ID, &runtime_model_id),
                can_select: ollama_status.installed && ollama_status.running,
                can_prepare: false,
            readiness_status: None,
                readiness_issues: vec![],
                downloadable: true,
                requires_api_key: false,
                source_repo_id: Some(repo_id.clone()),
                source_file_name: None,
                source_url: Some(format!("https://huggingface.co/{repo_id}")),
                note: ollama_management_note(ollama_status),
            }
        })
        .collect()
}

async fn build_hf_catalog_models(
    settings: &settings::AppSettings,
    ollama_status: &ollama::OllamaStatus,
) -> (Vec<RefineModelDescriptor>, String) {
    let mut models = build_hf_fallback_models(settings, ollama_status);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    match fetch_dynamic_hf_repo_ids(&client).await {
        Ok((repo_ids, source)) => {
            let dynamic_models =
                build_dynamic_hf_models(settings, ollama_status, &repo_ids, source);
            let detail = match source {
                HfDiscoverySource::Collection => {
                    "Auto-updating verified Hugging Face collection. Add or remove collection items to update this catalog without an app release.".to_string()
                }
                HfDiscoverySource::Search => {
                    "Auto-discovered small Hugging Face GGUF instruct models ranked by downloads with safety filters.".to_string()
                }
            };
            for dynamic in dynamic_models {
                if !models.iter().any(|existing| {
                    existing.source_repo_id == dynamic.source_repo_id
                        || existing.runtime_model_id == dynamic.runtime_model_id
                }) {
                    models.push(dynamic);
                }
            }
            (models, detail)
        }
        Err(err) => {
            log::warn!("Hugging Face dynamic model discovery failed, using fallback list: {err}");
            (
                models,
                "Using bundled verified Hugging Face imports (offline-safe fallback).".to_string(),
            )
        }
    }
}

fn retain_saved_external_choice(
    settings: &settings::AppSettings,
    models: &mut Vec<RefineModelDescriptor>,
) {
    let provider_id = &settings.post_process_provider_id;
    if !crate::external_llm::supports(provider_id) {
        return;
    }
    let model_id = crate::llm_provider_policy::configured_model(settings, provider_id);
    if model_id.trim().is_empty()
        || models
            .iter()
            .any(|row| is_selected_model(settings, &row.runtime_provider_id, &row.runtime_model_id))
    {
        return;
    }
    let Some(provider) = find_provider(settings, provider_id) else {
        return;
    };
    models.push(RefineModelDescriptor {
        id: format!("saved:{provider_id}:{model_id}"), title: model_id.clone(),
        description: "Your saved model choice is retained even when server discovery fails or returns an empty list.".into(),
        source_kind: if provider_id == OLLAMA_PROVIDER_ID { RefineModelSourceKind::Ollama } else { RefineModelSourceKind::LmStudio },
        source_label: provider.label.clone(), runtime_provider_id: provider_id.clone(), runtime_model_id: model_id.clone(), runtime_label: provider.label.clone(),
        installed: false, selected: true,
        can_select: crate::llm_provider_policy::evaluate(settings, provider, &model_id, false).can_select(),
        can_prepare: true, readiness_status: None, readiness_issues: vec![], downloadable: false, requires_api_key: false,
        source_repo_id: None, source_file_name: None, source_url: None, note: Some("Check the configured server, then retry this model or choose another one.".into()),
    });
}

fn apply_local_readiness(
    models: &mut [RefineModelDescriptor],
    readiness_for: impl Fn(&str, bool) -> crate::model_platform::ModelReadiness,
) {
    for model in models
        .iter_mut()
        .filter(|model| model.runtime_provider_id == VOX_JOT_LOCAL_PROVIDER_ID)
    {
        let readiness = readiness_for(&model.runtime_model_id, model.installed);
        model.readiness_status = Some(readiness.state);
        model.readiness_issues = readiness.issues;
    }
}

pub async fn get_refine_model_catalog_impl(app: &AppHandle) -> Result<RefineModelCatalog, String> {
    let settings = settings::get_settings(app);
    let apple_available = settings
        .post_process_providers
        .iter()
        .any(|provider| provider.id == APPLE_INTELLIGENCE_PROVIDER_ID)
        && crate::apple_intelligence::check_apple_intelligence_availability();
    let ollama_status = ollama::get_ollama_status(app, &settings).await;
    let local_models = crate::local_llm::discover_models(app)?;
    let local_runtime_installed = crate::local_llm::runtime_installed(app);
    let local_runtime_running = crate::local_llm::runtime_running();
    let local_storage_status = crate::external_model_storage::cached_status();
    let local_model_count = local_models.len();
    let (mut hf_models, hf_provider_detail) =
        build_hf_catalog_models(&settings, &ollama_status).await;
    for model in &mut hf_models {
        let local = local_models
            .iter()
            .find(|candidate| candidate.runtime_model_id == model.runtime_model_id);
        model.runtime_provider_id = VOX_JOT_LOCAL_PROVIDER_ID.to_string();
        model.runtime_label = "Vox Jot Local · llama.cpp".to_string();
        model.installed = local.is_some();
        model.selected = is_selected_model(
            &settings,
            VOX_JOT_LOCAL_PROVIDER_ID,
            &model.runtime_model_id,
        );
        model.can_select = model.installed && local_runtime_installed;
        model.downloadable = !model.installed || !local_runtime_installed;
        model.note = match (local, local_runtime_installed) {
            (Some(local), true) => Some(format!(
                "Runs directly from {} storage without an Ollama or LM Studio import.",
                match local.storage_location {
                    crate::external_model_storage::ModelStorageLocation::Local => "local",
                    crate::external_model_storage::ModelStorageLocation::External => "external",
                }
            )),
            (Some(_), false) => Some(
                "Model found. Set up the small Vox Jot Local runtime once to use it.".to_string(),
            ),
            (None, _) => Some(
                "Downloads into Vox Jot's managed LLM folder and runs without Ollama.".to_string(),
            ),
        };
    }

    let local_provider_detail = if local_model_count == 0 {
        "No GGUF models were found in Vox Jot's local or connected external LLM folders."
            .to_string()
    } else if !local_runtime_installed {
        format!(
            "Found {local_model_count} GGUF model{}. Select one to install the small local runtime on {}.",
            if local_model_count == 1 { "" } else { "s" },
            local_storage_status
                .volume_name
                .as_deref()
                .map(|name| format!("{name} external storage"))
                .unwrap_or_else(|| "this Mac".to_string())
        )
    } else {
        format!(
            "Found {local_model_count} GGUF model{}{}. Select a model to prepare it with the installed local runtime.",
            if local_model_count == 1 { "" } else { "s" },
            local_storage_status
                .volume_name
                .as_deref()
                .map(|name| format!(" from {name}"))
                .unwrap_or_default()
        )
    };

    let mut providers = vec![RefineProviderStatus {
        id: VOX_JOT_LOCAL_PROVIDER_ID.to_string(),
        label: "Vox Jot Local".to_string(),
        available: local_model_count > 0 && local_runtime_installed,
        local_only: true,
        installed: local_runtime_installed,
        running: local_runtime_running,
        can_install: false,
        can_start: false,
        detail: local_provider_detail,
    }];
    providers.push(make_ollama_provider_status(&ollama_status));
    providers.push(RefineProviderStatus {
        id: "huggingface".to_string(),
        label: "Hugging Face".to_string(),
        available: true,
        local_only: false,
        installed: true,
        running: true,
        can_install: false,
        can_start: false,
        detail: hf_provider_detail,
    });

    let mut models = build_local_ollama_models(&settings, &ollama_status);
    let registry_models = ollama::get_recommended_ollama_models_impl().await;
    for model in registry_models {
        let installed = ollama_model_matches(&ollama_status.models, &model.id);
        if models.iter().any(|existing| {
            existing.runtime_provider_id == OLLAMA_PROVIDER_ID
                && existing.runtime_model_id == model.id
        }) {
            continue;
        }

        models.push(RefineModelDescriptor {
            id: format!("ollama:registry:{}", model.id),
            title: model.label,
            description: model.description,
            source_kind: RefineModelSourceKind::Ollama,
            source_label: "Ollama registry".to_string(),
            runtime_provider_id: OLLAMA_PROVIDER_ID.to_string(),
            runtime_model_id: model.id.clone(),
            runtime_label: "Ollama runtime".to_string(),
            installed,
            selected: is_selected_model(&settings, OLLAMA_PROVIDER_ID, &model.id),
            can_select: installed && ollama_status.running,
            can_prepare: false,
            readiness_status: None,
            readiness_issues: vec![],
            downloadable: !installed,
            requires_api_key: false,
            source_repo_id: None,
            source_file_name: None,
            source_url: Some(ollama_model_page_url(&model.id)),
            note: ollama_management_note(&ollama_status),
        });
    }

    let (lmstudio_status, lmstudio_models) = fetch_lmstudio_models(&settings).await;
    providers.push(lmstudio_status);
    remove_local_ollama_rows_shadowed_by_installed_hf_imports(&mut models, &hf_models);
    models.extend(lmstudio_models);
    let hf_runtime_ids = hf_models
        .iter()
        .map(|model| model.runtime_model_id.as_str())
        .collect::<HashSet<_>>();
    models.extend(
        local_models
            .iter()
            .filter(|local| !hf_runtime_ids.contains(local.runtime_model_id.as_str()))
            .map(|local| RefineModelDescriptor {
                id: format!("vox-jot-local:{}", local.runtime_model_id),
                title: local.title.clone(),
                description: format!(
                    "GGUF model stored in Vox Jot's {} model folder ({}).",
                    match local.storage_location {
                        crate::external_model_storage::ModelStorageLocation::Local => "local",
                        crate::external_model_storage::ModelStorageLocation::External => "external",
                    },
                    format_file_size(local.file_size_bytes)
                ),
                source_kind: RefineModelSourceKind::VoxJotLocal,
                source_label: match local.storage_location {
                    crate::external_model_storage::ModelStorageLocation::Local => {
                        "Vox Jot local storage".to_string()
                    }
                    crate::external_model_storage::ModelStorageLocation::External => {
                        local_storage_status
                            .volume_name
                            .as_deref()
                            .map(|name| format!("{name} external drive"))
                            .unwrap_or_else(|| "External drive".to_string())
                    }
                },
                runtime_provider_id: VOX_JOT_LOCAL_PROVIDER_ID.to_string(),
                runtime_model_id: local.runtime_model_id.clone(),
                runtime_label: "Vox Jot Local · llama.cpp".to_string(),
                installed: true,
                selected: is_selected_model(
                    &settings,
                    VOX_JOT_LOCAL_PROVIDER_ID,
                    &local.runtime_model_id,
                ),
                can_select: local_runtime_installed,
                can_prepare: false,
                readiness_status: None,
                readiness_issues: vec![],
                downloadable: !local_runtime_installed,
                requires_api_key: false,
                source_repo_id: None,
                source_file_name: local
                    .relative_path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned()),
                source_url: None,
                note: (!local_runtime_installed).then(|| {
                    "Set up the Vox Jot Local runtime once; the model file stays where it is."
                        .to_string()
                }),
            }),
    );
    models.extend(hf_models);

    let mut seen_provider_ids = providers
        .iter()
        .map(|provider| provider.id.clone())
        .collect::<HashSet<_>>();
    for provider in &settings.post_process_providers {
        if seen_provider_ids.insert(provider.id.clone()) {
            providers.push(make_managed_provider_status(
                &settings,
                provider,
                apple_available,
            ));
        }
    }

    let mut seen_runtime_keys = models
        .iter()
        .map(|model| {
            (
                model.runtime_provider_id.clone(),
                model.runtime_model_id.clone(),
            )
        })
        .collect::<HashSet<_>>();

    for provider in &settings.post_process_providers {
        if provider.id == OLLAMA_PROVIDER_ID
            || provider.id == "lmstudio"
            || provider.id == VOX_JOT_LOCAL_PROVIDER_ID
        {
            continue;
        }
        let Some(model) = make_managed_provider_model(&settings, provider, apple_available) else {
            continue;
        };
        let key = (
            model.runtime_provider_id.clone(),
            model.runtime_model_id.clone(),
        );
        if seen_runtime_keys.insert(key) {
            models.push(model);
        }
    }

    retain_saved_external_choice(&settings, &mut models);
    for model in &mut models {
        model.can_prepare = model.runtime_provider_id == VOX_JOT_LOCAL_PROVIDER_ID
            || crate::external_llm::supports(&model.runtime_provider_id);
        if crate::external_llm::supports(&model.runtime_provider_id) {
            let status = external_readiness(
                &settings,
                &model.runtime_provider_id,
                &model.runtime_model_id,
                model.installed,
            );
            model.readiness_status = Some(status.state);
            model.readiness_issues = status.issues;
        }
    }
    apply_local_readiness(&mut models, crate::local_llm::catalog_readiness);

    models.sort_by(|a, b| {
        let a_rank = (
            !a.selected,
            !a.installed,
            !a.can_select,
            !matches!(a.source_kind, RefineModelSourceKind::HuggingFace),
            a.title.to_lowercase(),
        );
        let b_rank = (
            !b.selected,
            !b.installed,
            !b.can_select,
            !matches!(b.source_kind, RefineModelSourceKind::HuggingFace),
            b.title.to_lowercase(),
        );
        a_rank.cmp(&b_rank)
    });

    Ok(RefineModelCatalog { providers, models })
}

fn validate_refine_selection_policy(
    settings: &settings::AppSettings,
    provider_id: &str,
    model_id: &str,
    apple_available: bool,
) -> Result<(), String> {
    let provider = find_provider(settings, provider_id).ok_or_else(|| {
        format!(
            "Provider '{}' is not configured in this build.",
            provider_id
        )
    })?;
    crate::llm_provider_policy::evaluate(settings, provider, model_id, apple_available)
        .validate_selection()
}

pub async fn set_refine_model_selection_impl(
    app: &AppHandle,
    provider_id: String,
    model_id: String,
) -> Result<(), String> {
    let request_generation = REFINE_SELECTION_GATE.begin()?;
    select_refine_model(app, provider_id, model_id, request_generation, None, None).await
}

async fn select_refine_model(
    app: &AppHandle,
    provider_id: String,
    model_id: String,
    request_generation: u64,
    cancel: Option<&Arc<AtomicBool>>,
    captured: Option<&settings::AppSettings>,
) -> Result<(), String> {
    crate::artifact_download::ensure_download_not_cancelled(cancel)?;
    // Native model preparation may be uninterruptible. Keep the job admitted
    // through its actual result, then apply cancellation before settings write.
    let apple_available = provider_id == APPLE_INTELLIGENCE_PROVIDER_ID
        && crate::apple_intelligence::check_apple_intelligence_availability();
    let settings = captured
        .cloned()
        .unwrap_or_else(|| settings::get_settings(app));
    let mut external_observation = None;
    let mut local_observation = None;
    let validation = async {
        validate_refine_selection_policy(&settings, &provider_id, &model_id, apple_available)?;

        if crate::external_llm::supports(&provider_id) {
            let provider = find_provider(&settings, &provider_id).unwrap();
            let key = crate::secret_store::get_post_process_api_key(&provider_id).map_err(|_| {
                let issue = "Cannot read the model server credential from secure storage. Retry after checking credentials.".to_string();
                crate::external_llm::PREPARATIONS.failed(provider, &model_id, issue.clone());
                let _ = app.emit("external-model-preparation-changed", ());
                issue
            })?.unwrap_or_default();
            let interrupted = || crate::app_shutdown_started()
                || REFINE_SELECTION_GATE.generation.load(Ordering::SeqCst) != request_generation
                || cancel.is_some_and(|flag| flag.load(Ordering::Acquire))
                || !settings::with_cached_llm_settings(|current| crate::external_llm::configuration_matches(current, &settings, provider, &model_id, false)).unwrap_or(false);
            let work = crate::external_llm::PREPARATIONS.prepare(crate::external_llm::PreparationProvider::configured(app, provider)?,
                crate::http_transport::Access::from_privacy(settings.local_privacy_mode), key, &model_id, crate::external_llm::PreparationIntent::SelectionCheck, interrupted);
            tokio::pin!(work);
            let result = tokio::select! {
                result = &mut work => result,
                _ = tokio::task::yield_now() => {
                    emit_refine_preparing(app, &provider_id, &model_id);
                    work.await
                }
            };
            let _ = app.emit("external-model-preparation-changed", ());
            emit_external_terminal(app, &model_id, &result);
            external_observation = Some(result.map_err(|error| error.to_string())?);
        } else if provider_id == VOX_JOT_LOCAL_PROVIDER_ID {
            if !crate::local_llm::runtime_installed(app) {
                return Err(
                    "Set up the Vox Jot Local runtime before selecting this GGUF model."
                        .to_string(),
                );
            }
            local_observation = Some(REFINE_SELECTION_GATE.prepare_current(request_generation, cancel,
                crate::local_llm::prepare_selection(app, &model_id, cancel)).await?);
        }
        Ok::<(), String>(())
    }
    .await;
    crate::artifact_download::ensure_download_not_cancelled(cancel)?;
    validation?;

    // Serialize the current-generation check with the write. A newer request
    // can supersede this one while validation runs, but cannot slip between the
    // check and persistence.
    let Some(result) =
        REFINE_SELECTION_GATE.commit_if_current(request_generation, cancel, || {
            // Model/runtime validation above may await external I/O, so the
            // privacy/provider policy is checked again against the current settings.
            settings::try_update(app, |current_settings| {
                crate::artifact_download::ensure_download_not_cancelled(cancel)?;
                if external_observation.as_ref().is_some_and(|observation| !observation.is_current()) {
                    return Err("The model changed or selection was cancelled. Your saved choice was retained; refresh the configured server and retry.".into());
                }
                if local_observation.as_ref().is_some_and(|observation| !observation.is_current()) {
                    return Err("The prepared local model ended or was cancelled. Your saved choice was retained; select the model again to retry.".into());
                }
                validate_refine_selection_policy(
                    current_settings,
                    &provider_id,
                    &model_id,
                    apple_available,
                )?;
                if crate::external_llm::supports(&provider_id) && !crate::external_llm::configuration_matches(
                    current_settings, &settings, find_provider(&settings, &provider_id).unwrap(), &model_id, false,
                ) {
                    return Err("The model server or saved selection changed during preparation. Retry your current choice.".into());
                }
                current_settings
                    .post_process_models
                    .insert(provider_id.clone(), model_id.clone());
                current_settings.post_process_provider_id = provider_id.clone();
                current_settings.enforce_local_privacy_mode();
                Ok(())
            })
        })?
    else {
        return Err("A newer Refine model choice superseded this request. Select this model again if you want to use it.".into());
    };
    result
}

fn refine_import_dir(app: &AppHandle, model_id: &str) -> Result<PathBuf, String> {
    // Ollama import bytes are app-managed, not a disposable global temp folder.
    // Hash the exact identity so differently punctuated model IDs cannot collide.
    Ok(crate::storage_paths::llm_models_dir(app)
        .map_err(|e| format!("Cannot resolve the app-managed Ollama import cache: {e}"))?
        .join(".refine-imports")
        .join(gguf::storage_key(model_id)?))
}

fn gguf_progress(app: &AppHandle, model_id: &str) -> crate::artifact_download::ProgressCallback {
    let app = app.clone();
    let model_id = model_id.to_string();
    Arc::new(move |p| {
        crate::artifact_download::emit_artifact_progress(&app, p.clone());
        let _ = app.emit(
            "refine-download-progress",
            serde_json::json!({
                "model_id": model_id, "downloaded": p.downloaded_bytes,
                "total": p.total_bytes, "percentage": p.percentage,
                // A verified payload is installed; provider import/selection still
                // belongs to the command. Do not publish terminal success early.
                "stage": if p.phase == "downloading" { "downloading" } else { "importing" },
            }),
        );
    })
}

async fn import_hf_gguf_to_ollama(
    app: &AppHandle,
    server: &ollama::server::Server,
    model_id: &str,
    repo_id: &str,
    file_name: Option<String>,
    cancel_flag: Arc<AtomicBool>,
) -> Result<(), String> {
    ensure_refine_install_not_cancelled(&cancel_flag)?;
    let import_dir = refine_import_dir(app, model_id)?;
    let gguf_path = gguf::install(
        &import_dir,
        model_id,
        repo_id,
        file_name.as_deref(),
        cancel_flag.clone(),
        Some(gguf_progress(app, model_id)),
    )
    .await?;
    ensure_refine_install_not_cancelled(&cancel_flag)?;

    server
        .while_current(
            server.import(&gguf_path, model_id, &cancel_flag, |progress| {
                let _ = app.emit(
                    "refine-download-progress",
                    serde_json::json!({
                        "model_id":model_id,"stage":"importing","percentage":progress.percent,
                    }),
                );
            }),
        )
        .await
}

async fn install_hf_gguf_for_vox_jot_local(
    app: &AppHandle,
    model_id: &str,
    repo_id: &str,
    file_name: Option<String>,
    cancel_flag: Arc<AtomicBool>,
) -> Result<String, String> {
    let install_dir =
        gguf::install_directory(&crate::local_llm::preferred_llm_root(app)?, model_id)?;
    let gguf_path = gguf::install(
        &install_dir,
        model_id,
        repo_id,
        file_name.as_deref(),
        cancel_flag,
        Some(gguf_progress(app, model_id)),
    )
    .await?;
    crate::local_llm::runtime_model_id_for_path(app, &gguf_path)
}

fn ensure_refine_install_not_cancelled(cancel_flag: &Arc<AtomicBool>) -> Result<(), String> {
    if cancel_flag.load(Ordering::Relaxed) {
        Err(crate::artifact_download::DOWNLOAD_CANCELLED_MESSAGE.to_string())
    } else {
        Ok(())
    }
}

pub async fn get_active_refine_installs_impl() -> Vec<String> {
    crate::artifact_download::active_download_jobs("refine")
}

fn clear_deleted_ollama_choice(settings: &mut settings::AppSettings, model: &str) {
    if settings
        .post_process_models
        .get(OLLAMA_PROVIDER_ID)
        .is_some_and(|selected| ollama_model_matches(std::slice::from_ref(selected), model))
    {
        settings
            .post_process_models
            .insert(OLLAMA_PROVIDER_ID.into(), String::new());
        settings.enforce_local_privacy_mode();
    }
}

pub async fn delete_refine_model_impl(
    app: &AppHandle,
    provider_id: String,
    model_id: String,
) -> Result<(), String> {
    if provider_id != OLLAMA_PROVIDER_ID {
        return Err("Only Ollama-managed refine models can be removed from here.".to_string());
    }

    gguf::storage_key(&model_id)?;
    let settings = settings::get_settings(app);
    let server = ollama::server::Server::from_settings(&settings)?;
    let _job = crate::artifact_download::begin_download_job("refine", &model_id)?;
    let result = async {
        let import_dir = refine_import_dir(app, &model_id)?;
        if import_dir.exists() {
            tokio::task::spawn_blocking(move || std::fs::remove_dir_all(&import_dir))
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| format!("Failed to remove refine import cache: {e}"))?;
        }
        server.invalidate_preparation(&model_id);
        server.while_current(server.delete(&model_id)).await?;
        server.invalidate_preparation(&model_id);
        settings::update(app, |current| {
            // A changed endpoint belongs to a different user intent. Never clear
            // its selection because deletion completed at the captured server.
            if server.matches(current) {
                clear_deleted_ollama_choice(current, &model_id);
            }
        });
        Ok(())
    }
    .await;
    emit_refine_terminal(app, &model_id, &result);
    result
}

pub async fn install_refine_model_impl(
    app: &AppHandle,
    provider_id: String,
    model_id: String,
    source_repo_id: Option<String>,
    source_file_name: Option<String>,
) -> Result<(), String> {
    if provider_id != OLLAMA_PROVIDER_ID && provider_id != VOX_JOT_LOCAL_PROVIDER_ID {
        return Err(format!(
            "Downloading is only supported for Vox Jot Local and Ollama refine models, not '{}'.",
            provider_id
        ));
    }

    gguf::storage_key(&model_id)?;
    let captured = settings::get_settings(app);
    let server = if provider_id == OLLAMA_PROVIDER_ID {
        Some(ollama::server::Server::from_settings(&captured)?)
    } else {
        None
    };
    let job = crate::artifact_download::begin_download_job("refine", &model_id)?;
    let cancel_flag = job.flag();
    // Installation and its eventual selection are one user intent. A model
    // chosen while preparation runs must win over this older download.
    let request_generation = REFINE_SELECTION_GATE.begin()?;
    let _ = app.emit(
        "refine-download-progress",
        serde_json::json!({
            "model_id": model_id, "stage": "preparing", "admitted": true,
        }),
    );

    let work = async {
        if let Some(server) = server.as_ref().filter(|server| server.is_default_local()) {
            if server.needs_local_setup().await? {
                let paths = ollama::runtime::Paths::for_app(app)?;
                let progress_app = app.clone();
                let progress_id = model_id.clone();
                let progress = Arc::new(move |p: crate::artifact_download::ArtifactProgress| {
                    crate::artifact_download::emit_artifact_progress(&progress_app, p.clone());
                    let _ = progress_app.emit("refine-download-progress", serde_json::json!({ "model_id":progress_id, "stage":if p.phase=="downloading" {"downloading_runtime"} else {"installing_runtime"}, "downloaded":p.downloaded_bytes, "total":p.total_bytes, "percentage":p.percentage }));
                });
                ollama::runtime::ensure_installed(&paths, cancel_flag.clone(), Some(progress))
                    .await?;
                let _ = app.emit(
                    "refine-download-progress",
                    serde_json::json!({"model_id":model_id,"stage":"starting_runtime"}),
                );
                ollama::runtime::start(&paths, cancel_flag.clone()).await?;
                server
                    .inventory()
                    .await
                    .map_err(|issue| issue.to_string())?;
            }
        }
        let selected_model_id = if provider_id == VOX_JOT_LOCAL_PROVIDER_ID {
            crate::local_llm::ensure_runtime_installed(app, &model_id, Arc::clone(&cancel_flag))
                .await?;
            let selected_model_id = if let Some(repo_id) = source_repo_id {
                install_hf_gguf_for_vox_jot_local(
                    app,
                    &model_id,
                    &repo_id,
                    source_file_name,
                    Arc::clone(&cancel_flag),
                )
                .await?
            } else {
                crate::local_llm::resolve_model_path(app, &model_id)?;
                model_id.clone()
            };
            selected_model_id
        } else {
            if let Some(repo_id) = source_repo_id {
                import_hf_gguf_to_ollama(
                    app,
                    server.as_ref().unwrap(),
                    &model_id,
                    &repo_id,
                    source_file_name,
                    Arc::clone(&cancel_flag),
                )
                .await?;
            } else {
                ollama::pull_ollama_model_with_cancel_impl(
                    app,
                    server.as_ref().unwrap(),
                    model_id.clone(),
                    Some(Arc::clone(&cancel_flag)),
                    ollama::PullCompletion::RefineSelection,
                )
                .await?;
            }
            model_id.clone()
        };
        ensure_refine_install_not_cancelled(&cancel_flag)?;
        let provider_id_for_context = provider_id.clone();
        select_refine_model(
            app,
            provider_id,
            selected_model_id,
            request_generation,
            Some(&cancel_flag),
            (provider_id_for_context == OLLAMA_PROVIDER_ID).then_some(&captured),
        )
        .await
    };
    let result = if let Some(server) = &server {
        server.while_current(work).await
    } else {
        work.await
    };

    emit_refine_terminal(app, &model_id, &result);
    result
}

pub(crate) fn emit_external_terminal<T>(
    app: &AppHandle,
    model_id: &str,
    result: &Result<T, crate::external_llm::PreparationError>,
) {
    let stage = match result {
        Ok(_) => "complete",
        Err(crate::external_llm::PreparationError::Cancelled) => "cancelled",
        Err(crate::external_llm::PreparationError::Failed(_)) => "failed",
    };
    let _ = app.emit("refine-download-progress", serde_json::json!({
        "model_id":model_id, "stage":stage, "error":result.as_ref().err().map(ToString::to_string),
    }));
}

pub(crate) fn emit_refine_preparing(app: &AppHandle, provider_id: &str, model_id: &str) {
    let _ = app.emit("external-model-preparation-changed", ());
    let _ = app.emit("refine-download-progress", serde_json::json!({
        "provider_id":provider_id, "model_id":model_id, "stage":"preparing", "admitted":true, "preparation":true,
    }));
}

pub(crate) fn emit_refine_terminal(app: &AppHandle, id: &str, result: &Result<(), String>) {
    let stage = match result {
        Ok(()) => "complete",
        Err(e) if crate::artifact_download::is_cancelled_error(e) => "cancelled",
        Err(_) => "failed",
    };
    let _ = app.emit(
        "refine-download-progress",
        serde_json::json!({
            "model_id": id, "stage": stage, "error": result.as_ref().err(),
        }),
    );
}

#[tauri::command]
#[specta::specta]
pub async fn get_refine_model_catalog(app: AppHandle) -> Result<RefineModelCatalog, String> {
    run_background("get-refine-model-catalog", move || async move {
        get_refine_model_catalog_impl(&app).await
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn set_refine_model_selection(
    app: AppHandle,
    provider_id: String,
    model_id: String,
) -> Result<(), String> {
    run_background("set-refine-model-selection", move || async move {
        set_refine_model_selection_impl(&app, provider_id, model_id).await
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn get_active_refine_installs() -> Vec<String> {
    get_active_refine_installs_impl().await
}

#[tauri::command]
#[specta::specta]
pub async fn cancel_refine_model_install(
    app: AppHandle,
    provider_id: String,
    model_id: String,
) -> Result<(), String> {
    let preparation_cancelled = crate::external_llm::PREPARATIONS.cancel(&provider_id, &model_id);
    if !crate::artifact_download::cancel_download_job("refine", &model_id) && !preparation_cancelled
    {
        return Ok(());
    }
    let _ = app.emit(
        "refine-download-progress",
        serde_json::json!({ "model_id": model_id, "stage": "cancelling" }),
    );
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn install_refine_model(
    app: AppHandle,
    provider_id: String,
    model_id: String,
    source_repo_id: Option<String>,
    source_file_name: Option<String>,
) -> Result<RefineInstallOutcome, String> {
    let result = run_background("install-refine-model", move || async move {
        install_refine_model_impl(
            &app,
            provider_id,
            model_id,
            source_repo_id,
            source_file_name,
        )
        .await
    })
    .await;
    install_outcome(result)
}

#[tauri::command]
#[specta::specta]
pub async fn delete_refine_model(
    app: AppHandle,
    provider_id: String,
    model_id: String,
) -> Result<(), String> {
    run_background("delete-refine-model", move || async move {
        delete_refine_model_impl(&app, provider_id, model_id).await
    })
    .await
}
