//! Vox Jot-managed GGUF inference through a pinned llama.cpp runtime.
//!
//! Model weights remain in the configured model store (including an external
//! drive). Vox Jot downloads only the small platform runtime, starts a
//! loopback-only server lazily, and keeps at most one refine model loaded.

use crate::external_model_storage::{self, ModelStorageLocation};
use crate::model_platform::ModelReadiness;
use arc_swap::ArcSwap;
use once_cell::sync::Lazy;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter};

mod process;
mod session;
use session::Owner;
static OWNER: Lazy<Arc<Owner>> = Lazy::new(|| Arc::new(Owner::default()));

pub const PROVIDER_ID: &str = crate::settings::VOX_JOT_LOCAL_PROVIDER_ID;
const RUNTIME_VERSION: &str = "b10516";
const RUNTIME_IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const SERVER_ALIAS: &str = "vox-jot-local";
const SERVER_START_TIMEOUT: Duration = Duration::from_secs(180);
const MAX_DISCOVERY_DEPTH: usize = 8;

#[derive(Debug, Clone)]
pub struct LocalGgufModel {
    pub runtime_model_id: String,
    pub title: String,
    pub path: PathBuf,
    pub relative_path: PathBuf,
    pub storage_location: ModelStorageLocation,
    pub file_size_bytes: u64,
    file_identity: FileIdentity,
}

/// Taken from metadata the existing path lookup already reads. An atomic
/// replacement must not reuse a warm server merely because its pathname matches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileIdentity {
    bytes: u64,
    #[cfg(not(unix))]
    modified: Option<std::time::SystemTime>,
    #[cfg(not(unix))]
    created: Option<std::time::SystemTime>,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(unix)]
    modified_seconds: i64,
    #[cfg(unix)]
    modified_nanos: i64,
}

impl FileIdentity {
    fn from_metadata(metadata: &fs::Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            bytes: metadata.len(),
            #[cfg(not(unix))]
            modified: metadata.modified().ok(),
            #[cfg(not(unix))]
            created: metadata.created().ok(),
            #[cfg(unix)]
            device: metadata.dev(),
            #[cfg(unix)]
            inode: metadata.ino(),
            #[cfg(unix)]
            modified_seconds: metadata.mtime(),
            #[cfg(unix)]
            modified_nanos: metadata.mtime_nsec(),
        }
    }
}

#[derive(Clone)]
struct ResolvedGguf {
    path: PathBuf,
    identity: FileIdentity,
}

impl ResolvedGguf {
    fn inspect(path: &Path) -> Option<Self> {
        let metadata = fs::metadata(path).ok()?;
        (metadata.is_file() && metadata.len() > 0).then(|| Self {
            path: path.to_path_buf(),
            identity: FileIdentity::from_metadata(&metadata),
        })
    }
}

#[derive(Debug, Clone, Copy)]
struct RuntimeBundle {
    platform_id: &'static str,
    url: &'static str,
    sha256: &'static str,
    size: u64,
}

static MODEL_PATHS: Lazy<ArcSwap<HashMap<String, PathBuf>>> =
    Lazy::new(|| ArcSwap::from_pointee(HashMap::new()));
static INSTALL_LOCK: Lazy<tokio::sync::Mutex<()>> = Lazy::new(|| tokio::sync::Mutex::new(()));

