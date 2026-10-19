use tauri::AppHandle;
#[tauri::command]
#[specta::specta]
pub async fn copy_text_output(
    app: AppHandle,
    text: String,
) -> Result<crate::text_output::OutputReport, String> {
    crate::text_output::copy(&app, text).await
}
