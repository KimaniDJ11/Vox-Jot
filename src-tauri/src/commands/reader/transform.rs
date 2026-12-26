//! One transform algorithm for visit-owned web work and authenticated API work.
use super::{
    AppHandle, Arc, AtomicBool, DocumentUse, Ordering, ReaderDocumentHandle, ReaderRepositories,
    ReaderVisits, ReaderWorkIntent, ReaderWorkKind,
};

const CANCELLED: &str = "Reader transform was cancelled or replaced.";
fn check(flag: &AtomicBool) -> Result<(), String> {
    if flag.load(Ordering::Acquire) {
        Err(CANCELLED.into())
    } else {
        Ok(())
    }
}
async fn until_cancelled<T>(
    flag: Arc<AtomicBool>,
    work: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    check(&flag)?;
    let scope = crate::cancellation::FlagCancellation::new(flag.clone());
    let cancel = scope.token();
    let result = tokio::select! {
        biased;
        _=cancel.cancelled()=>Err(CANCELLED.into()),
        result=work=>result,
    };
    check(&flag)?;
    result
}

#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
async fn blocking_transform(
    flag: Arc<AtomicBool>,
    retained: Option<Arc<dyn Send + Sync>>,
    work: impl FnOnce() -> Result<String, String> + Send + 'static,
) -> Result<String, String> {
    check(&flag)?;
    let worker_flag = flag.clone();
    let worker = tokio::task::spawn_blocking(move || {
        let _document = retained;
        check(&worker_flag)?;
        let result = work();
        check(&worker_flag)?;
        result
    });
    until_cancelled(flag, async move {
        worker
            .await
            .map_err(|err| format!("Reader transform task failed: {err}"))?
    })
    .await
}

pub(super) async fn for_visit(
    app: AppHandle,
    window: &str,
    work: ReaderWorkIntent,
    document: ReaderDocumentHandle,
    text: String,
    task: String,
) -> Result<String, String> {
    let cancellation = crate::tts::TtsRenderCancellation::for_app(&app);
    let claim = ReaderVisits::get(&app).admit(
        ReaderRepositories::get(&app)?.as_ref(),
        window,
        &work,
        ReaderWorkKind::Transform,
        &document,
        cancellation.flag.clone(),
    )?;
    transform(app, text, task, cancellation.flag.clone(), Some(claim)).await
}
pub(super) async fn for_request(
    app: AppHandle,
    text: String,
    task: String,
) -> Result<String, String> {
    let cancellation = crate::tts::TtsRenderCancellation::for_app(&app);
    transform(app, text, task, cancellation.flag.clone(), None).await
}

/// Max characters of document text sent to the AI for a transform. Keeps the
/// request within typical context windows and bounds cost for large books.
const READER_TRANSFORM_MAX_INPUT_CHARS: usize = 24_000;

fn reader_transform_prompts(task: &str) -> Result<(&'static str, &'static str), String> {
    Ok(match task {
        "summarize" => (
            "You are a precise summarizer. Produce a faithful, well-organized summary and return only the summary.",
            "Summarize the following document into a clear overview of the key points, using short paragraphs or bullet points.",
        ),
        "cleanup" => (
            "You tidy up extracted document text so it reads naturally aloud. Return only the cleaned text.",
            "Clean up the following extracted text: repair broken line breaks, hyphenation, and spacing, and drop stray page numbers or artifacts. Preserve all wording and meaning.",
        ),
        "notes" => (
            "You convert documents into structured study notes. Return only the notes.",
            "Turn the following document into structured notes with clear headings and concise bullet points.",
        ),
        "action_items" => (
            "You extract concrete action items from documents. Return only a bulleted list.",
            "Extract the concrete action items, tasks, or follow-ups from the following document as a bulleted list. If there are none, say there are no action items.",
        ),
        other => return Err(format!("Unknown Reader transform task: {other}")),
    })
}

/// Run an AI transform (summarize / clean up / notes / action items) over the
/// document text using the user's configured post-processing provider — the
/// same provider/model/key resolution as dictation post-processing, so it
/// reuses Ollama, Apple Intelligence, OpenAI, ModelScope, etc.
async fn transform(
    app: AppHandle,
    text: String,
    task: String,
    flag: Arc<AtomicBool>,
    retained: Option<Arc<DocumentUse>>,
) -> Result<String, String> {
    check(&flag)?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("There is no document text to transform.".to_string());
    }
    let (system_prompt, instruction) = reader_transform_prompts(&task)?;

    let mut input = trimmed.to_string();
    if input.chars().count() > READER_TRANSFORM_MAX_INPUT_CHARS {
        let truncated: String = input
            .chars()
            .take(READER_TRANSFORM_MAX_INPUT_CHARS)
            .collect();
        input = format!("{truncated}\n\n[Document truncated for length.]");
    }
    let user_prompt = format!("{instruction}\n\nDocument:\n{input}");

    let settings = crate::settings::get_settings(&app);
    let provider = settings.active_post_process_provider().cloned().ok_or_else(|| {
        "No AI provider is configured. Choose a provider and model under Settings → Models & AI."
            .to_string()
    })?;

    if settings.local_privacy_mode && !crate::settings::post_process_provider_is_local(&provider) {
        return Err(
            "Local privacy mode is on. Choose a local AI provider to transform documents."
                .to_string(),
        );
    }

    if provider.id == crate::settings::APPLE_INTELLIGENCE_PROVIDER_ID {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            return blocking_transform(
                flag,
                retained.map(|claim| claim as Arc<dyn Send + Sync>),
                move || {
                    crate::apple_intelligence::process_text_with_system_prompt(
                        system_prompt,
                        &user_prompt,
                        0,
                    )
                },
            )
            .await;
        }
        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        {
            let _ = system_prompt;
            return Err("Apple Intelligence is only available on Apple silicon Macs.".to_string());
        }
    }

    let model = settings
        .post_process_models
        .get(&provider.id)
        .cloned()
        .unwrap_or_default();
    if model.trim().is_empty() {
        return Err(format!(
            "No model is selected for {}. Pick a model under Settings → Models & AI.",
            provider.label
        ));
    }

    let api_key = crate::secret_store::get_post_process_api_key(&provider.id)
        .unwrap_or_default()
        .unwrap_or_default();

    let combined_prompt = format!("{system_prompt}\n\n{user_prompt}");
    until_cancelled(
        flag,
        crate::llm_client::send_chat_completion_retaining(
            &app,
            &provider,
            crate::http_transport::Access::from_privacy(settings.local_privacy_mode),
            api_key,
            &model,
            combined_prompt,
            retained.map(|claim| claim as Arc<dyn Send + Sync>),
        ),
    )
    .await
    .map_err(|err| format!("AI request failed: {err}"))?
    .ok_or_else(|| "The AI provider returned an empty response.".to_string())
}

#[cfg(test)]
mod tests;