fn runtime_bundle() -> Option<RuntimeBundle> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return Some(RuntimeBundle {
        platform_id: "macos-arm64",
        url: "https://github.com/ggml-org/llama.cpp/releases/download/b10516/llama-b10516-bin-macos-arm64.tar.gz",
        sha256: "ee3324327d621026ae80c24031670e65fa62a0b23a3a027dbe2f65f240affd30",
        size: 11_089_823,
    });

    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    return Some(RuntimeBundle {
        platform_id: "macos-x64",
        url: "https://github.com/ggml-org/llama.cpp/releases/download/b10516/llama-b10516-bin-macos-x64.tar.gz",
        sha256: "b7adecf7bd2cde577ddabee8357a72409165d8104f43b4acee9f1b98cc9c447a",
        size: 11_395_897,
    });

    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    return Some(RuntimeBundle {
        platform_id: "linux-arm64",
        url: "https://github.com/ggml-org/llama.cpp/releases/download/b10516/llama-b10516-bin-ubuntu-arm64.tar.gz",
        sha256: "e7491dca79c9799fc3ae169675a79f5777d3027e31ffb08ae679e5e0a7ae3c97",
        size: 13_529_264,
    });

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    return Some(RuntimeBundle {
        platform_id: "linux-x64",
        url: "https://github.com/ggml-org/llama.cpp/releases/download/b10516/llama-b10516-bin-ubuntu-x64.tar.gz",
        sha256: "f263a91280471b4c33c4999d7c76259c0f3a0a53a0b3e692b2c0b84380137a35",
        size: 16_667_775,
    });

    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    return Some(RuntimeBundle {
        platform_id: "windows-arm64",
        url: "https://github.com/ggml-org/llama.cpp/releases/download/b10516/llama-b10516-bin-win-cpu-arm64.zip",
        sha256: "4b136692ab17009722e350d5bb8e5905f9af6bcd43d2897f0655186a9cc65db6",
        size: 12_256_210,
    });

    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    return Some(RuntimeBundle {
        platform_id: "windows-x64",
        url: "https://github.com/ggml-org/llama.cpp/releases/download/b10516/llama-b10516-bin-win-cpu-x64.zip",
        sha256: "fbbbc55e0eb2e1b07f9dcb9488616c98ed47d9003b90e15e7c8c7812c4307cd3",
        size: 18_506_923,
    });

    #[allow(unreachable_code)]
    None
}

fn runtime_executable_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "llama-server.exe"
    } else {
        "llama-server"
    }
}

fn local_llm_root(app: &AppHandle) -> Result<PathBuf, String> {
    crate::storage_paths::llm_models_dir(app)
        .map_err(|error| format!("Failed to resolve the local LLM model folder: {error}"))
}

pub fn preferred_llm_root(app: &AppHandle) -> Result<PathBuf, String> {
    if let Some(external) = external_model_storage::cached_external_root() {
        return Ok(external.join("llm"));
    }
    local_llm_root(app)
}

fn model_roots(app: &AppHandle) -> Result<Vec<(PathBuf, ModelStorageLocation)>, String> {
    let mut roots = vec![(local_llm_root(app)?, ModelStorageLocation::Local)];
    if let Some(external) = external_model_storage::cached_external_root() {
        let external = external.join("llm");
        if !roots.iter().any(|(root, _)| root == &external) {
            roots.insert(0, (external, ModelStorageLocation::External));
        }
    }
    Ok(roots)
}

fn safe_relative_id(relative_path: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for component in relative_path.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!parts.is_empty()).then(|| format!("gguf:{}", parts.join("/")))
}

fn relative_path_from_id(model_id: &str) -> Option<PathBuf> {
    let raw = model_id.strip_prefix("gguf:")?;
    let mut relative = PathBuf::new();
    for component in Path::new(raw).components() {
        match component {
            Component::Normal(part) => relative.push(part),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!relative.as_os_str().is_empty()).then_some(relative)
}

fn title_from_path(path: &Path) -> String {
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("Local GGUF");
    stem.replace(['_', '-'], " ")
        .split_whitespace()
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn collect_gguf_files(root: &Path, path: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > MAX_DISCOVERY_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "__MACOSX" || name == "runtime" {
            continue;
        }
        let child = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            collect_gguf_files(root, &child, depth + 1, out);
        } else if file_type.is_file()
            && child
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("gguf"))
            && crate::refine_models::gguf::is_entry(&child.to_string_lossy())
            && child.starts_with(root)
        {
            out.push(child);
        }
    }
}

