//! The single persisted default-voice authority. Reads borrow the selected
//! value; cold mutation/normalization uses the existing settings transaction.
use super::*;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TtsVoiceSelection {
    Preset { preset_id: String },
    Configured { voice: Box<TtsVoicePreset> },
}

/// A conditional mutation token for asynchronous voice recommendations. Library
/// additions or unrelated settings do not invalidate it; changing the selected
/// voice, its tuning, or its saved reference does.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct TtsVoiceSnapshot {
    pub selection: TtsVoiceSelection,
    pub voice: TtsVoicePreset,
}

fn platform_provider() -> &'static str {
    if cfg!(any(target_os = "macos", target_os = "windows")) {
        TTS_PROVIDER_SYSTEM_BUILTIN_ID
    } else if cfg!(target_os = "linux") {
        TTS_PROVIDER_SHERPA_PACK_ID
    } else {
        TTS_PROVIDER_LOCAL_SIDECAR_API_ID
    }
}

fn platform_voice() -> TtsVoicePreset {
    let provider = platform_provider();
    let model = match provider {
        TTS_PROVIDER_SYSTEM_BUILTIN_ID => TTS_MODEL_SYSTEM_DEFAULT_ID,
        TTS_PROVIDER_LOCAL_SIDECAR_API_ID => TTS_MODEL_LOCAL_SIDECAR_DEFAULT_ID,
        // Linux keeps the existing automatic installed Sherpa-pack policy until
        // the user explicitly chooses a canonical model through the catalog.
        _ => "",
    };
    TtsVoicePreset {
        id: "tts-preset-configured-default".into(),
        label: "Default voice".into(),
        provider_id: provider.into(),
        model_id: model.into(),
        voice_id: None,
        voice_profile_id: None,
        voice_label_snapshot: None,
        locale_snapshot: None,
        tuning: TtsVoiceTuningSettings::default(),
    }
}

impl TtsVoiceSelection {
    pub(crate) fn configured(voice: TtsVoicePreset) -> Self {
        Self::Configured {
            voice: Box::new(voice),
        }
    }
}

impl Default for TtsVoiceSelection {
    fn default() -> Self {
        Self::configured(platform_voice())
    }
}

pub(crate) fn default_tts_preset(settings: &AppSettings, id: Option<String>) -> TtsVoicePreset {
    let mut voice = settings.tts_voice().cloned().unwrap_or_else(platform_voice);
    if let Some(id) = id {
        voice.id = id;
    }
    voice
}

impl AppSettings {
    pub fn tts_voice_snapshot(&self) -> Result<TtsVoiceSnapshot, String> {
        Ok(TtsVoiceSnapshot {
            selection: self.tts_voice_selection.clone(),
            voice: self
                .tts_voice()
                .cloned()
                .ok_or("The selected saved voice no longer exists.")?,
        })
    }

