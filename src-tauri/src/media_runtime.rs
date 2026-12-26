//! Background media decoding owns its child, pipes, cancellation and shutdown.
use crate::cancellation::{Cancellation, CancellationScope, Registration};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Condvar, Mutex, OnceLock};
use tokio::io::{AsyncRead, AsyncReadExt};

#[derive(Default)]
pub(crate) struct MediaRuntime {
    executable: OnceLock<Result<PathBuf, String>>,
    closing: Cancellation,
    active: Mutex<usize>,
    drained: Condvar,
    unreaped: Mutex<Vec<tokio::process::Child>>,
    shutdown_lock: Mutex<()>,
}
struct DecodeJob<'a> {
    owner: &'a MediaRuntime,
    scope: CancellationScope,
    _caller: Registration,
}
impl Drop for DecodeJob<'_> {
    fn drop(&mut self) {
        let mut active = self
            .owner
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *active -= 1;
        if *active == 0 {
            self.owner.drained.notify_all();
        }
    }
}
impl MediaRuntime {
    #[cfg(test)]
    pub(crate) fn fixture_executable(path: PathBuf) -> Self {
        let owner = Self::default();
        owner.executable.set(Ok(path)).expect("new fixture owner");
        owner
    }
    pub(crate) fn require_configured(&self) -> Result<&Path, String> {
        self.executable
            .get()
            .ok_or("The app-bundled media runtime is not configured.")?
            .as_ref()
            .map(PathBuf::as_path)
            .map_err(Clone::clone)
    }
    pub(crate) fn run_ffmpeg(
        &self,
        args: &[String],
        cancellation: &Cancellation,
    ) -> Result<std::process::Output, String> {
        let executable = self.require_configured()?;
        let mut command = Command::new(executable);
        command
            .args(["-nostdin", "-hide_banner", "-loglevel", "error"])
            .args(args);
        self.execute(command, cancellation)
    }
    /// The build gate verifies payload digests. The signed application's seal
    /// owns installed integrity. Startup caches this immutable bundle path;
    /// decoding performs no discovery, hashing, bootstrap or preparation wait.
    pub(crate) fn configure_bundle(&self, bundle: &Path) -> Result<(), String> {
        use crate::media_runtime_manifest::{platform_for, Manifest};
        let configured = (|| {
            let manifest =
                Manifest::parse(include_str!("../resources/media-runtime/manifest.json"))?;
            let platform = platform_for(std::env::consts::OS, std::env::consts::ARCH)?;
            Ok(bundle.join(&manifest.artifact(&platform)?.path))
        })();
        let result = configured.as_ref().map(|_| ()).map_err(Clone::clone);
        self.executable
            .set(configured)
            .map_err(|_| "The media decoder bundle is already configured.".to_string())?;
        result
    }