pub fn discover_models(app: &AppHandle) -> Result<Vec<LocalGgufModel>, String> {
    let models = discover_from_roots(model_roots(app)?);
    let next_cache = models
        .iter()
        .map(|m| (m.runtime_model_id.clone(), m.path.clone()))
        .collect();
    MODEL_PATHS.store(Arc::new(next_cache));
    Ok(models)
}

fn discover_from_roots(roots: Vec<(PathBuf, ModelStorageLocation)>) -> Vec<LocalGgufModel> {
    let mut candidates = Vec::new();
    for (priority, (root, location)) in roots.into_iter().enumerate() {
        let mut files = Vec::new();
        collect_gguf_files(&root, &root, 0, &mut files);
        for path in files {
            let managed = path
                .strip_prefix(&root)
                .is_ok_and(crate::refine_models::gguf::is_managed_path);
            candidates.push((!managed, priority, root.clone(), path, location));
        }
    }
    // The app's verified install namespace wins over discovered user-provided
    // copies of the same known canonical model, including a prior local copy
    // when the configured download store is external. No source tree is deleted.
    candidates.sort_by(|a, b| (&a.0, &a.1, &a.3).cmp(&(&b.0, &b.1, &b.3)));
    let mut models = Vec::new();
    let mut seen_ids = HashSet::new();
    for (_, _, root, path, storage_location) in candidates {
        let Ok(metadata) = fs::metadata(&path) else {
            continue;
        };
        if metadata.len() == 0 {
            continue;
        }
        let Ok(relative_path) = path.strip_prefix(&root).map(Path::to_path_buf) else {
            continue;
        };
        let known_id = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(crate::refine_models::runtime_model_id_for_hf_file_name)
            .map(str::to_string);
        let Some(runtime_model_id) = known_id.or_else(|| safe_relative_id(&relative_path)) else {
            continue;
        };
        if !seen_ids.insert(runtime_model_id.clone()) {
            continue;
        }
        models.push(LocalGgufModel {
            runtime_model_id,
            title: title_from_path(&path),
            path,
            relative_path,
            storage_location,
            file_size_bytes: metadata.len(),
            file_identity: FileIdentity::from_metadata(&metadata),
        });
    }
    models
}

pub fn remember_model_path(model_id: &str, path: PathBuf) {
    MODEL_PATHS.rcu(|current| {
        let mut next = (**current).clone();
        next.insert(model_id.to_string(), path.clone());
        Arc::new(next)
    });
}

pub fn runtime_model_id_for_path(app: &AppHandle, path: &Path) -> Result<String, String> {
    if let Some(file_name) = path.file_name().and_then(|name| name.to_str()) {
        if let Some(known) = crate::refine_models::runtime_model_id_for_hf_file_name(file_name) {
            remember_model_path(known, path.to_path_buf());
            return Ok(known.to_string());
        }
    }
    for (root, _) in model_roots(app)? {
        if let Ok(relative) = path.strip_prefix(&root) {
            if let Some(id) = safe_relative_id(relative) {
                remember_model_path(&id, path.to_path_buf());
                return Ok(id);
            }
        }
    }
    Err("The GGUF model is outside Vox Jot's managed local/external LLM folders.".to_string())
}

pub fn resolve_model_path(app: &AppHandle, model_id: &str) -> Result<PathBuf, String> {
    resolve_model(app, model_id).map(|model| model.path)
}

fn resolve_model(app: &AppHandle, model_id: &str) -> Result<ResolvedGguf, String> {
    if let Some(cached) = MODEL_PATHS
        .load()
        .get(model_id)
        .and_then(|path| ResolvedGguf::inspect(path))
    {
        return Ok(cached);
    }

    if let Some(relative) = relative_path_from_id(model_id) {
        for (root, _) in model_roots(app)? {
            let candidate = root.join(&relative);
            if let Some(model) = ResolvedGguf::inspect(&candidate) {
                remember_model_path(model_id, candidate.clone());
                return Ok(model);
            }
        }
    }

    let models = discover_models(app)?;
    models
        .into_iter()
        .find(|model| model.runtime_model_id == model_id)
        .map(|model| ResolvedGguf {
            path: model.path,
            identity: model.file_identity,
        })
        .ok_or_else(|| {
            format!(
                "Local GGUF model '{model_id}' is unavailable. Reconnect its external drive or choose another refine model."
            )
        })
}

