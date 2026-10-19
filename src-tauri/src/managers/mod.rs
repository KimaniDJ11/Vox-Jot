#[cfg(not(feature = "ci-mock-transcription"))]
pub mod apple_speech;
pub mod audio;
pub mod continuous_cloning;
pub mod history;
pub mod model;
#[cfg(not(feature = "ci-mock-transcription"))]
pub mod transcription;
#[cfg(feature = "ci-mock-transcription")]
#[path = "transcription_mock.rs"]
pub mod transcription;
pub mod watch_folders;

use std::sync::Arc;
use tauri::Manager;

/// File ASR retains provider text until its explicit file dictionary/language
/// policy runs. Dictation/reference requests keep their existing cleanup.
#[derive(Clone, Copy)]
pub(crate) enum TranscriptionTextPolicy {
    Dictation,
    ProviderText,
}

/// Tauri-managed background view of the same physical execution-owner table.
/// It has an independent native engine and shared singleton service owners.
pub struct BackgroundTranscription(pub Arc<transcription::TranscriptionManager>);

pub(crate) enum TranscriptionModelMutation {
    Load(String),
    Unload,
}

/// Native model commands use one cancellable blocking operation. Dropping a
/// caller removes queued demand; native work that started retains its lease.
pub(crate) async fn mutate_transcription_model(
    manager: Arc<transcription::TranscriptionManager>,
    mutation: TranscriptionModelMutation,
    parent: Option<&crate::cancellation::Cancellation>,
) -> anyhow::Result<()> {
    let scope = parent
        .map(crate::cancellation::CancellationScope::child)
        .unwrap_or_default();
    let cancellation = scope.token();
    tokio::task::spawn_blocking(move || match mutation {
        TranscriptionModelMutation::Load(model_id) => manager.load_model(&model_id, &cancellation),
        TranscriptionModelMutation::Unload => manager.unload_model(&cancellation),
    })
    .await
    .map_err(|error| anyhow::anyhow!("Model preparation worker failed: {error}"))?
}

/// Background requests carry their frozen settings into the manager's cached
/// resource router. Resolving this view never reads models or settings again.
pub fn background_transcription(
    app: &tauri::AppHandle,
) -> Option<Arc<transcription::TranscriptionManager>> {
    app.try_state::<BackgroundTranscription>()
        .map(|background| background.0.clone())
}
