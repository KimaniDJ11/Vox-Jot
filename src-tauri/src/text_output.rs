//! One output resource: background waits/input/scripts, brief native UI calls.
//! A dispatched input is not an acknowledgement from the destination.
use crate::cancellation::{Cancellation, CancellationScope};
use crate::inference_admission::{InferenceAdmission, InferenceLease, Priority};
use crate::settings::{AppSettings, AutoSubmitKey, ClipboardHandling, PasteMethod};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::sync::Arc;
use tauri::{AppHandle, Manager};

#[cfg(any(target_os = "linux", all(test, unix)))]
pub(crate) mod input_tool;
#[cfg(any(target_os = "linux", all(test, unix)))]
pub(crate) mod linux_clipboard;
mod native;
#[cfg(any(target_os = "linux", all(test, unix)))]
pub(crate) mod wayland_clipboard;
#[cfg(any(target_os = "linux", all(test, unix)))]
pub(crate) mod x11_clipboard;
pub(crate) use native::{on_main, on_main_cleanup};
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, Type, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OutputOutcome {
    Skipped,
    Saved,
    Copied,
    Dispatched,
    Confirmed,
    Uncertain,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type, PartialEq, Eq)]
pub struct OutputReport {
    pub outcome: OutputOutcome,
    pub copied: bool,
    pub submitted: bool,
    pub message: Option<String>,
}

impl OutputReport {
    pub fn new(outcome: OutputOutcome) -> Self {
        Self {
            outcome,
            copied: false,
            submitted: false,
            message: None,
        }
    }
    pub fn failure(outcome: OutputOutcome, message: impl Into<String>) -> Self {
        Self {
            message: Some(message.into()),
            ..Self::new(outcome)
        }
    }
    pub fn dispatched(&self) -> bool {
        matches!(
            self.outcome,
            OutputOutcome::Dispatched | OutputOutcome::Confirmed
        )
    }
    pub fn allows_readback(&self) -> bool {
        // No-paste is an intentional output policy; explicitly configured
        // speech remains available. The caller's speak plan still gates it.
        self.dispatched()
            || matches!(
                self.outcome,
                OutputOutcome::Copied | OutputOutcome::Saved | OutputOutcome::Skipped
            )
    }
    pub fn succeeded(&self) -> bool {
        self.dispatched() || matches!(self.outcome, OutputOutcome::Copied | OutputOutcome::Saved)
    }
    pub fn saved(mut self) -> Self {
        if self.outcome == OutputOutcome::Skipped {
            self.outcome = OutputOutcome::Saved;
        }
        self
    }
}

pub(crate) type Guard = Arc<dyn Fn() -> bool + Send + Sync>;

#[derive(Default)]
pub(crate) struct OutputService {
    gate: Arc<InferenceAdmission>,
    shutdown: Cancellation,
    native_loop_ended: Cancellation,
    pub(crate) pending_restore: std::sync::Mutex<Option<Arc<crate::clipboard::PreparedClipboard>>>,
    cancellations: std::sync::Mutex<Vec<std::sync::Weak<Cancellation>>>,
    clipboard_generation: std::sync::atomic::AtomicU64,
    #[cfg(target_os = "linux")]
    pub(crate) linux_clipboard: std::sync::OnceLock<Result<linux_clipboard::Clipboard, String>>,
}

