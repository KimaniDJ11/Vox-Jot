use crate::input::{self, EnigoState};
#[cfg(target_os = "linux")]
use crate::settings::TypingTool;
use crate::settings::{AutoSubmitKey, PasteMethod};
use enigo::{Enigo, Key};
use log::{info, warn};
use std::fs::{self, File};
use std::io::Read;
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
#[cfg(not(target_os = "linux"))]
use tauri_plugin_clipboard_manager::ClipboardExt;

#[derive(Debug, Clone)]
pub struct SelectionGuard {
    pub(crate) valid: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(crate) app_pid: i32,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) expected_text: std::sync::Arc<str>,
}

impl PartialEq for SelectionGuard {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.valid, &other.valid) && self.app_pid == other.app_pid
    }
}
impl Eq for SelectionGuard {}
impl SelectionGuard {
    pub(crate) fn snapshot(pid: Option<i32>, text: &str) -> Option<Self> {
        Some(Self {
            valid: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
            app_pid: pid?,
            expected_text: text.into(),
        })
    }
    pub fn is_observer_valid(&self) -> bool {
        self.valid.load(Ordering::Acquire) && passive_selection_app_pid() == Some(self.app_pid)
    }

    pub fn is_valid(&self) -> bool {
        if !self.is_observer_valid() {
            return false;
        }

        #[cfg(target_os = "macos")]
        {
            crate::correction_tracker::field_monitor_macos::read_selected_text_for_app(self.app_pid)
                .is_ok_and(|text| text.as_deref() == Some(self.expected_text.as_ref()))
        }

        #[cfg(not(target_os = "macos"))]
        true
    }
}

#[cfg(target_os = "linux")]
use crate::utils::{is_kde_wayland, is_wayland};

const EXTERNAL_SCRIPT_TIMEOUT: Duration = Duration::from_secs(5);
const EXTERNAL_SCRIPT_OUTPUT_LIMIT_BYTES: u64 = 16 * 1024;

