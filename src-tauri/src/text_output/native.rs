use super::*;
use crate::clipboard;
use crate::input::{self, EnigoState};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

pub(crate) fn on_main<T: Send + 'static>(
    app: &AppHandle,
    cancellation: Arc<Cancellation>,
    operation: impl FnOnce(&AppHandle) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    on_main_cleanup(app, move |app| {
        if cancellation.is_cancelled() || app.state::<OutputService>().gate.is_closed() {
            Err("Output cancelled before the native operation.".into())
        } else {
            operation(app)
        }
    })
}

/// Cleanup has no input side effects and retains its exact ownership check.
/// It must remain possible after shutdown closes new output admission.
pub(crate) fn on_main_cleanup<T: Send + 'static>(
    app: &AppHandle,
    operation: impl FnOnce(&AppHandle) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let service = app.state::<OutputService>();
    if service.native_loop_ended.is_cancelled() {
        return Err("The native output loop has stopped.".into());
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    let ah = app.clone();
    app.run_on_main_thread(move || {
        let result = if ah.state::<OutputService>().native_loop_ended.is_cancelled() {
            Err("The native output loop has stopped.".into())
        } else {
            operation(&ah)
        };
        let _ = tx.send(result);
    })
    .map_err(|e| format!("Could not dispatch native output: {e}"))?;
    wait_native_result(rx, &service.native_loop_ended)
}

fn wait_native_result<T>(
    result: tokio::sync::oneshot::Receiver<Result<T, String>>,
    native_loop_ended: &Cancellation,
) -> Result<T, String> {
    tauri::async_runtime::block_on(async {
        tokio::select! {
            biased;
            result = result => result.map_err(|_| "Native output callback was dropped.".to_string())?,
            _ = native_loop_ended.cancelled() => Err("The native output loop has stopped.".into()),
        }
    })
}

pub(super) fn copy_owned(
    app: &AppHandle,
    text: String,
    token: Arc<Cancellation>,
) -> Result<(), String> {
    let write_token = token.clone();
    let copy = move |app: &AppHandle| {
        clipboard::write_clipboard_text(app, &text, &write_token)?;
        app.state::<OutputService>().did_write_clipboard();
        Ok(())
    };
    #[cfg(target_os = "linux")]
    {
        if token.is_cancelled() {
            return Err("Copy cancelled.".into());
        }
        copy(app)
    }
    #[cfg(not(target_os = "linux"))]
    on_main(app, token, copy)
}

pub(super) struct NativeOutput {
    app: AppHandle,
    token: Arc<Cancellation>,
    guard: Option<Guard>,
    destination: Option<i32>,
    prepared: Option<Arc<clipboard::PreparedClipboard>>,
    script: Option<std::path::PathBuf>,
}

impl NativeOutput {
    pub(super) fn new(
        app: AppHandle,
        token: Arc<Cancellation>,
        guard: Option<Guard>,
        method: PasteMethod,
    ) -> Self {
        let destination = (method != PasteMethod::None)
            .then(clipboard::passive_selection_app_pid)
            .flatten();
        Self {
            app,
            token,
            guard,
            destination,
            prepared: None,
            script: None,
        }
    }
    pub(super) fn effective_method(&self, requested: PasteMethod) -> PasteMethod {
        clipboard::effective_paste_method(requested)
    }
    pub(super) fn finish_clipboard(&mut self, dispatched: bool, copy: bool) {
        if let Some(prepared) = self.prepared.take() {
            prepared.restore(self.app.clone(), dispatched && copy);
        }
    }
    fn enigo<T>(
        &self,
        operation: impl FnOnce(&mut enigo::Enigo) -> Result<T, String>,
    ) -> Result<T, String> {
        // Initialization may touch platform UI state; input events and their
        // existing hold times run on this worker, never in the UI callback.
        if self.app.try_state::<EnigoState>().is_none() {
            on_main(
                &self.app,
                self.token.clone(),
                input::ensure_enigo_initialized,
            )?;
        }
        let state = self.app.state::<EnigoState>();
        let mut enigo = state.0.lock().map_err(|e| e.to_string())?;
        operation(&mut enigo)
    }
}