    pub(crate) fn read_file(
        &self,
        path: &str,
        target_rate: u32,
        cancellation: &Cancellation,
    ) -> Result<(Vec<f32>, u32), String> {
        if self.closing.is_cancelled() || cancellation.is_cancelled() {
            return Err("Media decoding cancelled.".into());
        }
        if path.to_ascii_lowercase().ends_with(".wav") {
            let job = self.begin(cancellation)?;
            let audio = crate::audio_toolkit::read_wav_file_as_mono_f32(Path::new(path))?;
            if job.scope.token().is_cancelled() {
                return Err("Media decoding cancelled.".into());
            }
            Ok(audio)
        } else {
            let executable = self.require_configured()?;
            self.decode(executable, path, target_rate, cancellation)
                .map(|samples| (samples, target_rate))
        }
    }
    fn begin(&self, cancellation: &Cancellation) -> Result<DecodeJob<'_>, String> {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if self.closing.is_cancelled() || cancellation.is_cancelled() {
            return Err("Media decoding cancelled.".into());
        }
        let scope = CancellationScope::child(&self.closing);
        let token = scope.token();
        let caller = cancellation.subscribe(move || token.cancel());
        *active += 1;
        Ok(DecodeJob {
            owner: self,
            scope,
            _caller: caller,
        })
    }

    /// Called by the existing deferred native shutdown worker, never WebKit.
    pub(crate) fn shutdown(&self) -> Result<(), String> {
        let _shutdown = self
            .shutdown_lock
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.closing.cancel();
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        while *active > 0 {
            active = self
                .drained
                .wait(active)
                .unwrap_or_else(|error| error.into_inner());
        }
        drop(active);
        // A failed wait retains its real child handle. Retry that wait rather
        // than signalling a numeric PID whose lifetime is now uncertain.
        let pending = std::mem::take(
            &mut *self
                .unreaped
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
        );
        let mut failure = None;
        for mut child in pending {
            if let Err(error) = tauri::async_runtime::block_on(child.wait()) {
                failure = Some(format!("Failed to reap the media decoder: {error}"));
                self.unreaped
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .push(child);
            }
        }
        failure.map_or(Ok(()), Err)
    }

    fn decode(
        &self,
        executable: &Path,
        input: &str,
        rate: u32,
        cancellation: &Cancellation,
    ) -> Result<Vec<f32>, String> {
        if rate == 0 {
            return Err("A positive media sample rate is required.".into());
        }
        let mut command = Command::new(executable);
        command.args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
            input,
            "-f",
            "f32le",
            "-acodec",
            "pcm_f32le",
            "-ac",
            "1",
            "-ar",
            &rate.to_string(),
            "-",
        ]);
        let output = self.execute(command, cancellation)?;
        if !output.status.success() {
            return Err(format!(
                "ffmpeg exited with status {:?}: {}",
                output.status.code(),
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        pcm(output.stdout)
    }

    fn execute(
        &self,
        mut command: Command,
        cancellation: &Cancellation,
    ) -> Result<std::process::Output, String> {
        let job = self.begin(cancellation)?;
        let token = job.scope.token();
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
        // Cached app IO; the caller already runs on a background worker. Pipe
        // reads stay event-driven, with no polling interval or added delay.
        tauri::async_runtime::block_on(async {
            if token.is_cancelled() {
                return Err("Media decoding cancelled.".into());
            }
            let mut child = tokio::process::Command::from(command)
                // This owner performs explicit stop/reap. An automatic drop
                // kill must not signal a PID after an uncertain wait failure.
                .kill_on_drop(false)
                .spawn()
                .map_err(|error| format!("Could not start the media decoder: {error}"))?;
            #[cfg(windows)]
            let tree = match child
                .raw_handle()
                .ok_or_else(|| "The media process handle is unavailable.".to_string())
                .and_then(crate::process_tree::WindowsTree::attach_raw)
            {
                Ok(tree) => tree,
                Err(error) => {
                    let _ = child.start_kill();
                    if let Err(wait_error) = child.wait().await {
                        self.unreaped
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .push(child);
                        return Err(format!(
                            "{error}; failed to reap the media decoder: {wait_error}"
                        ));
                    }
                    return Err(error);
                }
            };
            let stdout = child.stdout.take().expect("piped media stdout");
            let stderr = child.stderr.take().expect("piped media stderr");
            let streams = async {
                let stdout = async {
                    let mut bytes = Vec::new();
                    let mut stdout = stdout;
                    stdout
                        .read_to_end(&mut bytes)
                        .await
                        .map(|_| bytes)
                        .map_err(|error| error.to_string())
                };
                tokio::try_join!(stdout, stderr_tail(stderr))
            };
            // Only this worker signals a PID. It drains/drops pipes BEFORE
            // wait/reap, so cancellation cannot target a recycled process ID.
            use futures_util::FutureExt;
            let result = std::panic::AssertUnwindSafe(async {
                tokio::select! { biased;
                    _ = token.cancelled() => Err("Media decoding cancelled.".into()),
                    result = streams => result,
                }
            })
            .catch_unwind()
            .await
            .unwrap_or_else(|_| Err("Media decoding failed while reading its output.".into()));
            let stop = |child: &mut tokio::process::Child| {
                #[cfg(unix)]
                if let Some(pid) = child.id() {
                    unsafe {
                        libc::kill(-(pid as i32), libc::SIGKILL);
                    }
                }
                #[cfg(windows)]
                let _ = tree.terminate();
                let _ = child.start_kill();
            };
            if result.is_err() || token.is_cancelled() {
                stop(&mut child);
            }
            // Closing both pipes is not process completion. Some failed tools
            // close output and remain alive; their wait is cancellable, too.
            let waited = std::panic::AssertUnwindSafe(async {
                tokio::select! { biased;
                    _ = token.cancelled() => { stop(&mut child); child.wait().await },
                    status = child.wait() => status,
                }
            })
            .catch_unwind()
            .await;
            let waited = match waited {
                Ok(result) => result,
                Err(_) => {
                    stop(&mut child);
                    child.wait().await
                }
            };
            let status: ExitStatus = match waited {
                Ok(status) => status,
                Err(error) => {
                    self.unreaped
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .push(child);
                    return Err(format!("Failed to reap the media decoder: {error}"));
                }
            };
            if token.is_cancelled() {
                return Err("Media decoding cancelled.".into());
            }
            let (stdout, stderr) = result?;
            Ok(std::process::Output {
                status,
                stdout,
                stderr,
            })
        })
    }
}

async fn stderr_tail(mut input: impl AsyncRead + Unpin) -> Result<Vec<u8>, String> {
    const LIMIT: usize = 4096;
    let mut tail = Vec::new();
    let mut chunk = [0_u8; LIMIT];
    loop {
        let count = input
            .read(&mut chunk)
            .await
            .map_err(|error| error.to_string())?;
        if count == 0 {
            return Ok(tail);
        }
        let excess = (tail.len() + count).saturating_sub(LIMIT);
        if excess > 0 {
            tail.drain(..excess);
        }
        tail.extend_from_slice(&chunk[..count]);
    }
}
fn pcm(bytes: Vec<u8>) -> Result<Vec<f32>, String> {
    if bytes.is_empty() {
        return Err("ffmpeg produced no audio data".into());
    }
    if !bytes.len().is_multiple_of(4) {
        return Err(format!(
            "ffmpeg output byte length {} is not a multiple of 4 (f32le)",
            bytes.len()
        ));
    }
    let mut samples = Vec::with_capacity(bytes.len() / 4);
    for chunk in bytes.as_chunks::<4>().0 {
        samples.push(f32::from_le_bytes(*chunk));
    }
    Ok(samples)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    #[test]
    fn pcm_preserves_samples_and_rejects_empty_or_truncated_data() {
        let expected = [0.125_f32, -0.75, 1.0, 0.0];
        let bytes = expected
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        assert_eq!(pcm(bytes).unwrap(), expected);
        assert!(pcm(Vec::new()).is_err());
        assert!(pcm(vec![0; 3]).is_err());
    }

    #[test]
    fn startup_uses_one_bundle_path_and_never_adopts_a_path_executable() {
        let owner = MediaRuntime::default();
        let bundle = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/media-runtime");
        if let Err(error) = owner.configure_bundle(&bundle) {
            assert!(error.contains("unavailable"));
            assert!(owner
                .configure_bundle(Path::new("/different-runtime"))
                .is_err());
            assert!(owner
                .read_file("not-opened.mp3", 16000, &Cancellation::default())
                .unwrap_err()
                .contains("unavailable"));
            return;
        }
        let actual = owner.executable.get().unwrap().as_ref().unwrap();
        assert!(actual.is_absolute());
        assert!(actual.starts_with(&bundle));
        assert!(owner
            .configure_bundle(Path::new("/different-runtime"))
            .is_err());
        assert_eq!(owner.executable.get().unwrap().as_ref().unwrap(), actual);
    }

    #[test]
    #[ignore = "requires the real five-format fixture directory; validates the app-bundled decoder path"]
    fn bundled_media_formats_are_decodable_and_cached_path_needs_no_setup() {
        let directory = PathBuf::from(
            std::env::var("VOX_JOT_TEST_MEDIA_FORMATS").expect("five-format fixtures"),
        );
        let owner = MediaRuntime::default();
        let start = Instant::now();
        owner
            .configure_bundle(
                &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/media-runtime"),
            )
            .unwrap();
        let configuration_us = start.elapsed().as_micros();
        // Standalone Rust tests create Tauri's global IO on first use. The app
        // already uses it during startup; record that harness cost separately.
        let start = Instant::now();
        assert!(owner
            .run_ffmpeg(&["-version".into()], &Cancellation::default())
            .unwrap()
            .status
            .success());
        let first_io_us = start.elapsed().as_micros();
        let reference = PathBuf::from(
            std::env::var("VOX_JOT_TEST_FFMPEG").expect("diagnostic baseline executable"),
        );
        let mut measurements = Vec::new();
        for extension in ["wav", "mp3", "m4a", "flac", "ogg"] {
            let path = directory.join(format!("fixture.{extension}"));
            let start = Instant::now();
            let (samples, rate) = owner
                .read_file(path.to_str().unwrap(), 16000, &Cancellation::default())
                .unwrap();
            let elapsed = start.elapsed().as_micros();
            assert_eq!(rate, 16000);
            assert!(samples.len() > 16000);
            assert!(samples.iter().all(|sample| sample.is_finite()));
            let peak = samples
                .iter()
                .map(|sample| sample.abs())
                .fold(0_f32, f32::max);
            assert!(peak > 0.01);
            let mut old = Vec::new();
            let mut new = Vec::new();
            for _ in 0..7 {
                let start = Instant::now();
                let expected = if extension == "wav" {
                    crate::audio_toolkit::read_wav_file_as_mono_f32(&path)
                        .unwrap()
                        .0
                } else {
                    let output = Command::new(&reference)
                        .args([
                            "-nostdin",
                            "-hide_banner",
                            "-loglevel",
                            "error",
                            "-i",
                            path.to_str().unwrap(),
                            "-f",
                            "f32le",
                            "-acodec",
                            "pcm_f32le",
                            "-ac",
                            "1",
                            "-ar",
                            "16000",
                            "-",
                        ])
                        .output()
                        .unwrap();
                    assert!(output.status.success());
                    pcm(output.stdout).unwrap()
                };
                old.push(start.elapsed().as_micros());
                let start = Instant::now();
                let actual = owner
                    .read_file(path.to_str().unwrap(), 16000, &Cancellation::default())
                    .unwrap()
                    .0;
                new.push(start.elapsed().as_micros());
                if extension == "m4a" {
                    // FFmpeg 9 respects AAC end padding that 8.0.1 left in this
                    // fixture. Keep the original signal length and shared
                    // waveform within float32 precision. Legacy padding can
                    // contain low-level codec ringing, so it is not literal zero.
                    let original = crate::audio_toolkit::read_wav_file_as_mono_f32(
                        &directory.join("fixture.wav"),
                    )
                    .unwrap()
                    .0
                    .len();
                    assert_eq!(actual.len(), original);
                    assert!(expected.len() >= actual.len());
                    let error = actual
                        .iter()
                        .zip(&expected)
                        .map(|(a, b)| (a - b).abs())
                        .fold(0_f32, f32::max);
                    assert!(error < f32::EPSILON, "AAC waveform error: {error}");
                } else {
                    assert!(
                        actual == expected,
                        "decoded waveform changed for {extension}"
                    );
                }
            }
            measurements.push(serde_json::json!({"format":extension,"rate":rate,"samples":samples.len(),"peak":peak,"first_decode_us":elapsed,"old_us":old,"new_us":new}));
        }
        let start = Instant::now();
        std::thread::scope(|threads| {
            let first = threads.spawn(|| {
                owner.read_file(
                    directory.join("fixture.mp3").to_str().unwrap(),
                    16000,
                    &Cancellation::default(),
                )
            });
            let second = threads.spawn(|| {
                owner.read_file(
                    directory.join("fixture.m4a").to_str().unwrap(),
                    16000,
                    &Cancellation::default(),
                )
            });
            assert!(first.join().unwrap().unwrap().0.len() > 16000);
            assert!(second.join().unwrap().unwrap().0.len() > 16000);
        });
        let concurrent_pair_us = start.elapsed().as_micros();
        owner.shutdown().unwrap();
        if let Ok(path) = std::env::var("VOX_JOT_TEST_MEDIA_RESULTS") {
            std::fs::write(
                path,
                serde_json::to_vec_pretty(
                    &serde_json::json!({"configure_us":configuration_us,"first_io_us":first_io_us,"concurrent_pair_us":concurrent_pair_us,"formats":measurements}),
                )
                .unwrap(),
            )
            .unwrap();
        }
    }

    #[test]
    fn wav_preserves_native_rate_and_pre_cancel_never_opens_a_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("audio.wav");
        let mut writer = hound::WavWriter::create(
            &path,
            hound::WavSpec {
                channels: 2,
                sample_rate: 48000,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )
        .unwrap();
        for sample in [0.25_f32, 0.75, -0.5, 0.0] {
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
        let owner = MediaRuntime::default();
        let token = Cancellation::default();
        let (samples, rate) = owner
            .read_file(path.to_str().unwrap(), 16000, &token)
            .unwrap();
        assert_eq!(rate, 48000);
        assert_eq!(samples, vec![0.5, -0.25]);
        token.cancel();
        assert!(owner
            .read_file("never-opened.wav", 16000, &token)
            .unwrap_err()
            .contains("cancelled"));
        owner.shutdown().unwrap();
        assert!(owner
            .read_file(path.to_str().unwrap(), 16000, &Cancellation::default())
            .is_err());
    }

    #[cfg(unix)]
    fn shell(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    #[cfg(unix)]
    #[test]
    fn output_and_error_pipes_drain_concurrently_and_errors_keep_the_tail() {
        let owner = MediaRuntime::default();
        let token = Cancellation::default();
        let output = owner.execute(shell("i=0; while [ $i -lt 10000 ]; do printf 'a' >&2; i=$((i+1)); done; printf 'final error' >&2; printf 'complete audio'; exit 7"), &token).unwrap();
        assert_eq!(output.stdout, b"complete audio");
        assert_eq!(output.stderr.len(), 4096);
        assert!(output.stderr.ends_with(b"final error"));
        assert_eq!(output.status.code(), Some(7));
        assert!(owner
            .execute(Command::new("/no-such-vox-jot-decoder"), &token)
            .is_err());
        owner.shutdown().unwrap();
    }

    #[cfg(unix)]
    fn await_pid(path: &Path) -> u32 {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(text) = std::fs::read_to_string(path) {
                if let Ok(pid) = text.trim().parse() {
                    return pid;
                }
            }
            assert!(Instant::now() < deadline, "fixture did not start");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[cfg(unix)]
    fn gone(pid: u32) -> bool {
        unsafe { libc::kill(pid as i32, 0) != 0 }
    }

    #[cfg(unix)]
    #[test]
    fn active_cancel_reaps_root_and_stops_owned_descendants_without_partial_output() {
        let directory = tempfile::tempdir().unwrap();
        let pid_file = directory.path().join("root");
        let child_file = directory.path().join("child");
        let script = format!(
            "echo $$ > '{}'; sleep 30 & echo $! > '{}'; printf 'partial audio'; wait",
            pid_file.display(),
            child_file.display()
        );
        let owner = Arc::new(MediaRuntime::default());
        let token = Arc::new(Cancellation::default());
        let (worker_owner, worker_token) = (owner.clone(), token.clone());
        let worker =
            std::thread::spawn(move || worker_owner.execute(shell(&script), &worker_token));
        let root = await_pid(&pid_file);
        let descendant = await_pid(&child_file);
        let start = Instant::now();
        token.cancel();
        assert!(worker.join().unwrap().unwrap_err().contains("cancelled"));
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(gone(root));
        // A killed descendant may briefly be an OS-adopted zombie until reaped.
        if !gone(descendant) {
            let state = Command::new("ps")
                .args(["-o", "stat=", "-p", &descendant.to_string()])
                .output()
                .unwrap();
            assert!(
                gone(descendant)
                    || String::from_utf8_lossy(&state.stdout)
                        .trim()
                        .starts_with('Z')
            );
        }
        owner.shutdown().unwrap();
        assert_eq!(*owner.active.lock().unwrap(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn cancelled_or_shutdown_before_spawn_cannot_start_a_child() {
        let directory = tempfile::tempdir().unwrap();
        let marker = directory.path().join("started");
        let script = format!("touch '{}'", marker.display());
        let owner = MediaRuntime::default();
        let token = Cancellation::default();
        token.cancel();
        assert!(owner.execute(shell(&script), &token).is_err());
        owner.shutdown().unwrap();
        assert!(owner
            .execute(shell(&script), &Cancellation::default())
            .is_err());
        assert!(!marker.exists());
    }

    #[cfg(unix)]
    #[test]
    fn cancellation_after_pipe_eof_interrupts_the_process_wait() {
        let directory = tempfile::tempdir().unwrap();
        let marker = directory.path().join("started");
        let script = format!("echo $$ > '{}'; exec 1>&- 2>&-; sleep 30", marker.display());
        let owner = Arc::new(MediaRuntime::default());
        let token = Arc::new(Cancellation::default());
        let (worker_owner, worker_token) = (owner.clone(), token.clone());
        let worker =
            std::thread::spawn(move || worker_owner.execute(shell(&script), &worker_token));
        let pid = await_pid(&marker);
        std::thread::sleep(Duration::from_millis(20));
        let start = Instant::now();
        token.cancel();
        assert!(worker.join().unwrap().is_err());
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(gone(pid));
        owner.shutdown().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn separate_jobs_remain_independent_and_shutdown_waits_for_all_reaps() {
        let directory = tempfile::tempdir().unwrap();
        let owner = Arc::new(MediaRuntime::default());
        let first_token = Arc::new(Cancellation::default());
        let mut workers = Vec::new();
        let mut pids = Vec::new();
        for index in 0..2 {
            let marker = directory.path().join(index.to_string());
            let script = format!("echo $$ > '{}'; sleep 30", marker.display());
            let (worker_owner, token) = (
                owner.clone(),
                if index == 0 {
                    first_token.clone()
                } else {
                    Arc::new(Cancellation::default())
                },
            );
            workers.push(std::thread::spawn(move || {
                worker_owner.execute(shell(&script), &token)
            }));
            pids.push(await_pid(&marker));
        }
        first_token.cancel();
        assert!(workers.remove(0).join().unwrap().is_err());
        assert!(gone(pids[0]));
        assert!(!gone(pids[1]));
        owner.shutdown().unwrap();
        assert!(workers.remove(0).join().unwrap().is_err());
        assert!(gone(pids[1]));
        assert_eq!(*owner.active.lock().unwrap(), 0);
    }

    #[test]
    #[ignore = "requires a real FFmpeg executable; verifies decoded audio parity and practical timing"]
    fn real_ffmpeg_decode_matches_previous_algorithm_and_has_no_wait_timer() {
        let executable = std::path::PathBuf::from(
            std::env::var("VOX_JOT_TEST_FFMPEG").expect("validated decoder executable"),
        );
        let fixture = std::env::var("VOX_JOT_TEST_FFMPEG_AUDIO").expect("audio fixture");
        let owner = MediaRuntime::default();
        let token = Cancellation::default();
        let mut measurements = Vec::new();
        for rate in [16000, 48000] {
            let reference = || {
                Command::new(&executable)
                    .args([
                        "-nostdin",
                        "-hide_banner",
                        "-loglevel",
                        "error",
                        "-i",
                        &fixture,
                        "-f",
                        "f32le",
                        "-acodec",
                        "pcm_f32le",
                        "-ac",
                        "1",
                        "-ar",
                        &rate.to_string(),
                        "-",
                    ])
                    .output()
                    .unwrap()
            };
            let baseline = reference();
            assert!(baseline.status.success());
            let expected = pcm(baseline.stdout).unwrap();
            assert!(!expected.is_empty());
            let mut old = Vec::new();
            let mut new = Vec::new();
            for _ in 0..7 {
                let start = Instant::now();
                let output = reference();
                assert!(output.status.success());
                let reference_samples = pcm(output.stdout).unwrap();
                old.push(start.elapsed().as_micros());
                assert_eq!(reference_samples, expected);
                let start = Instant::now();
                let samples = owner.decode(&executable, &fixture, rate, &token).unwrap();
                new.push(start.elapsed().as_micros());
                assert_eq!(samples, expected);
            }
            println!(
                "media_decode_rate={rate} samples={} old_us={old:?} new_us={new:?}",
                expected.len()
            );
            measurements.push(
                serde_json::json!({"rate":rate,"samples":expected.len(),"old_us":old,"new_us":new}),
            );
        }
        owner.shutdown().unwrap();
        if let Ok(path) = std::env::var("VOX_JOT_TEST_FFMPEG_RESULTS") {
            std::fs::write(path, serde_json::to_vec_pretty(&measurements).unwrap()).unwrap();
        }
    }
}
