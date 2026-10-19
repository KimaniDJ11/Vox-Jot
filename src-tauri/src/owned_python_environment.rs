//! Managed Python preparation shared by owned adapters; runs outside warm inference.
use crate::owned_speech_runtime::{
    managed_python_path, runtime_protocol_is_current, speech_protocol,
};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub(crate) struct PythonEnvironmentSpec {
    pub adapter_version: &'static str,
    pub requirements: &'static str,
    pub imports: &'static str,
}

pub(crate) fn python(environment: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        environment.join("Scripts/python.exe")
    }
    #[cfg(not(target_os = "windows"))]
    {
        environment.join("bin/python")
    }
}
fn receipt(core: &Path, spec: &PythonEnvironmentSpec) -> serde_json::Value {
    use sha2::Digest;
    serde_json::json!({"adapter_version":spec.adapter_version,
        "requirements_sha256":hex::encode(sha2::Sha256::digest(spec.requirements.as_bytes())),
        "core_version":speech_protocol().adapter_version,"core_root":core})
}
pub(crate) fn is_prepared(environment: &Path, core: &Path, spec: &PythonEnvironmentSpec) -> bool {
    python(environment).is_file()
        && managed_python_path(core).is_some()
        && runtime_protocol_is_current(core)
        && std::fs::read(environment.join("prepared.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .is_some_and(|actual| actual == receipt(core, spec))
}
pub(crate) fn prepare(
    environment: &Path,
    core: &Path,
    spec: &PythonEnvironmentSpec,
    cancelled: &impl Fn() -> bool,
) -> Result<PathBuf, String> {
    if cancelled() {
        return Err("Speech setup was cancelled.".into());
    }
    if is_prepared(environment, core, spec) {
        return Ok(python(environment));
    }
    let base = managed_python_path(core).ok_or("The app-managed Python core is missing.")?;
    std::fs::create_dir_all(environment)
        .map_err(|err| format!("Failed to create Speech environment: {err}"))?;
    let requirements = environment.join("requirements.txt");
    let python = python(environment);
    let mut create = Command::new(&base);
    create
        .args(["-m", "venv", "--without-pip", "--clear"])
        .arg(environment);
    run_setup(create, cancelled)?;
    std::fs::write(&requirements, spec.requirements)
        .map_err(|err| format!("Failed to save Speech requirements: {err}"))?;
    let mut install = Command::new(&base);
    install
        .args(["-m", "pip", "--python"])
        .arg(&python)
        .args(["install", "--disable-pip-version-check", "-r"])
        .arg(&requirements);
    run_setup(install, cancelled)?;
    let mut validate = Command::new(&python);
    validate.args(["-c", spec.imports]);
    run_setup(validate, cancelled)?;
    if cancelled() {
        return Err("Speech setup was cancelled.".into());
    }
    std::fs::write(
        environment.join("prepared.json"),
        serde_json::to_vec(&receipt(core, spec)).expect("valid receipt"),
    )
    .map_err(|err| format!("Failed to record Speech preparation: {err}"))?;
    Ok(python)
}

pub(crate) fn run_setup(mut command: Command, cancelled: &impl Fn() -> bool) -> Result<(), String> {
    use std::process::Stdio;
    for key in [
        "PYTHONHOME",
        "PYTHONPATH",
        "PYTHONUSERBASE",
        "__PYVENV_LAUNCHER__",
    ] {
        command.env_remove(key);
    }
    command
        .env("PYTHONNOUSERSITE", "1")
        .env("PYTHONDONTWRITEBYTECODE", "1");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("Failed to start Speech setup: {err}"))?;
    let detail = crate::utils::drain_child_stderr(
        "speech-setup",
        child.stderr.take().expect("piped stderr"),
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(20 * 60);
    let mut terminate = false;
    let result = loop {
        if cancelled() {
            terminate = true;
            break Err("Speech setup was cancelled.".into());
        }
        if std::time::Instant::now() >= deadline {
            terminate = true;
            break Err("Speech setup exceeded its 20 minute limit.".into());
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break Ok(()),
            Ok(Some(status)) => {
                break Err(format!(
                    "Speech setup failed ({status}): {}",
                    crate::utils::child_stderr_tail_snapshot(&detail, 1500)
                ))
            }
            Err(error) => {
                terminate = true;
                break Err(format!("Failed to supervise Speech setup: {error}"));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    if terminate {
        #[cfg(unix)]
        {
            unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
        }
        let _ = child.kill();
    }
    let _ = child.wait();
    result
}