    pub fn update_default_tts_voice(
        &mut self,
        expected: TtsVoiceSnapshot,
        input: TtsVoicePresetInput,
    ) -> Result<TtsVoiceSnapshot, String> {
        if self.tts_voice_snapshot()? != expected {
            return Err("The default voice changed while voices were loading. Try again.".into());
        }
        let voice = crate::tts::preset_from_input(input, Some(expected.voice.id))?;
        *self
            .tts_voice_mut()
            .ok_or("The selected saved voice no longer exists.")? = voice;
        self.tts_voice_snapshot()
    }
    pub fn tts_preset(&self, id: &str) -> Option<&TtsVoicePreset> {
        self.tts_voice_presets.iter().find(|p| p.id == id)
    }
    pub fn tts_preset_mut(&mut self, id: &str) -> Option<&mut TtsVoicePreset> {
        self.tts_voice_presets.iter_mut().find(|p| p.id == id)
    }
    pub fn active_tts_preset_id(&self) -> Option<&str> {
        match &self.tts_voice_selection {
            TtsVoiceSelection::Preset { preset_id } => Some(preset_id),
            TtsVoiceSelection::Configured { .. } => None,
        }
    }
    pub fn active_tts_preset(&self) -> Option<&TtsVoicePreset> {
        self.active_tts_preset_id().and_then(|_| self.tts_voice())
    }
    pub fn active_tts_preset_mut(&mut self) -> Option<&mut TtsVoicePreset> {
        let id = self.active_tts_preset_id()?.to_owned();
        self.tts_preset_mut(&id)
    }
    pub fn tts_voice(&self) -> Option<&TtsVoicePreset> {
        match &self.tts_voice_selection {
            TtsVoiceSelection::Configured { voice } => Some(voice),
            TtsVoiceSelection::Preset { preset_id } => self
                .tts_voice_selection_index
                .and_then(|index| self.tts_voice_presets.get(index))
                .filter(|voice| voice.id == *preset_id)
                .or_else(|| self.tts_preset(preset_id)),
        }
    }
    pub fn tts_voice_mut(&mut self) -> Option<&mut TtsVoicePreset> {
        match &mut self.tts_voice_selection {
            TtsVoiceSelection::Configured { voice } => Some(voice),
            TtsVoiceSelection::Preset { preset_id } => self
                .tts_voice_presets
                .iter_mut()
                .find(|voice| voice.id == *preset_id),
        }
    }
    pub fn tts_provider_id(&self) -> &str {
        self.tts_voice()
            .map(|v| v.provider_id.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(platform_provider())
    }
    pub fn tts_model_id(&self) -> Option<&str> {
        self.tts_voice()
            .map(|v| v.model_id.as_str())
            .filter(|s| !s.is_empty())
    }
    pub fn tts_voice_id(&self) -> Option<&str> {
        self.tts_voice().and_then(|v| v.voice_id.as_deref())
    }
    pub fn tts_profile_id(&self) -> Option<&str> {
        self.tts_voice().and_then(|v| v.voice_profile_id.as_deref())
    }
    pub fn select_tts_voice(&mut self, selection: TtsVoiceSelection) -> Result<(), String> {
        let selection = match selection {
            TtsVoiceSelection::Preset { preset_id } => {
                if self.tts_preset(&preset_id).is_none() {
                    return Err(format!("Unknown voice preset '{preset_id}'."));
                }
                TtsVoiceSelection::Preset { preset_id }
            }
            TtsVoiceSelection::Configured { voice } => {
                let voice = crate::tts::preset_from_input(
                    TtsVoicePresetInput {
                        label: Some(voice.label),
                        provider_id: voice.provider_id,
                        model_id: voice.model_id,
                        voice_id: voice.voice_id,
                        voice_profile_id: voice.voice_profile_id,
                        voice_label_snapshot: voice.voice_label_snapshot,
                        locale_snapshot: voice.locale_snapshot,
                        tuning: voice.tuning,
                    },
                    Some("tts-preset-configured-default".into()),
                )?;
                TtsVoiceSelection::configured(voice)
            }
        };
        self.tts_voice_selection = selection;
        self.refresh_tts_voice_index();
        Ok(())
    }
    pub fn set_active_tts_preset_id(&mut self, id: Option<String>) -> bool {
        let next = id
            .filter(|id| self.tts_preset(id).is_some())
            .or_else(|| self.tts_voice_presets.first().map(|p| p.id.clone()))
            .map(|preset_id| TtsVoiceSelection::Preset { preset_id })
            .unwrap_or_default();
        let changed = self.tts_voice_selection != next;
        self.tts_voice_selection = next;
        self.refresh_tts_voice_index();
        changed
    }
    fn refresh_tts_voice_index(&mut self) {
        self.tts_voice_selection_index = self.active_tts_preset_id().and_then(|id| {
            self.tts_voice_presets
                .iter()
                .position(|voice| voice.id == id)
        });
    }

    pub fn upsert_tts_preset(&mut self, preset: TtsVoicePreset) -> bool {
        if let Some(current) = self.tts_preset_mut(&preset.id) {
            *current = preset;
        } else {
            self.tts_voice_presets.insert(0, preset);
        }
        self.refresh_tts_voice_index();
        true
    }
    pub fn replace_tts_presets(&mut self, mut presets: Vec<TtsVoicePreset>) -> Result<(), String> {
        let mut ids = std::collections::HashSet::new();
        for voice in &mut presets {
            if voice.id.trim().is_empty() || !ids.insert(voice.id.clone()) {
                return Err("Saved voice IDs must be nonempty and unique.".into());
            }
            normalize_voice(voice);
        }
        self.tts_voice_presets = presets;
        self.repair_tts_selection();
        Ok(())
    }
    pub fn delete_tts_preset(&mut self, id: &str) -> bool {
        let before = self.tts_voice_presets.len();
        self.tts_voice_presets.retain(|p| p.id != id);
        let removed = before != self.tts_voice_presets.len();
        if removed {
            self.repair_tts_selection();
        }
        removed
    }
    pub fn delete_tts_presets_for_profile(&mut self, id: &str) -> usize {
        self.prune_tts_presets(|p| p.voice_profile_id.as_deref() == Some(id))
    }
    pub fn delete_tts_presets_for_model(&mut self, provider: &str, model: &str) -> usize {
        self.prune_tts_presets(|p| p.provider_id == provider && p.model_id == model)
    }
    pub fn delete_tts_presets_for_models<'a>(
        &mut self,
        ids: impl IntoIterator<Item = &'a str>,
    ) -> usize {
        let ids: std::collections::HashSet<_> = ids.into_iter().collect();
        self.prune_tts_presets(|p| ids.contains(p.model_id.as_str()))
    }
    pub fn delete_tts_presets_for_missing_profiles<'a>(
        &mut self,
        ids: impl IntoIterator<Item = &'a str>,
    ) -> usize {
        let ids: std::collections::HashSet<_> = ids.into_iter().collect();
        self.prune_tts_presets(|p| {
            p.voice_profile_id
                .as_deref()
                .is_some_and(|id| !ids.contains(id))
        })
    }
    fn prune_tts_presets(&mut self, removed: impl Fn(&TtsVoicePreset) -> bool) -> usize {
        let before = self.tts_voice_presets.len();
        self.tts_voice_presets.retain(|p| !removed(p));
        if matches!(&self.tts_voice_selection, TtsVoiceSelection::Configured { voice } if removed(voice))
        {
            self.tts_voice_selection = TtsVoiceSelection::default();
        }
        self.repair_tts_selection();
        before - self.tts_voice_presets.len()
    }
    fn repair_tts_selection(&mut self) -> bool {
        self.refresh_tts_voice_index();
        if self.active_tts_preset_id().is_some() && self.active_tts_preset().is_none() {
            return self.set_active_tts_preset_id(None);
        }
        false
    }
    pub(super) fn normalize_tts_voice_state(&mut self) -> bool {
        let mut changed = false;
        if self.tts_voice_presets.is_empty() {
            let voice = default_tts_preset(self, Some("tts-preset-default".into()));
            self.tts_voice_selection = TtsVoiceSelection::Preset {
                preset_id: voice.id.clone(),
            };
            self.tts_voice_presets.push(voice);
            changed = true;
        }
        for preset in &mut self.tts_voice_presets {
            changed |= normalize_voice(preset);
        }
        if let TtsVoiceSelection::Configured { voice } = &mut self.tts_voice_selection {
            changed |= normalize_voice(voice);
        }
        changed | self.repair_tts_selection()
    }
}

