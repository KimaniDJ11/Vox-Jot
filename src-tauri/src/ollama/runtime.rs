//! Cold app-managed Ollama installation and child lifetime. Ollama remains an
//! external API: neither a listening child nor /api/version is an owned model lease.
use crate::artifact_download::{self, ProgressCallback};
use crate::artifact_install::{self, VerifiedSource};
use once_cell::sync::Lazy;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, Weak,
};
use std::time::{Duration, Instant};
use tauri::AppHandle;
mod manifest;
use manifest::{Bundle, VERSION};
const LICENSE: &str = include_str!("../../resources/licenses/OLLAMA_MIT.txt");

#[derive(Clone, Debug)]
pub(crate) struct Paths {
    pub root: PathBuf,
    pub models: PathBuf,
    pub home: PathBuf,
    pub downloads: PathBuf,
}
impl Paths {
    pub(crate) fn for_app(app: &AppHandle) -> Result<Self, String> {
        Ok(Self::under(
            crate::storage_paths::llm_models_dir(app)
                .map_err(|_| "Cannot locate the app-managed Ollama store.")?,
        ))
    }
    fn under(root: PathBuf) -> Self {
        Self {
            root: root
                .join("runtime/ollama")
                .join(VERSION)
                .join(current_bundle().map_or("unsupported", |b| b.platform)),
            models: root.join("ollama-models"),
            home: root.join("ollama-state"),
            downloads: root.join("runtime/.downloads/ollama"),
        }
    }
}
fn current_bundle() -> Option<Bundle> {
    manifest::bundle(std::env::consts::OS, std::env::consts::ARCH)
}
pub(crate) fn download_bytes() -> u64 {
    current_bundle().map_or(0, |b| b.bytes)
}
fn source(bundle: &Bundle) -> Result<VerifiedSource, String> {
    VerifiedSource::new(bundle.url.into(), bundle.sha256.into(), bundle.bytes)
}
fn artifact_id(bundle: &Bundle) -> String {
    format!("ollama-{VERSION}-{}", bundle.platform)
}
pub(crate) fn installed(paths: &Paths) -> bool {
    let Some(bundle) = current_bundle() else {
        return false;
    };
    let Some(receipt) = artifact_install::read_receipt(&paths.root) else {
        return false;
    };
    receipt.artifact_id == artifact_id(&bundle)
        && receipt.sources == vec![source(&bundle).expect("pinned publisher")]
        && std::fs::symlink_metadata(paths.root.join(bundle.executable))
            .is_ok_and(|m| m.is_file() && m.len() > 0)
}

static CONTROL: Lazy<Arc<tokio::sync::Mutex<()>>> =
    Lazy::new(|| Arc::new(tokio::sync::Mutex::new(())));
static PROCESS: Mutex<Option<ManagedChild>> = Mutex::new(None);
static CANCELLATIONS: Mutex<Vec<Weak<AtomicBool>>> = Mutex::new(Vec::new());
static SHUTDOWN: AtomicBool = AtomicBool::new(false);
fn register(flag: &Arc<AtomicBool>) -> Result<(), String> {
    let mut flags = CANCELLATIONS.lock().unwrap_or_else(|e| e.into_inner());
    // Shutdown sets its latch before locking this registry. Registration either
    // precedes that drain or observes the latch while holding the same lock.
    if SHUTDOWN.load(Ordering::Acquire) || crate::app_shutdown_started() {
        return Err(artifact_download::DOWNLOAD_CANCELLED_MESSAGE.into());
    }
    flags.retain(|flag| flag.strong_count() > 0);
    if flags.len() >= 64 {
        return Err("Too many Ollama setup requests. Wait for current setup or cancel it.".into());
    }
    flags.push(Arc::downgrade(flag));
    Ok(())
}

