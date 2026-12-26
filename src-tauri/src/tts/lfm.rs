//! LFM model/runner generation ownership. Materialization is cold, local,
//! cancellable and atomic; installed archive derivation is never publisher proof.
use super::*;
use crate::artifact_install::{
    ActivationGuard, DirectoryInstall, ImportedFile, LocalImport, VerifiedSource,
};
use crate::lfm_audio_gguf::{LfmAudioGgufContext, CLI_BINARY, MODEL_FILES, RUNNER_ARCHIVE};
use sha2::{Digest, Sha256};
use std::io::Read;

pub(super) const SUPPORTED: bool = cfg!(all(target_os = "macos", target_arch = "aarch64"));
pub(super) const PLATFORM_ISSUE: &str = "LFM Audio currently requires an Apple silicon Mac.";

#[cfg(test)]
mod tests;

/// Validate the explicit model field before touching files. Voice IDs from the
/// legacy view state cannot masquerade as a requested model identifier.
pub(super) fn selected_model_id(settings: &AppSettings) -> &str {
    settings
        .tts_voice()
        .map(|voice| voice.model_id.as_str())
        .unwrap_or(TTS_MODEL_LFM_AUDIO_GGUF_DEFAULT_ID)
}

pub(super) fn validate_selection(settings: &AppSettings) -> Result<(), String> {
    let model = selected_model_id(settings);
    let definition = catalog::install_definition(TTS_PROVIDER_LFM_AUDIO_GGUF_ID, model)?;
    if definition.id() != model {
        return Err("Select a canonical LFM Audio model from Model Hub.".into());
    }
    Ok(())
}

