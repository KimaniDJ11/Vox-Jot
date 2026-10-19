//! Vox Jot-managed GGUF inference through a pinned llama.cpp runtime.
//!
//! Model weights remain in the configured model store (including an external
//! drive). Vox Jot downloads only the small platform runtime, starts a
//! loopback-only server lazily, and keeps at most one refine model loaded.

use crate::external_model_storage::{self, ModelStorageLocation};
use once_cell::sync::Lazy;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::net::TcpListener;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tauri::{AppHandle, Emitter};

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

#[derive(Debug, Clone)]
pub struct LocalServerEndpoint {
    pub base_url: String,
    pub model_alias: &'static str,
}

#[derive(Debug, Clone, Copy)]
struct RuntimeBundle {
    platform_id: &'static str,
    url: &'static str,
    sha256: &'static str,
    size: u64,
}

#[derive(Default)]
struct RuntimeProcess {
    child: Option<Child>,
    model_path: Option<PathBuf>,
    model_identity: Option<FileIdentity>,
    port: Option<u16>,
}

static MODEL_PATHS: Lazy<RwLock<HashMap<String, PathBuf>>> =
    Lazy::new(|| RwLock::new(HashMap::new()));
static PROCESS: Lazy<Mutex<RuntimeProcess>> = Lazy::new(|| Mutex::new(RuntimeProcess::default()));
static INSTALL_LOCK: Lazy<tokio::sync::Mutex<()>> = Lazy::new(|| tokio::sync::Mutex::new(()));
static START_LOCK: Lazy<tokio::sync::Mutex<()>> = Lazy::new(|| tokio::sync::Mutex::new(()));
static USE_GENERATION: AtomicU64 = AtomicU64::new(0);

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
    *MODEL_PATHS
        .write()
        .unwrap_or_else(|error| error.into_inner()) = next_cache;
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
    MODEL_PATHS
        .write()
        .unwrap_or_else(|error| error.into_inner())
        .insert(model_id.to_string(), path);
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
        .read()
        .unwrap_or_else(|error| error.into_inner())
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
        if let Some(binary) = find_runtime_executable_in(&local) {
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
    find_runtime_executable_in(&base).map(|binary| (binary, ModelStorageLocation::External))
}

pub fn runtime_installed(app: &AppHandle) -> bool {
    runtime_executable(app).is_some()
}

pub fn runtime_running() -> bool {
    let mut process = PROCESS.lock().unwrap_or_else(|error| error.into_inner());
    let Some(child) = process.child.as_mut() else {
        return false;
    };
    match child.try_wait() {
        Ok(None) => true,
        Ok(Some(_)) | Err(_) => {
            process.child = None;
            process.model_path = None;
            process.model_identity = None;
            process.port = None;
            false
        }
    }
}

pub async fn ensure_runtime_installed(
    app: &AppHandle,
    progress_model_id: &str,
    cancel_flag: Arc<AtomicBool>,
) -> Result<PathBuf, String> {
    let _install_guard =
        crate::artifact_download::cancellable(Some(&cancel_flag), INSTALL_LOCK.lock()).await?;
    if let Some((binary, _)) = runtime_executable(app) {
        return Ok(binary);
    }
    let bundle = runtime_bundle().ok_or_else(|| {
        "Vox Jot Local does not yet have a llama.cpp runtime for this platform.".to_string()
    })?;
    let base = runtime_base_dir(app, true)?;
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
    find_runtime_executable_in(&base).ok_or("Installed llama.cpp runtime has no executable.".into())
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
            id: format!("llama.cpp-{RUNTIME_VERSION}-{}", bundle.platform_id),
            target: target.to_path_buf(),
            downloads: downloads.to_path_buf(),
            source: crate::artifact_install::VerifiedSource::new(
                bundle.url.into(),
                bundle.sha256.into(),
                bundle.size,
            )?,
            checksum: None,
            local_archive: None,
            token: None,
            cancel: Some(cancel),
            progress,
            contents: crate::artifact_download::archive::Contents::RelocatableRuntime,
        },
        |stage| {
            let binary = find_runtime_executable_in(stage)
                .ok_or("The llama.cpp archive did not contain llama-server.")?;
            if !binary.metadata().is_ok_and(|m| m.is_file() && m.len() > 0) {
                return Err("The llama.cpp runtime executable is empty.".into());
            }
            crate::artifact_install::prepare_executable(stage, &binary)
        },
    )
    .await
    .map(|_| ())
}