pub(crate) async fn ensure_installed(
    paths: &Paths,
    cancel: Arc<AtomicBool>,
    progress: Option<ProgressCallback>,
) -> Result<(), String> {
    register(&cancel)?;
    let _guard = artifact_download::cancellable(Some(&cancel), CONTROL.lock()).await?;
    if installed(paths) {
        return Ok(());
    }
    let bundle=current_bundle().ok_or("There is no published app-managed Ollama runtime for this platform. Configure an external Ollama server.")?;
    install_bundle(paths, bundle, cancel, progress, None).await
}
async fn install_bundle(
    paths: &Paths,
    bundle: Bundle,
    cancel: Arc<AtomicBool>,
    progress: Option<ProgressCallback>,
    local_archive: Option<PathBuf>,
) -> Result<(), String> {
    let binary = bundle.executable;
    artifact_download::archive::install(
        artifact_download::archive::ArchiveInstall {
            domain: "refine-runtime".into(),
            id: artifact_id(&bundle),
            target: paths.root.clone(),
            downloads: paths.downloads.clone(),
            source: source(&bundle)?,
            checksum: None,
            local_archive,
            token: None,
            cancel: Some(cancel.clone()),
            progress,
            contents: artifact_download::archive::Contents::RelocatableRuntime,
        },
        move |stage| {
            artifact_install::prepare_executable(stage, &stage.join(binary))?;
            validate_version(stage, &stage.join(binary), &cancel)?;
            use std::io::Write;
            let mut notice = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(stage.join(".vox-jot-ollama-license.txt"))
                .map_err(|_| "Cannot stage the Ollama license notice.")?;
            notice
                .write_all(LICENSE.as_bytes())
                .map_err(|_| "Cannot save the Ollama license notice.")?;
            Ok(())
        },
    )
    .await
    .map(|_| ())
}

/// Deliberately points version inspection at port zero: the CLI must report its
/// compiled client version, never a globally running server's version.
fn validate_version(root: &Path, binary: &Path, cancel: &Arc<AtomicBool>) -> Result<(), String> {
    let mut command = Command::new(binary);
    command
        .arg("--version")
        .current_dir(root)
        .env("OLLAMA_HOST", "http://127.0.0.1:0");
    let mut owned = ManagedChild::spawn(
        command,
        format!("Warning: client version is {VERSION}"),
        root.to_path_buf(),
        None,
    )?;
    let result = owned.wait_marker(cancel, Duration::from_secs(10));
    owned.stop()?;
    result
}

pub(crate) async fn start(paths: &Paths, cancel: Arc<AtomicBool>) -> Result<(), String> {
    register(&cancel)?;
    let guard = artifact_download::cancellable(Some(&cancel), CONTROL.clone().lock_owned()).await?;
    artifact_download::ensure_download_not_cancelled(Some(&cancel))?;
    {
        let mut process = PROCESS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(child) = process.as_mut() {
            if !child.is_running()? {
                child.stop()?;
                *process = None;
            } else if child.root == paths.root {
                return Ok(());
            } else {
                return Err("Another app-managed Ollama runtime is active. Restart Vox Jot before changing its runtime.".into());
            }
        }
    }
    if !installed(paths) {
        return Err(
            "Install the app-managed Ollama runtime from Model Hub before starting it.".into(),
        );
    }
    let bundle = current_bundle().ok_or("This platform has no app-managed Ollama runtime.")?;
    let task_paths = paths.clone();
    let task_cancel = cancel.clone();
    // The worker retains the cancellation flag through actual startup/stop. No
    // native UI thread or dictation path waits for process preparation.
    let mut prepared = artifact_download::spawn_preparation(Some(cancel.clone()), move || {
        // The actual worker retains admission if its awaiting future is dropped.
        // Child cleanup precedes releasing that resource to a retry.
        let mut prepared = StartPreparation {
            child: None,
            _control: guard,
        };
        std::fs::create_dir_all(&task_paths.models)
            .map_err(|_| "Cannot prepare the app-managed Ollama model store.")?;
        std::fs::create_dir_all(&task_paths.home)
            .map_err(|_| "Cannot prepare the app-managed Ollama service state.")?;
        let mut command = Command::new(task_paths.root.join(bundle.executable));
        command.arg("serve").current_dir(&task_paths.root);
        // Ambient Ollama host/model/cloud settings cannot redirect this child.
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("OLLAMA_") {
                command.env_remove(key);
            }
        }
        command
            .env("OLLAMA_HOST", "127.0.0.1:11434")
            .env("OLLAMA_MODELS", &task_paths.models)
            .env("OLLAMA_NO_CLOUD", "1")
            .env("OLLAMA_KEEP_ALIVE", "30m")
            .env("OLLAMA_MAX_LOADED_MODELS", "1")
            .env("HOME", &task_paths.home)
            .env("USERPROFILE", &task_paths.home);
        prepared.child = Some(ManagedChild::spawn(
            command,
            format!("Listening on 127.0.0.1:11434 (version {VERSION})"),
            task_paths.root,
            // The pinned server logs its listener before GPU discovery. Wait
            // for discovery completion on this same child's private pipe;
            // the configured inventory request remains the HTTP validator.
            Some("vram-based default context"),
        )?);
        let child = prepared.child.as_ref().expect("just spawned");
        child.wait_marker(&task_cancel, Duration::from_secs(30))?;
        if !child.is_running()? {
            return Err("Ollama exited during startup. Retry setup.".into());
        }
        Ok::<_, String>(prepared)
    })
    .await
    .map_err(|_| "Ollama startup worker failed.")??;
    artifact_download::ensure_download_not_cancelled(Some(&cancel))?;
    let mut process = PROCESS.lock().unwrap_or_else(|e| e.into_inner());
    // Publication and shutdown share the owner lock. A child finishing after
    // shutdown began is dropped/reaped here instead of escaping its drain.
    if SHUTDOWN.load(Ordering::Acquire) || crate::app_shutdown_started() {
        return Err(artifact_download::DOWNLOAD_CANCELLED_MESSAGE.into());
    }
    *process = prepared.child.take();
    Ok(())
}

