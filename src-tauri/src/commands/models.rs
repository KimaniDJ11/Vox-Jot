use crate::background::run_background;
use crate::managers::model::{model_is_available, EngineType, ModelInfo, ModelManager};
use crate::managers::transcription::TranscriptionManager;
use crate::model_platform::{
    CapabilityFlags, CatalogModelDescriptor, CatalogSourceKind, DomainCatalog, ModelDomain,
    ModelPlatformOverview, ModelPlatformSelectionState, ModelReadinessState, ProviderDescriptor,
    RuntimeRequirement, TtsDeliverySupport, TtsExpressivenessMode,
};
use crate::settings::{
    get_settings, AppSettings, TTS_PROVIDER_QWEN3_NATIVE_ID, TTS_PROVIDER_SHERPA_PACK_ID,
};
use crate::tts::{provider_uses_managed_speech_runtime, Installation, TtsManager};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State};

// Model catalogs are native projections; remote collections never grant an
// adapter, installation recipe or capability. Keep construction off WebKit
// URL-scheme callbacks through run_background.

fn unsupported_delivery_support() -> TtsDeliverySupport {
    TtsDeliverySupport {
        expressiveness_mode: TtsExpressivenessMode::Unsupported,
        advanced_controls: Vec::new(),
    }
}

fn stt_provider_meta(
    engine_type: &EngineType,
) -> (&'static str, &'static str, &'static str, &'static str) {
    match engine_type {
        EngineType::Whisper => (
            "stt_whisper",
            "OpenAI Whisper",
            "OpenAI Whisper / whisper.cpp assets",
            "Whisper.cpp runtime",
        ),
        EngineType::Parakeet => (
            "stt_parakeet",
            "NVIDIA Parakeet",
            "NVIDIA NeMo / Vox Jot assets",
            "Parakeet runtime",
        ),
        EngineType::Moonshine => (
            "stt_moonshine",
            "Useful Sensors Moonshine",
            "Useful Sensors / Vox Jot assets",
            "Moonshine engine",
        ),
        EngineType::MoonshineStreaming => (
            "stt_moonshine_streaming",
            "Useful Sensors Moonshine Streaming",
            "Useful Sensors / Vox Jot assets",
            "Moonshine streaming engine",
        ),
        EngineType::SenseVoice => (
            "stt_sensevoice",
            "FunAudioLLM SenseVoice",
            "FunAudioLLM / Vox Jot assets",
            "SenseVoice engine",
        ),
        EngineType::GigaAM => (
            "stt_gigaam",
            "Sber GigaAM",
            "Sber / Vox Jot assets",
            "GigaAM engine",
        ),
        EngineType::MlxAudioStt => (
            "stt_mlx_audio",
            "MLX Audio Runtime",
            "mlx-audio",
            "Shared mlx-audio sidecar",
        ),
        EngineType::GemmaAudioStt => (
            "stt_gemma_audio",
            "Google Gemma Audio",
            "Google Gemma 4 / mlx-vlm / Transformers",
            "Cached Gemma audio sidecar",
        ),
        EngineType::HiggsAudioStt => (
            "stt_higgs_audio",
            "Boson AI Higgs Audio",
            "Boson AI Higgs Audio v3 / Transformers",
            "Cached Higgs audio sidecar",
        ),
        EngineType::AppleSpeech | EngineType::AppleSpeechStreaming => (
            "stt_apple_speech",
            "Apple Speech",
            "macOS Speech framework",
            "Apple SpeechAnalyzer",
        ),
    }
}

fn stt_catalog_provider_id(model: &ModelInfo, runtime_provider_id: &'static str) -> &'static str {
    if runtime_provider_id == "stt_mlx_audio" {
        let title = format!("{} {}", model.name, model.id).to_lowercase();
        if title.contains("qwen3-asr") || title.contains("qwen3 asr") || title.contains("qwen3_asr")
        {
            return "stt_qwen";
        }
    }

    runtime_provider_id
}

fn stt_provider_source_url(provider_id: &str) -> Option<&'static str> {
    match provider_id {
        "stt_whisper" => Some("https://github.com/openai/whisper"),
        "stt_parakeet" => Some("https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3"),
        "stt_moonshine" | "stt_moonshine_streaming" => {
            Some("https://huggingface.co/UsefulSensors/moonshine")
        }
        "stt_sensevoice" => Some("https://huggingface.co/FunAudioLLM/SenseVoiceSmall"),
        "stt_gigaam" => Some("https://huggingface.co/ai-sage/GigaAM-v3"),
        "stt_mlx_audio" => Some("https://github.com/Blaizzy/mlx-audio"),
        "stt_gemma_audio" => Some("https://huggingface.co/google/gemma-4-E2B-it"),
        "stt_apple_speech" => Some("https://developer.apple.com/documentation/speech"),
        "stt_qwen" => Some("https://huggingface.co/Qwen"),
        _ => None,
    }
}

fn stt_model_source_url(model: &ModelInfo) -> Option<&'static str> {
    match model.id.as_str() {
        "breeze-asr" => Some("https://huggingface.co/alan314159/Breeze-ASR-25-whispercpp"),
        "parakeet-tdt-0.6b-v2" => Some("https://huggingface.co/smcleod/parakeet-tdt-0.6b-v2-int8"),
        "parakeet-tdt-0.6b-v3" | "mlx-parakeet-v3" => {
            Some("https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3")
        }
        "moonshine-base" => Some("https://huggingface.co/UsefulSensors/moonshine"),
        "moonshine-tiny-streaming-en"
        | "moonshine-small-streaming-en"
        | "moonshine-medium-streaming-en" => {
            Some("https://huggingface.co/UsefulSensors/moonshine-streaming")
        }
        "sense-voice-int8" => Some("https://huggingface.co/FunAudioLLM/SenseVoiceSmall"),
        "gigaam-v3-e2e-ctc" => Some("https://huggingface.co/ai-sage/GigaAM-v3"),
        "gemma4-e2b-audio-mlx" => Some("https://huggingface.co/mlx-community/gemma-4-e2b-it-4bit"),
        "gemma4-e2b-audio" => Some("https://huggingface.co/google/gemma-4-E2B-it"),
        "gemma4-e4b-audio" => Some("https://huggingface.co/google/gemma-4-E4B-it"),
        "mlx-whisper-large-v3-turbo" => {
            Some("https://huggingface.co/mlx-community/whisper-large-v3-turbo-asr-fp16")
        }
        "mlx-distil-whisper-large-v3" => {
            Some("https://huggingface.co/distil-whisper/distil-large-v3")
        }
        "mlx-qwen3-asr" => Some("https://huggingface.co/mlx-community/Qwen3-ASR-1.7B-8bit"),
        "mlx-qwen3-asr-0.6b" => Some("https://huggingface.co/mlx-community/Qwen3-ASR-0.6B-8bit"),
        "mlx-fireredasr2-aed" => Some("https://huggingface.co/mlx-community/FireRedASR2-AED-mlx"),
        "mlx-nemotron-asr-streaming-0.6b" => {
            Some("https://huggingface.co/mlx-community/nemotron-3.5-asr-streaming-0.6b")
        }
        "mlx-mega-asr" => Some("https://huggingface.co/mlx-community/Mega-ASR-8bit"),
        "mlx-vibevoice-asr-bf16" => Some("https://huggingface.co/mlx-community/VibeVoice-ASR-bf16"),
        "mlx-voxtral-mini-3b" => {
            Some("https://huggingface.co/mlx-community/Voxtral-Mini-3B-2507-bf16")
        }
        "mlx-voxtral-mini-4b-realtime" => {
            Some("https://huggingface.co/mlx-community/Voxtral-Mini-4B-Realtime-2602-4bit")
        }
        "apple-speech-analyzer" | "apple-speech-progressive" => {
            Some("https://developer.apple.com/documentation/speech")
        }
        _ if matches!(model.engine_type, EngineType::Whisper) => {
            Some("https://huggingface.co/ggerganov/whisper.cpp")
        }
        _ => None,
    }
}