fn stop_process_locked(process: &mut RuntimeProcess) {
    if let Some(mut child) = process.child.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
    process.model_path = None;
    process.model_identity = None;
    process.port = None;
}

fn allocate_loopback_port() -> Result<u16, String> {
    TcpListener::bind(("127.0.0.1", 0))
        .and_then(|listener| listener.local_addr())
        .map(|address| address.port())
        .map_err(|error| format!("Failed to reserve a local LLM port: {error}"))
}

fn spawn_server(binary: &Path, model_path: &Path, port: u16) -> Result<Child, String> {
    let runtime_dir = binary
        .parent()
        .ok_or_else(|| "The llama.cpp runtime folder is invalid.".to_string())?;
    let logs_dir = runtime_dir.join("logs");
    fs::create_dir_all(&logs_dir)
        .map_err(|error| format!("Failed to create the local LLM log folder: {error}"))?;
    let log_path = logs_dir.join("llama-server.log");
    let stdout = fs::File::create(&log_path)
        .map_err(|error| format!("Failed to create the llama.cpp log: {error}"))?;
    let stderr = stdout
        .try_clone()
        .map_err(|error| format!("Failed to prepare the llama.cpp log: {error}"))?;

    let mut command = Command::new(binary);
    command
        .current_dir(runtime_dir)
        .arg("--model")
        .arg(model_path)
        .arg("--alias")
        .arg(SERVER_ALIAS)
        .arg("--host")
        .arg("127.0.0.1")
        .arg("--port")
        .arg(port.to_string())
        .arg("--cors-origins")
        .arg("localhost")
        .arg("--no-ui")
        .arg("--ctx-size")
        .arg("4096")
        .arg("--parallel")
        .arg("1")
        .arg("--reasoning")
        .arg("off")
        .arg("--jinja")
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr));
    #[cfg(target_os = "macos")]
    {
        command.arg("--n-gpu-layers").arg("99");
        command.env("DYLD_LIBRARY_PATH", runtime_dir);
    }
    #[cfg(target_os = "linux")]
    command.env("LD_LIBRARY_PATH", runtime_dir);

    command.spawn().map_err(|error| {
        format!(
            "Failed to start Vox Jot Local from '{}': {error}",
            binary.display()
        )
    })
}

async fn server_healthy(port: u16) -> bool {
    let endpoint = match crate::http_transport::Endpoint::parse(
        &format!("http://127.0.0.1:{port}/health"),
        crate::http_transport::Access::LocalOnly,
    ) {
        Ok(endpoint) => endpoint,
        Err(_) => return false,
    };
    let request = match endpoint.get() {
        Ok(request) => request,
        Err(_) => return false,
    };
    request
        .timeout(Duration::from_secs(2))
        .send()
        .await
        .is_ok_and(|response| response.status().is_success())
}

fn process_matches_and_running(model: &ResolvedGguf) -> Option<u16> {
    let mut process = PROCESS.lock().unwrap_or_else(|error| error.into_inner());
    matching_running_port(&mut process, model)
}

fn matching_running_port(process: &mut RuntimeProcess, model: &ResolvedGguf) -> Option<u16> {
    if process.model_path.as_deref() != Some(&model.path)
        || process.model_identity != Some(model.identity)
    {
        return None;
    }
    let running = process
        .child
        .as_mut()
        .is_some_and(|child| child.try_wait().is_ok_and(|status| status.is_none()));
    if running {
        process.port
    } else {
        stop_process_locked(process);
        None
    }
}