fn runtime_base_dir(app: &AppHandle, prefer_external: bool) -> Result<PathBuf, String> {
    let llm_root = if prefer_external {
        preferred_llm_root(app)?
    } else {
        local_llm_root(app)?
    };
    let bundle = runtime_bundle().ok_or_else(|| {
        "Vox Jot Local does not yet have a llama.cpp runtime for this platform.".to_string()
    })?;
    Ok(llm_root
        .join("runtime")
        .join("llama.cpp")
        .join(RUNTIME_VERSION)
        .join(bundle.platform_id))
}

fn find_runtime_executable_in(base: &Path) -> Option<PathBuf> {
    let direct = base.join(runtime_executable_name());
    if direct.is_file() {
        return Some(direct);
    }
    let nested = base.join(format!("llama-{RUNTIME_VERSION}"));
    let nested_binary = nested.join(runtime_executable_name());
    nested_binary.is_file().then_some(nested_binary)
}

pub fn runtime_executable(app: &AppHandle) -> Option<(PathBuf, ModelStorageLocation)> {
    if let Ok(local) = runtime_base_dir(app, false) {
        if let Some(binary) = verified_runtime_at(&local) {
            return Some((binary, ModelStorageLocation::Local));
        }
    }
    let external_root = external_model_storage::cached_external_root()?;
    let external_llm = external_root.join("llm");
    let bundle = runtime_bundle()?;
    let base = external_llm
        .join("runtime")
        .join("llama.cpp")
        .join(RUNTIME_VERSION)
        .join(bundle.platform_id);
    verified_runtime_at(&base).map(|binary| (binary, ModelStorageLocation::External))
}

fn runtime_artifact_id(bundle: RuntimeBundle) -> String {
    format!("llama.cpp-{RUNTIME_VERSION}-{}", bundle.platform_id)
}
fn runtime_source(
    bundle: RuntimeBundle,
) -> Result<crate::artifact_install::VerifiedSource, String> {
    crate::artifact_install::VerifiedSource::new(
        bundle.url.into(),
        bundle.sha256.into(),
        bundle.size,
    )
}
fn verified_runtime_at(base: &Path) -> Option<PathBuf> {
    let bundle = runtime_bundle()?;
    let receipt = crate::artifact_install::read_receipt(base)?;
    if receipt.artifact_id != runtime_artifact_id(bundle)
        || receipt.sources != vec![runtime_source(bundle).ok()?]
    {
        return None;
    }
    let binary = find_runtime_executable_in(base)?;
    fs::symlink_metadata(&binary)
        .is_ok_and(|m| m.is_file() && m.len() > 0)
        .then_some(binary)
}

pub fn runtime_installed(app: &AppHandle) -> bool {
    runtime_executable(app).is_some()
}

/// Catalog reads only the owner's published session; no process/file/HTTP wait.
pub fn runtime_running() -> bool {
    OWNER.running()
}

pub(crate) fn catalog_readiness(model_id: &str, installed: bool) -> ModelReadiness {
    OWNER.readiness.for_model(model_id, installed)
}

pub(crate) fn cached_catalog_readiness(model_id: &str) -> (bool, ModelReadiness) {
    let installed = MODEL_PATHS.load().contains_key(model_id);
    (installed, catalog_readiness(model_id, installed))
}

