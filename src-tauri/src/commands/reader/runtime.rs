//! Reader package preparation is cold, coalesced and generation-owned. No
//! recording/unit-speech path enters this manager or its filesystem controls.
use arc_swap::ArcSwapOption;
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};
use tauri::Manager;

mod install;
mod job;
mod model;
use job::Job;

const SETUPTOOLS: &str = "setuptools==84.1.0";

pub(super) const CANCELLED: &str = "Reader runtime preparation was cancelled.";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Profile {
    Extract,
    Align,
}
impl Profile {
    fn index(self) -> usize {
        match self {
            Self::Extract => 0,
            Self::Align => 1,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Extract => "extract",
            Self::Align => "align",
        }
    }
    fn packages(self) -> &'static [&'static str] {
        match self {
            Self::Extract => &[
                "PyMuPDF==1.24.14",
                "python-docx==1.1.2",
                "ebooklib==0.18",
                SETUPTOOLS,
            ],
            Self::Align => &["faster-whisper==1.0.3", "requests==2.34.2", SETUPTOOLS],
        }
    }
    fn imports(self) -> &'static str {
        match self {
            Self::Extract => "import fitz,docx,ebooklib",
            Self::Align => "import faster_whisper,requests",
        }
    }
}

pub(super) trait Builder: Send + Sync + 'static {
    fn descriptor(&self, profile: Profile) -> Result<serde_json::Value, String>;
    fn build(
        &self,
        root: &Path,
        profile: Profile,
        flag: &Arc<AtomicBool>,
        claim: &Arc<std::fs::File>,
    ) -> Result<PathBuf, String>;
    fn validate(
        &self,
        root: &Path,
        python: &Path,
        profile: Profile,
        flag: &Arc<AtomicBool>,
        claim: &Arc<std::fs::File>,
    ) -> Result<(), String>;
}

trait CoreInstaller: Send + Sync {
    fn install(&self, target: &Path, flag: &Arc<AtomicBool>) -> Result<PathBuf, String>;
}
struct AppCore(Arc<crate::tts::TtsManager>);
impl CoreInstaller for AppCore {
    fn install(&self, target: &Path, flag: &Arc<AtomicBool>) -> Result<PathBuf, String> {
        crate::owned_speech_runtime::speech_block_on(
            self.0.install_reader_python_core(target, flag.clone()),
        )?
    }
}
struct Packages {
    core: Arc<dyn CoreInstaller>,
}
impl Builder for Packages {
    fn descriptor(&self, profile: Profile) -> Result<serde_json::Value, String> {
        let mut descriptor = serde_json::json!({"schema_version":1,"recipe":"reader-packages-v1","profile":profile,"packages":profile.packages(),"core":crate::tts::reader::core_descriptor()?});
        if profile == Profile::Align {
            descriptor["alignment_model"] =
                serde_json::to_value(model::descriptor()).map_err(|e| e.to_string())?;
        }
        Ok(descriptor)
    }
    fn build(
        &self,
        root: &Path,
        profile: Profile,
        flag: &Arc<AtomicBool>,
        claim: &Arc<std::fs::File>,
    ) -> Result<PathBuf, String> {
        let core = self.core.install(&root.join("core"), flag)?;
        check(flag)?;
        let python = crate::owned_speech_runtime::managed_python_path(&core)
            .ok_or("The Reader Python core is incomplete.")?;
        let mut command = clean_command(&python);
        command.current_dir(root);
        command
            .args([
                "-m",
                "pip",
                "--isolated",
                "install",
                "--disable-pip-version-check",
                "--no-input",
            ])
            .args(profile.packages())
            .arg("--report")
            .arg(root.join("prepare-report.json"));
        install::inherit(&mut command, claim.clone());
        super::run_reader_setup_command(command, flag, "Reader dependency preparation failed")?;
        if profile == Profile::Align {
            model::prepare(root, flag)?;
        }
        Ok(python)
    }
    fn validate(
        &self,
        root: &Path,
        python: &Path,
        profile: Profile,
        flag: &Arc<AtomicBool>,
        claim: &Arc<std::fs::File>,
    ) -> Result<(), String> {
        let mut command = clean_command(python);
        command.current_dir(python.parent().ok_or("Reader Python has no parent.")?);
        let validation=format!("import sys,json\nfrom importlib.metadata import version\nfor pin in json.loads(sys.argv[1]):\n    name,expected=pin.split('==')\n    actual=version(name)\n    if actual!=expected: raise RuntimeError(f'{{name}} version {{actual}} does not match {{expected}}')\n{}",profile.imports());
        command
            .args(["-c", &validation])
            .arg(serde_json::to_string(profile.packages()).map_err(|e| e.to_string())?);
        install::inherit(&mut command, claim.clone());
        super::run_reader_setup_command(command, flag, "Reader dependency validation failed")?;
        if profile == Profile::Align {
            model::validate(&root.join("alignment-model"), flag)?;
        }
        Ok(())
    }
}