fn schedule_idle_shutdown() {
    let generation = USE_GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
    tokio::spawn(async move {
        tokio::time::sleep(RUNTIME_IDLE_TIMEOUT).await;
        if USE_GENERATION.load(Ordering::Relaxed) == generation {
            let mut process = PROCESS.lock().unwrap_or_else(|error| error.into_inner());
            stop_process_locked(&mut process);
            log::info!("Stopped idle Vox Jot Local LLM runtime");
        }
    });
}

pub async fn ensure_server(app: &AppHandle, model_id: &str) -> Result<LocalServerEndpoint, String> {
    let _start_guard = START_LOCK.lock().await;
    let model = resolve_model(app, model_id)?;
    if let Some(port) = process_matches_and_running(&model) {
        if server_healthy(port).await {
            schedule_idle_shutdown();
            return Ok(LocalServerEndpoint {
                base_url: format!("http://127.0.0.1:{port}/v1"),
                model_alias: SERVER_ALIAS,
            });
        }
    }

    let model_path = model.path;
    let binary = runtime_executable(app)
        .map(|(path, _)| path)
        .ok_or_else(|| "Set up the Vox Jot Local runtime before using this model.".to_string())?;
    let port = allocate_loopback_port()?;
    {
        let mut process = PROCESS.lock().unwrap_or_else(|error| error.into_inner());
        stop_process_locked(&mut process);
        process.child = Some(spawn_server(&binary, &model_path, port)?);
        process.model_path = Some(model_path.clone());
        process.model_identity = Some(model.identity);
        process.port = Some(port);
    }

    let started = std::time::Instant::now();
    loop {
        if server_healthy(port).await {
            log::info!(
                "Vox Jot Local loaded '{}' from {} in {:?}",
                model_id,
                model_path.display(),
                started.elapsed()
            );
            schedule_idle_shutdown();
            return Ok(LocalServerEndpoint {
                base_url: format!("http://127.0.0.1:{port}/v1"),
                model_alias: SERVER_ALIAS,
            });
        }
        {
            let mut process = PROCESS.lock().unwrap_or_else(|error| error.into_inner());
            if let Some(child) = process.child.as_mut() {
                if let Ok(Some(status)) = child.try_wait() {
                    let log_path = binary
                        .parent()
                        .map(|parent| parent.join("logs/llama-server.log"));
                    stop_process_locked(&mut process);
                    return Err(format!(
                        "Vox Jot Local stopped while loading the model ({status}). See {}.",
                        log_path
                            .as_deref()
                            .map(|path| path.display().to_string())
                            .unwrap_or_else(|| "the app log".to_string())
                    ));
                }
            }
        }
        if started.elapsed() >= SERVER_START_TIMEOUT {
            let mut process = PROCESS.lock().unwrap_or_else(|error| error.into_inner());
            stop_process_locked(&mut process);
            return Err(format!(
                "Vox Jot Local did not finish loading '{}' within {} seconds.",
                model_id,
                SERVER_START_TIMEOUT.as_secs()
            ));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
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
    ensure_server(app, model_id).await.map(|_| ())
}

pub fn stop_if_external_model() {
    let mut process = PROCESS.lock().unwrap_or_else(|error| error.into_inner());
    let is_external = process.model_path.as_deref().is_some_and(|path| {
        path.starts_with("/Volumes") || path.starts_with("/media") || path.starts_with("/mnt")
    });
    if is_external {
        stop_process_locked(&mut process);
        log::info!("Stopped Vox Jot Local because its external model drive disconnected");
    }
}

pub fn shutdown() {
    USE_GENERATION.fetch_add(1, Ordering::Relaxed);
    let mut process = PROCESS.lock().unwrap_or_else(|error| error.into_inner());
    stop_process_locked(&mut process);
}

#[cfg(test)]
mod tests {
    use super::*;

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
    #[ignore = "downloads a 105 MB publisher GGUF and the pinned runtime into disposable fixtures, then executes actual local chat inference; no app/model-store mutation or ranking"]
    async fn verified_gguf_installation_loads_and_returns_real_chat_text() {
        struct FixtureProcess(RuntimeProcess);
        impl Drop for FixtureProcess {
            fn drop(&mut self) {
                stop_process_locked(&mut self.0);
            }
        }
        fn probes(path: &Path, count: usize) -> (Vec<u64>, Vec<u64>) {
            let mut old = Vec::with_capacity(count);
            let mut new = Vec::with_capacity(count);
            for _ in 0..count {
                let start = std::time::Instant::now();
                // Match the former cached lookup, including its returned path
                // allocation; both probes perform exactly one metadata read.
                assert!(std::hint::black_box(path.is_file().then(|| path.to_path_buf())).is_some());
                old.push(start.elapsed().as_nanos() as u64);
                let start = std::time::Instant::now();
                assert!(ResolvedGguf::inspect(path).is_some());
                new.push(start.elapsed().as_nanos() as u64);
            }
            old.sort_unstable();
            new.sort_unstable();
            (old, new)
        }
        let root = tempfile::tempdir().unwrap();
        let started = std::time::Instant::now();
        let model_store = root.path().join("llm");
        let target =
            crate::refine_models::gguf::install_directory(&model_store, "diagnostic-smollm2-135m")
                .unwrap();
        let cached = root.path().join("cached.gguf");
        fs::write(&cached, "cached model metadata probe").unwrap();
        let (idle_old, idle_new) = probes(&cached, 10_000);
        let sampler = Arc::new(Mutex::new(None));
        let event_sampler = sampler.clone();
        let callback = Arc::new(move |p: crate::artifact_download::ArtifactProgress| {
            if p.phase == "downloading" {
                let mut sampler = event_sampler.lock().unwrap();
                if sampler.is_none() {
                    let path = cached.clone();
                    *sampler = Some(std::thread::spawn(move || probes(&path, 20_000)));
                }
            }
        });
        let path = crate::refine_models::gguf::install(
            &target,
            "diagnostic-smollm2-135m",
            "bartowski/SmolLM2-135M-Instruct-GGUF",
            Some("SmolLM2-135M-Instruct-Q4_K_M.gguf"),
            Arc::new(AtomicBool::new(false)),
            Some(callback),
        )
        .await
        .unwrap();
        let (busy_old, busy_new) = sampler.lock().unwrap().take().unwrap().join().unwrap();
        eprintln!("gguf_cached_metadata_probe_us idle_old_p50={:.3} idle_old_p95={:.3} idle_new_p50={:.3} idle_new_p95={:.3} idle_pairs={} busy_old_p50={:.3} busy_old_p95={:.3} busy_new_p50={:.3} busy_new_p95={:.3} busy_pairs={}",
            idle_old[idle_old.len()/2] as f64/1000.0, idle_old[idle_old.len()*95/100] as f64/1000.0,
            idle_new[idle_new.len()/2] as f64/1000.0, idle_new[idle_new.len()*95/100] as f64/1000.0, idle_new.len(),
            busy_old[busy_old.len()/2] as f64/1000.0, busy_old[busy_old.len()*95/100] as f64/1000.0,
            busy_new[busy_new.len()/2] as f64/1000.0, busy_new[busy_new.len()*95/100] as f64/1000.0, busy_new.len());
        let receipt = crate::artifact_install::read_receipt(&target).unwrap();
        assert_eq!(receipt.files, 1);
        let discovered = discover_from_roots(vec![(model_store, ModelStorageLocation::Local)]);
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].path, path);
        let prepared_ms = started.elapsed().as_secs_f64() * 1000.0;
        let runtime = root.path().join("runtime");
        install_runtime_bundle(
            &runtime,
            &root.path().join("downloads"),
            runtime_bundle().unwrap(),
            Arc::new(AtomicBool::new(false)),
            None,
        )
        .await
        .unwrap();
        let binary = find_runtime_executable_in(&runtime).unwrap();
        let port = allocate_loopback_port().unwrap();
        let resolved = ResolvedGguf::inspect(&path).unwrap();
        let mut process = FixtureProcess(RuntimeProcess {
            child: Some(spawn_server(&binary, &path, port).unwrap()),
            model_path: Some(path.clone()),
            model_identity: Some(resolved.identity),
            port: Some(port),
        });
        assert_eq!(matching_running_port(&mut process.0, &resolved), Some(port));
        let loading = std::time::Instant::now();
        while !server_healthy(port).await {
            assert!(
                process
                    .0
                    .child
                    .as_mut()
                    .unwrap()
                    .try_wait()
                    .unwrap()
                    .is_none(),
                "{}",
                fs::read_to_string(binary.parent().unwrap().join("logs/llama-server.log"))
                    .unwrap_or_default()
            );
            assert!(
                loading.elapsed() < Duration::from_secs(60),
                "model startup timed out"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let load_ms = loading.elapsed().as_secs_f64() * 1000.0;
        let endpoint = crate::http_transport::Endpoint::parse(
            &format!("http://127.0.0.1:{port}"),
            crate::http_transport::Access::LocalOnly,
        )
        .unwrap();
        let inferred = std::time::Instant::now();
        let response: serde_json::Value = endpoint
            .request(
                reqwest::Method::POST,
                endpoint.operation("v1/chat/completions").unwrap(),
            )
            .unwrap()
            .timeout(Duration::from_secs(30))
            .json(&serde_json::json!({ "model": SERVER_ALIAS, "messages": [
                {"role":"user","content":"Reply with exactly the word READY."}
            ], "max_tokens": 12, "temperature": 0, "stream": false }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let text = response["choices"][0]["message"]["content"]
            .as_str()
            .unwrap();
        assert!(!text.trim().is_empty());
        eprintln!("gguf_preparation_ms={prepared_ms:.3} model_load_ms={load_ms:.3} chat_ms={:.3} files={} bytes={} source={} text={text:?}",
            inferred.elapsed().as_secs_f64()*1000.0, receipt.files, receipt.bytes, receipt.sources[0].url);
        // A byte-identical atomically replaced generation still has a new file
        // identity. The existing warm process must never stand in for it.
        let tx = crate::artifact_install::DirectoryInstall::begin(
            &target,
            "diagnostic-smollm2-135m",
            None,
        )
        .unwrap();
        let relative = path.strip_prefix(&target).unwrap();
        fs::copy(&path, tx.stage().join(relative)).unwrap();
        let source = receipt.sources[0].clone();
        let relative_copy = relative.to_path_buf();
        tx.activate(receipt.sources.clone(), move |stage| {
            crate::artifact_install::verify_file(&stage.join(relative_copy), &source, None)
        })
        .unwrap();
        let replacement = ResolvedGguf::inspect(&path).unwrap();
        assert_ne!(replacement.identity, resolved.identity);
        assert_eq!(matching_running_port(&mut process.0, &replacement), None);
        assert!(
            server_healthy(port).await,
            "replacement must not pretend to have reloaded an old server"
        );
        process.0.child.as_mut().unwrap().kill().unwrap();
        process.0.child.as_mut().unwrap().wait().unwrap();
        stop_process_locked(&mut process.0);
        assert!(process.0.child.is_none());
        eprintln!(
            "gguf_warm_replacement_identity_rejected=true prior_server_owned_and_reaped=true"
        );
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
        let output = Command::new(binary).arg("--version").output().unwrap();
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
