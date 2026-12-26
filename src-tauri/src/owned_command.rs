//! One bounded, drained process tree for owned native commands. Exit observation
//! is event-driven; the Unix group leader is not reaped before descendants stop.
use futures_util::FutureExt;
use std::{
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt};

#[cfg(all(test, unix))]
mod tests;

#[derive(Debug)]
pub(crate) enum Failure {
    Cancelled,
    Timeout(Duration),
    OutputLimit(usize),
    Process(String),
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("Owned process was cancelled."),
            Self::Timeout(duration) => write!(
                f,
                "Owned process timed out after {}s",
                duration.as_secs_f64()
            ),
            Self::OutputLimit(limit) => write!(f, "Owned process output exceeded {limit} bytes."),
            Self::Process(message) => f.write_str(message),
        }
    }
}
impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::Process(message)
    }
}
impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        Self::Process(message.into())
    }
}
#[derive(Clone, Copy)]
pub(crate) enum Stdout {
    Tail,
    Capped(usize),
}

/// Speech CLIs preserve their bounded diagnostic tails and existing deadlines.
pub(crate) fn run_command_with_stop_flag(
    command: Command,
    stop: &AtomicBool,
    timeout: Duration,
) -> Result<Output, String> {
    run(command, stop, Some(timeout), Stdout::Tail).map_err(|error| error.to_string())
}

pub(crate) fn run(
    mut command: Command,
    stop: &AtomicBool,
    timeout: Option<Duration>,
    stdout_mode: Stdout,
) -> Result<Output, Failure> {
    if stop.load(Ordering::Acquire) {
        return Err(Failure::Cancelled);
    }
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
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::owned_speech_runtime::speech_block_on(async {
        // Register before spawning so an immediate exit cannot lose its signal.
        #[cfg(unix)]
        let mut exits = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::child())
            .map_err(|e| format!("Cannot observe owned process exit: {e}"))?;
        let mut child = tokio::process::Command::from(command)
            .kill_on_drop(false)
            .spawn()
            .map_err(|e| format!("Failed to start owned process: {e}"))?;
        #[cfg(windows)]
        let tree = match child
            .raw_handle()
            .ok_or_else(|| "Missing owned process handle.".to_string())
            .and_then(crate::process_tree::WindowsTree::attach_raw)
        {
            Ok(tree) => tree,
            Err(error) => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                return Err(error.into());
            }
        };
        #[cfg(unix)]
        let pid = child.id().expect("spawned owned child");
        let stdout = child.stdout.take().expect("piped owned stdout");
        let stderr = child.stderr.take().expect("piped owned stderr");
        let stop_tree = |child: &mut tokio::process::Child| {
            #[cfg(unix)]
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
            #[cfg(windows)]
            let _ = tree.terminate();
            let _ = child.start_kill();
        };
        let cancel = async {
            while !stop.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let run = async {
            let exit = async {
                #[cfg(unix)]
                loop {
                    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
                    let observed = unsafe {
                        libc::waitid(
                            libc::P_PID,
                            pid as libc::id_t,
                            &mut info,
                            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                        )
                    };
                    if observed != 0 {
                        return Err(Failure::Process(format!(
                            "Cannot observe owned process: {}",
                            std::io::Error::last_os_error()
                        )));
                    }
                    if info.si_signo != 0 {
                        break;
                    }
                    if exits.recv().await.is_none() {
                        return Err("Owned process exit observation ended.".into());
                    }
                }
                // WNOWAIT reserves the Unix PID even for normal completion.
                // A descendant holding output open cannot outlive this job.
                #[cfg(unix)]
                stop_tree(&mut child);
                #[cfg(windows)]
                { /* The owned job handle remains valid after root exit. */ }
                let status = child
                    .wait()
                    .await
                    .map_err(|e| format!("Cannot reap owned process: {e}"))?;
                #[cfg(windows)]
                let _ = tree.terminate();
                Ok(status)
            };
            let capture = async {
                match stdout_mode {
                    Stdout::Tail => tail(stdout).await,
                    Stdout::Capped(limit) => capped(stdout, limit).await,
                }
            };
            let (status, stdout, stderr) = tokio::try_join!(exit, capture, tail(stderr))?;
            Ok(Output {
                status,
                stdout,
                stderr,
            })
        };
        let result = std::panic::AssertUnwindSafe(async {
            tokio::select! { biased;
                _ = cancel => Err(Failure::Cancelled),
                _ = async {
                    match timeout { Some(timeout) => tokio::time::sleep(timeout).await, None => std::future::pending().await }
                } => Err(Failure::Timeout(timeout.expect("deadline branch only completes for a timeout"))),
                result = run => result,
            }
        }).catch_unwind().await.unwrap_or_else(|_| Err("Owned process supervision failed.".into()));
        // The exit future may have completed and reaped already. Never signal
        // its recycled numeric PID; in that case its group was already stopped.
        if child.id().is_some() {
            stop_tree(&mut child);
            child
                .wait()
                .await
                .map_err(|e| format!("Cannot drain the owned owned process: {e}"))?;
        }
        result
    }).map_err(Failure::Process)?
}

async fn tail(mut input: impl AsyncRead + Unpin) -> Result<Vec<u8>, Failure> {
    const LIMIT: usize = 64 * 1024;
    let mut bytes = Vec::new();
    let mut block = [0; 8192];
    loop {
        let n = input
            .read(&mut block)
            .await
            .map_err(|e| format!("Cannot drain owned process output: {e}"))?;
        if n == 0 {
            return Ok(bytes);
        }
        let excess = (bytes.len() + n).saturating_sub(LIMIT);
        if excess > 0 {
            bytes.drain(..excess);
        }
        bytes.extend_from_slice(&block[..n]);
    }
}

/// Structured helpers require the entire bounded payload, never a truncated tail.
/// Stop at the first excess byte so a continuously writing child is stopped by
/// the same owner instead of being drained forever by detached reader threads.
async fn capped(mut input: impl AsyncRead + Unpin, limit: usize) -> Result<Vec<u8>, Failure> {
    let mut bytes = Vec::new();
    let mut block = [0; 8192];
    loop {
        let count = input.read(&mut block).await.map_err(|error| {
            Failure::Process(format!("Cannot read owned process output: {error}"))
        })?;
        if count == 0 {
            return Ok(bytes);
        }
        if bytes.len().saturating_add(count) > limit {
            return Err(Failure::OutputLimit(limit));
        }
        bytes.extend_from_slice(&block[..count]);
    }
}
