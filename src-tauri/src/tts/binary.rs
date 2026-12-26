//! Sherpa/Qwen binary preparation and immutable model/executable ownership.
//! Every caller uses the actual selected pack, not a configured-model counter.
#[cfg(test)]
use super::assets::Assets;
use super::assets::{self, Lease};
use super::{catalog::InstallDefinition, *};
use assets::Selector;

#[cfg(test)]
mod tests;

pub(super) fn owns_provider(provider: &str) -> bool {
    matches!(
        provider,
        TTS_PROVIDER_SHERPA_PACK_ID | TTS_PROVIDER_QWEN3_NATIVE_ID
    )
}
pub(crate) enum Preparation {
    Split {
        _model: Lease,
        _runtime: Lease,
    },
    Lfm {
        _context: crate::lfm_audio_gguf::LfmAudioGgufContext,
    },
}

fn model_validation(definition: InstallDefinition) -> Result<install::Validation, String> {
    match definition {
        InstallDefinition::Sherpa(model) => Ok(install::Validation::SherpaPack(model.clone())),
        InstallDefinition::Qwen3(_) => Ok(install::Validation::QwenPack),
        _ => Err("This model does not use a native speech binary.".into()),
    }
}

impl TtsManager {
    /// Model Hub selection prepares its actual canonical model and executable
    /// before settings commit. Retain both until the caller commits selection.
    pub(crate) async fn prepare_binary_selection(
        self: &Arc<Self>,
        provider: &str,
        model: &str,
    ) -> Result<Option<Preparation>, String> {
        if provider == TTS_PROVIDER_LFM_AUDIO_GGUF_ID {
            catalog::install_definition(provider, model)?;
            return self
                .prepare_lfm_selection()
                .await
                .map(|context| Some(Preparation::Lfm { _context: context }));
        }
        if !owns_provider(provider) {
            return Ok(None);
        }
        let definition = catalog::install_definition(provider, model)?;
        let selected = self.acquire_binary_model(definition)?;
        let qwen = matches!(definition, InstallDefinition::Qwen3(_));
        if let Some(runtime) = self.cached_binary_runtime(qwen)? {
            return Ok(Some(Preparation::Split {
                _model: selected,
                _runtime: runtime,
            }));
        }
        let installation = Installation::begin(provider, model)?;
        let manager = self.clone();
        let app = self.app_handle.clone();
        // Missing/corrupt runtime preparation has the SAME canonical cancellable
        // job and terminal progress as model installation. A dropped waiter
        // cannot free admission or leases before its native children drain.
        installation
            .execute(
                move |_, flag| async move {
                    let runtime = if qwen {
                        manager.ensure_qwen3_runtime_installed(Some(flag)).await?
                    } else {
                        manager.ensure_sherpa_runtime_installed(Some(flag)).await?
                    };
                    Ok(Preparation::Split {
                        _model: selected,
                        _runtime: runtime,
                    })
                },
                move |id, phase, error| installation::emit_status(&app, id, phase, error),
            )
            .await
            .map(Some)
    }

