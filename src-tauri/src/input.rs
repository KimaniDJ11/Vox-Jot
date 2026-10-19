use enigo::{Enigo, Key, Keyboard, Mouse, Settings};
use std::sync::Mutex;
use tauri::{AppHandle, Manager};

/// Wrapper for Enigo to store in Tauri's managed state.
/// Enigo is wrapped in a Mutex since it requires mutable access.
pub struct EnigoState(pub Mutex<Enigo>);

impl EnigoState {
    pub fn new() -> Result<Self, String> {
        let enigo = Enigo::new(&Settings::default())
            .map_err(|e| format!("Failed to initialize Enigo: {}", e))?;
        Ok(Self(Mutex::new(enigo)))
    }
}

pub fn ensure_enigo_initialized(app_handle: &AppHandle) -> Result<(), String> {
    if app_handle.try_state::<EnigoState>().is_some() {
        return Ok(());
    }

    app_handle.manage(EnigoState::new()?);
    Ok(())
}

/// Get the current mouse cursor position using the managed Enigo instance.
/// Returns None if the state is not available or if getting the location fails.
pub fn get_cursor_position(app_handle: &AppHandle) -> Option<(i32, i32)> {
    let enigo_state = app_handle.try_state::<EnigoState>()?;
    let enigo = enigo_state.0.try_lock().ok()?;
    enigo.location().ok()
}

/// Sends a Ctrl+V or Cmd+V paste command using platform-specific virtual key codes.
/// This ensures the paste works regardless of keyboard layout (e.g., Russian, AZERTY, DVORAK).
/// Note: On Wayland, this may not work - callers should check for Wayland and use alternative methods.
pub fn send_paste_ctrl_v(enigo: &mut Enigo) -> Result<(), String> {
    // Platform-specific key definitions
    #[cfg(target_os = "macos")]
    let (modifier_key, v_key_code) = (Key::Meta, Key::Other(9));
    #[cfg(target_os = "windows")]
    let (modifier_key, v_key_code) = (Key::Control, Key::Other(0x56)); // VK_V
    #[cfg(target_os = "linux")]
    let (modifier_key, v_key_code) = (Key::Control, Key::Unicode('v'));

    send_chord(enigo, &[modifier_key], v_key_code, 100)
}

pub fn send_copy_ctrl_c(enigo: &mut Enigo) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let (modifier, key) = (Key::Meta, Key::Other(8));
    #[cfg(target_os = "windows")]
    let (modifier, key) = (Key::Control, Key::Other(0x43));
    #[cfg(target_os = "linux")]
    let (modifier, key) = (Key::Control, Key::Unicode('c'));
    send_chord(enigo, &[modifier], key, 100)
}

pub fn send_paste_ctrl_shift_v(enigo: &mut Enigo) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let (modifier, key) = (Key::Meta, Key::Other(9));
    #[cfg(target_os = "windows")]
    let (modifier, key) = (Key::Control, Key::Other(0x56));
    #[cfg(target_os = "linux")]
    let (modifier, key) = (Key::Control, Key::Unicode('v'));
    send_chord(enigo, &[modifier, Key::Shift], key, 100)
}

pub fn send_paste_shift_insert(enigo: &mut Enigo) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    let key = Key::Other(0x2D);
    #[cfg(not(target_os = "windows"))]
    let key = Key::Other(0x76);
    send_chord(enigo, &[Key::Shift], key, 100)
}

/// Every return attempts to release all possibly pressed modifiers. The
/// preserved key hold runs only on an output/selection background worker.
pub(crate) fn send_chord(
    enigo: &mut Enigo,
    modifiers: &[Key],
    key: Key,
    hold_ms: u64,
) -> Result<(), String> {
    let result = (|| {
        for modifier in modifiers {
            enigo
                .key(*modifier, enigo::Direction::Press)
                .map_err(|e| e.to_string())?;
        }
        enigo
            .key(key, enigo::Direction::Click)
            .map_err(|e| e.to_string())?;
        std::thread::sleep(std::time::Duration::from_millis(hold_ms));
        Ok(())
    })();
    let mut release_error = None;
    for modifier in modifiers.iter().rev() {
        if let Err(error) = enigo.key(*modifier, enigo::Direction::Release) {
            release_error = Some(error.to_string());
        }
    }
    result.and(release_error.map_or(Ok(()), Err))
}

/// Pastes text directly using the enigo text method.
/// This tries to use system input methods if possible, otherwise simulates keystrokes one by one.
pub fn paste_text_direct(enigo: &mut Enigo, text: &str) -> Result<(), String> {
    enigo
        .text(text)
        .map_err(|e| format!("Failed to send text directly: {}", e))?;

    Ok(())
}