fn stt_model_license_label(model: &ModelInfo) -> Option<&'static str> {
    match model.id.as_str() {
        "parakeet-tdt-0.6b-v2" => Some("CC-BY-2.0"),
        "parakeet-tdt-0.6b-v3" | "mlx-parakeet-v3" => Some("CC-BY-4.0"),
        "sense-voice-int8" => Some("SenseVoice model license"),
        "apple-speech-analyzer" | "apple-speech-progressive" => Some("Apple platform terms"),
        "mlx-qwen3-asr"
        | "mlx-qwen3-asr-0.6b"
        | "mlx-fireredasr2-aed"
        | "mlx-voxtral-mini-3b"
        | "mlx-voxtral-mini-4b-realtime"
        | "gemma4-e2b-audio-mlx"
        | "gemma4-e2b-audio"
        | "gemma4-e4b-audio"
        | "mlx-mega-asr"
        | "breeze-asr" => Some("Apache-2.0"),
        "mlx-nemotron-asr-streaming-0.6b" => Some("NVIDIA Open Model License"),
        "mlx-vibevoice-asr-bf16"
        | "gigaam-v3-e2e-ctc"
        | "moonshine-base"
        | "moonshine-tiny-streaming-en"
        | "moonshine-small-streaming-en"
        | "moonshine-medium-streaming-en"
        | "mlx-distil-whisper-large-v3" => Some("MIT"),
        _ if matches!(model.engine_type, EngineType::Whisper) => Some("MIT"),
        _ => None,
    }
}

fn validate_stt_provider(model: &ModelInfo, provider_id: &str) -> Result<(), String> {
    let expected = stt_catalog_provider_id(model, stt_provider_meta(&model.engine_type).0);
    if provider_id != expected {
        return Err(format!(
            "Model '{}' belongs to provider '{}' rather than '{}'",
            model.id, expected, provider_id
        ));
    }
    Ok(())
}

fn stt_selection_provider_id(
    settings: &AppSettings,
    model_manager: &ModelManager,
) -> Option<String> {
    model_manager
        .get_model_info(&settings.selected_model)
        .map(|model| {
            stt_catalog_provider_id(&model, stt_provider_meta(&model.engine_type).0).to_string()
        })
}

