//! Actual MLX checkpoint generation admission shared by every TTS caller.
use super::*;
use assets::{Lease, Selector};

#[cfg(test)]
mod tests;

impl TtsManager {
    fn mlx_asset_selector(&self) -> Selector {
        Selector {
            store: self.tts_model_store_root(),
            routing_revision: crate::external_model_storage::routing_revision(),
        }
    }
    fn mlx_asset_candidates(&self, definition: &MlxAudioTtsModelDefinition) -> Vec<PathBuf> {
        // The transaction container is authoritative before declared payload
        // aliases. An incomplete preferred install cannot fall back silently.
        let mut candidates = crate::external_model_storage::expand_candidate(
            self.mlx_audio_model_install_dir(definition),
        );
        for candidate in self.mlx_audio_model_candidate_paths(definition) {
            if !candidates.contains(&candidate) {
                candidates.push(candidate);
            }
        }
        candidates
    }
    pub(super) fn observe_mlx_model(
        &self,
        definition: &MlxAudioTtsModelDefinition,
    ) -> Result<Option<Lease>, assets::AccessError> {
        self.model_assets.discover(
            &format!("{}:{}", definition.provider_id, definition.model_id),
            &self.mlx_asset_selector(),
            &self.mlx_asset_candidates(definition),
            &install::Validation::MlxModel,
        )
    }
    pub(super) fn acquire_mlx_model(
        &self,
        definition: &MlxAudioTtsModelDefinition,
    ) -> Result<Lease, String> {
        self.model_assets
            .get(
                &format!("{}:{}", definition.provider_id, definition.model_id),
                &self.mlx_asset_selector(),
            )
            .map_err(|e| e.to_string())?
            .map(Ok)
            .unwrap_or_else(|| {
                self.observe_mlx_model(definition)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| {
                        format!(
                            "{} is not installed. Install it through Model Hub.",
                            definition.label
                        )
                    })
            })
    }
    pub(super) fn mlx_model_removal_target(
        &self,
        definition: &MlxAudioTtsModelDefinition,
    ) -> Option<PathBuf> {
        self.mlx_asset_candidates(definition)
            .into_iter()
            .find(|root| root.exists())
            .and_then(|root| root.canonicalize().ok())
    }
    pub(super) fn mlx_model_mutation(
        &self,
        artifact: &str,
        target: &Path,
    ) -> Result<crate::mlx_tts_runtime::ModelMutation, String> {
        let files = self.model_assets.begin_mutation(target)?;
        let owner = self
            .app_handle
            .try_state::<Arc<crate::sidecar::SidecarManager>>()
            .map(|m| m.mlx_tts_model_mutation_owner());
        crate::mlx_tts_runtime::ModelMutation::begin(files, owner, artifact.into())
    }
}