fn clean_command(python: &Path) -> Command {
    let mut command = Command::new(python);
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
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONUNBUFFERED", "1");
    command
}
fn check(flag: &AtomicBool) -> Result<(), String> {
    if flag.load(Ordering::Acquire) {
        Err(CANCELLED.into())
    } else {
        Ok(())
    }
}

pub(super) struct Generation {
    python: PathBuf,
    root: PathBuf,
    claim: Arc<std::fs::File>,
}
#[derive(Clone)]
pub(crate) struct Lease(Arc<Generation>);
impl Lease {
    pub(crate) fn command(&self) -> Command {
        let mut command = clean_command(self.python());
        install::inherit(&mut command, self.0.claim.clone());
        command
    }
    pub(crate) fn alignment_model(&self) -> PathBuf {
        self.0.root.join("alignment-model")
    }
    pub(crate) fn python(&self) -> &Path {
        &self.0.python
    }
}

#[derive(Default)]
struct Slot {
    current: ArcSwapOption<Generation>,
    pending: Mutex<Option<Arc<Job>>>,
}
pub(super) struct Owner {
    root: PathBuf,
    slots: [Slot; 2],
    closed: AtomicBool,
    builder: Arc<dyn Builder>,
}
impl Owner {
    fn new(root: PathBuf, builder: Arc<dyn Builder>) -> Arc<Self> {
        Arc::new(Self {
            root,
            slots: Default::default(),
            closed: AtomicBool::new(false),
            builder,
        })
    }
    pub(super) fn ensure(
        self: &Arc<Self>,
        profile: Profile,
        flag: Arc<AtomicBool>,
    ) -> Result<Lease, String> {
        loop {
            check(&flag)?;
            if self.closed.load(Ordering::Acquire) {
                return Err("Reader runtime is shutting down.".into());
            }
            let slot = &self.slots[profile.index()];
            if let Some(current) = slot.current.load_full() {
                return Ok(Lease(current));
            }
            let (job, started, subscription) = {
                let mut pending = slot.pending.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(job) = pending.as_ref() {
                    let job = job.clone();
                    let subscription = job.subscribe(flag.clone())?;
                    (job, false, subscription)
                } else {
                    let job = Job::new();
                    let subscription = job.subscribe(flag.clone())?;
                    *pending = Some(job.clone());
                    (job, true, subscription)
                }
            };
            if started {
                let (owner, job) = (self.clone(), job.clone());
                let failure = job.clone();
                if let Err(error) = std::thread::Builder::new()
                    .name(format!("reader-{}-setup", profile.name()))
                    .spawn(move || owner.prepare(profile, job))
                {
                    failure.finish(Err(format!("Cannot start Reader preparation: {error}")));
                    let mut pending = slot.pending.lock().unwrap_or_else(|e| e.into_inner());
                    if pending.as_ref().is_some_and(|p| Arc::ptr_eq(p, &failure)) {
                        pending.take();
                    }
                }
            }
            if let Some(subscription) = subscription {
                let result = subscription.wait()?;
                check(&flag)?;
                if self.closed.load(Ordering::Acquire) {
                    return Err("Reader runtime is shutting down.".into());
                }
                return Ok(result);
            }
            // An all-cancelled job is draining. New requests cannot revive its
            // flag or overlap another writer; wait for the exact job to finish.
            job.wait_drained(&flag)?;
        }
    }
    fn prepare(self: Arc<Self>, profile: Profile, job: Arc<Job>) {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if self.closed.load(Ordering::Acquire) {
                job.cancel();
            }
            let generation = install::prepare(&self.root, profile, &*self.builder, &job)?;
            let _publication = self.slots[profile.index()]
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            job.checkpoint()?;
            if self.closed.load(Ordering::Acquire) {
                return Err("Reader runtime is shutting down.".into());
            }
            self.slots[profile.index()]
                .current
                .store(Some(generation.clone()));
            Ok(Lease(generation))
        }))
        .unwrap_or_else(|_| Err("Reader runtime preparation failed unexpectedly.".into()));
        job.finish(outcome);
        let mut pending = self.slots[profile.index()]
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if pending.as_ref().is_some_and(|p| Arc::ptr_eq(p, &job)) {
            pending.take();
        }
    }
    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        for slot in &self.slots {
            if let Some(job) = slot
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
            {
                job.cancel();
            }
            slot.current.store(None);
        }
    }
    fn shutdown(&self, timeout: Duration) -> Result<(), String> {
        self.close();
        let deadline = Instant::now() + timeout;
        for slot in &self.slots {
            let job = slot
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(job) = job {
                job.wait_until(deadline)?;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct ReaderRuntimes {
    closed: AtomicBool,
    owner: OnceLock<Arc<Owner>>,
}
impl ReaderRuntimes {
    fn owner(app: &tauri::AppHandle) -> Result<Arc<Owner>, String> {
        let state = app.state::<Self>();
        if state.closed.load(Ordering::Acquire) {
            return Err("Reader runtime is shutting down.".into());
        }
        if let Some(owner) = state.owner.get() {
            return Ok(owner.clone());
        }
        let root = crate::storage_paths::reader_runtime_dir(app).map_err(|e| e.to_string())?;
        let tts = app
            .try_state::<Arc<crate::tts::TtsManager>>()
            .ok_or("The app-managed Python installer is unavailable.")?;
        let owner = Owner::new(
            root,
            Arc::new(Packages {
                core: Arc::new(AppCore(tts.inner().clone())),
            }),
        );
        let _ = state.owner.set(owner);
        let owner = state.owner.get().expect("Reader owner initialized").clone();
        if state.closed.load(Ordering::Acquire) {
            owner.close();
            return Err("Reader runtime is shutting down.".into());
        }
        Ok(owner)
    }
    pub(crate) fn ensure(
        app: &tauri::AppHandle,
        profile: Profile,
        flag: Arc<AtomicBool>,
    ) -> Result<Lease, String> {
        Self::owner(app)?.ensure(profile, flag)
    }
    pub(crate) fn close(app: &tauri::AppHandle) {
        let state = app.state::<Self>();
        state.closed.store(true, Ordering::Release);
        if let Some(owner) = state.owner.get() {
            owner.close();
        }
    }
    pub(crate) fn shutdown(app: &tauri::AppHandle, timeout: Duration) -> Result<(), String> {
        Self::close(app);
        app.state::<Self>()
            .owner
            .get()
            .map_or(Ok(()), |owner| owner.shutdown(timeout))
    }
}

/// Only prepared leased interpreters exist in product code. Fixture interpreters
/// keep algorithm/helper tests independent of real package installation.
#[derive(Clone, Copy)]
pub(super) enum Python<'a> {
    Prepared(&'a Lease),
    Managed {
        app: &'a tauri::AppHandle,
        flag: &'a Arc<AtomicBool>,
    },
    #[cfg(test)]
    Fixture(&'a Path),
    #[cfg(test)]
    Unavailable(&'a std::sync::atomic::AtomicUsize),
}
impl Python<'_> {
    pub(super) fn command(&self) -> Result<(Command, Option<Lease>), String> {
        match self {
            Self::Prepared(lease) => Ok((lease.command(), Some((*lease).clone()))),
            Self::Managed { app, flag } => {
                let lease = ReaderRuntimes::ensure(app, Profile::Extract, (*flag).clone())?;
                Ok((lease.command(), Some(lease)))
            }
            #[cfg(test)]
            Self::Fixture(path) => Ok((Command::new(path), None)),
            #[cfg(test)]
            Self::Unavailable(count) => {
                count.fetch_add(1, Ordering::AcqRel);
                Err("Fixture runtime unavailable".into())
            }
        }
    }
}

#[cfg(test)]
mod tests;