pub async fn ensure_runtime_installed(
    app: &AppHandle,
    progress_model_id: &str,
    cancel_flag: Arc<AtomicBool>,
) -> Result<PathBuf, String> {
    let base = runtime_base_dir(app, true)?;
    OWNER.register_install(&cancel_flag, &base)?;
    let _install_guard =
        crate::artifact_download::cancellable(Some(&cancel_flag), INSTALL_LOCK.lock()).await?;
    if let Some((binary, _)) = runtime_executable(app) {
        return Ok(binary);
    }
    let bundle = runtime_bundle().ok_or_else(|| {
        "Vox Jot Local does not yet have a llama.cpp runtime for this platform.".to_string()
    })?;
    // Cache outside the activated generation, keyed by the immutable digest.
    let downloads = base
        .parent()
        .ok_or("Invalid runtime parent.")?
        .join(".downloads");
    let progress_app = app.clone();
    let event_model_id = progress_model_id.to_string();
    let progress = Arc::new(move |p: crate::artifact_download::ArtifactProgress| {
        crate::artifact_download::emit_artifact_progress(&progress_app, p.clone());
        let _ = progress_app.emit("refine-download-progress", serde_json::json!({
            "model_id": event_model_id, "downloaded": p.downloaded_bytes, "total": p.total_bytes,
            "percentage": p.percentage, "stage": if p.phase == "downloading" { "downloading_runtime" } else { "installing_runtime" },
        }));
    });
    install_runtime_bundle(&base, &downloads, bundle, cancel_flag, Some(progress)).await?;
    verified_runtime_at(&base)
        .ok_or("Installed llama.cpp runtime has no verified executable.".into())
}

async fn install_runtime_bundle(
    target: &Path,
    downloads: &Path,
    bundle: RuntimeBundle,
    cancel: Arc<AtomicBool>,
    progress: Option<crate::artifact_download::ProgressCallback>,
) -> Result<(), String> {
    crate::artifact_download::archive::install(
        crate::artifact_download::archive::ArchiveInstall {
            domain: "refine-runtime".into(),
            id: runtime_artifact_id(bundle),
            target: target.to_path_buf(),
            downloads: downloads.to_path_buf(),
            source: runtime_source(bundle)?,
            checksum: None,
            local_archive: None,
            token: None,
            cancel: Some(cancel.clone()),
            progress,
            contents: crate::artifact_download::archive::Contents::RelocatableRuntime,
        },
        move |stage| {
            let binary = find_runtime_executable_in(stage)
                .ok_or("The llama.cpp archive did not contain llama-server.")?;
            if !binary.metadata().is_ok_and(|m| m.is_file() && m.len() > 0) {
                return Err("The llama.cpp runtime executable is empty.".into());
            }
            crate::artifact_install::prepare_executable(stage, &binary)?;
            process::ManagedChild::validate_version(&binary, &cancel)
        },
    )
    .await
    .map(|_| ())
}