impl OutputService {
    #[cfg(target_os = "linux")]
    pub(crate) fn prepare_clipboard(&self) {
        self.linux_clipboard
            .get_or_init(linux_clipboard::Clipboard::start);
    }
    pub(crate) fn clipboard_generation(&self) -> u64 {
        self.clipboard_generation
            .load(std::sync::atomic::Ordering::SeqCst)
    }
    pub(crate) fn did_write_clipboard(&self) -> u64 {
        self.clipboard_generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1
    }
    pub(crate) fn register(&self, token: &Arc<Cancellation>) {
        let mut tokens = self.cancellations.lock().unwrap_or_else(|e| e.into_inner());
        tokens.retain(|token| token.strong_count() > 0);
        tokens.push(Arc::downgrade(token));
    }
    pub(crate) fn cancellation(&self) -> Arc<Cancellation> {
        let token = Arc::new(Cancellation::default());
        self.register(&token);
        token
    }
    pub(crate) fn cancel_outputs(&self) {
        let tokens =
            std::mem::take(&mut *self.cancellations.lock().unwrap_or_else(|e| e.into_inner()));
        for token in tokens.into_iter().filter_map(|token| token.upgrade()) {
            token.cancel();
        }
    }
    pub(crate) fn is_closed(&self) -> bool {
        self.gate.is_closed()
    }
    pub(crate) fn acquire(&self, cancellation: &Cancellation) -> Result<InferenceLease, String> {
        self.gate
            .acquire(Priority::Background, cancellation)
            .map_err(|e| e.to_string())
    }
    pub(crate) fn stop(&self) {
        self.shutdown.cancel();
        self.gate.close();
        self.gate.drain();
    }
    pub(crate) fn shutdown(&self, app: &AppHandle) {
        self.stop();
        let pending = self
            .pending_restore
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(pending) = pending {
            pending.apply(app);
        }
        self.stop_clipboard();
    }
    fn stop_clipboard(&self) {
        #[cfg(target_os = "linux")]
        if let Some(Ok(clipboard)) = self.linux_clipboard.get() {
            clipboard.stop();
        }
    }
    /// Last-resort Exit is already on the native thread after the UI loop.
    /// Wake callbacks which cannot run, drain their workers, and restore the
    /// still-owned clipboard directly instead of dispatching back to that loop.
    pub(crate) fn native_loop_stopped(&self, app: &AppHandle) {
        self.native_loop_ended.cancel();
        self.stop();
        let pending = self
            .pending_restore
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(pending) = pending {
            if let Err(error) = pending.apply_native(app) {
                log::warn!("Could not restore the owned clipboard at exit: {error}");
            }
        }
        self.stop_clipboard();
    }
}

/// This worker-only entry is also used by the pinned AX worker while it owns
/// the same resource. Its durable checkpoint/verification remain authoritative.
pub(crate) fn execute_owned(
    app: &AppHandle,
    text: String,
    settings: &AppSettings,
    submit: Option<AutoSubmitKey>,
    cancellation: Arc<Cancellation>,
    guard: Option<Guard>,
) -> OutputReport {
    let scope = CancellationScope::child(&cancellation);
    let token = scope.token();
    let child = Arc::downgrade(&token);
    let _shutdown = app.state::<OutputService>().shutdown.subscribe(move || {
        if let Some(child) = child.upgrade() {
            child.cancel();
        }
    });
    let mut backend = native::NativeOutput::new(app.clone(), token, guard, settings.paste_method);
    let method = backend.effective_method(settings.paste_method);
    let report = execute(&mut backend, text, settings, method, submit);
    backend.finish_clipboard(
        report.dispatched(),
        settings.clipboard_handling == ClipboardHandling::CopyToClipboard,
    );
    report
}

/// Worker-only clipboard follow-up while the caller retains the output lease.
#[cfg(all(target_os = "macos", not(vox_jot_app_store)))]
pub(crate) fn copy_owned(
    app: &AppHandle,
    text: String,
    token: Arc<Cancellation>,
) -> Result<(), String> {
    native::copy_owned(app, text, token)
}

pub(crate) async fn output(
    app: &AppHandle,
    text: String,
    settings: AppSettings,
    submit: Option<AutoSubmitKey>,
    parent: &Cancellation,
    guard: Option<Guard>,
) -> OutputReport {
    // Save/speech-only uses neither keyboard nor clipboard. It must never
    // queue behind an unrelated native output transaction or initialize input.
    if settings.paste_method == PasteMethod::None
        && settings.clipboard_handling == ClipboardHandling::DontModify
    {
        return if parent.is_cancelled() {
            OutputReport::failure(OutputOutcome::Cancelled, "Text output cancelled.")
        } else {
            OutputReport::new(OutputOutcome::Skipped)
        };
    }
    let scope = CancellationScope::child(parent);
    let token = scope.token();
    app.state::<OutputService>().register(&token);
    let app_worker = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let service = app_worker.state::<OutputService>();
        let _lease = match service.acquire(&token) {
            Ok(lease) => lease,
            Err(error) => return OutputReport::failure(OutputOutcome::Cancelled, error),
        };
        execute_owned(&app_worker, text, &settings, submit, token, guard)
    })
    .await
    .unwrap_or_else(|error| {
        OutputReport::failure(
            OutputOutcome::Uncertain,
            format!("Output worker stopped; check the destination before inserting again: {error}"),
        )
    });
    result
}

