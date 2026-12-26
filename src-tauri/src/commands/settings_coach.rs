use crate::settings_coach::{SettingsCoach, SettingsCoachReply};
use std::sync::Arc;
use tauri::{AppHandle, Manager};
#[tauri::command]
#[specta::specta]
pub(crate) fn settings_coach_open(
    app: AppHandle,
    window: tauri::WebviewWindow,
) -> Result<String, String> {
    app.state::<Arc<SettingsCoach>>().open(window.label())
}
#[tauri::command]
#[specta::specta]
pub(crate) async fn settings_coach_ask(
    app: AppHandle,
    window: tauri::WebviewWindow,
    session_id: String,
    question: String,
) -> Result<SettingsCoachReply, String> {
    app.state::<Arc<SettingsCoach>>()
        .ask(&app, window.label(), &session_id, question)
        .await
}
#[tauri::command]
#[specta::specta]
pub(crate) fn settings_coach_close(
    app: AppHandle,
    window: tauri::WebviewWindow,
    session_id: String,
) {
    app.state::<Arc<SettingsCoach>>()
        .close(window.label(), &session_id);
}