// Fields drop in declaration order: reap/drain the child before admission is
// returned, including when an abandoned blocking worker's result is discarded.
struct StartPreparation {
    child: Option<ManagedChild>,
    _control: tokio::sync::OwnedMutexGuard<()>,
}

struct ManagedChild {
    child: Option<Child>,
    reader: Option<std::thread::JoinHandle<()>>,
    marker: Arc<AtomicBool>,
    ended: Arc<AtomicBool>,
    root: PathBuf,
    #[cfg(windows)]
    tree: crate::process_tree::WindowsTree,
}
// Windows job handles are process-wide kernel references; this owner transfers
// exclusive lifetime with the Child and accesses both through its control mutex.
#[cfg(windows)]
unsafe impl Send for ManagedChild {}
impl ManagedChild {
    fn is_running(&self) -> Result<bool, String> {
        let Some(child) = &self.child else {
            return Ok(false);
        };
        #[cfg(unix)]
        {
            // Observe without reaping: this exact PID remains reserved until
            // stop signals the child's private process group.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            let result = unsafe {
                libc::waitid(
                    libc::P_PID,
                    child.id() as libc::id_t,
                    &mut info,
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                )
            };
            if result != 0 {
                return Err(
                    "Cannot observe the app-managed Ollama process. Retry shutdown.".into(),
                );
            }
            Ok(info.si_signo == 0)
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
            match unsafe {
                windows::Win32::System::Threading::WaitForSingleObject(
                    HANDLE(child.as_raw_handle()),
                    0,
                )
            } {
                WAIT_TIMEOUT => Ok(true),
                WAIT_OBJECT_0 => Ok(false),
                _ => Err("Cannot observe the app-managed Ollama process.".into()),
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = child;
            Err("This platform cannot supervise the Ollama process.".into())
        }
    }
    fn spawn(
        mut command: Command,
        expected: String,
        root: PathBuf,
        ready_message: Option<&'static str>,
    ) -> Result<Self, String> {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| "Could not start the verified Ollama executable.")?;
        #[cfg(windows)]
        let tree = {
            use std::os::windows::io::AsRawHandle;
            match crate::process_tree::WindowsTree::attach_raw(child.as_raw_handle()) {
                Ok(tree) => tree,
                Err(issue) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(issue);
                }
            }
        };
        let marker = Arc::new(AtomicBool::new(false));
        let ended = Arc::new(AtomicBool::new(false));
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let done = ended.clone();
        let found = marker.clone();
        // Both bounded pipes are drained. Version output uses stdout; serving
        // announces bind success on stderr. Neither raw stream reaches the UI/log.
        let reader = std::thread::Builder::new()
            .name("ollama-control-output".into())
            .spawn(move || {
                std::thread::scope(|scope| {
                    let expected = &expected;
                    let found = &found;
                    scope.spawn(move || scan_marker(stdout, expected, ready_message, found));
                    scan_marker(stderr, expected, ready_message, found);
                });
                done.store(true, Ordering::Release);
            });
        let mut owned = Self {
            child: Some(child),
            reader: None,
            marker,
            ended,
            root,
            #[cfg(windows)]
            tree,
        };
        owned.reader = Some(reader.map_err(|_| "Could not supervise Ollama startup output.")?);
        Ok(owned)
    }
    fn wait_marker(&self, cancel: &Arc<AtomicBool>, timeout: Duration) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        loop {
            artifact_download::ensure_download_not_cancelled(Some(cancel))?;
            if SHUTDOWN.load(Ordering::Acquire) || crate::app_shutdown_started() {
                return Err(artifact_download::DOWNLOAD_CANCELLED_MESSAGE.into());
            }
            if self.marker.load(Ordering::Acquire) {
                return Ok(());
            }
            if self.ended.load(Ordering::Acquire) {
                return Err("Ollama exited without the pinned startup/version announcement. Retry setup; no foreign listener was adopted.".into());
            }
            if Instant::now() >= deadline {
                return Err("Ollama did not announce the pinned startup/version before its deadline. Retry setup.".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn stop(&mut self) -> Result<(), String> {
        let Some(child) = self.child.as_mut() else {
            return Ok(());
        };
        // Never reap the group leader before signaling this exact owned group;
        // a zombie leader keeps its PID reserved even if startup already failed.
        #[cfg(unix)]
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
        #[cfg(windows)]
        let _ = self.tree.terminate();
        let _ = child.kill();
        child
            .wait()
            .map_err(|_| "Could not reap the owned Ollama process. Retry shutdown.")?;
        self.child = None;
        if let Some(reader) = self.reader.take() {
            reader
                .join()
                .map_err(|_| "Ollama output supervisor failed to drain.")?;
        }
        Ok(())
    }
}
impl Drop for ManagedChild {
    fn drop(&mut self) {
        if let Err(issue) = self.stop() {
            log::error!("{issue}");
        }
    }
}
fn log_message(line: &str) -> Option<&str> {
    line.split_once("msg=\"")?
        .1
        .split_once('"')
        .map(|(message, _)| message)
}

fn marker_matches(bytes: &[u8], expected: &str) -> bool {
    let line = String::from_utf8_lossy(bytes);
    line.trim() == expected || log_message(&line) == Some(expected)
}

fn scan_marker(
    reader: impl std::io::Read,
    expected: &str,
    ready_message: Option<&str>,
    found: &AtomicBool,
) {
    let mut reader = BufReader::new(reader);
    let mut pending = Vec::new();
    let mut announced = false;
    let mut line = |bytes: &[u8]| {
        announced |= marker_matches(bytes, expected);
        if announced && ready_message.is_none_or(|ready| marker_matches(bytes, ready)) {
            found.store(true, Ordering::Release);
        }
    };
    while let Ok(bytes) = reader.fill_buf() {
        if bytes.is_empty() {
            break;
        }
        for &byte in bytes {
            if byte == b'\n' {
                line(&pending);
                pending.clear();
            } else if pending.len() < 16 * 1024 {
                pending.push(byte);
            }
        }
        let used = bytes.len();
        reader.consume(used);
    }
    line(&pending);
}

pub(crate) fn shutdown() -> Result<(), String> {
    SHUTDOWN.store(true, Ordering::Release);
    for flag in CANCELLATIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter_map(Weak::upgrade)
    {
        flag.store(true, Ordering::Release);
    }
    if let Some(child) = PROCESS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        child.stop()?;
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if CANCELLATIONS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .all(|flag| flag.strong_count() == 0)
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("Ollama setup is still draining. Retry quitting after it stops.".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
#[cfg(test)]
mod tests;