    fn binary_selector(&self) -> Selector {
        Selector {
            store: self.tts_model_store_root(),
            routing_revision: crate::external_model_storage::routing_revision(),
        }
    }
    fn binary_model_candidates(&self, definition: InstallDefinition) -> Vec<PathBuf> {
        let mut candidates = vec![self.pack_install_dir(definition.id())];
        // These are declared app-managed model-store locations. Bundled archives
        // and developer checkout paths are install sources, not live selections.
        if matches!(definition, InstallDefinition::Qwen3(_)) {
            let store = self.tts_model_store_root();
            candidates.extend([
                store.join("qwen3").join(definition.id()),
                store.join(definition.id()),
            ]);
        }
        crate::external_model_storage::expand_candidates(candidates)
    }
    pub(super) fn binary_model_present(&self, definition: InstallDefinition) -> bool {
        self.binary_model_target(definition).is_some()
    }
    pub(super) fn binary_model_target(&self, definition: InstallDefinition) -> Option<PathBuf> {
        self.binary_model_candidates(definition)
            .into_iter()
            .find(|root| root.exists())
            .and_then(|root| root.canonicalize().ok())
    }
    fn observe_binary_model(
        &self,
        definition: InstallDefinition,
    ) -> Result<Option<Lease>, assets::AccessError> {
        self.model_assets.discover(
            &definition.artifact_id(),
            &self.binary_selector(),
            &self.binary_model_candidates(definition),
            &model_validation(definition)?,
        )
    }
    fn acquire_binary_model(&self, definition: InstallDefinition) -> Result<Lease, String> {
        let key = definition.artifact_id();
        self.model_assets
            .get(&key, &self.binary_selector())
            .map_err(|error| error.to_string())?
            .map(Ok)
            .unwrap_or_else(|| {
                self.observe_binary_model(definition)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| {
                        "The speech model is not installed. Install it through Model Hub.".into()
                    })
            })
    }
    fn binary_runtime_root(&self, qwen: bool) -> Option<(String, PathBuf, install::Validation)> {
        if qwen {
            let (platform, _, _) = qwen3_runtime_definition()?;
            Some((
                format!("qwen3-runtime:{platform}"),
                self.qwen3_runtime_install_dir(platform),
                install::Validation::QwenRuntime,
            ))
        } else {
            let definition = sherpa_runtime_definition()?;
            Some((
                format!("sherpa-runtime:{}", definition.platform_id),
                self.runtime_install_dir(definition.platform_id),
                install::Validation::SherpaRuntime,
            ))
        }
    }
    fn observe_binary_runtime(&self, qwen: bool) -> Result<Option<Lease>, assets::AccessError> {
        let (artifact, root, validation) = self
            .binary_runtime_root(qwen)
            .ok_or("This native speech runtime is not supported on this platform.")?;
        self.model_assets.discover(
            &artifact,
            &self.binary_selector(),
            &crate::external_model_storage::expand_candidate(root),
            &validation,
        )
    }
    fn cached_binary_runtime(&self, qwen: bool) -> Result<Option<Lease>, String> {
        let (artifact, root, validation) = self
            .binary_runtime_root(qwen)
            .ok_or("This native speech runtime is not supported on this platform.")?;
        let selector = self.binary_selector();
        if let Some(lease) = self
            .model_assets
            .get(&artifact, &selector)
            .map_err(|e| e.to_string())?
        {
            return Ok(Some(lease));
        }
        match self.model_assets.discover(
            &artifact,
            &selector,
            &crate::external_model_storage::expand_candidate(root),
            &validation,
        ) {
            Ok(lease) => Ok(lease),
            Err(assets::AccessError::Busy) => Err(assets::BUSY.into()),
            // A partial/invalid runtime is repaired by the same app-managed
            // transaction. Its old files remain until replacement validates.
            Err(assets::AccessError::Invalid(_)) => Ok(None),
        }
    }
    pub(super) fn binary_model_readiness(
        &self,
        definition: InstallDefinition,
    ) -> (bool, ModelReadinessState, Vec<String>) {
        let present = self.binary_model_present(definition);
        let qwen = matches!(definition, InstallDefinition::Qwen3(_));
        if self.binary_runtime_root(qwen).is_none() {
            return (
                present,
                ModelReadinessState::Blocked,
                vec!["This native speech runtime is not supported on this platform.".into()],
            );
        }
        binary_readiness(present, self.observe_binary_model(definition), || {
            self.observe_binary_runtime(qwen)
        })
    }
    pub(super) fn installed_pack_voices(&self) -> Vec<VoiceInfo> {
        PACK_DEFINITIONS
            .iter()
            .filter(|model| {
                self.acquire_binary_model(InstallDefinition::Sherpa(model))
                    .is_ok()
            })
            .map(|model| VoiceInfo {
                id: model.id.into(),
                label: model.label.into(),
                locale: Some(model.locale.into()),
                engine: TtsEngineKind::SherpaOnnx,
                installed: true,
                available: true,
            })
            .collect()
    }
    pub(super) fn installed_qwen3_voices(&self) -> Vec<VoiceInfo> {
        QWEN3_PACK_DEFINITIONS
            .iter()
            .filter(|model| {
                self.acquire_binary_model(InstallDefinition::Qwen3(model))
                    .is_ok()
            })
            .map(|model| VoiceInfo {
                id: model.id.into(),
                label: model.label.into(),
                locale: Some(model.locale.into()),
                engine: TtsEngineKind::Qwen3Native,
                installed: true,
                available: true,
            })
            .collect()
    }
    pub(super) async fn prepare_sherpa_context(
        &self,
        locale: Option<&str>,
        voice: Option<&VoiceInfo>,
    ) -> Result<SherpaContext, String> {
        let definition = voice
            .and_then(|voice| {
                PACK_DEFINITIONS
                    .iter()
                    .find(|model| model.id == voice.id || model.voice_id == voice.id)
            })
            .or_else(|| {
                PACK_DEFINITIONS.iter().find(|model| {
                    locale_matches(Some(model.locale), locale)
                        && self
                            .acquire_binary_model(InstallDefinition::Sherpa(model))
                            .is_ok()
                })
            })
            .or_else(|| {
                PACK_DEFINITIONS.iter().find(|model| {
                    self.acquire_binary_model(InstallDefinition::Sherpa(model))
                        .is_ok()
                })
            })
            .ok_or("No usable Sherpa speech pack is installed. Install one through Model Hub.")?;
        // Acquire the actual selected bytes before any runtime setup can yield.
        let model = self.acquire_binary_model(InstallDefinition::Sherpa(definition))?;
        let runtime = self.ensure_sherpa_runtime_installed(None).await?;
        Ok(SherpaContext {
            runtime,
            model,
            manifest: self.default_pack_manifest(definition),
        })
    }
    pub(super) async fn prepare_qwen3_context(
        &self,
        settings: &AppSettings,
        locale: Option<&str>,
        voice: Option<&VoiceInfo>,
    ) -> Result<Qwen3Context, String> {
        let definition = voice
            .and_then(|voice| {
                QWEN3_PACK_DEFINITIONS
                    .iter()
                    .find(|model| model.id == voice.id)
            })
            .or_else(|| {
                QWEN3_PACK_DEFINITIONS.iter().find(|model| {
                    self.acquire_binary_model(InstallDefinition::Qwen3(model))
                        .is_ok()
                })
            })
            .ok_or("No usable Qwen3 speech model is installed. Install one through Model Hub.")?;
        let model = self.acquire_binary_model(InstallDefinition::Qwen3(definition))?;
        let clone_profile = self.resolve_qwen3_clone_profile(settings, definition.id)?;
        let runtime = self.ensure_qwen3_runtime_installed(None).await?;
        Ok(Qwen3Context {
            runtime,
            model,
            clone_profile,
            language: qwen3_language_for_locale(locale),
            supports_instruction_prompt: self
                .qwen3_pack_features(definition)
                .supports_instruction_prompt,
        })
    }
    pub(super) async fn ensure_sherpa_runtime_installed(
        &self,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<Lease, String> {
        if let Some(lease) = self.cached_binary_runtime(false)? {
            return Ok(lease);
        }
        let definition = sherpa_runtime_definition()
            .ok_or("Sherpa speech is not supported on this platform.")?;
        let target = self.runtime_install_dir(definition.platform_id);
        self.download_and_extract_archive(
            &[
                self.asset_download_url(definition.archive_name),
                definition.source_url.into(),
            ],
            None,
            &target,
            &format!("sherpa-runtime:{}", definition.platform_id),
            install::Validation::SherpaRuntime,
            cancel,
        )
        .await?;
        self.observe_binary_runtime(false)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "Sherpa runtime installation did not produce usable files.".into())
    }
    pub(super) async fn ensure_qwen3_runtime_installed(
        &self,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<Lease, String> {
        if let Some(lease) = self.cached_binary_runtime(true)? {
            return Ok(lease);
        }
        let (platform, archive, source) =
            qwen3_runtime_definition().ok_or("Qwen3 speech is not supported on this platform.")?;
        let target = self.qwen3_runtime_install_dir(platform);
        self.download_and_extract_archive(
            &[self.asset_download_url(archive), source.into()],
            None,
            &target,
            &format!("qwen3-runtime:{platform}"),
            install::Validation::QwenRuntime,
            cancel,
        )
        .await?;
        self.observe_binary_runtime(true)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "Qwen3 runtime installation did not produce usable files.".into())
    }
}

fn binary_readiness(
    present: bool,
    model: Result<Option<Lease>, assets::AccessError>,
    runtime: impl FnOnce() -> Result<Option<Lease>, assets::AccessError>,
) -> (bool, ModelReadinessState, Vec<String>) {
    match model {
        Err(assets::AccessError::Busy) => (present, ModelReadinessState::Preparing, vec![assets::BUSY.into()]),
        Err(assets::AccessError::Invalid(error)) => (present, ModelReadinessState::Blocked, vec![error]),
        Ok(None) => (false, ModelReadinessState::Missing, vec!["Install this model through Model Hub.".into()]),
        Ok(Some(_model)) => match runtime() {
            Ok(Some(_runtime)) => (true, ModelReadinessState::Ready, vec![]),
            Ok(None) => (true, ModelReadinessState::Installed, vec!["Model files are installed. Select the model to prepare its required native speech runtime.".into()]),
            Err(assets::AccessError::Busy) => (true, ModelReadinessState::Preparing, vec![assets::BUSY.into()]),
            Err(assets::AccessError::Invalid(error)) => (true, ModelReadinessState::Failed, vec![format!("{error} Retry preparation from Model Hub.")]),
        },
    }
}