/// Mark the macOS general pasteboard as transient so clipboard-history tools
/// (Paste, Alfred, Pastebot, Maccy, etc.) skip logging our dictated text.
/// See http://nspasteboard.org/ — setting `org.nspasteboard.TransientType` is
/// the de-facto opt-out convention. The marker is added *without* clearing
/// the text we just wrote, by using `-addTypes:owner:`.
#[cfg(target_os = "macos")]
fn mark_pasteboard_transient() {
    use objc::runtime::{Class, Object};
    use objc::{msg_send, sel, sel_impl};
    use std::ffi::CString;

    unsafe {
        let Some(pasteboard_class) = Class::get("NSPasteboard") else {
            return;
        };
        let pasteboard: *mut Object = msg_send![pasteboard_class, generalPasteboard];
        if pasteboard.is_null() {
            return;
        }
        let Some(ns_string_class) = Class::get("NSString") else {
            return;
        };
        let Some(ns_array_class) = Class::get("NSArray") else {
            return;
        };

        let Ok(type_cstr) = CString::new("org.nspasteboard.TransientType") else {
            return;
        };
        let transient_type: *mut Object =
            msg_send![ns_string_class, stringWithUTF8String: type_cstr.as_ptr()];
        if transient_type.is_null() {
            return;
        }

        let types_array: *mut Object = msg_send![ns_array_class, arrayWithObject: transient_type];
        if types_array.is_null() {
            return;
        }

        let _: i64 = msg_send![pasteboard, addTypes: types_array owner: std::ptr::null::<Object>()];

        let Ok(empty_cstr) = CString::new("") else {
            return;
        };
        let empty_string: *mut Object =
            msg_send![ns_string_class, stringWithUTF8String: empty_cstr.as_ptr()];
        if !empty_string.is_null() {
            let _: bool = msg_send![pasteboard, setString: empty_string forType: transient_type];
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn mark_pasteboard_transient() {}

#[cfg(target_os = "macos")]
fn pasteboard_change_count() -> Option<ClipboardRevision> {
    use objc::runtime::{Class, Object};
    use objc::{msg_send, sel, sel_impl};

    unsafe {
        let pasteboard_class = Class::get("NSPasteboard")?;
        let pasteboard: *mut Object = msg_send![pasteboard_class, generalPasteboard];
        if pasteboard.is_null() {
            return None;
        }
        let change_count: i64 = msg_send![pasteboard, changeCount];
        Some(ClipboardRevision::System(change_count))
    }
}

#[cfg(target_os = "windows")]
fn pasteboard_change_count() -> Option<ClipboardRevision> {
    // Equality is sufficient, including counter wrap. Zero means the window
    // station does not grant clipboard access, rather than a usable revision.
    let sequence = unsafe { windows::Win32::System::DataExchange::GetClipboardSequenceNumber() };
    (sequence != 0).then_some(ClipboardRevision::System(i64::from(sequence)))
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn pasteboard_change_count() -> Option<ClipboardRevision> {
    None
}

#[cfg(any(all(target_os = "macos", target_arch = "aarch64"), test))]
const DIRECT_PASTE_PREFERRED_BUNDLE_IDS: &[&str] = &["com.openai.codex"];

#[cfg(any(all(target_os = "macos", target_arch = "aarch64"), test))]
fn prefers_direct_paste_for_bundle_id(bundle_id: &str) -> bool {
    DIRECT_PASTE_PREFERRED_BUNDLE_IDS
        .iter()
        .any(|candidate| candidate.eq_ignore_ascii_case(bundle_id))
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) fn effective_paste_method(requested: PasteMethod) -> PasteMethod {
    if !matches!(
        requested,
        PasteMethod::CtrlV | PasteMethod::CtrlShiftV | PasteMethod::ShiftInsert
    ) {
        return requested;
    }

    let Ok(frontmost_app) = crate::apple_intelligence::get_frontmost_app_context() else {
        return requested;
    };

    if prefers_direct_paste_for_bundle_id(&frontmost_app.bundle_id) {
        info!(
            "Overriding paste method {:?} to Direct for frontmost app '{}'",
            requested, frontmost_app.bundle_id
        );
        PasteMethod::Direct
    } else {
        requested
    }
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
pub(crate) fn effective_paste_method(requested: PasteMethod) -> PasteMethod {
    requested
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClipboardRevision {
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    System(i64),
    #[cfg(any(target_os = "linux", all(test, unix)))]
    Linux(crate::text_output::linux_clipboard::Receipt),
}

struct ClipboardSnapshot {
    text: Option<String>,
    revision: Option<ClipboardRevision>,
}

#[cfg(target_os = "linux")]
fn linux_clipboard(
    app: &AppHandle,
) -> Result<&crate::text_output::linux_clipboard::Clipboard, String> {
    app.state::<crate::text_output::OutputService>()
        .inner()
        .linux_clipboard
        .get()
        .ok_or_else(|| "The Linux clipboard service is not ready.".to_string())?
        .as_ref()
        .map_err(Clone::clone)
}

fn clipboard_snapshot(
    app: &AppHandle,
    cancellation: &crate::cancellation::Cancellation,
) -> Result<ClipboardSnapshot, String> {
    #[cfg(target_os = "linux")]
    {
        let snapshot = linux_clipboard(app)?.read(cancellation)?;
        Ok(ClipboardSnapshot {
            text: snapshot.text,
            revision: Some(ClipboardRevision::Linux(snapshot.receipt)),
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = cancellation;
        Ok(ClipboardSnapshot {
            text: Some(
                app.clipboard()
                    .read_text()
                    .map_err(|e| format!("Could not read clipboard text: {e}"))?,
            ),
            revision: pasteboard_change_count(),
        })
    }
}

pub(crate) fn write_clipboard_text(
    app: &AppHandle,
    text: &str,
    _cancellation: &crate::cancellation::Cancellation,
) -> Result<Option<ClipboardRevision>, String> {
    #[cfg(target_os = "linux")]
    {
        linux_clipboard(app)?
            .write(text.to_owned(), None, _cancellation)
            .map(|receipt| Some(ClipboardRevision::Linux(receipt)))
    }
    #[cfg(not(target_os = "linux"))]
    {
        app.clipboard()
            .write_text(text)
            .map_err(|e| e.to_string())?;
        Ok(None)
    }
}

/// A staged clipboard write. The service owns its transaction through input
/// dispatch, and delayed restoration reacquires the same output resource.
pub(crate) struct PreparedClipboard {
    previous: String,
    text: String,
    change_count: Option<ClipboardRevision>,
    generation: u64,
    keep_text: AtomicBool,
    purpose: ClipboardPurpose,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum ClipboardPurpose {
    Output,
    SelectionCapture,
}
impl PreparedClipboard {
    fn inherited_target(
        &self,
        generation: u64,
        count: Option<ClipboardRevision>,
        text: Option<&str>,
    ) -> Option<&str> {
        // While Ctrl+C is being observed, logical clipboard reads expose the
        // original. Native restoration still requires the exact receipt.
        (self.purpose == ClipboardPurpose::SelectionCapture && generation == self.generation
            || self.owned(generation, count, text))
        .then(|| {
            if self.keep_text.load(Ordering::Acquire) {
                self.text.as_str()
            } else {
                self.previous.as_str()
            }
        })
    }
    fn owned(
        &self,
        current_generation: u64,
        count: Option<ClipboardRevision>,
        text: Option<&str>,
    ) -> bool {
        #[cfg(any(target_os = "linux", all(test, unix)))]
        if let Some(ClipboardRevision::Linux(expected)) = self.change_count {
            return current_generation == self.generation
                && count == Some(ClipboardRevision::Linux(expected));
        }
        current_generation == self.generation
            && (self.purpose == ClipboardPurpose::SelectionCapture
                || match self.change_count {
                    Some(expected) => count == Some(expected),
                    None => text == Some(self.text.as_str()),
                })
    }
    pub(crate) fn prepare(
        app: &AppHandle,
        text: String,
        cancellation: &crate::cancellation::Cancellation,
    ) -> Result<std::sync::Arc<Self>, String> {
        Self::prepare_for(app, text, cancellation, ClipboardPurpose::Output)
    }
    fn prepare_for(
        app: &AppHandle,
        text: String,
        cancellation: &crate::cancellation::Cancellation,
        purpose: ClipboardPurpose,
    ) -> Result<std::sync::Arc<Self>, String> {
        let snapshot = clipboard_snapshot(app, cancellation);
        // A non-text clipboard has historically restored as empty text. Native
        // connection/transfer failures must instead stop output before mutation.
        #[cfg(target_os = "linux")]
        let snapshot = snapshot?;
        #[cfg(not(target_os = "linux"))]
        let snapshot = snapshot.unwrap_or(ClipboardSnapshot {
            text: None,
            revision: pasteboard_change_count(),
        });
        let mut previous = snapshot.text.unwrap_or_default();
        let generation = app
            .state::<crate::text_output::OutputService>()
            .clipboard_generation();
        let count = snapshot.revision;
        // If the previous app paste is still staged, inherit its real restore
        // target. Never restore one dictation's temporary text over the user's
        // original clipboard when two outputs arrive less than 150 ms apart.
        if let Some(pending) = app
            .state::<crate::text_output::OutputService>()
            .pending_restore
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            if let Some(target) = pending.inherited_target(generation, count, Some(&previous)) {
                previous = target.to_owned();
            }
        }
        #[cfg(target_os = "linux")]
        let revision = Some(ClipboardRevision::Linux(linux_clipboard(app)?.write(
            text.clone(),
            Some(previous.clone()),
            cancellation,
        )?));
        #[cfg(not(target_os = "linux"))]
        let revision = write_clipboard_text(app, &text, cancellation)?;
        mark_pasteboard_transient();
        let revision = revision.or_else(pasteboard_change_count);
        let generation = app
            .state::<crate::text_output::OutputService>()
            .did_write_clipboard();
        let pending = std::sync::Arc::new(Self {
            previous,
            text,
            change_count: revision,
            generation,
            keep_text: AtomicBool::new(false),
            purpose,
        });
        *app.state::<crate::text_output::OutputService>()
            .pending_restore
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(pending.clone());
        Ok(pending)
    }
    pub(crate) fn restore(self: std::sync::Arc<Self>, app: AppHandle, keep_text: bool) {
        self.keep_text.store(keep_text, Ordering::Release);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            let token = crate::cancellation::Cancellation::default();
            let service = app.state::<crate::text_output::OutputService>();
            let Ok(_lease) = service.acquire(&token) else {
                return;
            };
            self.apply(&app);
        });
    }

    pub(crate) fn apply(self: std::sync::Arc<Self>, app: &AppHandle) {
        let apply = move |app: &AppHandle| self.apply_native(app);
        #[cfg(target_os = "linux")]
        let result = apply(app);
        #[cfg(not(target_os = "linux"))]
        let result = crate::text_output::on_main_cleanup(app, apply);
        if let Err(error) = result {
            warn!("Could not restore the owned clipboard: {error}");
        }
    }
    pub(crate) fn apply_native(self: std::sync::Arc<Self>, app: &AppHandle) -> Result<(), String> {
        let service = app.state::<crate::text_output::OutputService>();
        if service.clipboard_generation() != self.generation {
            return self.finish_restore(app, false, Ok(()));
        }
        let target = if self.keep_text.load(Ordering::Acquire) {
            &self.text
        } else {
            &self.previous
        };
        #[cfg(target_os = "linux")]
        if let Some(ClipboardRevision::Linux(receipt)) = self.change_count {
            // The same native owner checks the receipt and performs restoration.
            // It does not infer ownership from plaintext, including Ctrl+C.
            return match linux_clipboard(app)?.restore(receipt, target.clone()) {
                Ok(owned) => self.finish_restore(app, owned, Ok(())),
                Err(error) => self.finish_restore(app, false, Err(error)),
            };
        }
        let snapshot = clipboard_snapshot(app, &crate::cancellation::Cancellation::default())?;
        let owned = self.owned(
            service.clipboard_generation(),
            snapshot.revision,
            snapshot.text.as_deref(),
        );
        let result = if owned {
            write_clipboard_text(app, target, &crate::cancellation::Cancellation::default())
                .map(|_| ())
        } else {
            Ok(())
        };
        self.finish_restore(app, owned, result)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn validate_dispatch(&self, app: &AppHandle) -> Result<(), String> {
        let current_generation = app
            .state::<crate::text_output::OutputService>()
            .clipboard_generation();
        if current_generation == self.generation
            && matches!(self.change_count, Some(ClipboardRevision::Linux(receipt)) if linux_clipboard(app)?.is_owned(receipt))
        {
            Ok(())
        } else {
            Err("The clipboard changed before paste. The text was not inserted.".into())
        }
    }

    fn finish_restore(
        self: std::sync::Arc<Self>,
        app: &AppHandle,
        owned: bool,
        result: Result<(), String>,
    ) -> Result<(), String> {
        let service = app.state::<crate::text_output::OutputService>();
        if owned && result.is_ok() {
            service.did_write_clipboard();
        }
        let mut current = service
            .pending_restore
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if result.is_ok()
            && current
                .as_ref()
                .is_some_and(|current| std::sync::Arc::ptr_eq(current, &self))
        {
            current.take();
        }
        result
    }

    /// After Ctrl+C has been observed, restoration owns that exact snapshot.
    /// A failed restore keeps the original text recoverable without allowing a
    /// later user clipboard write to be overwritten by a delayed cleanup.
    fn observed_selection(
        self: std::sync::Arc<Self>,
        app: &AppHandle,
        text: &str,
        revision: Option<ClipboardRevision>,
    ) -> std::sync::Arc<Self> {
        let observed = std::sync::Arc::new(Self {
            previous: self.previous.clone(),
            text: text.to_owned(),
            change_count: revision,
            generation: self.generation,
            keep_text: AtomicBool::new(false),
            purpose: ClipboardPurpose::Output,
        });
        *app.state::<crate::text_output::OutputService>()
            .pending_restore
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(observed.clone());
        observed
    }
}

/// Attempts to send a key combination using Linux-native tools.
/// Returns `Ok(true)` if a native tool handled it, `Ok(false)` to fall back to enigo.
#[cfg(target_os = "linux")]
pub(crate) fn try_send_key_combo_linux(
    paste_method: &PasteMethod,
    cancellation: &crate::cancellation::Cancellation,
) -> Result<bool, String> {
    if is_wayland() {
        // Wayland: prefer wtype (but not on KDE), then dotool, then ydotool
        // Note: wtype doesn't work on KDE (no zwp_virtual_keyboard_manager_v1 support)
        if !is_kde_wayland() && is_wtype_available() {
            info!("Using wtype for key combo");
            send_key_combo_via_wtype(paste_method, cancellation)?;
            return Ok(true);
        }
        if is_dotool_available() {
            info!("Using dotool for key combo");
            send_key_combo_via_dotool(paste_method, cancellation)?;
            return Ok(true);
        }
        if is_ydotool_available() {
            info!("Using ydotool for key combo");
            send_key_combo_via_ydotool(paste_method, cancellation)?;
            return Ok(true);
        }
    } else {
        // X11: prefer xdotool, then ydotool
        if is_xdotool_available() {
            info!("Using xdotool for key combo");
            send_key_combo_via_xdotool(paste_method, cancellation)?;
            return Ok(true);
        }
        if is_ydotool_available() {
            info!("Using ydotool for key combo");
            send_key_combo_via_ydotool(paste_method, cancellation)?;
            return Ok(true);
        }
    }

    Ok(false)
}

/// Attempts to type text directly using Linux-native tools.
/// Returns `Ok(true)` if a native tool handled it, `Ok(false)` to fall back to enigo.
#[cfg(target_os = "linux")]
fn try_direct_typing_linux(
    text: &str,
    preferred_tool: TypingTool,
    cancellation: &crate::cancellation::Cancellation,
) -> Result<bool, String> {
    // If user specified a tool, try only that one
    if preferred_tool != TypingTool::Auto {
        return match preferred_tool {
            TypingTool::Wtype if is_wtype_available() => {
                info!("Using user-specified wtype");
                type_text_via_wtype(text, cancellation)?;
                Ok(true)
            }
            TypingTool::Kwtype if is_kwtype_available() => {
                info!("Using user-specified kwtype");
                type_text_via_kwtype(text, cancellation)?;
                Ok(true)
            }
            TypingTool::Dotool if is_dotool_available() => {
                info!("Using user-specified dotool");
                type_text_via_dotool(text, cancellation)?;
                Ok(true)
            }
            TypingTool::Ydotool if is_ydotool_available() => {
                info!("Using user-specified ydotool");
                type_text_via_ydotool(text, cancellation)?;
                Ok(true)
            }
            TypingTool::Xdotool if is_xdotool_available() => {
                info!("Using user-specified xdotool");
                type_text_via_xdotool(text, cancellation)?;
                Ok(true)
            }
            _ => Err(format!(
                "Typing tool {:?} is not available on this system",
                preferred_tool
            )),
        };
    }

    // Auto mode - existing fallback chain
    if is_wayland() {
        // KDE Wayland: prefer kwtype (uses KDE Fake Input protocol, supports umlauts)
        if is_kde_wayland() && is_kwtype_available() {
            info!("Using kwtype for direct text input on KDE Wayland");
            type_text_via_kwtype(text, cancellation)?;
            return Ok(true);
        }
        // Wayland: prefer wtype, then dotool, then ydotool
        // Note: wtype doesn't work on KDE (no zwp_virtual_keyboard_manager_v1 support)
        if !is_kde_wayland() && is_wtype_available() {
            info!("Using wtype for direct text input");
            type_text_via_wtype(text, cancellation)?;
            return Ok(true);
        }
        if is_dotool_available() {
            info!("Using dotool for direct text input");
            type_text_via_dotool(text, cancellation)?;
            return Ok(true);
        }
        if is_ydotool_available() {
            info!("Using ydotool for direct text input");
            type_text_via_ydotool(text, cancellation)?;
            return Ok(true);
        }
    } else {
        // X11: prefer xdotool, then ydotool
        if is_xdotool_available() {
            info!("Using xdotool for direct text input");
            type_text_via_xdotool(text, cancellation)?;
            return Ok(true);
        }
        if is_ydotool_available() {
            info!("Using ydotool for direct text input");
            type_text_via_ydotool(text, cancellation)?;
            return Ok(true);
        }
    }

    Ok(false)
}

/// Returns the list of available typing tools on this system.
/// Always includes "auto" as the first entry.
#[cfg(target_os = "linux")]
pub fn get_available_typing_tools() -> Vec<String> {
    let mut tools = vec!["auto".to_string()];
    if is_wtype_available() {
        tools.push("wtype".to_string());
    }
    if is_kwtype_available() {
        tools.push("kwtype".to_string());
    }
    if is_dotool_available() {
        tools.push("dotool".to_string());
    }
    if is_ydotool_available() {
        tools.push("ydotool".to_string());
    }
    if is_xdotool_available() {
        tools.push("xdotool".to_string());
    }
    tools
}

/// Check if wtype is available (Wayland text input tool)
#[cfg(target_os = "linux")]
fn typing_tool_available(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        dir.join(name)
            .metadata()
            .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
    })
}
#[cfg(target_os = "linux")]
fn is_wtype_available() -> bool {
    typing_tool_available("wtype")
}
#[cfg(target_os = "linux")]
fn is_dotool_available() -> bool {
    typing_tool_available("dotool")
}
#[cfg(target_os = "linux")]
fn is_ydotool_available() -> bool {
    typing_tool_available("ydotool")
}
#[cfg(target_os = "linux")]
fn is_xdotool_available() -> bool {
    typing_tool_available("xdotool")
}
#[cfg(target_os = "linux")]
fn is_kwtype_available() -> bool {
    typing_tool_available("kwtype")
}

#[cfg(target_os = "linux")]
fn type_text_via_wtype(
    text: &str,
    cancel: &crate::cancellation::Cancellation,
) -> Result<(), String> {
    let mut command = Command::new("wtype");
    command.args(["--", text]);
    crate::text_output::input_tool::run(command, None, cancel, false)
}
#[cfg(target_os = "linux")]
fn type_text_via_kwtype(
    text: &str,
    cancel: &crate::cancellation::Cancellation,
) -> Result<(), String> {
    let mut command = Command::new("kwtype");
    command.args(["--", text]);
    crate::text_output::input_tool::run(command, None, cancel, false)
}
#[cfg(target_os = "linux")]
fn type_text_via_xdotool(
    text: &str,
    cancel: &crate::cancellation::Cancellation,
) -> Result<(), String> {
    let mut command = Command::new("xdotool");
    command.args(["type", "--clearmodifiers", "--", text]);
    crate::text_output::input_tool::run(command, None, cancel, false)
}
#[cfg(target_os = "linux")]
fn type_text_via_ydotool(
    text: &str,
    cancel: &crate::cancellation::Cancellation,
) -> Result<(), String> {
    let mut command = Command::new("ydotool");
    command.args(["type", "--", text]);
    crate::text_output::input_tool::run(command, None, cancel, false)
}
#[cfg(target_os = "linux")]
fn type_text_via_dotool(
    text: &str,
    cancel: &crate::cancellation::Cancellation,
) -> Result<(), String> {
    crate::text_output::input_tool::run(
        Command::new("dotool"),
        Some(&crate::text_output::input_tool::dotool_text(text)),
        cancel,
        false,
    )
}
#[cfg(target_os = "linux")]
fn send_key_combo_via_wtype(
    method: &PasteMethod,
    cancel: &crate::cancellation::Cancellation,
) -> Result<(), String> {
    let args: &[&str] = match method {
        PasteMethod::CtrlV => &["-M", "ctrl", "-k", "v"],
        PasteMethod::ShiftInsert => &["-M", "shift", "-k", "Insert"],
        PasteMethod::CtrlShiftV => &["-M", "ctrl", "-M", "shift", "-k", "v"],
        _ => return Err("Unsupported paste method".into()),
    };
    let mut command = Command::new("wtype");
    command.args(args);
    crate::text_output::input_tool::run(command, None, cancel, false)
}
#[cfg(target_os = "linux")]
fn send_key_combo_via_dotool(
    method: &PasteMethod,
    cancel: &crate::cancellation::Cancellation,
) -> Result<(), String> {
    let key = match method {
        PasteMethod::CtrlV => "ctrl+v",
        PasteMethod::ShiftInsert => "shift+insert",
        PasteMethod::CtrlShiftV => "ctrl+shift+v",
        _ => return Err("Unsupported paste method".into()),
    };
    crate::text_output::input_tool::run(
        Command::new("dotool"),
        Some(&format!("key {key}\n")),
        cancel,
        false,
    )
}
#[cfg(target_os = "linux")]
fn send_key_combo_via_ydotool(
    method: &PasteMethod,
    cancel: &crate::cancellation::Cancellation,
) -> Result<(), String> {
    let args: &[&str] = match method {
        PasteMethod::CtrlV => &["29:1", "47:1", "47:0", "29:0"],
        PasteMethod::CtrlShiftV => &["29:1", "42:1", "47:1", "47:0", "42:0", "29:0"],
        PasteMethod::ShiftInsert => &["42:1", "110:1", "110:0", "42:0"],
        _ => return Err("Unsupported paste method".into()),
    };
    let mut command = Command::new("ydotool");
    command.arg("key").args(args);
    crate::text_output::input_tool::run(command, None, cancel, false)
}
#[cfg(target_os = "linux")]
fn send_key_combo_via_xdotool(
    method: &PasteMethod,
    cancel: &crate::cancellation::Cancellation,
) -> Result<(), String> {
    let key = match method {
        PasteMethod::CtrlV => "ctrl+v",
        PasteMethod::ShiftInsert => "shift+Insert",
        PasteMethod::CtrlShiftV => "ctrl+shift+v",
        _ => return Err("Unsupported paste method".into()),
    };
    let mut command = Command::new("xdotool");
    command.args(["key", "--clearmodifiers", key]);
    crate::text_output::input_tool::run(command, None, cancel, false)
}

/// External scripts have no destination acknowledgement. Cancellation/timeout
/// stops and drains the process tree; callers conservatively retain uncertainty.
pub(crate) fn run_external_script(
    text: &str,
    path: &Path,
    cancellation: &crate::cancellation::Cancellation,
) -> Result<(), String> {
    paste_via_external_script_with_control(text, path, EXTERNAL_SCRIPT_TIMEOUT, cancellation)
}

#[cfg(test)]
fn paste_via_external_script_with_timeout(
    text: &str,
    script_path: &str,
    timeout: Duration,
) -> Result<(), String> {
    let script_path = validate_external_script_path(script_path)?;
    paste_via_external_script_with_control(
        text,
        &script_path,
        timeout,
        &crate::cancellation::Cancellation::default(),
    )
}

fn paste_via_external_script_with_control(
    text: &str,
    script_path: &Path,
    timeout: Duration,
    cancellation: &crate::cancellation::Cancellation,
) -> Result<(), String> {
    if cancellation.is_cancelled() {
        return Err("External output cancelled.".into());
    }
    info!("Pasting via external script: {}", script_path.display());

    let stdout_path = std::env::temp_dir().join(format!(
        "vox-jot-external-script-{}-stdout.log",
        uuid::Uuid::new_v4()
    ));
    let stderr_path = std::env::temp_dir().join(format!(
        "vox-jot-external-script-{}-stderr.log",
        uuid::Uuid::new_v4()
    ));
    let stdout = create_external_script_output_file(&stdout_path)
        .map_err(|err| format!("Failed to create external script stdout file: {err}"))?;
    let stderr = create_external_script_output_file(&stderr_path).map_err(|err| {
        let _ = fs::remove_file(&stdout_path);
        format!("Failed to create external script stderr file: {err}")
    })?;

    let mut command = Command::new(script_path);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let child = command
        .arg(text)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr))
        .spawn()
        .map_err(|err| {
            cleanup_external_script_output(&stdout_path, &stderr_path);
            format!(
                "Failed to execute external script '{}': {err}",
                script_path.display()
            )
        })?;

    let mut process = ScriptProcess {
        child,
        stdout_path: stdout_path.clone(),
        stderr_path: stderr_path.clone(),
        #[cfg(windows)]
        job: None,
    };
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        process.job = Some(crate::process_tree::WindowsTree::attach_raw(
            process.child.as_raw_handle(),
        )?);
    }
    let child = &mut process.child;
    let started_at = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|err| {
            cleanup_external_script_output(&stdout_path, &stderr_path);
            format!("Failed while waiting for external script: {err}")
        })? {
            break status;
        }

        if cancellation.is_cancelled() || started_at.elapsed() >= timeout {
            #[cfg(unix)]
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            #[cfg(windows)]
            if let Some(job) = process.job.as_ref() {
                let _ = job.terminate();
            }
            let _ = child.kill();
            let _ = child.wait();
            let stderr = read_limited_external_script_output(&stderr_path);
            let stdout = read_limited_external_script_output(&stdout_path);
            cleanup_external_script_output(&stdout_path, &stderr_path);
            return Err(format!(
                "External script '{}' stopped or timed out (cancelled: {}, timeout {} seconds). stderr: {}, stdout: {}",
                script_path.display(),
                cancellation.is_cancelled(),
                timeout.as_secs(),
                stderr.trim(),
                stdout.trim()
            ));
        }

        std::thread::sleep(Duration::from_millis(20));
    };

    let stderr = read_limited_external_script_output(&stderr_path);
    let stdout = read_limited_external_script_output(&stdout_path);
    cleanup_external_script_output(&stdout_path, &stderr_path);

    if !status.success() {
        return Err(format!(
            "External script '{}' failed with exit code {:?}. stderr: {}, stdout: {}",
            script_path.display(),
            status.code(),
            stderr.trim(),
            stdout.trim()
        ));
    }

    Ok(())
}

