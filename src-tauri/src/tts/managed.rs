//! Canonical managed Speech layout and runtime observations. The generated
//! adapter contract is production input, not a parallel hand-written catalog.
use super::catalog::{ManagedRuntimeModelDefinition, RuntimeListenReadiness};
use crate::model_platform::ModelReadinessState;
use serde::Serialize;
use std::path::{Path, PathBuf};

pub(super) mod access;
mod drain;
pub(in crate::tts) mod jobs;
pub(super) mod preparation;
mod resources;
pub(super) use access::RootCache;
pub(crate) use access::{ModelBinding, ModelLease};

struct ObservedCatalog {
    session: std::sync::Arc<crate::owned_speech_runtime::SpeechRuntimeSession>,
    state: super::catalog::RuntimeListenState,
}

/// A derived authenticated observation, never a second installation or model
/// authority. UI queries read memory and request a deduplicated background
/// refresh; provider imports and a cold worker are never catalog prerequisites.
#[derive(Default)]
pub(super) struct CatalogObserver {
    observed: arc_swap::ArcSwapOption<ObservedCatalog>,
    refreshing: std::sync::atomic::AtomicBool,
}

impl CatalogObserver {
    pub(super) fn snapshot(
        &self,
        session: &std::sync::Arc<crate::owned_speech_runtime::SpeechRuntimeSession>,
    ) -> Option<super::catalog::RuntimeListenState> {
        self.observed
            .load()
            .as_ref()
            .filter(|entry| std::sync::Arc::ptr_eq(&entry.session, session))
            .map(|entry| entry.state.clone())
    }

    pub(super) fn refresh(
        self: &std::sync::Arc<Self>,
        session: std::sync::Arc<crate::owned_speech_runtime::SpeechRuntimeSession>,
        app: tauri::AppHandle,
    ) {
        use std::sync::atomic::Ordering;
        use tauri::Emitter;
        if self.refreshing.swap(true, Ordering::AcqRel) {
            return;
        }
        let observer = self.clone();
        tauri::async_runtime::spawn(async move {
            let fresh = async {
                session
                    .request(
                        crate::owned_speech_runtime::SpeechOperation::Catalog,
                        std::time::Duration::from_secs(5),
                    )
                    .ok()?
                    .send()
                    .await
                    .ok()?
                    .error_for_status()
                    .ok()?
                    .json::<super::catalog::RuntimeListenCatalogResponse>()
                    .await
                    .ok()
            }
            .await;
            let prior = observer.snapshot(&session);
            let changed = match fresh {
                Some(catalog) => {
                    let state = super::catalog::RuntimeListenState {
                        providers: catalog.providers,
                        models: catalog.models,
                    };
                    let changed = prior
                        .as_ref()
                        .is_none_or(|prior| !same_observations(prior, &state));
                    observer
                        .observed
                        .store(Some(std::sync::Arc::new(ObservedCatalog {
                            session,
                            state,
                        })));
                    changed
                }
                None => observer.observed.swap(None).is_some(),
            };
            observer.refreshing.store(false, Ordering::Release);
            if changed {
                let _ = app.emit("managed-speech-catalog-changed", ());
            }
        });
    }

    pub(super) fn clear(&self) {
        self.observed.store(None);
    }
}

fn same_observations(
    first: &super::catalog::RuntimeListenState,
    second: &super::catalog::RuntimeListenState,
) -> bool {
    first.models.len() == second.models.len()
        && first.models.iter().zip(&second.models).all(|(a, b)| {
            a.provider_id == b.provider_id
                && a.id == b.id
                && a.local_path == b.local_path
                && a.model_generation == b.model_generation
                && a.readiness.status == b.readiness.status
                && a.readiness.active == b.readiness.active
                && a.readiness.issues == b.readiness.issues
        })
}

#[derive(Debug, Clone, Copy, Serialize)]
pub(super) struct Layout {
    pub payload_dirs: &'static [&'static str],
    pub checkpoint_dirs: &'static [&'static str],
    pub required_files: &'static [&'static str],
    pub required_dirs: &'static [&'static str],
    pub conversion_files: &'static [&'static str],
}

impl Layout {
    fn checkpoint_root(&self, payload: &Path) -> Option<PathBuf> {
        self.checkpoint_dirs.iter().find_map(|relative| {
            let checkpoint = payload.join(relative);
            let complete = self.required_files.iter().all(|file| {
                std::fs::metadata(checkpoint.join(file))
                    .is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0)
            }) && self.required_dirs.iter().all(|directory| {
                std::fs::read_dir(checkpoint.join(directory)).is_ok_and(|entries| {
                    entries.filter_map(Result::ok).any(|entry| {
                        !entry.file_name().to_string_lossy().starts_with('.')
                            && entry
                                .metadata()
                                .is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0)
                    })
                })
            });
            complete.then_some(checkpoint)
        })
    }

    /// Used on staging, explicit background inventory and cold preparation.
    /// Never hash or inspect model files on a warm inference request.
    pub(super) fn payload_root(&self, container: &Path) -> Option<PathBuf> {
        self.payload_dirs.iter().find_map(|relative| {
            let payload = container.join(relative);
            self.checkpoint_root(&payload).map(|_| payload)
        })
    }
}

