//! VibeVoice's immutable package/voice inputs extend the canonical managed model
//! recipe. The generated Speech contract is the worker's only resource manifest.
use super::*;
use crate::artifact_download::hf::{HfInstallFile, HfSource};
use crate::artifact_install::{PublisherDigest, VerifiedSource};
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

#[derive(Deserialize, Serialize)]
pub(super) struct Resources {
    pub schema_version: u32,
    pub version: String,
    pub platforms: Vec<String>,
    pub model_repo: String,
    pub model_files: Vec<String>,
    pub tokenizer_repo: String,
    pub tokenizer_files: Vec<String>,
    pub default_voice: String,
    pub source: Source,
    pub requirements: Vec<String>,
    pub voices: Vec<Voice>,
}
#[derive(Deserialize, Serialize)]
pub(super) struct Source {
    url: String,
    revision: String,
    sha256: String,
    bytes: u64,
}
#[derive(Deserialize, Serialize)]
pub(super) struct Voice {
    pub id: String,
    label: String,
    locale: Option<String>,
    pub relative: String,
    url: String,
    git_blob_sha1: String,
    bytes: u64,
}
pub(super) fn resources() -> &'static Resources {
    static PROFILE: LazyLock<Resources> = LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../../resources/python/vox_jot_speech/vibevoice-resources.json"
        ))
        .expect("bundled VibeVoice resource profile")
    });
    &PROFILE
}
pub(super) fn required_files() -> &'static [&'static str] {
    static PATHS: LazyLock<Vec<String>> = LazyLock::new(|| {
        let profile = resources();
        profile
            .model_files
            .iter()
            .cloned()
            .chain(
                profile
                    .tokenizer_files
                    .iter()
                    .map(|p| format!("qwen-tokenizer/{p}")),
            )
            .chain(profile.voices.iter().map(|v| v.relative.clone()))
            .collect()
    });
    static REFERENCES: LazyLock<Vec<&'static str>> =
        LazyLock::new(|| PATHS.iter().map(String::as_str).collect());
    &REFERENCES
}
impl ManagedRuntimeModelDefinition {
    pub(super) fn prepared_payload(&self, container: &Path) -> Option<PathBuf> {
        let payload = self.layout.payload_root(container)?;
        if self.provider_id == TTS_PROVIDER_VIBEVOICE_ID {
            for relative in required_files() {
                let mut path = payload.clone();
                for component in Path::new(relative).components() {
                    path.push(component);
                    if std::fs::symlink_metadata(&path)
                        .ok()?
                        .file_type()
                        .is_symlink()
                    {
                        return None;
                    }
                }
            }
        }
        Some(payload)
    }
}
pub(super) fn supported() -> bool {
    managed_speech_runtime_definition().is_some_and(|runtime| {
        resources()
            .platforms
            .iter()
            .any(|p| p == runtime.platform_id)
    })
}
pub(super) fn blocked_issue(labs: bool) -> Option<&'static str> {
    if !supported() {
        Some("This VibeVoice runtime supports Apple silicon, Linux x64 and Windows x64. Its pinned PyTorch runtime is unavailable for this platform.")
    } else if !labs {
        Some("Enable experimental features in Settings → Labs to use VibeVoice.")
    } else {
        None
    }
}
pub(super) fn validate_settings(settings: &AppSettings) -> Result<(), String> {
    if let Some(issue) = blocked_issue(settings.experimental_enabled) {
        return Err(issue.into());
    }
    let model = selected_model_id(settings);
    catalog::install_definition(TTS_PROVIDER_VIBEVOICE_ID, model).map(|_| ())
}
pub(super) fn selected_model_id(settings: &AppSettings) -> &str {
    settings
        .tts_voice()
        .map(|voice| voice.model_id.as_str())
        .unwrap_or(TTS_MODEL_VIBEVOICE_DEFAULT_ID)
}
pub(super) fn selected_voice_id(settings: &AppSettings) -> Option<&str> {
    settings
        .tts_voice_id()
        .filter(|id| resources().voices.iter().any(|voice| voice.id == *id))
}
pub(super) fn apply_labs_policy(
    enabled: bool,
    providers: &mut [ProviderDescriptor],
    models: &mut [CatalogModelDescriptor],
) {
    let Some(issue) = blocked_issue(enabled) else {
        return;
    };
    for provider in providers
        .iter_mut()
        .filter(|p| p.id == TTS_PROVIDER_VIBEVOICE_ID)
    {
        provider.available = false;
        provider.capabilities.loadable = false;
        if !supported() {
            provider.capabilities.downloadable = false;
        }
    }
    for model in models
        .iter_mut()
        .filter(|m| m.provider_id == TTS_PROVIDER_VIBEVOICE_ID)
    {
        model.runnable = false;
        model.capabilities.loadable = false;
        model.readiness_status = Some(ModelReadinessState::Blocked);
        model.readiness_issues = vec![issue.into()];
        if !supported() {
            model.downloadable = false;
            model.capabilities.downloadable = false;
        }
    }
}
pub(super) async fn files(
    source: &HfSource,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Vec<HfInstallFile>, String> {
    let profile = resources();
    let wanted = profile
        .model_files
        .iter()
        .map(|p| (p.as_str(), p.as_str()))
        .collect::<Vec<_>>();
    let mut files =
        super::downloads::selected_files(source, &profile.model_repo, &wanted, cancel).await?;
    let destinations = profile
        .tokenizer_files
        .iter()
        .map(|p| format!("qwen-tokenizer/{p}"))
        .collect::<Vec<_>>();
    let tokenizer = profile
        .tokenizer_files
        .iter()
        .zip(&destinations)
        .map(|(src, dest)| (src.as_str(), dest.as_str()))
        .collect::<Vec<_>>();
    files.extend(
        super::downloads::selected_files(source, &profile.tokenizer_repo, &tokenizer, cancel)
            .await?,
    );
    files.extend(profile.voices.iter().map(|voice| HfInstallFile {
        relative: voice.relative.clone(),
        source: VerifiedSource {
            url: voice.url.clone(),
            digest: PublisherDigest::GitBlobSha1(voice.git_blob_sha1.clone()),
            bytes: voice.bytes,
        },
    }));
    Ok(files)
}
impl TtsManager {
    pub(super) async fn install_vibevoice_managed(
        &self,
        definition: &'static ManagedRuntimeModelDefinition,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<(), String> {
        let source = HfSource::managed(crate::speech_analysis::hugging_face_token_for_runtime())?;
        let plan = files(&source, cancel.as_ref()).await?;
        let target = self.managed_runtime_model_install_dir(definition);
        let id = catalog::InstallDefinition::Managed(definition).artifact_id();
        let validation = install::Validation::ManagedModel(definition.clone());
        let guard = self.installation_guard(&target, &id, &validation);
        source
            .install_guarded(
                &target,
                "tts",
                &id,
                plan,
                cancel,
                Some(downloads::progress_callback(self.app_handle.clone())),
                move |stage| validation.check(stage),
                guard,
            )
            .await
            .map(|_| ())
    }
}
#[cfg(test)]
mod tests;