/// Stop/drain the owned process tree and remove private output files on every
/// return, including polling errors, cancellation, successful exit and panic.
struct ScriptProcess {
    child: std::process::Child,
    stdout_path: PathBuf,
    stderr_path: PathBuf,
    #[cfg(windows)]
    job: Option<crate::process_tree::WindowsTree>,
}
impl Drop for ScriptProcess {
    fn drop(&mut self) {
        #[cfg(unix)]
        unsafe {
            libc::kill(-(self.child.id() as i32), libc::SIGKILL);
        }
        #[cfg(windows)]
        if let Some(job) = self.job.as_ref() {
            let _ = job.terminate();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        cleanup_external_script_output(&self.stdout_path, &self.stderr_path);
    }
}

pub(crate) fn validate_external_script_path(script_path: &str) -> Result<PathBuf, String> {
    let script_path = script_path.trim();
    if script_path.is_empty() {
        return Err("External script path is empty.".to_string());
    }

    let path = Path::new(script_path);
    if !path.is_absolute() {
        return Err("External script path must be absolute.".to_string());
    }

    let canonical = path
        .canonicalize()
        .map_err(|err| format!("External script path is not accessible: {err}"))?;
    let metadata = fs::metadata(&canonical)
        .map_err(|err| format!("Failed to inspect external script path: {err}"))?;
    if !metadata.is_file() {
        return Err("External script path must point to a file.".to_string());
    }

    #[cfg(unix)]
    if metadata.permissions().mode() & 0o111 == 0 {
        return Err("External script file must be executable.".to_string());
    }

    Ok(canonical)
}

fn create_external_script_output_file(path: &Path) -> Result<File, std::io::Error> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    options.open(path)
}

