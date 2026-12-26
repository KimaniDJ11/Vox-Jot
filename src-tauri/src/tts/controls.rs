//! Native control declarations. Canonical model definitions select an explicit
//! policy; UI labels and provider-name substrings never add capabilities.
use super::catalog::{
    ManagedRuntimeModelDefinition, Qwen3PackFeatures, RuntimeListenModelCatalogEntry,
    RuntimeStyleControl,
};
use crate::model_platform::{
    TtsAdvancedControlDescriptor, TtsAdvancedControlKind, TtsControlDefaultValue, TtsControlGroup,
    TtsDeliverySupport, TtsExpressivenessMode,
};
use crate::settings::{
    TTS_PROVIDER_LFM_AUDIO_GGUF_ID, TTS_PROVIDER_LOCAL_SIDECAR_API_ID, TTS_PROVIDER_SHERPA_PACK_ID,
    TTS_PROVIDER_SYSTEM_BUILTIN_ID, TTS_PROVIDER_VIBEVOICE_ID,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ControlProfile {
    VibeVoice,
    None,
    Kokoro,
    Tempo,
    TemperatureTopP,
    MlxChatterbox,
    MlxAutoregressive,
    MlxSampler,
    MlxMing,
    Temperature,
    VoxCpm,
    ChatterboxTurbo,
    ChatterboxMultilingual,
    Chatterbox,
    Xtts,
    Supertonic,
    Openvoice,
}

impl ControlProfile {
    /// Cached during model preparation, never discovered on the synthesis path.
    pub(super) fn supports_exaggeration(self) -> bool {
        matches!(
            self,
            Self::MlxChatterbox | Self::Chatterbox | Self::ChatterboxMultilingual
        )
    }
}

pub(super) struct Controls;
impl Controls {
    fn map_runtime_style_control(
        control: &RuntimeStyleControl,
    ) -> Option<TtsAdvancedControlDescriptor> {
        let kind = match control.kind.trim().to_ascii_lowercase().as_str() {
            "slider" => TtsAdvancedControlKind::Slider,
            "toggle" => TtsAdvancedControlKind::Toggle,
            "select" => TtsAdvancedControlKind::Select,
            "text" => TtsAdvancedControlKind::Text,
            _ => return None,
        };

        Some(TtsAdvancedControlDescriptor {
            id: control.id.clone(),
            group: Self::runtime_control_group(control.group.as_deref(), control.id.as_str()),
            label: control.label.clone(),
            description: control.description.clone(),
            kind,
            min: control.min,
            max: control.max,
            step: control.step,
            unit: control.unit.clone(),
            options: control
                .options
                .clone()
                .unwrap_or_default()
                .into_iter()
                .map(|option| crate::model_platform::TtsAdvancedControlOption {
                    value: option.value,
                    label: option.label,
                })
                .collect(),
            default_value: control.default_value.map(TtsControlDefaultValue::Number),
        })
    }

    fn instruction_prompt_control(description: &str) -> TtsAdvancedControlDescriptor {
        TtsAdvancedControlDescriptor {
            id: "style_instructions".to_string(),
            group: TtsControlGroup::Steering,
            label: "Style Instructions".to_string(),
            description: Some(description.to_string()),
            kind: TtsAdvancedControlKind::Text,
            min: None,
            max: None,
            step: None,
            unit: None,
            options: Vec::new(),
            default_value: None,
        }
    }

    fn slider_advanced_control(
        id: &str,
        group: TtsControlGroup,
        label: &str,
        description: &str,
        min: f64,
        max: f64,
        step: f64,
        default_value: f64,
        unit: Option<&str>,
    ) -> TtsAdvancedControlDescriptor {
        TtsAdvancedControlDescriptor {
            id: id.to_string(),
            group,
            label: label.to_string(),
            description: Some(description.to_string()),
            kind: TtsAdvancedControlKind::Slider,
            min: Some(min),
            max: Some(max),
            step: Some(step),
            unit: unit.map(str::to_string),
            options: Vec::new(),
            default_value: Some(TtsControlDefaultValue::Number(default_value)),
        }
    }

    fn tempo_advanced_control(description: &str) -> TtsAdvancedControlDescriptor {
        Self::slider_advanced_control(
            "tempo_rate",
            TtsControlGroup::Tempo,
            "Tempo",
            description,
            0.5,
            2.0,
            0.05,
            1.0,
            Some("x"),
        )
    }

    fn randomness_advanced_control(
        default_value: f64,
        minimum: f64,
    ) -> TtsAdvancedControlDescriptor {
        Self::slider_advanced_control(
            "randomness",
            TtsControlGroup::Sampler,
            "Temperature",
            "Controls sampling variation during audio generation.",
            minimum,
            1.0,
            0.05,
            default_value,
            None,
        )
    }

    fn repetition_penalty_advanced_control(default_value: f64) -> TtsAdvancedControlDescriptor {
        Self::slider_advanced_control(
            "repetition_penalty",
            TtsControlGroup::Guidance,
            "Repetition Penalty",
            "Discourages repeated words or token loops in longer reads.",
            1.0,
            3.0,
            0.1,
            default_value,
            None,
        )
    }

    fn top_p_advanced_control(default_value: f64) -> TtsAdvancedControlDescriptor {
        Self::slider_advanced_control(
            "top_p",
            TtsControlGroup::Sampler,
            "Top P",
            "Keeps sampling inside the most likely token mass.",
            0.5,
            1.0,
            0.05,
            default_value,
            None,
        )
    }

    fn top_k_advanced_control(default_value: f64) -> TtsAdvancedControlDescriptor {
        Self::slider_advanced_control(
            "top_k",
            TtsControlGroup::Sampler,
            "Top K",
            "Caps how many candidate audio tokens can be sampled.",
            1.0,
            100.0,
            1.0,
            default_value,
            None,
        )
    }

    fn min_p_advanced_control(default_value: f64) -> TtsAdvancedControlDescriptor {
        Self::slider_advanced_control(
            "min_p",
            TtsControlGroup::Sampler,
            "Min P",
            "Filters very unlikely audio tokens while keeping expressive options open.",
            0.0,
            1.0,
            0.01,
            default_value,
            None,
        )
    }

    fn profile_controls(profile: ControlProfile) -> Vec<TtsAdvancedControlDescriptor> {
        match profile {
            ControlProfile::VibeVoice => vec![Self::slider_advanced_control(
                "cfg_weight",
                TtsControlGroup::Guidance,
                "Guidance",
                "Controls VibeVoice classifier-free guidance strength.",
                0.0,
                5.0,
                0.1,
                1.3,
                None,
            )],
            ControlProfile::Kokoro => vec![Self::tempo_advanced_control(
                "Adjusts Kokoro delivery speed for this preset.",
            )],
            ControlProfile::Tempo => vec![Self::tempo_advanced_control("Adjusts this model's delivery speed.")],
            ControlProfile::TemperatureTopP => vec![Self::randomness_advanced_control(0.7, 0.0), Self::top_p_advanced_control(0.8)],
            ControlProfile::MlxChatterbox => vec![
                Self::tempo_advanced_control(
                    "Adjusts MLX Chatterbox delivery speed when supported by the model.",
                ),
                Self::randomness_advanced_control(0.7, 0.0),
                Self::slider_advanced_control(
                    "cfg_weight",
                    TtsControlGroup::Guidance,
                    "Guidance",
                    "Controls how strongly Chatterbox follows its conditioning signal.",
                    0.0,
                    1.0,
                    0.05,
                    0.5,
                    None,
                ),
                Self::slider_advanced_control(
                    "exaggeration",
                    TtsControlGroup::Style,
                    "Exaggeration",
                    "Pushes Chatterbox toward a more pronounced style.",
                    0.25,
                    2.0,
                    0.05,
                    0.5,
                    None,
                ),
                Self::repetition_penalty_advanced_control(1.2),
                Self::top_p_advanced_control(0.95),
                Self::min_p_advanced_control(0.05),
            ],
            ControlProfile::MlxAutoregressive => vec![
                Self::tempo_advanced_control(
                    "Adjusts delivery speed when supported by this MLX model.",
                ),
                Self::randomness_advanced_control(0.7, 0.0),
                Self::repetition_penalty_advanced_control(1.2),
                Self::top_p_advanced_control(0.8),
                Self::top_k_advanced_control(50.0),
            ],
            ControlProfile::MlxSampler => vec![
                Self::randomness_advanced_control(0.7, 0.0),
                Self::top_p_advanced_control(0.8),
                Self::top_k_advanced_control(50.0),
            ],
            ControlProfile::MlxMing => vec![Self::tempo_advanced_control("Adjusts Ming Omni delivery speed."), Self::randomness_advanced_control(0.7, 0.0)],
            ControlProfile::Temperature => vec![Self::randomness_advanced_control(0.7, 0.0)],
            ControlProfile::None => Vec::new(),
            ControlProfile::VoxCpm => vec![Self::slider_advanced_control(
                "cfg_weight",
                TtsControlGroup::Guidance,
                "Guidance",
                "Controls VoxCPM2 conditioning strength.",
                0.0,
                5.0,
                0.1,
                2.0,
                None,
            )],
            ControlProfile::ChatterboxTurbo => vec![
                Self::randomness_advanced_control(0.8, 0.1),
                Self::repetition_penalty_advanced_control(1.2),
                Self::top_p_advanced_control(0.95),
                Self::slider_advanced_control(
                    "top_k",
                    TtsControlGroup::Sampler,
                    "Top K",
                    "Caps how many candidate speech tokens can be sampled.",
                    1.0,
                    1000.0,
                    1.0,
                    1000.0,
                    None,
                ),
            ],
            ControlProfile::ChatterboxMultilingual => vec![
                Self::slider_advanced_control(
                    "guidance",
                    TtsControlGroup::Guidance,
                    "Guidance",
                    "Controls how strongly Chatterbox follows its conditioning signal.",
                    0.0,
                    1.0,
                    0.05,
                    0.5,
                    None,
                ),
                Self::randomness_advanced_control(0.8, 0.0),
                Self::slider_advanced_control(
                    "exaggeration",
                    TtsControlGroup::Style,
                    "Exaggeration",
                    "Pushes Chatterbox toward a more pronounced style.",
                    0.25,
                    2.0,
                    0.05,
                    0.5,
                    None,
                ),
                Self::repetition_penalty_advanced_control(2.0),
                Self::top_p_advanced_control(1.0),
                Self::min_p_advanced_control(0.05),
            ],
            ControlProfile::Chatterbox => vec![
                Self::slider_advanced_control(
                    "guidance",
                    TtsControlGroup::Guidance,
                    "Guidance",
                    "Controls how strongly Chatterbox follows its conditioning signal.",
                    0.0,
                    1.0,
                    0.05,
                    0.5,
                    None,
                ),
                Self::randomness_advanced_control(0.8, 0.0),
                Self::slider_advanced_control(
                    "exaggeration",
                    TtsControlGroup::Style,
                    "Exaggeration",
                    "Pushes Chatterbox toward a more pronounced style.",
                    0.25,
                    2.0,
                    0.05,
                    0.5,
                    None,
                ),
                Self::repetition_penalty_advanced_control(1.2),
                Self::top_p_advanced_control(0.95),
                Self::min_p_advanced_control(0.05),
            ],
            ControlProfile::Xtts => vec![
                Self::tempo_advanced_control("Adjusts XTTS delivery speed."),
                Self::randomness_advanced_control(0.65, 0.0),
                Self::repetition_penalty_advanced_control(2.0),
                Self::top_p_advanced_control(0.8),
                Self::top_k_advanced_control(50.0),
            ],
            ControlProfile::Supertonic => vec![
                Self::slider_advanced_control(
                    "tempo_rate",
                    TtsControlGroup::Tempo,
                    "Tempo",
                    "Adjusts Supertonic speech speed.",
                    0.7,
                    2.0,
                    0.05,
                    1.05,
                    Some("x"),
                ),
                Self::slider_advanced_control(
                    "quality_steps",
                    TtsControlGroup::Sampler,
                    "Quality Steps",
                    "Sets Supertonic denoising steps; higher can improve quality at the cost of latency.",
                    1.0,
                    12.0,
                    1.0,
                    5.0,
                    None,
                ),
            ],
            ControlProfile::Openvoice => vec![
                Self::tempo_advanced_control(
                    "Speeds OpenVoice up or down for a tighter delivery fit.",
                ),
                Self::slider_advanced_control(
                    "sdp_ratio",
                    TtsControlGroup::Style,
                    "SDP Ratio",
                    "Balances deterministic and stochastic duration prediction.",
                    0.0,
                    1.0,
                    0.05,
                    0.2,
                    None,
                ),
                Self::slider_advanced_control(
                    "noise_scale",
                    TtsControlGroup::Sampler,
                    "Noise Scale",
                    "Controls base voice acoustic variation before tone conversion.",
                    0.0,
                    1.0,
                    0.05,
                    0.6,
                    None,
                ),
                Self::slider_advanced_control(
                    "noise_scale_w",
                    TtsControlGroup::Sampler,
                    "Duration Noise",
                    "Controls stochastic duration variation in the base voice.",
                    0.0,
                    1.0,
                    0.05,
                    0.8,
                    None,
                ),
                Self::slider_advanced_control(
                    "tau",
                    TtsControlGroup::Style,
                    "Tone Blend",
                    "Adjusts tone-color conversion strength for cloned voices.",
                    0.0,
                    1.0,
                    0.05,
                    0.3,
                    None,
                ),
            ],
        }
    }

    pub(super) fn builtin_delivery_support(provider_id: &str) -> TtsDeliverySupport {
        let expressiveness_mode = if provider_id == TTS_PROVIDER_LOCAL_SIDECAR_API_ID {
            TtsExpressivenessMode::Native
        } else {
            TtsExpressivenessMode::Unsupported
        };

        let advanced_controls = match provider_id {
            TTS_PROVIDER_SYSTEM_BUILTIN_ID => vec![Self::tempo_advanced_control(
                "Adjusts the operating system voice speaking rate.",
            )],
            TTS_PROVIDER_SHERPA_PACK_ID => vec![Self::tempo_advanced_control(
                "Adjusts Sherpa VITS length scale for faster or slower delivery.",
            )],
            TTS_PROVIDER_LOCAL_SIDECAR_API_ID => vec![
                Self::tempo_advanced_control(
                    "Sends a speed hint to compatible local speech APIs.",
                ),
                TtsAdvancedControlDescriptor {
                    id: "style_instructions".to_string(),
                    group: TtsControlGroup::Steering,
                    label: "Style Instructions".to_string(),
                    description: Some(
                        "Optional sidecar-specific instructions passed through with speech generation."
                            .to_string(),
                    ),
                    kind: TtsAdvancedControlKind::Text,
                    min: None,
                    max: None,
                    step: None,
                    unit: None,
                    options: Vec::new(),
                    default_value: None,
                },
            ],
            TTS_PROVIDER_VIBEVOICE_ID => Self::profile_controls(ControlProfile::VibeVoice),
            TTS_PROVIDER_LFM_AUDIO_GGUF_ID => Vec::new(),
            _ => Vec::new(),
        };

        TtsDeliverySupport {
            expressiveness_mode,
            advanced_controls,
        }
    }

    fn runtime_control_group(raw_group: Option<&str>, control_id: &str) -> TtsControlGroup {
        match raw_group
            .unwrap_or(control_id)
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "identity" => TtsControlGroup::Identity,
            "tempo" => TtsControlGroup::Tempo,
            "style" => TtsControlGroup::Style,
            "sampler" => TtsControlGroup::Sampler,
            "steering" => TtsControlGroup::Steering,
            "tempo_rate" | "speed" => TtsControlGroup::Tempo,
            "expressiveness" | "exaggeration" => TtsControlGroup::Style,
            "randomness" | "temperature" | "top_p" | "top_k" | "min_p" | "noise_scale"
            | "noise_scale_w" => TtsControlGroup::Sampler,
            "guidance" | "cfg_weight" | "stability" | "repetition_penalty" | "sdp_ratio"
            | "tau" => TtsControlGroup::Guidance,
            "style_instructions" => TtsControlGroup::Steering,
            _ => TtsControlGroup::Style,
        }
    }

    fn declared_delivery(
        mut controls: Vec<TtsAdvancedControlDescriptor>,
        instructions: bool,
    ) -> TtsDeliverySupport {
        if instructions
            && !controls
                .iter()
                .any(|control| control.id == "style_instructions")
        {
            controls.push(Self::instruction_prompt_control(
                "Optional provider-specific speaking instructions passed through to the runtime.",
            ));
        }
        TtsDeliverySupport {
            expressiveness_mode: if controls
                .iter()
                .any(|control| control.id == "expressiveness")
            {
                TtsExpressivenessMode::Native
            } else {
                TtsExpressivenessMode::Unsupported
            },
            advanced_controls: controls,
        }
    }

    pub(super) fn runtime_delivery_support(
        model: &RuntimeListenModelCatalogEntry,
    ) -> TtsDeliverySupport {
        if let Some(definition) = super::catalog::mlx_audio_tts_model_definition(&model.id)
            .filter(|definition| definition.provider_id == model.provider_id)
        {
            return Self::declared_delivery(
                Self::profile_controls(definition.control_profile),
                definition.supports_instruction_prompt,
            );
        }
        if let Some(definition) = super::catalog::MANAGED_RUNTIME_MODEL_DEFINITIONS
            .iter()
            .find(|definition| {
                definition.model_id == model.id && definition.provider_id == model.provider_id
            })
        {
            return Self::managed_runtime_definition_delivery_support(definition);
        }
        // Unknown runtimes must describe their own controls explicitly. Names,
        // labels and model fragments cannot inherit a canonical policy.
        Self::declared_delivery(
            model
                .style_controls
                .iter()
                .filter_map(Self::map_runtime_style_control)
                .collect(),
            model.capabilities.supports_instruction_prompt,
        )
    }

    pub(super) fn managed_runtime_definition_delivery_support(
        definition: &ManagedRuntimeModelDefinition,
    ) -> TtsDeliverySupport {
        Self::declared_delivery(
            Self::profile_controls(definition.control_profile),
            definition.supports_instruction_prompt,
        )
    }

    pub(super) fn qwen3_delivery_support(features: Qwen3PackFeatures) -> TtsDeliverySupport {
        TtsDeliverySupport {
            expressiveness_mode: TtsExpressivenessMode::Unsupported,
            advanced_controls: if features.supports_instruction_prompt {
                vec![Self::instruction_prompt_control(
                    "Optional Qwen3 style instruction for 1.7B CustomVoice voices.",
                )]
            } else {
                Vec::new()
            },
        }
    }
}