impl Backend for NativeOutput {
    fn validate_destination(&mut self) -> Result<(), String> {
        self.check()?;
        if self.guard.as_ref().is_some_and(|guard| !guard()) {
            return Err(clipboard::PASTE_TARGET_CHANGED.into());
        }
        #[cfg(target_os = "linux")]
        if let Some(prepared) = &self.prepared {
            prepared.validate_dispatch(&self.app)?;
        }
        Ok(())
    }
    fn prepare(&mut self, method: PasteMethod, settings: &AppSettings) -> Result<(), String> {
        if cfg!(any(target_os = "macos", target_os = "windows")) && self.destination.is_none() {
            return Err(
                "No active destination could be verified. The text was not inserted.".into(),
            );
        }
        if method == PasteMethod::ExternalScript {
            self.script = Some(clipboard::validate_external_script_path(
                settings.external_script_path.as_deref().unwrap_or(""),
            )?);
        } else if self.app.try_state::<EnigoState>().is_none() {
            on_main(
                &self.app,
                self.token.clone(),
                input::ensure_enigo_initialized,
            )?;
        }
        Ok(())
    }
    fn check(&mut self) -> Result<(), String> {
        if self.token.is_cancelled() || self.app.state::<OutputService>().gate.is_closed() {
            return Err("Text output cancelled.".into());
        }
        if self
            .destination
            .is_some_and(|pid| clipboard::passive_selection_app_pid() != Some(pid))
        {
            return Err(clipboard::PASTE_TARGET_CHANGED.into());
        }
        Ok(())
    }
    fn wait(&mut self, milliseconds: u64) -> Result<(), String> {
        let changed = Arc::new((Mutex::new(()), Condvar::new()));
        let wake = changed.clone();
        let _registration = self.token.subscribe(move || {
            let _lock = wake.0.lock().unwrap_or_else(|e| e.into_inner());
            wake.1.notify_all();
        });
        let end = Instant::now() + Duration::from_millis(milliseconds);
        let mut lock = changed.0.lock().unwrap_or_else(|e| e.into_inner());
        while !self.token.is_cancelled() && Instant::now() < end {
            lock = changed
                .1
                .wait_timeout(lock, end.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        drop(lock);
        self.check()
    }
    fn clipboard(&mut self, text: &str) -> Result<(), String> {
        let text = text.to_owned();
        #[cfg(not(target_os = "linux"))]
        let prepare_token = self.token.clone();
        #[cfg(target_os = "linux")]
        {
            self.prepared = Some(clipboard::PreparedClipboard::prepare(
                &self.app,
                text,
                &self.token,
            )?);
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.prepared = Some(on_main(&self.app, self.token.clone(), move |app| {
                clipboard::PreparedClipboard::prepare(app, text, &prepare_token)
            })?);
        }
        Ok(())
    }
    fn copy(&mut self, text: &str) -> Result<(), String> {
        copy_owned(&self.app, text.to_owned(), self.token.clone())
    }
    fn dispatch(
        &mut self,
        text: &str,
        method: PasteMethod,
        _settings: &AppSettings,
    ) -> Result<(), String> {
        self.check()?;
        match method {
            PasteMethod::None => unreachable!(),
            PasteMethod::ExternalScript => clipboard::run_external_script(
                text,
                self.script.as_deref().expect("validated script"),
                &self.token,
            ),
            PasteMethod::Direct => self.enigo(|enigo| {
                clipboard::paste_direct(
                    enigo,
                    text,
                    #[cfg(target_os = "linux")]
                    _settings.typing_tool,
                    #[cfg(target_os = "linux")]
                    &self.token,
                )
            }),
            _ => {
                #[cfg(target_os = "linux")]
                self.prepared
                    .as_ref()
                    .ok_or("Paste has no prepared clipboard.")?
                    .validate_dispatch(&self.app)?;
                #[cfg(target_os = "linux")]
                if clipboard::try_send_key_combo_linux(&method, &self.token)? {
                    return Ok(());
                }
                self.enigo(|enigo| match method {
                    PasteMethod::CtrlV => input::send_paste_ctrl_v(enigo),
                    PasteMethod::CtrlShiftV => input::send_paste_ctrl_shift_v(enigo),
                    PasteMethod::ShiftInsert => input::send_paste_shift_insert(enigo),
                    _ => unreachable!(),
                })
            }
        }
    }
    fn submit(&mut self, key: AutoSubmitKey) -> Result<(), String> {
        self.check()?;
        self.enigo(|enigo| clipboard::send_return_key(enigo, key))
    }
}

impl Drop for NativeOutput {
    fn drop(&mut self) {
        self.finish_clipboard(false, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stopped_native_loop_wakes_an_unserviceable_callback_without_a_late_effect() {
        let ended = Arc::new(Cancellation::default());
        let (send, receive) = tokio::sync::oneshot::channel::<Result<(), String>>();
        let (done, completion) = std::sync::mpsc::channel();
        let worker = {
            let ended = ended.clone();
            std::thread::spawn(move || done.send(wait_native_result(receive, &ended)).unwrap())
        };
        ended.cancel();
        assert!(completion
            .recv_timeout(Duration::from_millis(200))
            .unwrap()
            .is_err());
        assert!(send.send(Ok(())).is_err());
        worker.join().unwrap();
    }
    #[test]
    fn completed_native_result_is_retained_even_when_exit_follows_immediately() {
        let ended = Cancellation::default();
        let (send, receive) = tokio::sync::oneshot::channel();
        send.send(Ok("completed")).unwrap();
        ended.cancel();
        assert_eq!(wait_native_result(receive, &ended).unwrap(), "completed");
    }
}