fn normalize_voice(preset: &mut TtsVoicePreset) -> bool {
    let mut changed = false;
    let label = fallback_tts_preset_label(
        &preset.provider_id,
        &preset.model_id,
        preset.voice_id.as_deref(),
        preset.voice_profile_id.as_deref(),
        preset.voice_label_snapshot.as_deref(),
    );
    if preset.label.trim().is_empty() {
        preset.label = label;
        changed = true;
    }
    let provider = if preset.provider_id.trim().is_empty() {
        platform_provider().to_owned()
    } else {
        preset.provider_id.trim().to_owned()
    };
    if provider != preset.provider_id {
        preset.provider_id = provider;
        changed = true;
    }
    if preset.model_id != preset.model_id.trim() {
        preset.model_id = preset.model_id.trim().to_owned();
        changed = true;
    }
    for value in [
        &mut preset.voice_id,
        &mut preset.voice_profile_id,
        &mut preset.voice_label_snapshot,
        &mut preset.locale_snapshot,
    ] {
        let normalized = normalize_optional_string(value.clone());
        if *value != normalized {
            *value = normalized;
            changed = true;
        }
    }
    if preset.model_id.trim().is_empty() {
        let model = match preset.provider_id.as_str() {
            TTS_PROVIDER_SYSTEM_BUILTIN_ID => Some(TTS_MODEL_SYSTEM_DEFAULT_ID),
            TTS_PROVIDER_LOCAL_SIDECAR_API_ID => Some(TTS_MODEL_LOCAL_SIDECAR_DEFAULT_ID),
            _ => None,
        };
        if let Some(model) = model {
            preset.model_id = model.into();
            changed = true;
        }
    }
    changed
        | sanitize_tts_voice_tuning_for_target(
            &mut preset.tuning,
            &preset.provider_id,
            &preset.model_id,
        )
}

#[cfg(test)]
mod tests;
