use crate::external_model_storage::ModelStorageLocation;
use serde::{Deserialize, Serialize};
use specta::Type;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ModelDomain {
    Stt,
    Tts,
    Llm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum CatalogSourceKind {
    Builtin,
    Runtime,
}

/// Installed assets and a prepared execution lease are distinct facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ModelReadinessState {
    Missing,
    Installed,
    Preparing,
    Ready,
    Blocked,
    Failed,
}

impl ModelReadinessState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Installed => "installed",
            Self::Preparing => "preparing",
            Self::Ready => "ready",
            Self::Blocked => "blocked",
            Self::Failed => "failed",
        }
    }

    /// Normalize the negotiated external catalog's vocabulary at its boundary.
    /// Unknown statuses cannot advertise execution readiness.
    pub(crate) fn from_runtime(status: &str) -> Self {
        match status {
            "missing" => Self::Missing,
            "installed" | "downloaded" => Self::Installed,
            "preparing" => Self::Preparing,
            "ready" => Self::Ready,
            "failed" => Self::Failed,
            _ => Self::Blocked,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ModelReadiness {
    pub state: ModelReadinessState,
    pub issues: Vec<String>,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CapabilityFlags {
    pub downloadable: bool,
    pub loadable: bool,
    pub local_only: bool,
    pub supports_translation: bool,
    pub supports_streaming: bool,
    pub supports_voice_cloning: bool,
    pub supports_instruction_prompt: bool,
    pub supports_inline_tags: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum TtsExpressivenessMode {
    Native,
    Mapped,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum TtsAdvancedControlKind {
    Slider,
    Toggle,
    Select,
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum TtsControlGroup {
    Identity,
    Tempo,
    Style,
    Sampler,
    Guidance,
    Steering,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct TtsAdvancedControlOption {
    pub value: String,
    pub label: String,
}

/// UI metadata retains decimal precision independently of float32 inference
/// settings. Binary float32 step values misalign native HTML range keyboards.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum TtsControlDefaultValue {
    Number(f64),
    Boolean(bool),
    Text(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct TtsAdvancedControlDescriptor {
    pub id: String,
    pub group: TtsControlGroup,
    pub label: String,
    pub description: Option<String>,
    pub kind: TtsAdvancedControlKind,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    pub unit: Option<String>,
    pub options: Vec<TtsAdvancedControlOption>,
    pub default_value: Option<TtsControlDefaultValue>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct TtsDeliverySupport {
    pub expressiveness_mode: TtsExpressivenessMode,
    pub advanced_controls: Vec<TtsAdvancedControlDescriptor>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct RuntimeRequirement {
    pub id: String,
    pub label: String,
    pub engine_family: String,
    pub auto_routed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ProviderDescriptor {
    pub id: String,
    pub domain: ModelDomain,
    pub source_kind: CatalogSourceKind,
    pub label: String,
    pub description: String,
    pub source_label: String,
    pub source_url: Option<String>,
    pub runtime: RuntimeRequirement,
    pub available: bool,
    pub local_only: bool,
    pub license_label: Option<String>,
    pub capabilities: CapabilityFlags,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CatalogModelDescriptor {
    pub id: String,
    pub provider_id: String,
    pub domain: ModelDomain,
    pub source_kind: CatalogSourceKind,
    pub label: String,
    pub description: String,
    pub installed: bool,
    pub selected: bool,
    pub active: bool,
    pub runnable: bool,
    pub downloadable: bool,
    pub source_label: String,
    pub source_url: Option<String>,
    pub runtime: RuntimeRequirement,
    pub license_label: Option<String>,
    pub locale: Option<String>,
    pub supported_languages: Vec<String>,
    pub readiness_status: Option<ModelReadinessState>,
    pub readiness_issues: Vec<String>,
    pub capabilities: CapabilityFlags,
    pub delivery_support: TtsDeliverySupport,
    #[serde(default)]
    pub storage_location: Option<ModelStorageLocation>,
}

impl CatalogModelDescriptor {
    /// Execution readiness does not gate the app-managed prepare/retry action.
    pub(crate) fn can_prepare_tts(&self) -> bool {
        self.domain == ModelDomain::Tts
            && !matches!(
                self.readiness_status,
                Some(ModelReadinessState::Blocked | ModelReadinessState::Missing)
            )
            && (!self.downloadable || self.installed)
            && (self.runnable
                || (self.installed
                    && self.capabilities.loadable
                    && matches!(
                        self.readiness_status,
                        Some(
                            ModelReadinessState::Installed
                                | ModelReadinessState::Preparing
                                | ModelReadinessState::Failed
                        )
                    )))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DomainCatalog {
    pub providers: Vec<ProviderDescriptor>,
    pub models: Vec<CatalogModelDescriptor>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ModelPlatformSelectionState {
    pub selected_stt_provider_id: Option<String>,
    pub selected_stt_model_id: Option<String>,
    pub selected_llm_provider_id: Option<String>,
    pub selected_llm_model_id: Option<String>,
    pub selected_tts_provider_id: Option<String>,
    pub selected_tts_model_id: Option<String>,
    pub selected_tts_voice_id: Option<String>,
    pub selected_tts_profile_id: Option<String>,
    pub active_tts_provider_id: Option<String>,
    pub active_tts_model_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ModelPlatformOverview {
    pub stt: DomainCatalog,
    pub llm: DomainCatalog,
    pub tts: DomainCatalog,
    pub selection: ModelPlatformSelectionState,
}

#[cfg(test)]
mod readiness_tests {
    use super::*;

    #[test]
    fn readiness_wire_contract_is_exhaustive_and_normalizes_only_at_runtime_boundary() {
        for (state, wire) in [
            (ModelReadinessState::Missing, "missing"),
            (ModelReadinessState::Installed, "installed"),
            (ModelReadinessState::Preparing, "preparing"),
            (ModelReadinessState::Ready, "ready"),
            (ModelReadinessState::Blocked, "blocked"),
            (ModelReadinessState::Failed, "failed"),
        ] {
            let json = serde_json::to_value(state).unwrap();
            assert_eq!(json, wire);
            assert_eq!(
                serde_json::from_value::<ModelReadinessState>(json).unwrap(),
                state
            );
            assert_eq!(ModelReadinessState::from_runtime(wire), state);
            assert_eq!(state.as_str(), wire);
        }
        assert_eq!(
            ModelReadinessState::from_runtime("downloaded"),
            ModelReadinessState::Installed
        );
        assert_eq!(
            ModelReadinessState::from_runtime("future-unknown-state"),
            ModelReadinessState::Blocked
        );
        assert!(serde_json::from_str::<ModelReadinessState>("\"downloaded\"").is_err());
    }
}