pub(super) fn validate_source(root: &Path) -> Result<(), String> {
    let archive_path = root.join(RUNNER_ARCHIVE);
    if fs::symlink_metadata(&archive_path).is_ok_and(|m| !m.is_file()) {
        return Err("The LFM runner archive must be a regular installed file.".into());
    }
    let receipt_path = root.join(crate::artifact_install::RECEIPT_FILE);
    if let Ok(metadata) = fs::symlink_metadata(&receipt_path) {
        if !metadata.is_file()
            || metadata.len() > 1024 * 1024
            || !crate::artifact_install::read_receipt(root).is_some_and(|r| {
                r.artifact_id == catalog::InstallDefinition::LfmAudio.artifact_id()
            })
        {
            return Err("The LFM model receipt is invalid. Reinstall from Model Hub.".into());
        }
    }

    for name in MODEL_FILES {
        if !fs::symlink_metadata(root.join(name)).is_ok_and(|m| m.is_file()) {
            return Err(format!(
                "LFM Audio {name} must be an installed regular file. Reinstall from Model Hub."
            ));
        }
        let mut input = fs::File::open(root.join(name))
            .map_err(|_| format!("LFM Audio is missing {name}. Reinstall from Model Hub."))?;
        let mut header = [0; 24];
        input
            .read_exact(&mut header)
            .map_err(|_| format!("LFM Audio {name} is empty or incomplete."))?;
        if &header[..4] != b"GGUF"
            || !matches!(u32::from_le_bytes(header[4..8].try_into().unwrap()), 2 | 3)
        {
            return Err(format!("LFM Audio {name} has an invalid GGUF header."));
        }
    }
    if !root
        .join(RUNNER_ARCHIVE)
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() > 0)
        && validate_runner(&root.join("runner")).is_err()
    {
        return Err(
            "LFM Audio native runner is missing. Reinstall the model from Model Hub.".into(),
        );
    }
    Ok(())
}
const RUNNER_MANIFEST: &str = "vox-jot-lfm-runner.json";
const DERIVATION: &str = "vox-jot-lfm-runner-2026.10.23.1";
#[derive(serde::Serialize, serde::Deserialize)]
struct RunnerManifest {
    schema: u32,
    derivation: String,
    archive: PathBuf,
    local_sha256: String,
    bytes: u64,
    files: Vec<ImportedFile>,
}
fn validate_executable(root: &Path) -> Result<(), String> {
    let metadata = fs::symlink_metadata(root.join(CLI_BINARY))
        .map_err(|_| "Select this model to prepare its native runner in Model Hub.")?;
    if !metadata.is_file() || metadata.len() == 0 {
        return Err("The LFM Audio native runner is empty. Retry preparation in Model Hub.".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Err(
                "The LFM Audio native runner is not executable. Retry preparation in Model Hub."
                    .into(),
            );
        }
    }
    Ok(())
}
pub(super) fn validate_runner(root: &Path) -> Result<(), String> {
    if !fs::symlink_metadata(root).is_ok_and(|m| m.is_dir()) {
        return Err(
            "The LFM runner folder needs preparation. Select this model in Model Hub.".into(),
        );
    }
    validate_executable(root)?;
    let path = root.join(RUNNER_MANIFEST);
    if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= 2 * 1024 * 1024) {
        return Err("Select this model to finish preparing its complete native runner.".into());
    }
    let manifest: RunnerManifest =
        serde_json::from_reader(fs::File::open(path).map_err(|e| e.to_string())?)
            .map_err(|_| "The LFM runner manifest is invalid. Retry preparation in Model Hub.")?;
    if manifest.schema != 1
        || manifest.derivation != DERIVATION
        || !manifest.archive.is_absolute()
        || manifest.local_sha256.len() != 64
        || !manifest.local_sha256.bytes().all(|b| b.is_ascii_hexdigit())
        || manifest.bytes == 0
        || manifest.files.is_empty()
        || manifest.files.len() > 4096
        || !manifest.files.iter().any(|f| f.path == CLI_BINARY)
    {
        return Err(
            "The LFM runner preparation is incomplete. Select the model to prepare it again."
                .into(),
        );
    }
    let mut seen = std::collections::HashSet::new();
    for file in manifest.files {
        crate::artifact_download::hf::validate_relative(&file.path)?;
        if !seen.insert(file.path.to_lowercase())
            || file.sha256.len() != 64
            || !file.sha256.bytes().all(|b| b.is_ascii_hexdigit())
            || !fs::symlink_metadata(root.join(&file.path))
                .is_ok_and(|m| m.is_file() && m.len() == file.bytes)
        {
            return Err(
                "LFM native runner files are missing or changed. Retry preparation in Model Hub."
                    .into(),
            );
        }
    }
    Ok(())
}
pub(super) fn validate_prepared(root: &Path) -> Result<(), String> {
    validate_source(root)?;
    validate_runner(&root.join("runner"))
}
fn hash(path: &Path, cancel: Option<&Arc<AtomicBool>>) -> Result<(String, u64), String> {
    let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut digest = Sha256::new();
    let mut bytes = 0;
    let mut buffer = [0; 64 * 1024];
    loop {
        crate::artifact_download::ensure_download_not_cancelled(cancel)?;
        let n = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        digest.update(&buffer[..n]);
        bytes += n as u64;
    }
    Ok((hex::encode(digest.finalize()), bytes))
}
fn snapshot(
    root: &Path,
    path: &Path,
    cancel: Option<&Arc<AtomicBool>>,
    files: &mut Vec<ImportedFile>,
) -> Result<(), String> {
    for entry in fs::read_dir(path).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if metadata.is_dir() {
            snapshot(root, &path, cancel, files)?;
        } else if metadata.is_file() {
            let (sha256, bytes) = hash(&path, cancel)?;
            files.push(ImportedFile {
                path: path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/"),
                sha256,
                bytes,
            });
        } else {
            return Err("LFM runner preparation contains a link or special file.".into());
        }
    }
    Ok(())
}
fn prepare_runner(
    root: &Path,
    destination: &Path,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<(), String> {
    let archive = root
        .join(RUNNER_ARCHIVE)
        .canonicalize()
        .map_err(|e| format!("LFM Audio runner archive is unavailable: {e}"))?;
    let (digest, bytes) = hash(&archive, cancel.as_ref())?;
    let local_url =
        reqwest::Url::from_file_path(&archive).map_err(|_| "Invalid local LFM archive path.")?;
    let measured = VerifiedSource::new(local_url.to_string(), digest.clone(), bytes)?;
    // This only verifies consistency of the measured local input. The output
    // receipt below is a LOCAL snapshot, not invented publisher verification.
    crate::artifact_install::extract_verified_archive(
        &archive,
        destination,
        &measured,
        cancel.as_ref(),
    )?;
    if !destination.join(CLI_BINARY).exists() {
        let mut wrappers = fs::read_dir(destination)
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .filter(|e| e.path().is_dir())
            .collect::<Vec<_>>();
        if wrappers.len() == 1 {
            let wrapper = wrappers.pop().unwrap().path();
            for entry in fs::read_dir(&wrapper).map_err(|e| e.to_string())? {
                let e = entry.map_err(|e| e.to_string())?;
                fs::rename(e.path(), destination.join(e.file_name())).map_err(|e| e.to_string())?;
            }
            fs::remove_dir(wrapper).map_err(|e| e.to_string())?;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let cli = destination.join(CLI_BINARY);
        let mut perms = fs::metadata(&cli).map_err(|e| e.to_string())?.permissions();
        perms.set_mode(perms.mode() | 0o755);
        fs::set_permissions(cli, perms).map_err(|e| e.to_string())?;
    }
    validate_executable(destination)?;
    if destination.join(RUNNER_MANIFEST).exists() {
        return Err("The LFM runner archive contains reserved preparation metadata.".into());
    }
    let mut files = Vec::new();
    snapshot(destination, destination, cancel.as_ref(), &mut files)?;
    let manifest = RunnerManifest {
        schema: 1,
        derivation: DERIVATION.into(),
        archive,
        local_sha256: digest,
        bytes,
        files,
    };
    fs::write(
        destination.join(RUNNER_MANIFEST),
        serde_json::to_vec(&manifest).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    validate_runner(destination)?;
    Ok(())
}
/// Private whole-model staging is itself the atomic transaction. It must not
/// import a second installation receipt into that complete publisher generation.
pub(super) fn materialize_stage(
    root: &Path,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<(), String> {
    crate::artifact_download::ensure_download_not_cancelled(cancel.as_ref())?;
    validate_source(root)?;
    let destination = root.join("runner");
    fs::create_dir(&destination).map_err(|e| e.to_string())?;
    prepare_runner(root, &destination, cancel)
}
/// Existing installed weights stay in place; its parent destination writer is
/// held by the caller while this derived local snapshot activates atomically.
pub(super) fn materialize(root: &Path, cancel: Option<Arc<AtomicBool>>) -> Result<(), String> {
    crate::artifact_download::ensure_download_not_cancelled(cancel.as_ref())?;
    validate_source(root)?;
    if validate_runner(&root.join("runner")).is_ok() {
        return Ok(());
    }
    let tx = DirectoryInstall::begin(
        &root.join("runner"),
        "lfm-audio-native:runner",
        cancel.clone(),
    )?;
    prepare_runner(root, tx.stage(), cancel.clone())?;
    let mut files = Vec::new();
    snapshot(tx.stage(), tx.stage(), cancel.as_ref(), &mut files)?;
    let origin = LocalImport {
        source_dir: tx.stage().canonicalize().map_err(|e| e.to_string())?,
        files,
    };
    tx.activate_import(origin, validate_runner, || Ok(()))?;
    Ok(())
}

fn prepare_installed(
    assets: &assets::Assets,
    target: &Path,
    flag: Arc<AtomicBool>,
) -> Result<(), String> {
    let _reservation = crate::artifact_install::reserve_existing_destination(target)?;
    let mut mutation = assets.begin_mutation(target)?;
    materialize(target, Some(flag))?;
    mutation.committed();
    Ok(())
}

impl TtsManager {
    fn lfm_selector(&self) -> assets::Selector {
        assets::Selector {
            store: self.tts_model_store_root(),
            routing_revision: crate::external_model_storage::routing_revision(),
        }
    }
    pub(super) fn lfm_install_target(&self) -> PathBuf {
        self.lfm_target().unwrap_or_else(|| {
            self.lfm_candidates()
                .into_iter()
                .next()
                .expect("configured LFM destination")
        })
    }
    fn lfm_candidates(&self) -> Vec<PathBuf> {
        crate::external_model_storage::expand_candidate(
            self.tts_model_store_root().join("lfm-audio-gguf"),
        )
    }
    pub(super) fn lfm_target(&self) -> Option<PathBuf> {
        self.lfm_candidates()
            .into_iter()
            .find(|p| p.exists())
            .and_then(|p| p.canonicalize().ok())
    }
    fn observe_lfm(&self) -> Result<Option<assets::Lease>, assets::AccessError> {
        self.model_assets.discover(
            &catalog::InstallDefinition::LfmAudio.artifact_id(),
            &self.lfm_selector(),
            &self.lfm_candidates(),
            &install::Validation::LfmPrepared,
        )
    }
    pub(super) fn prepare_lfm_context(&self) -> Result<LfmAudioGgufContext, String> {
        let model = self
            .model_assets
            .get(
                &catalog::InstallDefinition::LfmAudio.artifact_id(),
                &self.lfm_selector(),
            )
            .map_err(|e| e.to_string())?
            .map(Ok)
            .unwrap_or_else(|| {
                self.observe_lfm()
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| "Install LFM Audio from Model Hub.".to_string())
            })?;
        Ok(LfmAudioGgufContext::from_files(model))
    }
    pub(super) async fn prepare_lfm_selection(
        self: &Arc<Self>,
    ) -> Result<LfmAudioGgufContext, String> {
        if !SUPPORTED {
            return Err(PLATFORM_ISSUE.into());
        }
        match self.prepare_lfm_context() {
            Ok(context) => return Ok(context),
            Err(error) if self.lfm_target().is_none() => return Err(error),
            Err(_) => {}
        }
        let installation = Installation::begin(
            TTS_PROVIDER_LFM_AUDIO_GGUF_ID,
            TTS_MODEL_LFM_AUDIO_GGUF_DEFAULT_ID,
        )?;
        let manager = self.clone();
        let app = self.app_handle.clone();
        installation
            .execute(
                move |_, flag| async move {
                    let worker = manager.clone();
                    crate::artifact_download::spawn_preparation(Some(flag.clone()), move || {
                        let target = worker
                            .lfm_target()
                            .ok_or("The LFM model store is unavailable. Reconnect it and retry.")?;
                        prepare_installed(&worker.model_assets, &target, flag)?;
                        worker.prepare_lfm_context()
                    })
                    .await
                    .map_err(|e| format!("LFM Audio preparation failed: {e}"))?
                },
                move |id, phase, error| installation::emit_status(&app, id, phase, error),
            )
            .await
    }
    pub(super) fn lfm_voices(&self) -> Vec<VoiceInfo> {
        let Ok(_context) = self.prepare_lfm_context() else {
            return Vec::new();
        };
        crate::lfm_audio_gguf::VOICES
            .iter()
            .map(|(id, label, locale)| VoiceInfo {
                id: (*id).into(),
                label: (*label).into(),
                locale: Some((*locale).into()),
                engine: TtsEngineKind::LfmAudioGguf,
                installed: true,
                available: true,
            })
            .collect()
    }
    pub(super) fn lfm_readiness(&self) -> (bool, ModelReadinessState, Vec<String>, bool) {
        project_readiness(
            &self.model_assets,
            &self.lfm_selector(),
            &self.lfm_candidates(),
            SUPPORTED,
        )
    }
}
fn project_readiness(
    assets: &assets::Assets,
    selector: &assets::Selector,
    candidates: &[PathBuf],
    supported: bool,
) -> (bool, ModelReadinessState, Vec<String>, bool) {
    let target = candidates.iter().find(|p| p.exists());
    let present = target.is_some();
    let result = |state, issues| (present, state, issues, false);
    if !supported {
        return result(ModelReadinessState::Blocked, vec![PLATFORM_ISSUE.into()]);
    }
    match assets.discover(
        &catalog::InstallDefinition::LfmAudio.artifact_id(),
        selector,
        candidates,
        &install::Validation::LfmPrepared,
    ) {
        Ok(Some(lease)) => (
            true,
            ModelReadinessState::Ready,
            vec![],
            lease.is_executing(),
        ),
        Ok(None) => result(
            ModelReadinessState::Missing,
            vec!["Install LFM Audio through Model Hub.".into()],
        ),
        Err(assets::AccessError::Busy) => {
            result(ModelReadinessState::Preparing, vec![assets::BUSY.into()])
        }
        Err(error) => {
            let Some(target) = target else {
                return result(ModelReadinessState::Missing, vec![error.to_string()]);
            };
            let _read = match assets.inspect(target) {
                Ok(guard) => guard,
                Err(assets::AccessError::Busy) => {
                    return result(ModelReadinessState::Preparing, vec![assets::BUSY.into()])
                }
                Err(error) => return result(ModelReadinessState::Blocked, vec![error.to_string()]),
            };
            match validate_source(target) {
                Ok(()) => result(
                    ModelReadinessState::Installed,
                    vec!["Select this model to prepare its native runner.".into()],
                ),
                Err(issue) => result(ModelReadinessState::Blocked, vec![issue]),
            }
        }
    }
}