pub(super) fn definition(
    provider_id: &str,
    model_id: &str,
) -> Option<&'static ManagedRuntimeModelDefinition> {
    super::catalog::MANAGED_RUNTIME_MODEL_DEFINITIONS
        .iter()
        .find(|model| model.provider_id == provider_id && model.model_id == model_id)
}

pub(super) fn observation<'a>(
    model: &ManagedRuntimeModelDefinition,
    binding: Option<&ModelBinding>,
    entries: &'a [super::catalog::RuntimeListenModelCatalogEntry],
) -> Option<&'a RuntimeListenReadiness> {
    let binding = binding?;
    entries
        .iter()
        .find(|entry| {
            entry.provider_id == model.provider_id
                && entry.id == model.model_id
                && entry.model_generation.as_deref() == Some(binding.model_generation.as_str())
                && entry
                    .local_path
                    .as_deref()
                    .is_some_and(|path| Path::new(path) == binding.model_path)
        })
        .map(|entry| &entry.readiness)
}

/// Canonical metadata stays native. Only an exact owned worker observation may
/// establish readiness/activity; directory presence or selection cannot.
pub(super) fn readiness(
    installed: bool,
    blocked: Option<&str>,
    observation: Option<&RuntimeListenReadiness>,
) -> (ModelReadinessState, bool, bool, Vec<String>) {
    if !installed {
        return (
            ModelReadinessState::Missing,
            false,
            false,
            vec!["Download this model before preparing it.".into()],
        );
    }
    if let Some(issue) = blocked {
        return (
            ModelReadinessState::Blocked,
            false,
            false,
            vec![issue.into()],
        );
    }
    let Some(observation) = observation else {
        return (
            ModelReadinessState::Installed,
            false,
            false,
            vec!["The model is installed. Select it to prepare speech.".into()],
        );
    };
    let state = match observation.status.as_str() {
        "ready" => ModelReadinessState::Ready,
        "preparing" => ModelReadinessState::Preparing,
        "failed" => ModelReadinessState::Failed,
        "blocked" => ModelReadinessState::Blocked,
        _ => ModelReadinessState::Installed,
    };
    let ready = matches!(state, ModelReadinessState::Ready);
    (
        state,
        ready,
        ready && observation.active,
        observation.issues.clone(),
    )
}

pub(crate) fn contract() -> serde_json::Value {
    use super::catalog::MANAGED_RUNTIME_MODEL_DEFINITIONS;
    let models: Vec<_> = MANAGED_RUNTIME_MODEL_DEFINITIONS
        .iter()
        .map(|model| {
            let controls =
                super::controls::Controls::managed_runtime_definition_delivery_support(model);
            let style_controls: Vec<_> = controls
                .advanced_controls
                .iter()
                .map(|control| {
                    let mut control =
                        serde_json::to_value(control).expect("native control declaration");
                    if let Some(default) = control.as_object_mut().unwrap().remove("default_value")
                    {
                        control["default"] = default
                            .get("value")
                            .cloned()
                            .unwrap_or(serde_json::Value::Null);
                    }
                    control
                })
                .collect();
            serde_json::json!({
                "provider_id": model.provider_id, "model_id": model.model_id,
                "label": model.label, "description": model.description,
                "engine_family": model.engine_family, "license_label": model.license_label,
                "model_dirs": model.model_dirs, "layout": model.layout,
                "supported_languages": model.supported_languages,
                "supports_voice_cloning": model.supports_voice_cloning,
                "supports_instruction_prompt": model.supports_instruction_prompt,
                "supports_inline_tags": model.supports_inline_tags,
                "supports_voice_conversion": model.supports_voice_conversion,
                "default_voice": model.default_voice, "style_controls": style_controls
            })
        })
        .collect();
    serde_json::json!({
        "schema_version": 1,
        "installation_receipt": crate::artifact_install::RECEIPT_FILE,
        "protocol": crate::managed_speech_runtime::protocol(),
        "core_version": crate::owned_speech_runtime::speech_protocol().adapter_version,
        "models": models,
        "resource_profiles": {"vibevoice": super::vibevoice::resources()},
        "worker_resource_contract": resources::contract(),
    })
}

#[cfg(test)]
mod tests;
