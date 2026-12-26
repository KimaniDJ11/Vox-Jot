//! The selected provider's actual protocol, using the shared privacy/HTTP policy.
use super::{Message, SettingsCoach};
use crate::cancellation::Cancellation;
use crate::http_transport::Access;
use crate::settings::{self, AppSettings, PostProcessProvider};
use futures_util::StreamExt;
use std::sync::Arc;
use std::time::Duration;
use tauri::AppHandle;

pub(super) async fn answer(
    coach: &SettingsCoach,
    app: &AppHandle,
    settings: AppSettings,
    messages: Vec<Message>,
    cancellation: Arc<Cancellation>,
) -> Result<String, String> {
    let mut provider = settings
        .active_post_process_provider()
        .cloned()
        .ok_or("Set up an AI provider in Models & AI before using Settings Coach.")?;
    let access = Access::from_privacy(settings.local_privacy_mode);
    if settings.local_privacy_mode && !settings::post_process_provider_is_local(&provider) {
        return Err("Local Privacy Mode requires a local Settings Coach provider.".into());
    }
    if provider.id == settings::APPLE_INTELLIGENCE_PROVIDER_ID {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        return coach
            .native_answer(cancellation, move || apple_answer(messages))
            .await;
        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        return Err("Apple Intelligence requires an Apple Silicon Mac.".into());
    }
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    let _ = (coach, cancellation);
    let mut model = settings
        .post_process_models
        .get(&settings.post_process_provider_id)
        .cloned()
        .filter(|m| !m.trim().is_empty())
        .ok_or("Select an AI model in Models & AI before using Settings Coach.")?;
    if provider.id == settings::VOX_JOT_LOCAL_PROVIDER_ID {
        let session = crate::local_llm::acquire(app, &model).await?;
        provider.base_url = session.base_url().to_string();
        model = session.model_alias().to_string();
        return session
            .execute(http_answer(
                &provider,
                session.key(),
                Access::LocalOnly,
                &model,
                messages,
            ))
            .await;
    }
    let key = crate::secret_store::get_post_process_api_key(&provider.id)?.unwrap_or_default();
    http_answer(&provider, &key, access, &model, messages).await
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn apple_answer(messages: Vec<Message>) -> Result<String, String> {
    if !crate::apple_intelligence::check_apple_intelligence_availability() {
        return Err("Apple Intelligence is unavailable. Enable it in System Settings or select another AI provider.".into());
    }
    let system = &messages[0].content;
    // Preserve complete earlier exchanges without an HTTP endpoint or global
    // mutable FoundationModels session. Only this worker owns the native call.
    let conversation = serde_json::to_string(&messages[1..]).map_err(|e| e.to_string())?;
    crate::apple_intelligence::answer_with_system_prompt(system, &conversation, 2048)
}

async fn http_answer(
    provider: &PostProcessProvider,
    key: &str,
    access: Access,
    model: &str,
    messages: Vec<Message>,
) -> Result<String, String> {
    let anthropic = provider.id == "anthropic";
    // Anthropic's Messages API has a top-level system prompt; OpenAI-compatible
    // providers (including Ollama's /v1 endpoint) accept system-role messages.
    let (operation, payload) = if anthropic {
        (
            "messages",
            serde_json::json!({
                "model": model, "system": messages[0].content, "messages": messages[1..],
                "max_tokens": 2048,
            }),
        )
    } else {
        (
            "chat/completions",
            serde_json::json!({
                "model": model, "messages": messages, "temperature": 0.7, "max_tokens": 2048,
            }),
        )
    };
    let url = format!("{}/{}", provider.base_url.trim_end_matches('/'), operation);
    let response =
        crate::llm_client::provider_request(provider, key, access, reqwest::Method::POST, &url)?
            .json(&payload)
            .timeout(Duration::from_secs(120))
            .send()
            .await
            .map_err(|e| format!("Settings Coach request failed: {}", e.without_url()))?;
    if !response.status().is_success() {
        // Provider error bodies can contain private prompts or credentials.
        return Err(format!(
            "Settings Coach provider returned HTTP {}.",
            response.status()
        ));
    }
    const MAX_RESPONSE: usize = 128 * 1024;
    let mut chunks = response.bytes_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = chunks.next().await {
        let chunk =
            chunk.map_err(|_| "Could not read the Settings Coach response. Please retry.")?;
        if bytes.len().saturating_add(chunk.len()) > MAX_RESPONSE {
            return Err("Settings Coach returned an oversized response. Please retry.".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let body: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| "Invalid Settings Coach response.")?;
    if anthropic {
        let text = body["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|block| block["type"] == "text")
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if !text.trim().is_empty() {
            return Ok(text);
        }
    } else if let Some(text) = body["choices"][0]["message"]["content"].as_str() {
        return Ok(text.to_string());
    }
    Err("Settings Coach returned no answer. Please retry.".into())
}

#[cfg(test)]
mod tests;