fn stt_fallback_after_delete(
    model_manager: &ModelManager,
    deleted_model_id: &str,
) -> Option<ModelInfo> {
    let mut candidates = model_manager
        .get_available_models()
        .into_iter()
        .filter(|model| model.id != deleted_model_id && model_is_available(model))
        .collect::<Vec<_>>();

    candidates.sort_by(|left, right| {
        right
            .is_recommended
            .cmp(&left.is_recommended)
            .then_with(|| {
                right
                    .accuracy_score
                    .partial_cmp(&left.accuracy_score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| {
                right
                    .speed_score
                    .partial_cmp(&left.speed_score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| left.id.cmp(&right.id))
    });

    candidates.into_iter().next()
}

fn build_stt_catalog(
    models: Vec<ModelInfo>,
    settings: &AppSettings,
    readiness_for: impl Fn(&str, bool) -> crate::model_platform::ModelReadiness,
) -> DomainCatalog {
    let selected_model_id = settings.selected_model.trim();

    let provider_order = [
        "stt_mlx_audio",
        "stt_gemma_audio",
        "stt_whisper",
        "stt_parakeet",
        "stt_moonshine",
        "stt_moonshine_streaming",
        "stt_apple_speech",
        "stt_sensevoice",
        "stt_gigaam",
        "stt_qwen",
    ];

    let mut providers: Vec<ProviderDescriptor> = provider_order
        .iter()
        .filter_map(|provider_id| {
            let model = models.iter().find(|model| stt_provider_meta(&model.engine_type).0 == *provider_id)?;
            let (provider_id, label, source_label, runtime_label) = stt_provider_meta(&model.engine_type);
            let downloadable = model.url.is_some();
            Some(ProviderDescriptor {
                id: provider_id.to_string(),
                domain: ModelDomain::Stt,
                source_kind: CatalogSourceKind::Builtin,
                label: label.to_string(),
                description: format!("{label} models are downloaded through Vox Jot-managed assets and auto-routed to the correct transcription runtime."),
                source_label: source_label.to_string(),
                source_url: stt_provider_source_url(provider_id).map(str::to_string),
                runtime: RuntimeRequirement {
                    id: provider_id.to_string(),
                    label: runtime_label.to_string(),
                    engine_family: label.to_lowercase().replace(' ', "_"),
                    auto_routed: true,
                },
                available: true,
                local_only: true,
                license_label: stt_model_license_label(model).map(str::to_string),
                capabilities: CapabilityFlags {
                    downloadable,
                    loadable: true,
                    local_only: true,
                    supports_translation: model.supports_translation,
                    supports_streaming: matches!(
                        model.engine_type,
                        EngineType::MoonshineStreaming | EngineType::AppleSpeechStreaming
                    ),
                    supports_voice_cloning: false,
                    supports_instruction_prompt: false,
                    supports_inline_tags: false,
                },
            })
        })
        .collect();

    let catalog_models: Vec<CatalogModelDescriptor> = models
        .into_iter()
        .map(|model| {
            let (provider_id, _, source_label, runtime_label) =
                stt_provider_meta(&model.engine_type);
            let catalog_provider_id = stt_catalog_provider_id(&model, provider_id);
            let catalog_runtime_label =
                if provider_id == "stt_mlx_audio" && catalog_provider_id == "stt_qwen" {
                    "Alibaba Qwen"
                } else {
                    runtime_label
                };
            let available = model_is_available(&model);
            let downloadable = model.url.is_some();
            let readiness = readiness_for(&model.id, available);
            CatalogModelDescriptor {
                id: model.id.clone(),
                provider_id: catalog_provider_id.to_string(),
                domain: ModelDomain::Stt,
                source_kind: CatalogSourceKind::Builtin,
                label: model.name.clone(),
                description: model.description.clone(),
                installed: available,
                selected: selected_model_id == model.id,
                active: readiness.active,
                runnable: readiness.state == ModelReadinessState::Ready,
                downloadable,
                source_label: source_label.to_string(),
                source_url: stt_model_source_url(&model).map(str::to_string),
                runtime: RuntimeRequirement {
                    id: provider_id.to_string(),
                    label: catalog_runtime_label.to_string(),
                    engine_family: provider_id.trim_start_matches("stt_").to_string(),
                    auto_routed: true,
                },
                license_label: stt_model_license_label(&model).map(str::to_string),
                locale: None,
                supported_languages: model.supported_languages.clone(),
                capabilities: CapabilityFlags {
                    downloadable,
                    loadable: true,
                    local_only: true,
                    supports_translation: model.supports_translation,
                    supports_streaming: matches!(
                        model.engine_type,
                        EngineType::MoonshineStreaming | EngineType::AppleSpeechStreaming
                    ),
                    supports_voice_cloning: false,
                    supports_instruction_prompt: false,
                    supports_inline_tags: false,
                },
                delivery_support: unsupported_delivery_support(),
                storage_location: model.storage_location,
                readiness_status: Some(readiness.state),
                readiness_issues: if !available {
                    vec![format!("{} is not installed yet.", model.name)]
                } else {
                    readiness.issues
                },
            }
        })
        .collect();

    if catalog_models
        .iter()
        .any(|model| model.provider_id == "stt_qwen")
        && !providers.iter().any(|provider| provider.id == "stt_qwen")
    {
        providers.push(ProviderDescriptor {
            id: "stt_qwen".to_string(),
            domain: ModelDomain::Stt,
            source_kind: CatalogSourceKind::Builtin,
            label: "Alibaba Qwen ASR".to_string(),
            description:
                "Qwen speech recognition models served through the shared local transcription runtime."
                    .to_string(),
            source_label: "Alibaba Cloud / Qwen".to_string(),
            source_url: Some("https://huggingface.co/Qwen".to_string()),
            runtime: RuntimeRequirement {
                id: "stt_mlx_audio".to_string(),
                label: "Shared mlx-audio sidecar".to_string(),
                engine_family: "qwen_asr".to_string(),
                auto_routed: true,
            },
            available: true,
            local_only: true,
            license_label: Some("Apache-2.0".to_string()),
            capabilities: CapabilityFlags {
                downloadable: true,
                loadable: true,
                local_only: true,
                supports_translation: false,
                supports_streaming: false,
                supports_voice_cloning: false,
                supports_instruction_prompt: false,
                supports_inline_tags: false,
            },
        });
    }

    DomainCatalog {
        providers,
        models: catalog_models,
    }
}

#[tauri::command]
#[specta::specta]
pub fn cancel_artifact_download(domain: String, artifact_id: String) -> Result<(), String> {
    if domain.trim().is_empty() || artifact_id.trim().is_empty() {
        return Err("Download domain and artifact id are required.".to_string());
    }
    if crate::artifact_download::cancel_download_job(&domain, &artifact_id) {
        Ok(())
    } else {
        Err(format!(
            "No active {} download for '{}'.",
            domain, artifact_id
        ))
    }
}

fn build_llm_catalog(
    settings: &AppSettings,
    apple_available: bool,
    local_readiness: impl Fn(&str) -> (bool, crate::model_platform::ModelReadiness),
) -> DomainCatalog {
    let selected_provider_id = settings.post_process_provider_id.clone();
    let selected_model_id =
        crate::llm_provider_policy::configured_model(settings, &selected_provider_id);
    let configurations = settings
        .post_process_providers
        .iter()
        .map(|provider| {
            let model = crate::llm_provider_policy::configured_model(settings, &provider.id);
            let eligibility =
                crate::llm_provider_policy::evaluate(settings, provider, &model, apple_available);
            (provider, model, eligibility)
        })
        .collect::<Vec<_>>();

    let providers = configurations
        .iter()
        .map(|(provider, _, eligibility)| ProviderDescriptor {
            id: provider.id.clone(),
            domain: ModelDomain::Llm,
            source_kind: CatalogSourceKind::Builtin,
            label: provider.label.clone(),
            description: "Configured local or API-backed LLM provider used by Vox Jot for language cleanup and related workflows.".to_string(),
            source_label: if provider.base_url.trim().is_empty() {
                "Managed provider".to_string()
            } else {
                provider.base_url.clone()
            },
            source_url: if provider.base_url.trim().is_empty() {
                None
            } else {
                Some(provider.base_url.clone())
            },
            runtime: RuntimeRequirement {
                id: provider.id.clone(),
                label: format!("{} runtime", provider.label),
                engine_family: provider.id.clone(),
                auto_routed: true,
            },
            available: eligibility.can_select(),
            local_only: eligibility.local_only,
            license_label: None,
            capabilities: CapabilityFlags {
                downloadable: provider.id == crate::settings::OLLAMA_PROVIDER_ID,
                loadable: true,
                local_only: eligibility.local_only,
                supports_translation: true,
                supports_streaming: false,
                supports_voice_cloning: false,
                supports_instruction_prompt: true,
                supports_inline_tags: false,
            },
        })
        .collect();

    let models = configurations
        .into_iter()
        .map(|(provider, model_id, eligibility)| {
            let is_ollama = provider.id == crate::settings::OLLAMA_PROVIDER_ID;
            let (installed, runnable, active, readiness_status, readiness_issues) =
                if provider.id == crate::local_llm::PROVIDER_ID {
                    let (installed, readiness) = local_readiness(&model_id);
                    (
                        installed,
                        readiness.state == ModelReadinessState::Ready,
                        readiness.active,
                        readiness.state,
                        readiness.issues,
                    )
                } else {
                    (
                        eligibility.installed,
                        eligibility.readiness.state == ModelReadinessState::Ready,
                        false,
                        eligibility.readiness.state,
                        eligibility.readiness.issues,
                    )
                };
            CatalogModelDescriptor {
                id: format!("{}::{}", provider.id, model_id),
                provider_id: provider.id.clone(),
                domain: ModelDomain::Llm,
                source_kind: CatalogSourceKind::Builtin,
                label: if model_id.is_empty() {
                    format!("{} Default", provider.label)
                } else {
                    model_id.clone()
                },
                description: "Current default model for this provider.".to_string(),
                installed,
                selected: selected_provider_id == provider.id && selected_model_id == model_id,
                active,
                runnable,
                downloadable: is_ollama,
                source_label: if provider.base_url.trim().is_empty() {
                    "Managed provider".to_string()
                } else {
                    provider.base_url.clone()
                },
                source_url: if provider.base_url.trim().is_empty() {
                    None
                } else {
                    Some(provider.base_url.clone())
                },
                runtime: RuntimeRequirement {
                    id: provider.id.clone(),
                    label: format!("{} runtime", provider.label),
                    engine_family: provider.id.clone(),
                    auto_routed: true,
                },
                license_label: None,
                locale: None,
                supported_languages: Vec::new(),
                capabilities: CapabilityFlags {
                    downloadable: is_ollama,
                    loadable: true,
                    local_only: eligibility.local_only,
                    supports_translation: true,
                    supports_streaming: false,
                    supports_voice_cloning: false,
                    supports_instruction_prompt: true,
                    supports_inline_tags: false,
                },
                delivery_support: unsupported_delivery_support(),
                storage_location: None,
                readiness_status: Some(readiness_status),
                readiness_issues,
            }
        })
        .collect();

    DomainCatalog { providers, models }
}

fn tts_model_supports_voice_profile(model: &CatalogModelDescriptor) -> bool {
    model.capabilities.supports_voice_cloning
        && model.can_prepare_tts()
        && (model.source_kind == CatalogSourceKind::Runtime
            || (model.provider_id == TTS_PROVIDER_QWEN3_NATIVE_ID && model.id == "qwen3-0.6b-base"))
}

#[tauri::command]
#[specta::specta]
pub async fn get_available_models(
    model_manager: State<'_, Arc<ModelManager>>,
) -> Result<Vec<ModelInfo>, String> {
    let model_manager = model_manager.inner().clone();
    run_background("get-available-models", move || async move {
        Ok(model_manager.get_available_models())
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn get_model_info(
    model_manager: State<'_, Arc<ModelManager>>,
    model_id: String,
) -> Result<Option<ModelInfo>, String> {
    let model_manager = model_manager.inner().clone();
    run_background("get-model-info", move || async move {
        Ok(model_manager.get_model_info(&model_id))
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn get_model_catalog(
    app_handle: AppHandle,
    domain: ModelDomain,
) -> Result<DomainCatalog, String> {
    run_background("model-domain-catalog", move || async move {
        let settings = get_settings(&app_handle);
        Ok(build_domain_catalog(&app_handle, &settings, domain).await)
    })
    .await
}

/// Construct and poll only the selected domain's source. In particular, STT
/// observers must not initialize a TTS runtime or wait for its remote catalog.
async fn dispatch_catalog<S, L, T, F>(domain: ModelDomain, stt: S, llm: L, tts: T) -> DomainCatalog
where
    S: FnOnce() -> DomainCatalog,
    L: FnOnce() -> DomainCatalog,
    T: FnOnce() -> F,
    F: std::future::Future<Output = DomainCatalog>,
{
    match domain {
        ModelDomain::Stt => stt(),
        ModelDomain::Llm => llm(),
        ModelDomain::Tts => tts().await,
    }
}

async fn build_domain_catalog(
    app_handle: &AppHandle,
    settings: &AppSettings,
    domain: ModelDomain,
) -> DomainCatalog {
    dispatch_catalog(
        domain,
        || {
            let models = app_handle.state::<Arc<ModelManager>>();
            let transcription = app_handle.state::<Arc<TranscriptionManager>>();
            build_stt_catalog(models.get_available_models(), settings, |id, installed| {
                transcription.catalog_readiness(id, installed)
            })
        },
        || {
            let _ = crate::local_llm::runtime_running();
            build_llm_catalog(
                settings,
                settings
                    .post_process_providers
                    .iter()
                    .any(|provider| provider.id == crate::settings::APPLE_INTELLIGENCE_PROVIDER_ID)
                    && crate::apple_intelligence::check_apple_intelligence_availability(),
                crate::local_llm::cached_catalog_readiness,
            )
        },
        || async {
            let tts = app_handle.state::<Arc<TtsManager>>();
            tts.domain_catalog(settings).await
        },
    )
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn get_model_platform_overview(
    app_handle: AppHandle,
) -> Result<ModelPlatformOverview, String> {
    run_background("model-platform-overview", move || async move {
        build_model_platform_overview(app_handle).await
    })
    .await
}

async fn build_model_platform_overview(
    app_handle: AppHandle,
) -> Result<ModelPlatformOverview, String> {
    let settings = get_settings(&app_handle);
    let model_manager = app_handle.state::<Arc<ModelManager>>();
    let tts_manager = app_handle.state::<Arc<TtsManager>>();
    let tts_catalog = build_domain_catalog(&app_handle, &settings, ModelDomain::Tts).await;

    let active_tts_model = tts_catalog
        .models
        .iter()
        .find(|model| model.active)
        .cloned();

    Ok(ModelPlatformOverview {
        stt: build_domain_catalog(&app_handle, &settings, ModelDomain::Stt).await,
        llm: build_domain_catalog(&app_handle, &settings, ModelDomain::Llm).await,
        tts: tts_catalog,
        selection: ModelPlatformSelectionState {
            selected_stt_provider_id: stt_selection_provider_id(&settings, &model_manager),
            selected_stt_model_id: (!settings.selected_model.trim().is_empty())
                .then_some(settings.selected_model.clone()),
            selected_llm_provider_id: (!settings.post_process_provider_id.trim().is_empty())
                .then_some(settings.post_process_provider_id.clone()),
            selected_llm_model_id: settings
                .post_process_models
                .get(&settings.post_process_provider_id)
                .filter(|model| !model.trim().is_empty())
                .cloned(),
            selected_tts_provider_id: Some(tts_manager.selected_provider_id(&settings)),
            selected_tts_model_id: tts_manager.selected_model_id(&settings),
            selected_tts_voice_id: settings.tts_voice_id().map(str::to_owned),
            selected_tts_profile_id: settings.tts_profile_id().map(str::to_owned),
            active_tts_provider_id: active_tts_model
                .as_ref()
                .map(|model| model.provider_id.clone()),
            active_tts_model_id: active_tts_model.as_ref().map(|model| model.id.clone()),
        },
    })
}

#[tauri::command]
#[specta::specta]
pub async fn download_model(
    model_manager: State<'_, Arc<ModelManager>>,
    model_id: String,
) -> Result<(), String> {
    let model_manager = model_manager.inner().clone();
    run_background("download-model", move || async move {
        model_manager
            .download_model(&model_id)
            .await
            .map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn delete_model(
    app_handle: AppHandle,
    model_manager: State<'_, Arc<ModelManager>>,
    transcription_manager: State<'_, Arc<TranscriptionManager>>,
    model_id: String,
) -> Result<(), String> {
    let model_manager = model_manager.inner().clone();
    let transcription_manager = transcription_manager.inner().clone();
    let scope = crate::cancellation::CancellationScope::default();
    let cancellation = scope.token();
    run_background("delete-model", move || async move {
        let settings = get_settings(&app_handle);
        let deleting_active_model = settings.selected_model == model_id;
        if deleting_active_model {
            crate::managers::mutate_transcription_model(
                transcription_manager.clone(),
                crate::managers::TranscriptionModelMutation::Unload,
                Some(&cancellation),
            )
            .await
            .map_err(|e| format!("Failed to unload model: {e}"))?;
        }

        if cancellation.is_cancelled() {
            return Err("Model deletion cancelled.".into());
        }
        model_manager
            .delete_model(&model_id)
            .map_err(|e| e.to_string())?;

        if deleting_active_model {
            let clear_selection = || {
                crate::settings::update(&app_handle, |settings| {
                    settings.selected_model.clear();
                })
            };
            let Some(fallback_model) = stt_fallback_after_delete(&model_manager, &model_id) else {
                clear_selection();
                let _ = app_handle.emit("active-model-changed", String::new());
                return Ok(());
            };

            let load_model_id = fallback_model.id.clone();
            let transcription_manager = transcription_manager.clone();
            let loaded = crate::managers::mutate_transcription_model(
                transcription_manager,
                crate::managers::TranscriptionModelMutation::Load(load_model_id),
                Some(&cancellation),
            )
            .await;
            match loaded {
                Ok(()) => {
                    crate::settings::update(&app_handle, |settings| {
                        settings.selected_model = fallback_model.id.clone()
                    });
                    let _ = app_handle.emit("active-model-changed", fallback_model.id);
                }
                Err(err) => {
                    clear_selection();
                    return Err(format!(
                        "Deleted model '{}', but failed to load fallback STT model '{}': {err}",
                        model_id, fallback_model.id
                    ));
                }
            }
        }

        Ok(())
    })
    .await
}

pub(crate) async fn set_stt_platform_selection_impl(
    app_handle: AppHandle,
    model_manager: Arc<ModelManager>,
    transcription_manager: Arc<TranscriptionManager>,
    provider_id: String,
    model_id: String,
    cancellation: Option<&crate::cancellation::Cancellation>,
) -> Result<(), String> {
    if cancellation.is_some_and(crate::cancellation::Cancellation::is_cancelled) {
        return Err("Model selection cancelled.".into());
    }
    let resolved_model_id = model_id;

    let mut model_info = model_manager
        .get_model_info(&resolved_model_id)
        .ok_or_else(|| format!("Model not found: {}", resolved_model_id))?;

    validate_stt_provider(&model_info, &provider_id)?;

    if !model_is_available(&model_info) && model_info.url.is_some() {
        model_manager
            .download_model(&resolved_model_id)
            .await
            .map_err(|err| format!("Failed to download model '{}': {err}", resolved_model_id))?;
        model_info = model_manager
            .get_model_info(&resolved_model_id)
            .ok_or_else(|| format!("Model not found after download: {}", resolved_model_id))?;
    }

    if !model_is_available(&model_info) {
        return Err(format!("Model not downloaded: {}", resolved_model_id));
    }

    let load_model_id = resolved_model_id.clone();
    crate::managers::mutate_transcription_model(
        transcription_manager,
        crate::managers::TranscriptionModelMutation::Load(load_model_id),
        cancellation,
    )
    .await
    .map_err(|e| e.to_string())?;

    if cancellation.is_some_and(crate::cancellation::Cancellation::is_cancelled) {
        return Err("Model selection cancelled.".into());
    }
    crate::settings::update(&app_handle, |settings| {
        settings.selected_model = model_info.id.clone()
    });
    app_handle
        .emit("active-model-changed", resolved_model_id)
        .map_err(|e| e.to_string())?;

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn set_active_model(
    app_handle: AppHandle,
    model_manager: State<'_, Arc<ModelManager>>,
    transcription_manager: State<'_, Arc<TranscriptionManager>>,
    model_id: String,
) -> Result<(), String> {
    let model_manager = model_manager.inner().clone();
    let transcription_manager = transcription_manager.inner().clone();
    let scope = crate::cancellation::CancellationScope::default();
    let cancellation = scope.token();
    run_background("set-active-model", move || async move {
        set_active_model_impl(
            app_handle,
            model_manager,
            transcription_manager,
            model_id,
            Some(&cancellation),
        )
        .await
    })
    .await
}

pub(crate) async fn set_active_model_impl(
    app_handle: AppHandle,
    model_manager: Arc<ModelManager>,
    transcription_manager: Arc<TranscriptionManager>,
    model_id: String,
    cancellation: Option<&crate::cancellation::Cancellation>,
) -> Result<(), String> {
    if cancellation.is_some_and(crate::cancellation::Cancellation::is_cancelled) {
        return Err("Model selection cancelled.".into());
    }
    let model_info = model_manager
        .get_model_info(&model_id)
        .ok_or_else(|| format!("Model not found: {}", model_id))?;

    if !model_is_available(&model_info) {
        return Err(format!("Model not downloaded: {}", model_id));
    }

    let load_model_id = model_id.clone();
    crate::managers::mutate_transcription_model(
        transcription_manager,
        crate::managers::TranscriptionModelMutation::Load(load_model_id),
        cancellation,
    )
    .await
    .map_err(|e| e.to_string())?;

    if cancellation.is_some_and(crate::cancellation::Cancellation::is_cancelled) {
        return Err("Model selection cancelled.".into());
    }
    crate::settings::update(&app_handle, |settings| {
        settings.selected_model = model_info.id.clone()
    });
    app_handle
        .emit("active-model-changed", model_id)
        .map_err(|e| e.to_string())?;

    Ok(())
}

fn apply_tts_platform_selection(settings: &mut AppSettings, model: &CatalogModelDescriptor) {
    let provider_id = &model.provider_id;
    let resolved_model_id = &model.id;
    let current = settings.tts_voice().cloned();
    let mut voice = crate::settings::default_tts_preset(settings, None);
    let next_profile = if tts_model_supports_voice_profile(model) {
        voice.voice_profile_id.clone()
    } else {
        None
    };
    let changed_target = voice.provider_id != *provider_id || voice.model_id != *resolved_model_id;
    voice.provider_id = provider_id.clone();
    voice.model_id = resolved_model_id.clone();
    if changed_target {
        voice.voice_id = None;
        voice.voice_label_snapshot = None;
    }
    if matches!(
        provider_id.as_str(),
        TTS_PROVIDER_SHERPA_PACK_ID | TTS_PROVIDER_QWEN3_NATIVE_ID
    ) {
        voice.voice_id = Some(resolved_model_id.clone());
        voice.voice_label_snapshot = Some(model.label.clone());
    }
    voice.voice_profile_id = next_profile;
    crate::settings::sanitize_tts_voice_tuning_for_target(
        &mut voice.tuning,
        provider_id,
        resolved_model_id,
    );
    if let Some(active) = settings.active_tts_preset_mut() {
        *active = voice;
    } else if current.as_ref() != Some(&voice) {
        settings.tts_voice_selection = crate::settings::TtsVoiceSelection::configured(voice);
    }
}

#[tauri::command]
#[specta::specta]
pub async fn set_tts_platform_selection(
    app_handle: AppHandle,
    provider_id: String,
    model_id: Option<String>,
) -> Result<crate::settings::TtsVoiceSnapshot, String> {
    if provider_uses_managed_speech_runtime(&provider_id)
        || crate::tts::provider_is_mlx_audio(&provider_id)
    {
        // Canonical admission precedes catalog I/O and the background queue.
        // The same owner spans validation, install, warm load and settings commit.
        let installation = Installation::for_selection(&provider_id, model_id.as_deref())?;
        let model_id = installation.model_id().to_string();
        let manager = Arc::clone(&app_handle.state::<Arc<TtsManager>>());
        let resolving_app = app_handle.clone();
        return manager
            .prepare_model_selection(
                installation,
                move || async move {
                    resolve_tts_platform_model(&resolving_app, provider_id, Some(model_id)).await
                },
                move |model| {
                    crate::settings::update(&app_handle, |settings| {
                        apply_tts_platform_selection(settings, &model);
                        settings.tts_voice_snapshot()
                    })
                },
            )
            .await;
    }
    run_background("set-tts-platform-selection", move || async move {
        let model = resolve_tts_platform_model(&app_handle, provider_id, model_id).await?;
        let tts_manager = app_handle.state::<Arc<TtsManager>>();
        if !model.installed && model.downloadable {
            tts_manager
                .install_model(Installation::begin(&model.provider_id, &model.id)?)
                .await?;
        }
        let _binary_preparation = tts_manager
            .prepare_binary_selection(&model.provider_id, &model.id)
            .await?;
        crate::settings::update(&app_handle, |settings| {
            apply_tts_platform_selection(settings, &model);
            settings.tts_voice_snapshot()
        })
    })
    .await
}

async fn resolve_tts_platform_model(
    app_handle: &AppHandle,
    provider_id: String,
    model_id: Option<String>,
) -> Result<CatalogModelDescriptor, String> {
    let settings = get_settings(app_handle);
    let catalog = build_domain_catalog(app_handle, &settings, ModelDomain::Tts).await;

    let provider = catalog
        .providers
        .iter()
        .find(|provider| provider.id == provider_id)
        .ok_or_else(|| format!("Unknown TTS provider '{}'", provider_id))?;

    if !provider.available {
        return Err(format!(
            "TTS provider '{}' is not available in this build",
            provider.label
        ));
    }

    let resolved_model_id = model_id.or_else(|| {
        catalog
            .models
            .iter()
            .find(|model| model.provider_id == provider_id)
            .map(|model| model.id.clone())
    });

    let Some(resolved_model_id) = resolved_model_id else {
        return Err(format!(
            "No selectable models are available for '{}'",
            provider.label
        ));
    };

    let model = catalog
        .models
        .iter()
        .find(|model| model.provider_id == provider_id && model.id == resolved_model_id)
        .ok_or_else(|| format!("Unknown TTS model '{}'", resolved_model_id))?;

    if !model.runnable && !model.downloadable {
        let issue = model
            .readiness_issues
            .first()
            .cloned()
            .unwrap_or_else(|| format!("TTS model '{}' is blocked.", model.label));
        return Err(issue);
    }

    Ok(model.clone())
}

#[tauri::command]
#[specta::specta]
pub async fn get_current_model(app_handle: AppHandle) -> Result<String, String> {
    let settings = get_settings(&app_handle);
    Ok(settings.selected_model)
}

#[tauri::command]
#[specta::specta]
pub async fn get_transcription_model_status(
    transcription_manager: State<'_, Arc<TranscriptionManager>>,
) -> Result<Option<String>, String> {
    Ok(transcription_manager.get_current_model())
}

#[tauri::command]
#[specta::specta]
pub async fn has_any_models_available(
    model_manager: State<'_, Arc<ModelManager>>,
) -> Result<bool, String> {
    let models = model_manager.get_available_models();
    Ok(models.iter().any(model_is_available))
}

#[tauri::command]
#[specta::specta]
pub async fn cancel_download(
    model_manager: State<'_, Arc<ModelManager>>,
    model_id: String,
) -> Result<(), String> {
    model_manager
        .cancel_download(&model_id)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn successful_tts_selection_changes_fresh_and_preset_configuration_without_stale_voice_ids() {
        let mut model: CatalogModelDescriptor = serde_json::from_value(serde_json::json!({
            "id":"kokoro-82m-v1.0","provider_id":"kokoro","domain":"tts",
            "source_kind":"builtin","label":"Kokoro","description":"","installed":true,
            "selected":false,"active":false,"runnable":true,"downloadable":true,
            "source_label":"Publisher","source_url":null,"license_label":null,"locale":null,
            "supported_languages":[],"readiness_status":"ready","readiness_issues":[],
            "runtime":{"id":"owned","label":"Owned","engine_family":"owned","auto_routed":true},
            "capabilities":{"downloadable":true,"loadable":true,"local_only":true,
                "supports_translation":false,"supports_streaming":false,"supports_voice_cloning":false,
                "supports_instruction_prompt":false,"supports_inline_tags":false},
            "delivery_support":{"expressiveness_mode":"unsupported","advanced_controls":[]}
        })).unwrap();
        for (preset, explicitly_active) in [(false, false), (true, true), (true, false)] {
            let mut settings = crate::settings::get_default_settings();
            settings.tts_voice_presets.clear();
            settings.tts_voice_selection = Default::default();
            settings.tts_voice_mut().unwrap().provider_id = "system_builtin".into();
            settings.tts_voice_mut().unwrap().model_id = "system-default".into();
            settings.tts_voice_mut().unwrap().voice_id = Some("old-system-voice".into());
            settings.tts_voice_mut().unwrap().voice_profile_id = Some("old-clone-profile".into());
            if preset {
                let voice = crate::settings::default_tts_preset(&settings, None);
                if explicitly_active {
                    settings.tts_voice_selection = crate::settings::TtsVoiceSelection::Preset {
                        preset_id: voice.id.clone(),
                    };
                }
                settings.tts_voice_presets.push(voice);
            }
            let prior = serde_json::to_value(&settings.tts_voice_presets).unwrap();
            apply_tts_platform_selection(&mut settings, &model);
            if !explicitly_active {
                assert!(settings.active_tts_preset_id().is_none());
                assert_eq!(
                    serde_json::to_value(&settings.tts_voice_presets).unwrap(),
                    prior
                );
            }
            assert_eq!(settings.tts_provider_id(), model.provider_id);
            assert_eq!(settings.tts_model_id(), Some(model.id.as_str()));
            assert!(settings.tts_voice_id().is_none());
            assert!(settings.tts_profile_id().is_none());
            assert_eq!(settings.tts_voice_presets.len(), usize::from(preset));
        }
        let mut settings = crate::settings::get_default_settings();
        model.provider_id = TTS_PROVIDER_SHERPA_PACK_ID.into();
        model.id = "tts-sherpa-en-us-amy-medium".into();
        apply_tts_platform_selection(&mut settings, &model);
        assert_eq!(settings.tts_voice_id(), Some(model.id.as_str()));
        assert_eq!(settings.tts_model_id(), Some(model.id.as_str()));
        assert!(settings.active_tts_preset().is_none());
    }

    fn empty_catalog() -> DomainCatalog {
        DomainCatalog {
            providers: vec![],
            models: vec![],
        }
    }

    #[test]
    fn installed_and_retryable_tts_clones_remain_selectable_without_a_ready_claim() {
        let mut model: CatalogModelDescriptor = serde_json::from_value(serde_json::json!({
            "id":"canonical-voice","provider_id":"canonical-provider","domain":"tts",
            "source_kind":"runtime","label":"Voice","description":"","installed":true,
            "selected":true,"active":false,"runnable":false,"downloadable":true,
            "source_label":"Publisher","source_url":null,"license_label":null,"locale":null,
            "supported_languages":[],"readiness_status":"installed","readiness_issues":[],
            "runtime":{"id":"owned","label":"Owned","engine_family":"owned","auto_routed":true},
            "capabilities":{"downloadable":true,"loadable":true,"local_only":true,
                "supports_translation":false,"supports_streaming":false,"supports_voice_cloning":true,
                "supports_instruction_prompt":false,"supports_inline_tags":false},
            "delivery_support":{"expressiveness_mode":"unsupported","advanced_controls":[]}
        })).unwrap();
        for state in [
            ModelReadinessState::Installed,
            ModelReadinessState::Preparing,
            ModelReadinessState::Failed,
        ] {
            model.readiness_status = Some(state);
            assert!(model.can_prepare_tts());
            assert!(tts_model_supports_voice_profile(&model));
            assert!(!model.runnable && !model.active);
        }
        for state in [ModelReadinessState::Missing, ModelReadinessState::Blocked] {
            model.readiness_status = Some(state);
            assert!(!model.can_prepare_tts());
            assert!(!tts_model_supports_voice_profile(&model));
        }
    }

    #[test]
    fn managed_llm_catalog_keeps_selection_but_only_platform_evidence_is_ready() {
        use crate::model_platform::ModelReadinessState as State;
        let mut settings = crate::settings::get_default_settings();
        settings.post_process_providers.retain(|p| {
            p.id == "openai" || p.id == crate::settings::APPLE_INTELLIGENCE_PROVIDER_ID
        });
        settings.post_process_provider_id = "openai".into();
        settings
            .post_process_models
            .insert("openai".into(), "configured-model".into());
        settings
            .post_process_api_key_status
            .insert("openai".into(), true);
        for (credential, privacy, expected) in [
            (true, false, State::Installed),
            (false, false, State::Blocked),
            (true, true, State::Blocked),
        ] {
            settings
                .post_process_api_key_status
                .insert("openai".into(), credential);
            settings.local_privacy_mode = privacy;
            let catalog = build_llm_catalog(&settings, true, |_| {
                panic!("Managed configuration must not prepare a local runtime")
            });
            let model = catalog
                .models
                .iter()
                .find(|m| m.provider_id == "openai")
                .unwrap();
            assert!(model.selected && model.installed && !model.active && !model.runnable);
            assert_eq!(model.readiness_status, Some(expected));
            let provider = catalog.providers.iter().find(|p| p.id == "openai").unwrap();
            assert_eq!(provider.available, expected == State::Installed);
            let apple = catalog
                .models
                .iter()
                .find(|m| m.provider_id == crate::settings::APPLE_INTELLIGENCE_PROVIDER_ID)
                .unwrap();
            assert!(apple.runnable && !apple.active && !apple.selected);
            assert_eq!(apple.readiness_status, Some(State::Ready));
        }
        settings.local_privacy_mode = false;
        settings
            .post_process_models
            .insert("openai".into(), "".into());
        let catalog = build_llm_catalog(&settings, false, |_| panic!("No owned local provider"));
        let model = catalog
            .models
            .iter()
            .find(|m| m.provider_id == "openai")
            .unwrap();
        assert!(model.selected && !model.installed && !model.runnable);
        assert_eq!(model.readiness_status, Some(State::Missing));
        let apple = catalog
            .models
            .iter()
            .find(|m| m.provider_id == crate::settings::APPLE_INTELLIGENCE_PROVIDER_ID)
            .unwrap();
        assert_eq!(apple.readiness_status, Some(State::Blocked));
    }

    #[test]
    fn local_llm_catalog_projects_preparation_instead_of_configuration() {
        use crate::model_platform::{ModelReadiness, ModelReadinessState as State};
        let mut settings = crate::settings::get_default_settings();
        settings.post_process_provider_id = crate::local_llm::PROVIDER_ID.into();
        settings
            .post_process_models
            .insert(crate::local_llm::PROVIDER_ID.into(), "a".into());
        for state in [
            State::Installed,
            State::Preparing,
            State::Ready,
            State::Failed,
            State::Missing,
        ] {
            let catalog = build_llm_catalog(&settings, false, |id| {
                assert_eq!(id, "a");
                (
                    state != State::Missing,
                    ModelReadiness {
                        state,
                        active: false,
                        issues: if state == State::Failed {
                            vec!["Cannot load model".into()]
                        } else {
                            vec![]
                        },
                    },
                )
            });
            let model = catalog
                .models
                .iter()
                .find(|m| m.provider_id == crate::local_llm::PROVIDER_ID)
                .unwrap();
            assert!(model.selected);
            assert_eq!(model.readiness_status, Some(state));
            assert_eq!(model.runnable, state == State::Ready);
            assert!(!model.active);
            assert_eq!(model.installed, state != State::Missing);
        }
    }

    #[tokio::test]
    async fn stt_catalog_never_initializes_unrelated_runtime_or_provider_sources() {
        let inventory = ModelManager::catalog();
        let count = inventory.len();
        let settings = crate::settings::get_default_settings();
        let result = dispatch_catalog(
            ModelDomain::Stt,
            || {
                build_stt_catalog(
                    inventory.into_values().collect(),
                    &settings,
                    |_, installed| crate::model_platform::ModelReadiness {
                        state: if installed {
                            ModelReadinessState::Installed
                        } else {
                            ModelReadinessState::Missing
                        },
                        issues: vec![],
                        active: false,
                    },
                )
            },
            || panic!("STT must not read LLM providers"),
            || async { panic!("STT must not prepare TTS or fetch its collection") },
        )
        .await;
        assert_eq!(result.models.len(), count);
    }

    #[tokio::test]
    async fn llm_catalog_is_independent_of_stt_and_tts_preparation() {
        let settings = crate::settings::get_default_settings();
        let expected =
            build_llm_catalog(&settings, false, crate::local_llm::cached_catalog_readiness);
        let result = dispatch_catalog(
            ModelDomain::Llm,
            || panic!("LLM must not inspect STT inventory"),
            || build_llm_catalog(&settings, false, crate::local_llm::cached_catalog_readiness),
            || async { panic!("LLM must not prepare TTS") },
        )
        .await;
        assert_eq!(
            serde_json::to_value(result).unwrap(),
            serde_json::to_value(expected).unwrap()
        );
    }

    #[tokio::test]
    async fn pending_tts_query_cannot_delay_an_independent_stt_query() {
        let (started, observed) = tokio::sync::oneshot::channel();
        let (release, wait) = tokio::sync::oneshot::channel();
        let tts = tokio::spawn(run_background("test-tts-catalog", move || async move {
            Ok(dispatch_catalog(
                ModelDomain::Tts,
                || panic!("TTS must not inspect STT"),
                || panic!("TTS must not read LLM providers"),
                || async move {
                    started.send(()).unwrap();
                    wait.await.unwrap();
                    empty_catalog()
                },
            )
            .await)
        }));
        observed.await.unwrap();
        let inventory: Vec<_> = ModelManager::catalog().into_values().collect();
        let count = inventory.len();
        let settings = crate::settings::get_default_settings();
        let started = Instant::now();
        let stt = tokio::time::timeout(
            Duration::from_secs(1),
            run_background("test-stt-catalog", move || async move {
                Ok(dispatch_catalog(
                    ModelDomain::Stt,
                    || {
                        build_stt_catalog(inventory, &settings, |_, installed| {
                            crate::model_platform::ModelReadiness {
                                state: if installed {
                                    ModelReadinessState::Installed
                                } else {
                                    ModelReadinessState::Missing
                                },
                                issues: vec![],
                                active: false,
                            }
                        })
                    },
                    || panic!("Unrelated LLM provider failure"),
                    || async { panic!("Unrelated TTS provider failure") },
                )
                .await)
            }),
        )
        .await
        .expect("STT must complete while the independent TTS query remains pending")
        .unwrap();
        println!(
            "DOMAIN_CATALOG_CONCURRENCY_JSON={}",
            serde_json::json!({
                "stt_rows": stt.models.len(), "elapsed_us": started.elapsed().as_micros(),
                "evidence": "native background workers and canonical metadata; TTS source deliberately suspended; no provider inference"
            })
        );
        assert_eq!(stt.models.len(), count);
        assert!(!tts.is_finished());
        release.send(()).unwrap();
        assert!(tts.await.unwrap().unwrap().models.is_empty());
    }

    #[test]
    fn stt_catalog_has_one_native_row_per_model_and_keeps_system_models() {
        let inventory = ModelManager::catalog();
        let catalog = build_stt_catalog(
            inventory.values().cloned().collect(),
            &crate::settings::get_default_settings(),
            |_, installed| crate::model_platform::ModelReadiness {
                state: if installed {
                    ModelReadinessState::Installed
                } else {
                    ModelReadinessState::Missing
                },
                issues: vec![],
                active: false,
            },
        );
        let ids: std::collections::HashSet<_> = catalog.models.iter().map(|m| &m.id).collect();
        assert_eq!(catalog.models.len(), inventory.len());
        assert_eq!(ids.len(), inventory.len());
        assert!(catalog.models.iter().all(|m| !m.id.starts_with("hf_stt::")));
        for model in inventory.values().filter(|m| {
            matches!(
                m.engine_type,
                EngineType::AppleSpeech | EngineType::AppleSpeechStreaming
            )
        }) {
            assert!(ids.contains(&model.id));
        }
        assert!(catalog.models.iter().all(|m| !m.runnable && !m.active));
    }

    #[test]
    fn stt_selection_readiness_and_foreground_activity_are_independent() {
        let mut inventory = ModelManager::catalog();
        let ids = ["small", "base", "tiny", "medium"];
        let models = ids
            .iter()
            .map(|id| {
                let mut model = inventory.remove(*id).unwrap();
                model.is_downloaded = true;
                model
            })
            .collect();
        let mut settings = crate::settings::get_default_settings();
        settings.selected_model = "small".into();
        let catalog = build_stt_catalog(models, &settings, |id, _| {
            let state = match id {
                "small" => ModelReadinessState::Preparing,
                "base" => ModelReadinessState::Ready,
                "tiny" => ModelReadinessState::Failed,
                _ => ModelReadinessState::Installed,
            };
            crate::model_platform::ModelReadiness {
                state,
                active: id == "base",
                issues: if id == "tiny" {
                    vec!["Worker could not load model".into()]
                } else {
                    vec![]
                },
            }
        });
        let row = |id: &str| catalog.models.iter().find(|m| m.id == id).unwrap();
        assert!(row("small").selected);
        assert!(!row("small").active && !row("small").runnable);
        assert_eq!(
            row("small").readiness_status,
            Some(ModelReadinessState::Preparing)
        );
        assert!(!row("base").selected);
        assert!(row("base").active && row("base").runnable);
        assert!(!row("tiny").runnable);
        assert_eq!(
            row("tiny").readiness_issues,
            ["Worker could not load model"]
        );
        assert_eq!(
            row("medium").readiness_status,
            Some(ModelReadinessState::Installed)
        );
        assert!(!row("medium").runnable);
    }

    #[test]
    fn every_stt_model_accepts_only_its_canonical_catalog_provider() {
        let inventory = ModelManager::catalog();
        for model in inventory.values() {
            let provider = stt_catalog_provider_id(model, stt_provider_meta(&model.engine_type).0);
            assert!(validate_stt_provider(model, provider).is_ok());
            assert!(validate_stt_provider(model, "stt_hf_verified").is_err());
        }
        let qwen = inventory.get("mlx-qwen3-asr").unwrap();
        assert!(validate_stt_provider(qwen, "stt_qwen").is_ok());
        assert!(validate_stt_provider(qwen, "stt_mlx_audio").is_err());
    }
}

#[tauri::command]
#[specta::specta]
pub async fn set_stt_platform_selection(
    app_handle: AppHandle,
    model_manager: State<'_, Arc<ModelManager>>,
    transcription_manager: State<'_, Arc<TranscriptionManager>>,
    provider_id: String,
    model_id: String,
) -> Result<(), String> {
    let model_manager = model_manager.inner().clone();
    let transcription_manager = transcription_manager.inner().clone();
    let scope = crate::cancellation::CancellationScope::default();
    let cancellation = scope.token();
    run_background("set-stt-platform-selection", move || async move {
        set_stt_platform_selection_impl(
            app_handle,
            model_manager,
            transcription_manager,
            provider_id,
            model_id,
            Some(&cancellation),
        )
        .await
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn is_model_loading(
    transcription_manager: State<'_, Arc<TranscriptionManager>>,
) -> Result<bool, String> {
    let current_model = transcription_manager.get_current_model();
    Ok(current_model.is_none())
}

#[tauri::command]
#[specta::specta]
pub async fn has_any_models_or_downloads(
    model_manager: State<'_, Arc<ModelManager>>,
) -> Result<bool, String> {
    let models = model_manager.get_available_models();
    Ok(models.iter().any(model_is_available))
}