fn read_limited_external_script_output(path: &Path) -> String {
    let Ok(file) = File::open(path) else {
        return String::new();
    };
    let mut reader = file.take(EXTERNAL_SCRIPT_OUTPUT_LIMIT_BYTES + 1);
    let mut bytes = Vec::new();
    if reader.read_to_end(&mut bytes).is_err() {
        return String::new();
    }

    let truncated = bytes.len() as u64 > EXTERNAL_SCRIPT_OUTPUT_LIMIT_BYTES;
    if truncated {
        bytes.truncate(EXTERNAL_SCRIPT_OUTPUT_LIMIT_BYTES as usize);
    }

    let mut output = String::from_utf8_lossy(&bytes).to_string();
    if truncated {
        output.push_str(" ... [truncated]");
    }
    output
}

fn cleanup_external_script_output(stdout_path: &Path, stderr_path: &Path) {
    for path in [stdout_path, stderr_path] {
        if let Err(error) = fs::remove_file(path) {
            if error.kind() != std::io::ErrorKind::NotFound {
                warn!(
                    "Failed to remove script output '{}': {error}",
                    path.display()
                );
            }
        }
    }
}

/// Types text directly by simulating individual key presses.
pub(crate) fn paste_direct(
    enigo: &mut Enigo,
    text: &str,
    #[cfg(target_os = "linux")] typing_tool: TypingTool,
    #[cfg(target_os = "linux")] cancellation: &crate::cancellation::Cancellation,
) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        if try_direct_typing_linux(text, typing_tool, cancellation)? {
            return Ok(());
        }
        info!("Falling back to enigo for direct text input");
    }

    input::paste_text_direct(enigo, text)
}

