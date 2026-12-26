//! The exact pinned child, never a discovered port/PID. Raw provider output is
//! bounded and discarded: prompts, model metadata and credentials are not logs.
use super::{RUNTIME_VERSION, SERVER_ALIAS, SERVER_START_TIMEOUT};
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{
    atomic::{AtomicBool, AtomicU16, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

pub(super) struct ManagedChild {
    child: Option<Child>,
    reader: Option<std::thread::JoinHandle<()>>,
    observation: Arc<Output>,
    #[cfg(windows)]
    tree: crate::process_tree::WindowsTree,
}
#[cfg(windows)]
unsafe impl Send for ManagedChild {}

#[derive(Default)]
struct Output {
    port: AtomicU16,
    version: AtomicBool,
    ended: AtomicBool,
    invalid: AtomicBool,
}

fn command(binary: &Path) -> Result<Command, String> {
    let root = binary.parent().ok_or("Invalid llama.cpp runtime folder.")?;
    let mut command = Command::new(binary);
    command.current_dir(root);
    // Ambient CLI/HF/logging settings cannot change the owned endpoint, expose
    // raw request logs, download another model or turn on server tools.
    for (key, _) in std::env::vars_os() {
        if ["LLAMA_", "LLAMACPP_", "HF_", "HUGGING_FACE_"]
            .iter()
            .any(|prefix| key.to_string_lossy().starts_with(prefix))
        {
            command.env_remove(key);
        }
    }
    #[cfg(target_os = "macos")]
    command.env("DYLD_LIBRARY_PATH", root);
    #[cfg(target_os = "linux")]
    command.env("LD_LIBRARY_PATH", root);
    Ok(command)
}

impl ManagedChild {
    #[cfg(test)]
    pub(super) fn fixture(command: Command) -> Result<Self, String> {
        Self::spawn(command)
    }
    pub(super) fn server(binary: &Path, model: &Path, key: &str) -> Result<Self, String> {
        let mut command = command(binary)?;
        command
            .arg("--model")
            .arg(model)
            .args([
                "--alias",
                SERVER_ALIAS,
                "--host",
                "127.0.0.1",
                "--port",
                "0",
                "--no-ui",
                "--ctx-size",
                "4096",
                "--parallel",
                "1",
                "--reasoning",
                "off",
                "--jinja",
                "--offline",
                "--log-verbosity",
                "3",
                "--log-colors",
                "off",
                "--no-log-prefix",
                "--no-log-timestamps",
            ])
            // The credential never appears in argv, settings, receipts or logs.
            .env("LLAMA_API_KEY", key);
        #[cfg(target_os = "macos")]
        command.args(["--n-gpu-layers", "99"]);
        Self::spawn(command)
    }

    pub(super) fn validate_version(binary: &Path, cancel: &Arc<AtomicBool>) -> Result<(), String> {
        let mut command = command(binary)?;
        command.arg("--version");
        let mut child = Self::spawn(command)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        let result = child
            .wait(cancel, Duration::from_secs(10), true)
            .and_then(|_| {
                // A printed version is not a successful CLI validation. Observe
                // its actual exit without reaping away process-group identity.
                while child.is_running()? {
                    crate::artifact_download::ensure_download_not_cancelled(Some(cancel))?;
                    if Instant::now() >= deadline {
                        return Err(
                            "llama.cpp version validation did not exit before its deadline.".into(),
                        );
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                Ok(())
            });
        let status = child.stop_status()?;
        result?;
        if status.is_some_and(|status| status.success()) {
            Ok(())
        } else {
            Err("The pinned llama.cpp version command did not exit successfully.".into())
        }
    }

    fn spawn(mut command: Command) -> Result<Self, String> {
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
            .map_err(|_| "Cannot start the verified llama.cpp runtime.")?;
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
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let observation = Arc::new(Output::default());
        let output = observation.clone();
        let mut owned = Self {
            child: Some(child),
            reader: None,
            observation,
            #[cfg(windows)]
            tree,
        };
        owned.reader = Some(
            std::thread::Builder::new()
                .name("llama-control-output".into())
                .spawn(move || {
                    std::thread::scope(|scope| {
                        let other = &output;
                        scope.spawn(move || scan(stdout, other));
                        scan(stderr, &output);
                    });
                    output.ended.store(true, Ordering::Release);
                })
                .map_err(|_| "Cannot supervise llama.cpp control output.")?,
        );
        Ok(owned)
    }

    pub(super) fn wait_listener(&self, cancel: &Arc<AtomicBool>) -> Result<u16, String> {
        self.wait(cancel, SERVER_START_TIMEOUT, false)
    }

    fn wait(
        &self,
        cancel: &Arc<AtomicBool>,
        timeout: Duration,
        version: bool,
    ) -> Result<u16, String> {
        let deadline = Instant::now() + timeout;
        loop {
            crate::artifact_download::ensure_download_not_cancelled(Some(cancel))?;
            if self.observation.invalid.load(Ordering::Acquire) {
                return Err(
                    "llama.cpp returned conflicting control announcements. Retry setup.".into(),
                );
            }
            if version && self.observation.version.load(Ordering::Acquire) {
                return Ok(0);
            }
            let port = self.observation.port.load(Ordering::Acquire);
            if !version && port > 0 && self.is_running()? {
                return Ok(port);
            }
            if self.observation.ended.load(Ordering::Acquire) {
                return Err("The pinned llama.cpp runtime exited before its version/listener announcement. Retry setup; no foreign listener was adopted.".into());
            }
            if Instant::now() >= deadline {
                return Err(
                    "llama.cpp preparation timed out. Retry the model from Model Hub.".into(),
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub(super) fn is_running(&self) -> Result<bool, String> {
        let Some(child) = &self.child else {
            return Ok(false);
        };
        #[cfg(unix)]
        {
            // WNOWAIT reserves the exact PID until its private group is killed.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            if unsafe {
                libc::waitid(
                    libc::P_PID,
                    child.id() as libc::id_t,
                    &mut info,
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                )
            } != 0
            {
                return Err("Cannot observe the owned llama.cpp process. Retry shutdown.".into());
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
                _ => Err("Cannot observe the owned llama.cpp process.".into()),
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = child;
            Err("This platform cannot supervise llama.cpp.".into())
        }
    }

    pub(super) fn stop(&mut self) -> Result<(), String> {
        self.stop_status().map(|_| ())
    }
    fn stop_status(&mut self) -> Result<Option<ExitStatus>, String> {
        if self.child.is_none() {
            return Ok(None);
        }
        #[cfg(unix)]
        {
            let pid = self.child.as_ref().expect("tracked child").id();
            let result = unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
            if result != 0 {
                let error = std::io::Error::last_os_error();
                // Darwin returns EPERM for a group whose only member is an
                // unreaped exited leader (verified with posix_spawn/true).
                // WNOWAIT still reserves its PID. A live leader's permission
                // failure remains an error; descendants are signaled first.
                if cfg!(target_os = "macos") && error.raw_os_error() == Some(libc::EPERM) {
                    // A group can already be exiting before waitid publishes
                    // its terminal status. Signal the reserved root PID, then
                    // observe terminal state before accepting that Darwin result.
                    let killed = self.child.as_mut().unwrap().kill();
                    let deadline = Instant::now() + Duration::from_secs(1);
                    while self.is_running()? {
                        if killed.is_err() || Instant::now() >= deadline {
                            return Err(format!("Cannot stop the owned llama.cpp process group ({error}). Retry shutdown."));
                        }
                        std::thread::sleep(Duration::from_millis(1));
                    }
                } else if error.raw_os_error() != Some(libc::ESRCH) {
                    return Err(format!(
                        "Cannot stop the owned llama.cpp process group ({error}). Retry shutdown."
                    ));
                }
            }
        }
        #[cfg(windows)]
        self.tree
            .terminate()
            .map_err(|_| "Cannot stop the owned llama.cpp process job. Retry shutdown.")?;
        let child = self.child.as_mut().expect("tracked child");
        let _ = child.kill();
        let status = child
            .wait()
            .map_err(|_| "Cannot reap the owned llama.cpp process. Retry shutdown.")?;
        self.child = None;
        if let Some(reader) = self.reader.take() {
            reader
                .join()
                .map_err(|_| "llama.cpp control output failed to drain.")?;
        }
        Ok(Some(status))
    }
}
impl Drop for ManagedChild {
    fn drop(&mut self) {
        if let Err(issue) = self.stop() {
            log::error!("{issue}");
        }
    }
}

fn observe_line(bytes: &[u8], output: &Output) {
    let line = String::from_utf8_lossy(bytes);
    let line = line.trim();
    // These are the pinned executable's control formats, not a substring match
    // against arbitrary model/prompt output.
    if line.starts_with("version: ")
        && line.contains(&format!(
            "(build {}, commit b95502ba9)",
            RUNTIME_VERSION.trim_start_matches('b')
        ))
    {
        output.version.store(true, Ordering::Release);
    }
    let Some((prefix, address)) = line.split_once(": listening on http://127.0.0.1:") else {
        return;
    };
    if prefix.split_whitespace().collect::<Vec<_>>() != ["srv", "llama_server"] {
        return;
    }
    let Ok(port) = address.parse::<u16>() else {
        return;
    };
    if port == 0 {
        return;
    }
    if let Err(prior) = output
        .port
        .compare_exchange(0, port, Ordering::AcqRel, Ordering::Acquire)
    {
        if prior != port {
            output.invalid.store(true, Ordering::Release);
        }
    }
}

fn scan(reader: impl Read, output: &Output) {
    let mut reader = BufReader::new(reader);
    let mut pending = Vec::new();
    let mut oversized = false;
    while let Ok(bytes) = reader.fill_buf() {
        if bytes.is_empty() {
            break;
        }
        let count = bytes
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(bytes.len(), |n| n + 1);
        if pending.len().saturating_add(count) <= 16 * 1024 && !oversized {
            pending.extend_from_slice(&bytes[..count]);
        } else {
            pending.clear();
            oversized = true;
        }
        let newline = bytes[count - 1] == b'\n';
        reader.consume(count);
        if newline {
            if !oversized {
                observe_line(&pending, output);
            }
            pending.clear();
            oversized = false;
        }
    }
    if !oversized {
        observe_line(&pending, output);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn control_parser_rejects_foreign_health_prompt_noise_and_oversized_lines() {
        let output = Output::default();
        for line in [
            "listening on http://127.0.0.1:1234",
            "srv llama_server: listening on http://0.0.0.0:1234",
            "prompt: srv llama_server: listening on http://127.0.0.1:1234",
            "srv llama_server: listening on http://127.0.0.1:0",
            "srv llama_server: listening on http://127.0.0.1:1234 extra",
        ] {
            observe_line(line.as_bytes(), &output);
        }
        assert_eq!(output.port.load(Ordering::Acquire), 0);
        let mut oversized = vec![b'x'; 32 * 1024];
        oversized.extend_from_slice(b"srv llama_server: listening on http://127.0.0.1:1222\n");
        scan(oversized.as_slice(), &output);
        assert_eq!(output.port.load(Ordering::Acquire), 0);
        scan(
            &b"srv llama_server: listening on http://127.0.0.1:1234\n"[..],
            &output,
        );
        assert_eq!(output.port.load(Ordering::Acquire), 1234);
        observe_line(
            b"srv llama_server: listening on http://127.0.0.1:4567",
            &output,
        );
        assert!(output.invalid.load(Ordering::Acquire));
    }
    #[test]
    fn version_control_requires_the_pinned_build_and_commit() {
        let output = Output::default();
        observe_line(b"version: 0.1.2-dev (build 10516, commit other)", &output);
        assert!(!output.version.load(Ordering::Acquire));
        observe_line(
            b"version: 0.1.2-dev (build 10516, commit b95502ba9)",
            &output,
        );
        assert!(output.version.load(Ordering::Acquire));
    }
    #[cfg(unix)]
    #[test]
    fn an_exited_leader_is_not_reaped_before_its_owned_descendants_are_stopped() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 30 & exit 7"]);
        let mut child = ManagedChild::spawn(command).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while child.is_running().unwrap() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        // WNOWAIT still lets the exact group be signaled and both pipes drained.
        child.stop().unwrap();
        assert!(!child.is_running().unwrap());
        assert!(child.reader.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn an_exited_child_with_no_descendants_still_drains_and_reaps() {
        let mut command = Command::new("sh");
        command.args(["-c", "exit 0"]);
        let mut child = ManagedChild::spawn(command).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while child.is_running().unwrap() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        child.stop().unwrap();
        assert!(child.child.is_none());
        assert!(child.reader.is_none());
    }
}
