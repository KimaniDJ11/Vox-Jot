//! One frozen Linux backend. Preparation may negotiate an XWayland bridge;
//! a failed/uncertain live write never switches backend or replays itself.
use super::{wayland_clipboard as wayland, x11_clipboard as x11};
use crate::cancellation::Cancellation;
use std::sync::{Arc, Condvar, Mutex, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Receipt {
    X11(x11::Receipt),
    Wayland(wayland::Receipt),
}
pub(crate) struct Snapshot {
    pub text: Option<String>,
    pub receipt: Receipt,
}
enum Backend {
    X11(x11::Clipboard),
    Wayland(wayland::Clipboard),
}
struct Preparation {
    value: OnceLock<Result<Backend, String>>,
    wait: Mutex<()>,
    ready: Condvar,
}
pub(crate) struct Clipboard {
    prepared: Arc<Preparation>,
}
impl Clipboard {
    #[cfg(target_os = "linux")]
    pub(crate) fn start() -> Result<Self, String> {
        Self::prepare(
            crate::utils::is_wayland(),
            std::env::var("DISPLAY").ok(),
            wayland::Clipboard::start,
        )
    }
    pub(super) fn prepare(
        wayland: bool,
        display: Option<String>,
        launch: impl FnOnce() -> Result<wayland::Clipboard, String> + Send + 'static,
    ) -> Result<Self, String> {
        let prepared = Arc::new(Preparation {
            value: OnceLock::new(),
            wait: Mutex::new(()),
            ready: Condvar::new(),
        });
        let worker = prepared.clone();
        std::thread::Builder::new()
            .name("vox-jot-linux-clipboard-setup".into())
            .spawn(move || {
                let value = select_backend(wayland, display, launch);
                let _lock = worker.wait.lock().unwrap_or_else(|e| e.into_inner());
                let _ = worker.value.set(value);
                worker.ready.notify_all();
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { prepared })
    }
    fn backend(&self, cancel: &Cancellation) -> Result<&Backend, String> {
        if let Some(value) = self.prepared.value.get() {
            return value.as_ref().map_err(Clone::clone);
        }
        let wake = self.prepared.clone();
        let _registration = cancel.subscribe(move || {
            let _lock = wake.wait.lock().unwrap_or_else(|e| e.into_inner());
            wake.ready.notify_all();
        });
        let mut lock = self.prepared.wait.lock().unwrap_or_else(|e| e.into_inner());
        while self.prepared.value.get().is_none() && !cancel.is_cancelled() {
            lock = self
                .prepared
                .ready
                .wait(lock)
                .unwrap_or_else(|e| e.into_inner());
        }
        if cancel.is_cancelled() {
            return Err("Clipboard preparation cancelled.".into());
        }
        self.prepared
            .value
            .get()
            .unwrap()
            .as_ref()
            .map_err(Clone::clone)
    }
    pub(crate) fn read(&self, cancel: &Cancellation) -> Result<Snapshot, String> {
        match self.backend(cancel)? {
            Backend::X11(clipboard) => clipboard.read(cancel).map(|s| Snapshot {
                text: s.text,
                receipt: Receipt::X11(s.receipt),
            }),
            Backend::Wayland(clipboard) => clipboard.read(cancel).map(|s| Snapshot {
                text: s.text,
                receipt: Receipt::Wayland(s.receipt),
            }),
        }
    }
    pub(crate) fn write(
        &self,
        text: String,
        previous: Option<String>,
        cancel: &Cancellation,
    ) -> Result<Receipt, String> {
        match self.backend(cancel)? {
            Backend::X11(clipboard) => clipboard.write(text, cancel).map(Receipt::X11),
            Backend::Wayland(clipboard) => clipboard
                .write(text, previous, cancel)
                .map(Receipt::Wayland),
        }
    }
    pub(crate) fn restore(&self, receipt: Receipt, text: String) -> Result<bool, String> {
        match (self.backend(&Cancellation::default())?, receipt) {
            (Backend::X11(clipboard), Receipt::X11(receipt)) => clipboard.restore(receipt, text),
            (Backend::Wayland(clipboard), Receipt::Wayland(receipt)) => {
                clipboard.restore(receipt, text)
            }
            _ => Ok(false),
        }
    }
    pub(crate) fn is_owned(&self, receipt: Receipt) -> bool {
        match (self.prepared.value.get(), receipt) {
            (Some(Ok(Backend::X11(clipboard))), Receipt::X11(receipt)) => {
                clipboard.is_owned(receipt)
            }
            (Some(Ok(Backend::Wayland(clipboard))), Receipt::Wayland(receipt)) => {
                clipboard.is_owned(receipt)
            }
            _ => false,
        }
    }
    pub(crate) fn stop(&self) {
        if let Ok(backend) = self.backend(&Cancellation::default()) {
            match backend {
                Backend::X11(c) => c.stop(),
                Backend::Wayland(c) => c.stop(),
            }
        }
    }
}
impl Drop for Clipboard {
    fn drop(&mut self) {
        self.stop();
    }
}

fn select_backend(
    use_wayland: bool,
    display: Option<String>,
    launch: impl FnOnce() -> Result<wayland::Clipboard, String>,
) -> Result<Backend, String> {
    if !use_wayland {
        return x11::Clipboard::start(display).map(Backend::X11);
    }
    match launch().and_then(|clipboard| clipboard.ready().map(|()| clipboard)) {
        Ok(clipboard) => Ok(Backend::Wayland(clipboard)),
        Err(error) if display.is_some() => {
            log::info!(
                "Native Wayland clipboard unavailable; preparing the XWayland bridge: {error}"
            );
            x11::Clipboard::start(display).map(Backend::X11)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires an isolated X11 test display"]
    fn native_x11_wayland_unavailable_prepares_one_bridge_without_replay() {
        let display = std::env::var("VOX_JOT_X11_TEST_DISPLAY").unwrap();
        assert_eq!(std::env::var("DISPLAY").unwrap(), display);
        let attempted = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let attempts = attempted.clone();
        let bridge = Clipboard::prepare(true, Some(display.clone()), move || {
            attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err("data-control is unavailable on this compositor".into())
        })
        .unwrap();
        let receipt = bridge
            .write(
                "staged".into(),
                Some("original".into()),
                &Cancellation::default(),
            )
            .unwrap();
        assert!(matches!(receipt, Receipt::X11(_)));
        assert!(bridge.is_owned(receipt));
        let external = x11::Clipboard::start(Some(display)).unwrap();
        external
            .write("staged".into(), &Cancellation::default())
            .unwrap();
        external.read(&Cancellation::default()).unwrap();
        assert_eq!(
            bridge
                .read(&Cancellation::default())
                .unwrap()
                .text
                .as_deref(),
            Some("staged")
        );
        assert!(!bridge.is_owned(receipt));
        assert!(!bridge.restore(receipt, "original".into()).unwrap());
        assert_eq!(attempted.load(std::sync::atomic::Ordering::SeqCst), 1);
        bridge.stop();
        external.stop();
    }
}