pub(crate) fn send_return_key(enigo: &mut Enigo, key: AutoSubmitKey) -> Result<(), String> {
    let modifiers: &[Key] = match key {
        AutoSubmitKey::Enter => &[],
        AutoSubmitKey::CtrlEnter => &[Key::Control],
        AutoSubmitKey::CmdEnter => &[Key::Meta],
    };
    input::send_chord(enigo, modifiers, Key::Return, 0)
}

fn clipboard_copy_changed(
    selected_text: &str,
    sentinel: &str,
    current_change_count: Option<ClipboardRevision>,
    sentinel_change_count: Option<ClipboardRevision>,
) -> bool {
    match (current_change_count, sentinel_change_count) {
        (Some(after_copy), Some(after_sentinel)) => after_copy != after_sentinel,
        _ => selected_text != sentinel,
    }
}

/// Read current plain text from the system clipboard without altering clipboard state.
pub fn get_clipboard_text(app: &AppHandle) -> Option<String> {
    read_clipboard_text(app).ok().flatten()
}

pub(crate) fn read_clipboard_text(app: &AppHandle) -> Result<Option<String>, String> {
    let snapshot = clipboard_snapshot(app, &crate::cancellation::Cancellation::default())?;
    let current = snapshot.text.unwrap_or_default();
    let service = app
        .try_state::<crate::text_output::OutputService>()
        .ok_or("The text output service is not ready.")?;
    let pending = service
        .pending_restore
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let content = pending
        .as_ref()
        .and_then(|ticket| {
            ticket.inherited_target(
                service.clipboard_generation(),
                snapshot.revision,
                Some(&current),
            )
        })
        .unwrap_or(&current)
        .to_owned();
    Ok((!content.is_empty()).then_some(content))
}