pub(crate) async fn copy(app: &AppHandle, text: String) -> Result<OutputReport, String> {
    let scope = CancellationScope::child(&app.state::<OutputService>().shutdown);
    let token = scope.token();
    let app_worker = app.clone();
    let report = tauri::async_runtime::spawn_blocking(move || {
        let service = app_worker.state::<OutputService>();
        let _lease = service.acquire(&token)?;
        native::copy_owned(&app_worker, text, token)?;
        Ok::<_, String>(OutputReport {
            copied: true,
            ..OutputReport::new(OutputOutcome::Copied)
        })
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(report)
}

trait Backend {
    fn prepare(&mut self, _method: PasteMethod, _settings: &AppSettings) -> Result<(), String> {
        Ok(())
    }
    fn check(&mut self) -> Result<(), String>;
    fn validate_destination(&mut self) -> Result<(), String> {
        self.check()
    }
    fn wait(&mut self, milliseconds: u64) -> Result<(), String>;
    fn clipboard(&mut self, text: &str) -> Result<(), String>;
    fn copy(&mut self, text: &str) -> Result<(), String>;
    fn dispatch(
        &mut self,
        text: &str,
        method: PasteMethod,
        settings: &AppSettings,
    ) -> Result<(), String>;
    fn submit(&mut self, key: AutoSubmitKey) -> Result<(), String>;
}

fn execute(
    backend: &mut impl Backend,
    mut text: String,
    settings: &AppSettings,
    method: PasteMethod,
    submit: Option<AutoSubmitKey>,
) -> OutputReport {
    if let Err(error) = backend.check() {
        return OutputReport::failure(OutputOutcome::Cancelled, error);
    }
    if settings.append_trailing_space {
        text.push(' ');
    }
    let copy = settings.clipboard_handling == ClipboardHandling::CopyToClipboard;
    if method == PasteMethod::None {
        return if copy {
            match backend.copy(&text) {
                Ok(()) => OutputReport {
                    copied: true,
                    ..OutputReport::new(OutputOutcome::Copied)
                },
                Err(error) => OutputReport::failure(OutputOutcome::Failed, error),
            }
        } else {
            OutputReport::new(OutputOutcome::Skipped)
        };
    }
    if let Err(error) = backend.prepare(method, settings) {
        let outcome = if backend.check().is_err() {
            OutputOutcome::Cancelled
        } else {
            OutputOutcome::Failed
        };
        return OutputReport::failure(outcome, error);
    }
    let clipboard = matches!(
        method,
        PasteMethod::CtrlV | PasteMethod::CtrlShiftV | PasteMethod::ShiftInsert
    );
    if clipboard {
        if let Err(error) = backend
            .clipboard(&text)
            .and_then(|_| backend.wait(settings.paste_delay_ms))
        {
            let outcome = if backend.check().is_err() {
                OutputOutcome::Cancelled
            } else {
                OutputOutcome::Failed
            };
            return OutputReport::failure(outcome, error);
        }
    }
    if let Err(error) = backend.validate_destination() {
        return OutputReport::failure(OutputOutcome::Cancelled, error);
    }
    // After dispatch begins, an error cannot safely authorize replay. External
    // scripts have no acknowledgement protocol either, even with exit status 0.
    if let Err(error) = backend.dispatch(&text, method, settings) {
        return OutputReport::failure(OutputOutcome::Uncertain, error);
    }
    let mut report = OutputReport::new(OutputOutcome::Dispatched);
    if let Some(key) = submit.or_else(|| settings.auto_submit.then_some(settings.auto_submit_key)) {
        if let Err(error) = backend
            .wait(50)
            .and_then(|_| backend.check())
            .and_then(|_| backend.submit(key))
        {
            return OutputReport::failure(OutputOutcome::Uncertain, error);
        }
        report.submitted = true;
    }
    if copy {
        // A clipboard paste already owns this exact text. Do not insert a
        // second write after dispatch or misreport copy failure as lost input.
        if clipboard {
            report.copied = true;
        } else if let Err(error) = backend.copy(&text) {
            report.message = Some(format!("Input dispatched; copying failed: {error}"));
        } else {
            report.copied = true;
        }
    }
    report
}