/// Generated test evidence only. Production descriptors use these same policies.
pub(crate) fn contract_fixture() -> serde_json::Value {
    use super::catalog::{
        MANAGED_RUNTIME_MODEL_DEFINITIONS, MLX_AUDIO_TTS_MODEL_DEFINITIONS, PACK_DEFINITIONS,
    };
    use crate::settings::*;
    let mut models = Vec::new();
    for definition in MANAGED_RUNTIME_MODEL_DEFINITIONS.iter() {
        models.push(
            serde_json::json!({"provider_id":definition.provider_id,"id":definition.model_id,
            "delivery_support":Controls::managed_runtime_definition_delivery_support(definition)}),
        );
    }
    for definition in MLX_AUDIO_TTS_MODEL_DEFINITIONS {
        models.push(serde_json::json!({"provider_id":definition.provider_id,"id":definition.model_id,
            "delivery_support":Controls::declared_delivery(Controls::profile_controls(definition.control_profile), definition.supports_instruction_prompt)}));
    }
    for (provider, id) in [
        (TTS_PROVIDER_SYSTEM_BUILTIN_ID, TTS_MODEL_SYSTEM_DEFAULT_ID),
        (
            TTS_PROVIDER_LOCAL_SIDECAR_API_ID,
            TTS_MODEL_LOCAL_SIDECAR_DEFAULT_ID,
        ),
        (
            TTS_PROVIDER_LFM_AUDIO_GGUF_ID,
            TTS_MODEL_LFM_AUDIO_GGUF_DEFAULT_ID,
        ),
    ] {
        models.push(serde_json::json!({"provider_id":provider,"id":id,"delivery_support":Controls::builtin_delivery_support(provider)}));
    }
    for definition in PACK_DEFINITIONS {
        models.push(
            serde_json::json!({"provider_id":TTS_PROVIDER_SHERPA_PACK_ID,"id":definition.id,
            "delivery_support":Controls::builtin_delivery_support(TTS_PROVIDER_SHERPA_PACK_ID)}),
        );
    }
    let tuning = TtsVoiceTuningSettings {
        tempo_rate: 1.2,
        expressiveness: 0.5,
        exaggeration: 1.15,
        randomness: 0.4,
        guidance: 0.5,
        stability: 0.5,
        repetition_penalty: 1.3,
        style_instructions: Some("Calm".into()),
        advanced_overrides: std::collections::HashMap::from([
            ("top_p".into(), TtsStyleControlValue::Number(0.9)),
            ("top_k".into(), TtsStyleControlValue::Number(30.0)),
            ("exaggeration".into(), TtsStyleControlValue::Number(0.1)),
        ]),
    };
    serde_json::json!({"models":models,"mlx_example":super::runtime::mlx_audio_generation_options(
        "A synthetic control test.","en",true,true,Some("test-voice"),&tuning,None)})
}

#[cfg(test)]
mod tests;