pub fn passive_selection_app_pid() -> Option<i32> {
    #[cfg(target_os = "macos")]
    return crate::correction_tracker::field_monitor_macos::frontmost_application_pid();
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetForegroundWindow, GetWindowThreadProcessId,
        };
        let window = unsafe { GetForegroundWindow() };
        if window.0.is_null() {
            return None;
        }
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(window, Some(&mut pid));
        }
        return (pid > 0).then_some(pid as i32);
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    None
}

pub fn observe_selected_text_passive(
    expected_pid: Option<i32>,
    complete: impl FnOnce(Result<Option<(String, SelectionGuard)>, String>),
) {
    #[cfg(target_os = "macos")]
    {
        let Some(pid) = expected_pid else {
            complete(Err(
                "No active application was available for selection capture.".into(),
            ));
            return;
        };
        crate::correction_tracker::field_monitor_macos::observe_selected_text_for_app(
            pid, complete,
        );
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = expected_pid;
        complete(Err(
            "Automatic selection detection currently requires macOS Accessibility.".to_string(),
        ));
    }
}

pub fn capture_selected_text(app_handle: &AppHandle) -> Result<Option<String>, String> {
    let cancellation = app_handle
        .state::<crate::text_output::OutputService>()
        .cancellation();
    capture_selected_text_owned(app_handle, cancellation)
}

