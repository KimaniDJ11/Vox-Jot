//! Reconcile the cancel shortcut with the CURRENT session, not a queued
//! register/unregister instruction from an older run.

#[cfg(any(test, not(target_os = "linux")))]
use crate::settings::{KeyboardImplementation, ShortcutBinding};
#[cfg(not(target_os = "linux"))]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(any(test, not(target_os = "linux")))]
use std::sync::Mutex;
use tauri::AppHandle;
#[cfg(not(target_os = "linux"))]
use tauri::{Emitter, Manager};

#[cfg(any(test, not(target_os = "linux")))]
struct Registration {
    implementation: KeyboardImplementation,
    binding: ShortcutBinding,
}

#[derive(Default)]
pub(crate) struct CancelShortcutController {
    #[cfg(any(test, not(target_os = "linux")))]
    installed: Mutex<Option<Registration>>,
    #[cfg(not(target_os = "linux"))]
    suspended: AtomicBool,
}

impl CancelShortcutController {
    #[cfg(any(test, not(target_os = "linux")))]
    fn reconcile(
        &self,
        desired: impl FnOnce() -> Option<Registration>,
        unregister: impl FnOnce(&Registration) -> Result<(), String>,
        register: impl FnOnce(&Registration) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut installed = self.installed.lock().unwrap_or_else(|e| e.into_inner());
        // Read desired state after serializing the effects. An old cleanup
        // task cannot unregister a new session's Escape binding.
        let desired = desired();
        if installed
            .as_ref()
            .zip(desired.as_ref())
            .is_some_and(|(old, new)| {
                old.implementation == new.implementation
                    && old.binding.current_binding == new.binding.current_binding
            })
        {
            return Ok(());
        }
        if let Some(previous) = installed.take() {
            if let Err(error) = unregister(&previous) {
                *installed = Some(previous);
                return Err(error);
            }
        }
        if let Some(desired) = desired {
            register(&desired)?;
            *installed = Some(desired);
        }
        Ok(())
    }
}

pub(super) fn reconcile_current(app: &AppHandle) -> Result<(), String> {
    // Preserve Linux's existing prohibition on dynamic cancel registration.
    #[cfg(target_os = "linux")]
    {
        let _ = app;
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let Some(controller) = app.try_state::<CancelShortcutController>() else {
            return Ok(());
        };
        controller.reconcile(
            || {
                let active = app
                    .try_state::<crate::actions::session::DictationSessions>()
                    .is_some_and(|sessions| sessions.is_active());
                if !active || controller.suspended.load(Ordering::Acquire) {
                    return None;
                }
                let settings = crate::settings::get_settings(app);
                settings
                    .bindings
                    .get("cancel")
                    .cloned()
                    .map(|binding| Registration {
                        implementation: settings.keyboard_implementation,
                        binding,
                    })
            },
            |old| match old.implementation {
                KeyboardImplementation::Tauri => {
                    super::tauri_impl::unregister_shortcut(app, old.binding.clone())
                }
                KeyboardImplementation::HandyKeys => {
                    super::handy_keys::unregister_shortcut(app, old.binding.clone())
                }
            },
            |new| match new.implementation {
                KeyboardImplementation::Tauri => {
                    super::tauri_impl::register_shortcut(app, new.binding.clone())
                }
                KeyboardImplementation::HandyKeys => {
                    super::handy_keys::register_shortcut(app, new.binding.clone())
                }
            },
        )
    }
}

pub(super) fn set_suspended(app: &AppHandle, suspended: bool) -> Result<(), String> {
    #[cfg(not(target_os = "linux"))]
    if let Some(controller) = app.try_state::<CancelShortcutController>() {
        controller.suspended.store(suspended, Ordering::Release);
    }
    #[cfg(target_os = "linux")]
    let _ = suspended;
    reconcile_current(app)
}

pub(super) fn refresh(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(error) = reconcile_current(&app) {
            log::warn!("Cancel shortcut reconciliation failed: {error}");
            #[cfg(not(target_os = "linux"))]
            let _ = app.emit(
                "recording-error",
                format!(
                    "The Cancel shortcut could not be updated: {error}. Use the Cancel button."
                ),
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn registration(implementation: KeyboardImplementation) -> Registration {
        Registration {
            implementation,
            binding: ShortcutBinding {
                id: "cancel".into(),
                name: "Cancel".into(),
                description: String::new(),
                default_binding: "Escape".into(),
                current_binding: "Escape".into(),
            },
        }
    }

    #[test]
    fn late_cleanup_reconciles_the_new_session_instead_of_unregistering_it() {
        let controller = CancelShortcutController::default();
        let events = RefCell::new(Vec::new());
        for _old_or_new_notification in 0..3 {
            controller
                .reconcile(
                    || Some(registration(KeyboardImplementation::Tauri)),
                    |_| {
                        events.borrow_mut().push("unregister");
                        Ok(())
                    },
                    |_| {
                        events.borrow_mut().push("register");
                        Ok(())
                    },
                )
                .unwrap();
        }
        assert_eq!(*events.borrow(), vec!["register"]);
        controller
            .reconcile(
                || None,
                |_| {
                    events.borrow_mut().push("unregister");
                    Ok(())
                },
                |_| panic!("idle must not register"),
            )
            .unwrap();
        assert_eq!(*events.borrow(), vec!["register", "unregister"]);
    }

    #[test]
    fn implementation_change_removes_the_previous_owners_binding() {
        let controller = CancelShortcutController::default();
        controller
            .reconcile(
                || Some(registration(KeyboardImplementation::Tauri)),
                |_| Ok(()),
                |_| Ok(()),
            )
            .unwrap();
        controller
            .reconcile(
                || Some(registration(KeyboardImplementation::HandyKeys)),
                |old| {
                    assert_eq!(old.implementation, KeyboardImplementation::Tauri);
                    Ok(())
                },
                |new| {
                    assert_eq!(new.implementation, KeyboardImplementation::HandyKeys);
                    Ok(())
                },
            )
            .unwrap();
    }

    #[test]
    fn failed_registration_stays_retryable_and_failed_removal_keeps_ownership() {
        let controller = CancelShortcutController::default();
        assert!(controller
            .reconcile(
                || Some(registration(KeyboardImplementation::Tauri)),
                |_| Ok(()),
                |_| Err("registration failed".into())
            )
            .is_err());
        controller
            .reconcile(
                || Some(registration(KeyboardImplementation::Tauri)),
                |_| Ok(()),
                |_| Ok(()),
            )
            .unwrap();
        assert!(controller
            .reconcile(|| None, |_| Err("removal failed".into()), |_| Ok(()))
            .is_err());
        assert!(controller.installed.lock().unwrap().is_some());
    }
}
