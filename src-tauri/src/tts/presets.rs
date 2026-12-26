//! Preset value normalization and atomic catalog-voice materialization.
//! Preparation is pure metadata. The existing settings transaction owns commit.
use crate::settings::{
    normalize_optional_string, sanitize_tts_voice_tuning_for_target, AppSettings, TtsVoicePreset,
    TtsVoicePresetInput, TtsVoiceTuningSettings, TTS_MODEL_LOCAL_SIDECAR_DEFAULT_ID,
    TTS_MODEL_SYSTEM_DEFAULT_ID, TTS_PROVIDER_LOCAL_SIDECAR_API_ID, TTS_PROVIDER_SYSTEM_BUILTIN_ID,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

fn sanitize_tuning(tuning: &mut TtsVoiceTuningSettings, provider_id: &str, model_id: &str) {
    tuning.tempo_rate = tuning.tempo_rate.clamp(0.5, 2.0);
    tuning.expressiveness = tuning.expressiveness.clamp(0.0, 1.0);
    tuning.exaggeration = tuning.exaggeration.clamp(0.0, 2.0);
    tuning.randomness = tuning.randomness.clamp(0.0, 1.0);
    tuning.guidance = tuning.guidance.clamp(0.0, 1.0);
    tuning.stability = tuning.stability.clamp(0.0, 1.0);
    let _ = sanitize_tts_voice_tuning_for_target(tuning, provider_id, model_id);
    tuning.style_instructions = normalize_optional_string(tuning.style_instructions.clone());
}

fn fallback_preset_label(input: &TtsVoicePresetInput) -> String {
    if let Some(label) = input
        .label
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        return label.trim().to_string();
    }
    if let Some(snapshot) = input
        .voice_label_snapshot
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        return snapshot.trim().to_string();
    }
    if input
        .voice_profile_id
        .as_deref()
        .is_some_and(|value| !value.trim().is_empty())
    {
        return "Cloned Voice".to_string();
    }
    if let Some(voice_id) = input
        .voice_id
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        return voice_id.to_string();
    }
    if !input.model_id.trim().is_empty() {
        return input.model_id.trim().to_string();
    }
    "Voice Preset".to_string()
}

pub(crate) fn preset_from_input(
    input: TtsVoicePresetInput,
    preset_id: Option<String>,
) -> Result<TtsVoicePreset, String> {
    if input.provider_id.trim().is_empty() {
        return Err("A TTS provider is required for voice presets.".to_string());
    }
    if input.model_id.trim().is_empty() {
        return Err("A TTS model is required for voice presets.".to_string());
    }

    let label = fallback_preset_label(&input);
    let provider_id = input.provider_id.trim().to_string();
    let model_id = input.model_id.trim().to_string();
    let mut tuning = input.tuning;
    sanitize_tuning(&mut tuning, &provider_id, &model_id);

    Ok(TtsVoicePreset {
        id: preset_id.unwrap_or_else(|| format!("tts-preset-{}", Uuid::new_v4())),
        label,
        provider_id,
        model_id,
        voice_id: normalize_optional_string(input.voice_id),
        voice_profile_id: normalize_optional_string(input.voice_profile_id),
        voice_label_snapshot: normalize_optional_string(input.voice_label_snapshot),
        locale_snapshot: normalize_optional_string(input.locale_snapshot),
        tuning,
    })
}

/// Display snapshots name a catalog choice; they grant no readiness or controls.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct TtsCatalogVoiceSelection {
    pub provider_id: String,
    pub model_id: String,
    #[serde(default)]
    pub voice_id: Option<String>,
    #[serde(default)]
    pub model_label_snapshot: Option<String>,
    #[serde(default)]
    pub voice_label_snapshot: Option<String>,
    #[serde(default)]
    pub locale_snapshot: Option<String>,
}

pub(crate) struct PreparedCatalogVoice(TtsVoicePreset);
impl PreparedCatalogVoice {
    pub(crate) fn new(selection: TtsCatalogVoiceSelection) -> Result<Self, String> {
        let provider = selection.provider_id.trim();
        let model = selection.model_id.trim();
        let builtin = (provider == TTS_PROVIDER_SYSTEM_BUILTIN_ID
            && model == TTS_MODEL_SYSTEM_DEFAULT_ID)
            || (provider == TTS_PROVIDER_LOCAL_SIDECAR_API_ID
                && model == TTS_MODEL_LOCAL_SIDECAR_DEFAULT_ID);
        if !builtin {
            super::catalog::install_definition(provider, model)?;
        }
        let voice_id = normalize_optional_string(selection.voice_id);
        let model_label = normalize_optional_string(selection.model_label_snapshot)
            .unwrap_or_else(|| model.to_string());
        let voice_label = normalize_optional_string(selection.voice_label_snapshot)
            .or_else(|| voice_id.clone())
            .unwrap_or_else(|| model_label.clone());
        let label = if voice_id.is_none() {
            model_label
        } else if provider == TTS_PROVIDER_SYSTEM_BUILTIN_ID {
            voice_label.clone()
        } else {
            format!("{model_label} - {voice_label}")
        };
        let preset = preset_from_input(
            TtsVoicePresetInput {
                label: Some(label),
                provider_id: provider.into(),
                model_id: model.into(),
                voice_id,
                voice_profile_id: None,
                voice_label_snapshot: Some(voice_label),
                locale_snapshot: selection.locale_snapshot,
                tuning: TtsVoiceTuningSettings::default(),
            },
            Some(String::new()),
        )?;
        Ok(Self(preset))
    }

    /// Call only inside the serialized settings transaction. Reusing a voice is
    /// idempotent and never changes a saved preset or the explicit default.
    pub(crate) fn commit(mut self, settings: &mut AppSettings) -> TtsVoicePreset {
        if let Some(existing) = settings.tts_voice_presets.iter().find(|existing| {
            if existing.provider_id != self.0.provider_id
                || existing.model_id != self.0.model_id
                || existing.voice_id != self.0.voice_id
                || existing.voice_profile_id.is_some()
            {
                return false;
            }
            let mut tuning = existing.tuning.clone();
            sanitize_tuning(&mut tuning, &existing.provider_id, &existing.model_id);
            tuning == self.0.tuning
        }) {
            return existing.clone();
        }
        self.0.id = format!("tts-preset-{}", Uuid::new_v4());
        settings.tts_voice_presets.push(self.0.clone());
        self.0
    }
}

#[cfg(test)]
mod tests;