pub(crate) fn capture_selected_text_owned(
    app_handle: &AppHandle,
    token: std::sync::Arc<crate::cancellation::Cancellation>,
) -> Result<Option<String>, String> {
    let service = app_handle.state::<crate::text_output::OutputService>();
    let _lease = service.acquire(&token)?;
    let sentinel = format!("vox-jot-copy-sentinel-{}", uuid::Uuid::new_v4());
    #[cfg(target_os = "linux")]
    crate::text_output::on_main(app_handle, token.clone(), input::ensure_enigo_initialized)?;
    let sentinel_for_prepare = sentinel.clone();
    let prepare_token = token.clone();
    let prepare = move |app: &AppHandle| {
        #[cfg(not(target_os = "linux"))]
        input::ensure_enigo_initialized(app)?;
        PreparedClipboard::prepare_for(
            app,
            sentinel_for_prepare,
            &prepare_token,
            ClipboardPurpose::SelectionCapture,
        )
    };
    #[cfg(target_os = "linux")]
    let pending = prepare(app_handle)?;
    #[cfg(not(target_os = "linux"))]
    let pending = crate::text_output::on_main(app_handle, token.clone(), prepare)?;
    let _restore = SelectionClipboardRestore {
        app: app_handle.clone(),
        pending: pending.clone(),
    };
    let sentinel_count = pending.change_count;
    let copied = if service.is_closed() || token.is_cancelled() {
        Err("Selection capture cancelled.".to_string())
    } else {
        (|| {
            let enigo = app_handle.state::<EnigoState>();
            let mut enigo = enigo.0.lock().map_err(|e| e.to_string())?;
            input::send_copy_ctrl_c(&mut enigo)
        })()
    };
    if copied.is_ok() {
        std::thread::sleep(Duration::from_millis(120));
    }
    let observe = move |app: &AppHandle| {
        let snapshot = clipboard_snapshot(app, &crate::cancellation::Cancellation::default())?;
        let text = snapshot.text.unwrap_or_default();
        let changed = clipboard_copy_changed(&text, &sentinel, snapshot.revision, sentinel_count);
        pending
            .observed_selection(app, &text, snapshot.revision)
            .apply_native(app)?;
        Ok(changed
            .then_some(text)
            .filter(|text| !text.trim().is_empty()))
    };
    #[cfg(target_os = "linux")]
    let selected = observe(app_handle)?;
    #[cfg(not(target_os = "linux"))]
    let selected = crate::text_output::on_main_cleanup(app_handle, observe)?;
    copied?;
    if token.is_cancelled() || service.is_closed() {
        Err("Selection capture cancelled.".into())
    } else {
        Ok(selected)
    }
}

struct SelectionClipboardRestore {
    app: AppHandle,
    pending: std::sync::Arc<PreparedClipboard>,
}
impl Drop for SelectionClipboardRestore {
    fn drop(&mut self) {
        let still_pending = self
            .app
            .state::<crate::text_output::OutputService>()
            .pending_restore
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|pending| std::sync::Arc::ptr_eq(pending, &self.pending));
        if still_pending {
            self.pending.clone().restore(self.app.clone(), false);
        }
    }
}