/// A claim protects the prepared session through settings commit or execution.
pub(crate) async fn acquire(app: &AppHandle, model_id: &str) -> Result<session::Lease, String> {
    OWNER.acquire(app, model_id, None).await
}
pub(crate) async fn prepare_selection(
    app: &AppHandle,
    model_id: &str,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<session::Lease, String> {
    OWNER.acquire(app, model_id, cancel).await
}

pub async fn warm_selected_model(app: &AppHandle) -> Result<(), String> {
    let settings = crate::settings::get_settings(app);
    if !settings.post_process_enabled || settings.post_process_provider_id != PROVIDER_ID {
        return Ok(());
    }
    let Some(model_id) = settings
        .post_process_models
        .get(PROVIDER_ID)
        .filter(|value| !value.trim().is_empty())
    else {
        return Ok(());
    };
    acquire(app, model_id).await.map(|_| ())
}

pub fn stop_if_external_model() {
    OWNER.stop_external();
}

pub fn shutdown() -> Result<(), String> {
    OWNER.shutdown()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_presence_requires_the_matching_publisher_receipt() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("runtime");
        fs::create_dir(&target).unwrap();
        fs::write(
            target.join(runtime_executable_name()),
            "unverified executable",
        )
        .unwrap();
        assert!(verified_runtime_at(&target).is_none());
        let bundle = runtime_bundle().unwrap();
        for (id, source, accepted) in [
            (
                "wrong-artifact".to_string(),
                runtime_source(bundle).unwrap(),
                false,
            ),
            (
                runtime_artifact_id(bundle),
                crate::artifact_install::VerifiedSource::new(
                    bundle.url.into(),
                    "0".repeat(64),
                    bundle.size,
                )
                .unwrap(),
                false,
            ),
            (
                runtime_artifact_id(bundle),
                runtime_source(bundle).unwrap(),
                true,
            ),
        ] {
            let tx = crate::artifact_install::DirectoryInstall::begin(&target, &id, None).unwrap();
            fs::write(
                tx.stage().join(runtime_executable_name()),
                "receipt fixture",
            )
            .unwrap();
            tx.activate(vec![source], |_| Ok(())).unwrap();
            assert_eq!(verified_runtime_at(&target).is_some(), accepted);
        }
    }

    #[cfg(unix)]
    #[test]
    fn valid_version_text_with_failed_exit_preserves_the_prior_installation() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("runtime");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("prior"), "usable prior generation").unwrap();
        let bundle = runtime_bundle().unwrap();
        let tx = crate::artifact_install::DirectoryInstall::begin(
            &target,
            &runtime_artifact_id(bundle),
            None,
        )
        .unwrap();
        let binary = tx.stage().join(runtime_executable_name());
        fs::write(
            &binary,
            "#!/bin/sh\necho 'version: 0.1.2-dev (build 10516, commit b95502ba9)'\nexit 7\n",
        )
        .unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        let result = tx.activate(vec![runtime_source(bundle).unwrap()], |stage| {
            process::ManagedChild::validate_version(
                &stage.join(runtime_executable_name()),
                &Arc::new(AtomicBool::new(false)),
            )
        });
        assert!(result.unwrap_err().contains("exit successfully"));
        assert_eq!(
            fs::read_to_string(target.join("prior")).unwrap(),
            "usable prior generation"
        );
        assert!(crate::artifact_install::read_receipt(&target).is_none());
    }

    #[test]
    fn cached_file_identity_changes_after_atomic_same_path_same_size_replacement() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("model.gguf");
        let stage = root.path().join("replacement.gguf");
        fs::write(&path, "model content").unwrap();
        fs::write(&stage, "model content").unwrap();
        let prior = ResolvedGguf::inspect(&path).unwrap();
        let same = ResolvedGguf::inspect(&path).unwrap();
        assert_eq!(prior.identity, same.identity);
        // Windows rename does not replace an existing file; the real directory
        // transaction uses its platform activation primitive instead.
        fs::remove_file(&path).unwrap();
        fs::rename(stage, &path).unwrap();
        let replacement = ResolvedGguf::inspect(&path).unwrap();
        assert_eq!(prior.path, replacement.path);
        assert_eq!(prior.identity.bytes, replacement.identity.bytes);
        assert_ne!(prior.identity, replacement.identity);
    }

    #[test]
    fn cached_file_identity_rejects_empty_missing_and_directory_paths() {
        let root = tempfile::tempdir().unwrap();
        assert!(ResolvedGguf::inspect(root.path()).is_none());
        let path = root.path().join("model.gguf");
        assert!(ResolvedGguf::inspect(&path).is_none());
        fs::write(&path, "").unwrap();
        assert!(ResolvedGguf::inspect(&path).is_none());
    }

    #[test]
    fn managed_installation_wins_over_discovered_legacy_copy_and_respects_root_preference() {
        let fixture = tempfile::tempdir().unwrap();
        let local = fixture.path().join("local");
        let external = fixture.path().join("external");
        let filename = "Qwen3.5-4B-Q4_K_M.gguf";
        let old = local.join("a-user-import");
        let managed = external
            .join(crate::refine_models::gguf::INSTALL_DIRECTORY)
            .join("a".repeat(64));
        fs::create_dir_all(&old).unwrap();
        fs::create_dir_all(&managed).unwrap();
        fs::write(old.join(filename), "old model").unwrap();
        fs::write(managed.join(filename), "verified model").unwrap();
        let models = discover_from_roots(vec![
            (local.clone(), ModelStorageLocation::Local),
            (external.clone(), ModelStorageLocation::External),
        ]);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].path, managed.join(filename));
        assert!(
            old.join(filename).exists(),
            "a discovered source must never be deleted"
        );
        let local_managed = local
            .join(crate::refine_models::gguf::INSTALL_DIRECTORY)
            .join("a".repeat(64));
        fs::create_dir_all(&local_managed).unwrap();
        fs::write(local_managed.join(filename), "prior managed model").unwrap();
        let models = discover_from_roots(vec![
            (external, ModelStorageLocation::External),
            (local, ModelStorageLocation::Local),
        ]);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].path, managed.join(filename));
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[tokio::test]
    #[ignore = "downloads the pinned llama.cpp runtime into a disposable fixture and executes its real binary; no app install or model mutation"]
    async fn published_llama_runtime_installs_relocates_libraries_and_executes() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("runtime");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("prior"), "working").unwrap();
        let started = std::time::Instant::now();
        install_runtime_bundle(
            &target,
            &root.path().join("downloads"),
            runtime_bundle().unwrap(),
            Arc::new(AtomicBool::new(false)),
            None,
        )
        .await
        .unwrap();
        let binary = find_runtime_executable_in(&target).unwrap();
        // Exercise short-lived version exits repeatedly: Darwin may report
        // EPERM when the leader exits between group signaling/observation.
        for _ in 0..5 {
            process::ManagedChild::validate_version(&binary, &Arc::new(AtomicBool::new(false)))
                .unwrap();
        }
        let output = std::process::Command::new(&binary)
            .arg("--version")
            .output()
            .unwrap();
        let version = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.status.success(), "{version}");
        assert!(
            version.contains(RUNTIME_VERSION.trim_start_matches('b')),
            "{version}"
        );
        assert!(!target.join("prior").exists());
        let receipt = crate::artifact_install::read_receipt(&target).unwrap();
        assert_eq!(
            receipt.artifact_id,
            runtime_artifact_id(runtime_bundle().unwrap())
        );
        assert_eq!(
            receipt.sources,
            vec![runtime_source(runtime_bundle().unwrap()).unwrap()]
        );
        eprintln!(
            "llama_runtime_install_ms={:.3} files={} logical_bytes={} version={}",
            started.elapsed().as_secs_f64() * 1000.0,
            receipt.files,
            receipt.bytes,
            version.trim()
        );
    }

    #[test]
    fn relative_model_ids_reject_path_traversal() {
        assert!(relative_path_from_id("gguf:../secret.gguf").is_none());
        assert!(relative_path_from_id("gguf:/absolute/model.gguf").is_none());
        assert_eq!(
            relative_path_from_id("gguf:qwen/model.gguf"),
            Some(PathBuf::from("qwen/model.gguf"))
        );
    }

    #[test]
    fn discovery_ignores_hidden_cache_and_symlinks() {
        let temp = tempfile::TempDir::new().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join("model")).unwrap();
        fs::create_dir_all(root.join(".cache")).unwrap();
        fs::write(root.join("model/weights.gguf"), b"weights").unwrap();
        fs::write(root.join(".cache/duplicate.gguf"), b"weights").unwrap();
        fs::write(root.join("model/split-00001-of-00002.gguf"), b"weights").unwrap();
        fs::write(root.join("model/split-00002-of-00002.gguf"), b"weights").unwrap();
        let mut files = Vec::new();
        collect_gguf_files(root, root, 0, &mut files);
        files.sort();
        assert_eq!(
            files,
            vec![
                root.join("model/split-00001-of-00002.gguf"),
                root.join("model/weights.gguf")
            ]
        );
    }

    #[test]
    fn current_platform_runtime_is_checksum_pinned_when_supported() {
        if let Some(bundle) = runtime_bundle() {
            assert_eq!(bundle.sha256.len(), 64);
            assert!(bundle.size > 10_000_000);
            assert!(bundle.url.contains(RUNTIME_VERSION));
        }
    }
}