pub(crate) const PASTE_TARGET_CHANGED: &str = "The destination changed before paste.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_paste_override_matches_bundle_id_case_insensitively() {
        assert!(prefers_direct_paste_for_bundle_id("com.openai.codex"));
        assert!(prefers_direct_paste_for_bundle_id("COM.OPENAI.CODEX"));
        assert!(!prefers_direct_paste_for_bundle_id("com.apple.TextEdit"));
    }

    #[test]
    fn selected_text_capture_rejects_unchanged_sentinel() {
        assert!(!clipboard_copy_changed("sentinel", "sentinel", None, None));
        assert!(!clipboard_copy_changed(
            "selected",
            "sentinel",
            Some(ClipboardRevision::System(42)),
            Some(ClipboardRevision::System(42))
        ));
    }

    #[test]
    fn selected_text_capture_accepts_changed_clipboard_even_when_text_matches_previous() {
        assert!(clipboard_copy_changed(
            "previous text",
            "sentinel",
            Some(ClipboardRevision::System(43)),
            Some(ClipboardRevision::System(42))
        ));
        assert!(clipboard_copy_changed(
            "previous text",
            "sentinel",
            None,
            None
        ));
    }

    #[test]
    fn external_script_path_rejects_relative_paths() {
        let err = validate_external_script_path("scripts/paste.sh").unwrap_err();
        assert!(err.contains("absolute"));
    }

    #[cfg(unix)]
    #[test]
    fn external_script_path_requires_executable_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("paste.sh");
        std::fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();

        let err = validate_external_script_path(&path.to_string_lossy()).unwrap_err();
        assert!(err.contains("executable"));
    }

    #[cfg(unix)]
    #[test]
    fn external_script_path_accepts_absolute_executable_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("paste.sh");
        std::fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).unwrap();

        let resolved = validate_external_script_path(&path.to_string_lossy()).unwrap();
        assert_eq!(resolved, path.canonicalize().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn external_script_times_out() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("slow-paste.sh");
        std::fs::write(&path, "#!/bin/sh\nsleep 1\n").unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).unwrap();

        let err = paste_via_external_script_with_timeout(
            "hello",
            &path.to_string_lossy(),
            std::time::Duration::from_millis(30),
        )
        .unwrap_err();
        assert!(err.contains("timed out"));
    }

    #[test]
    fn restore_ownership_preserves_original_across_fast_outputs_and_newer_copies() {
        let first = PreparedClipboard {
            previous: "user clipboard".into(),
            text: "first output".into(),
            change_count: Some(ClipboardRevision::System(12)),
            generation: 1,
            keep_text: AtomicBool::new(false),
            purpose: ClipboardPurpose::Output,
        };
        assert_eq!(
            first.inherited_target(1, Some(ClipboardRevision::System(12)), Some("first output")),
            Some("user clipboard")
        );
        let second = PreparedClipboard {
            previous: first
                .inherited_target(1, Some(ClipboardRevision::System(12)), Some("first output"))
                .unwrap()
                .into(),
            text: "second output".into(),
            change_count: Some(ClipboardRevision::System(13)),
            generation: 2,
            keep_text: AtomicBool::new(false),
            purpose: ClipboardPurpose::Output,
        };
        assert!(!first.owned(
            2,
            Some(ClipboardRevision::System(13)),
            Some("second output")
        ));
        assert!(second.owned(
            2,
            Some(ClipboardRevision::System(13)),
            Some("second output")
        ));
        assert_eq!(second.previous, "user clipboard");
        // A new user/app copy of identical text still invalidates the ticket.
        assert!(!second.owned(
            3,
            Some(ClipboardRevision::System(13)),
            Some("second output")
        ));
        assert!(!second.owned(
            2,
            Some(ClipboardRevision::System(14)),
            Some("second output")
        ));
        let fallback = PreparedClipboard {
            change_count: None,
            ..second
        };
        assert!(!fallback.owned(2, None, Some("external copy")));
    }

    #[test]
    fn selection_capture_exposes_the_original_until_its_temporary_copy_is_observed() {
        let capture = PreparedClipboard {
            previous: "user clipboard".into(),
            text: "sentinel".into(),
            change_count: Some(ClipboardRevision::System(10)),
            generation: 2,
            keep_text: AtomicBool::new(false),
            purpose: ClipboardPurpose::SelectionCapture,
        };
        assert_eq!(
            capture.inherited_target(
                2,
                Some(ClipboardRevision::System(11)),
                Some("selected text")
            ),
            Some("user clipboard")
        );
        assert!(!capture.owned(
            3,
            Some(ClipboardRevision::System(11)),
            Some("selected text")
        ));
        let observed = PreparedClipboard {
            text: "selected text".into(),
            change_count: Some(ClipboardRevision::System(11)),
            purpose: ClipboardPurpose::Output,
            ..capture
        };
        assert!(observed.owned(
            2,
            Some(ClipboardRevision::System(11)),
            Some("selected text")
        ));
        assert!(!observed.owned(
            2,
            Some(ClipboardRevision::System(12)),
            Some("new user copy")
        ));
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "requires an isolated X11 test display"]
    fn native_x11_pending_tickets_use_receipts_for_restore_and_original_for_logical_capture() {
        let display = std::env::var("VOX_JOT_X11_TEST_DISPLAY").unwrap();
        assert_eq!(std::env::var("DISPLAY").unwrap(), display);
        let source =
            crate::text_output::x11_clipboard::Clipboard::start(Some(display.clone())).unwrap();
        let external = crate::text_output::x11_clipboard::Clipboard::start(Some(display)).unwrap();
        let receipt = source
            .write(
                "sentinel".into(),
                &crate::cancellation::Cancellation::default(),
            )
            .unwrap();
        source
            .read(&crate::cancellation::Cancellation::default())
            .unwrap();
        assert!(source.is_owned(receipt));
        let capture = PreparedClipboard {
            previous: "original".into(),
            text: "sentinel".into(),
            change_count: Some(ClipboardRevision::Linux(
                crate::text_output::linux_clipboard::Receipt::X11(receipt),
            )),
            generation: 2,
            keep_text: AtomicBool::new(false),
            purpose: ClipboardPurpose::SelectionCapture,
        };
        external
            .write(
                "selected text".into(),
                &crate::cancellation::Cancellation::default(),
            )
            .unwrap();
        external
            .read(&crate::cancellation::Cancellation::default())
            .unwrap();
        let observed = source
            .read(&crate::cancellation::Cancellation::default())
            .unwrap();
        assert!(!source.is_owned(receipt));
        let revision = Some(ClipboardRevision::Linux(
            crate::text_output::linux_clipboard::Receipt::X11(observed.receipt),
        ));
        assert!(!capture.owned(2, revision, observed.text.as_deref()));
        assert_eq!(
            capture.inherited_target(2, revision, observed.text.as_deref()),
            Some("original")
        );
        let observed_ticket = PreparedClipboard {
            text: "selected text".into(),
            change_count: revision,
            purpose: ClipboardPurpose::Output,
            ..capture
        };
        assert!(observed_ticket.owned(2, revision, observed.text.as_deref()));
        external
            .write(
                "selected text".into(),
                &crate::cancellation::Cancellation::default(),
            )
            .unwrap();
        external
            .read(&crate::cancellation::Cancellation::default())
            .unwrap();
        let newer = source
            .read(&crate::cancellation::Cancellation::default())
            .unwrap();
        assert!(!observed_ticket.owned(
            2,
            Some(ClipboardRevision::Linux(
                crate::text_output::linux_clipboard::Receipt::X11(newer.receipt)
            )),
            newer.text.as_deref()
        ));
    }

    #[cfg(unix)]
    #[test]
    fn cancelled_script_drains_descendants_before_releasing_output() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("script.sh");
        let started = dir.path().join("started");
        let late = dir.path().join("late");
        fs::write(
            &script,
            "#!/bin/sh\n(sleep 0.25; echo late > \"$1/late\") &\necho started > \"$1/started\"\nwait\n",
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let token = std::sync::Arc::new(crate::cancellation::Cancellation::default());
        let worker_token = token.clone();
        let directory = dir.path().to_string_lossy().into_owned();
        let worker =
            std::thread::spawn(move || run_external_script(&directory, &script, &worker_token));
        let deadline = Instant::now() + Duration::from_secs(2);
        while !started.exists() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        token.cancel();
        assert!(worker.join().unwrap().is_err());
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            !late.exists(),
            "cancelled descendant wrote after the output lease could be released"
        );
    }
}
