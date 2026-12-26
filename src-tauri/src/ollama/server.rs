//! Cold management of the explicitly configured Ollama server. Local runtime
//! receipt presence is setup metadata, never proof of server availability or identity.
use crate::http_transport::Access;
use crate::settings::{AppSettings, PostProcessProvider, OLLAMA_PROVIDER_ID};
use reqwest::{Method, RequestBuilder};
use serde::Deserialize;
use std::path::Path;
use std::sync::{atomic::AtomicBool, Arc};
use std::time::Duration;
use tokio::io::AsyncReadExt;

pub(crate) struct Server {
    pub(super) provider: PostProcessProvider,
    access: Access,
    key: String,
    root: String,
}

#[derive(Debug)]
pub(crate) enum InventoryError {
    Unavailable,
    Failed(String),
}
impl std::fmt::Display for InventoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable => {
                f.write_str("The configured Ollama server is not reachable. Check it and retry.")
            }
            Self::Failed(issue) => f.write_str(issue),
        }
    }
}

pub(crate) fn default_local(provider: &PostProcessProvider) -> bool {
    provider.id == OLLAMA_PROVIDER_ID
        && matches!(
            provider.base_url.trim_end_matches('/'),
            "http://localhost:11434/v1" | "http://127.0.0.1:11434/v1"
        )
}

impl Server {
    pub(crate) fn from_settings(settings: &AppSettings) -> Result<Self, String> {
        let provider = settings
            .post_process_provider(OLLAMA_PROVIDER_ID)
            .ok_or("Configure the Ollama server before managing models.")?
            .clone();
        let key = crate::secret_store::get_post_process_api_key(OLLAMA_PROVIDER_ID)
            .map_err(|_| "Cannot read the Ollama credential from secure storage. Check credentials and retry.")?
            .unwrap_or_default();
        Self::new(
            provider,
            Access::from_privacy(settings.local_privacy_mode),
            key,
        )
    }

    fn new(provider: PostProcessProvider, access: Access, key: String) -> Result<Self, String> {
        if provider.id != OLLAMA_PROVIDER_ID {
            return Err("This model server is not configured as Ollama.".into());
        }
        let base = provider.base_url.trim_end_matches('/');
        let root = format!("{}/", base.strip_suffix("/v1").unwrap_or(base));
        let url = reqwest::Url::parse(&root).map_err(|_| "Invalid Ollama endpoint.")?;
        if url.query().is_some() {
            return Err(
                "Remove query parameters from the Ollama base URL before managing models.".into(),
            );
        }
        let server = Self {
            provider,
            access,
            key,
            root,
        };
        let _ = server.request(Method::GET, "api/tags")?;
        Ok(server)
    }

    pub(super) fn request(
        &self,
        method: Method,
        operation: &str,
    ) -> Result<RequestBuilder, String> {
        crate::llm_client::provider_request(
            &self.provider,
            &self.key,
            self.access,
            method,
            &format!("{}{operation}", self.root),
        )
    }

    pub(crate) fn matches(&self, settings: &AppSettings) -> bool {
        Access::from_privacy(settings.local_privacy_mode) == self.access
            && settings
                .post_process_provider(OLLAMA_PROVIDER_ID)
                .is_some_and(|provider| provider.base_url == self.provider.base_url)
    }

    pub(crate) fn ensure_current(&self) -> Result<(), String> {
        if crate::app_shutdown_started() {
            return Err(crate::artifact_download::DOWNLOAD_CANCELLED_MESSAGE.into());
        }
        if !crate::settings::with_cached_llm_settings(|settings| self.matches(settings))? {
            return Err("Ollama configuration changed during the operation. Check the current server and retry.".into());
        }
        Ok(())
    }

    /// Setup actions must recheck their captured target; a cached connection
    /// failure cannot authorize installation/startup after the server recovers.
    pub(crate) fn is_default_local(&self) -> bool {
        default_local(&self.provider)
    }

    pub(crate) async fn needs_local_setup(&self) -> Result<bool, String> {
        if !default_local(&self.provider) {
            return Err("Local Ollama setup cannot configure a custom server. Check its endpoint and retry.".into());
        }
        self.while_current(async {
            match self.inventory().await {
                Ok(_) => Ok(false),
                Err(InventoryError::Unavailable) => Ok(true),
                Err(error) => Err(error.to_string()),
            }
        })
        .await
    }

    pub(crate) async fn while_current<T>(
        &self,
        work: impl std::future::Future<Output = Result<T, String>>,
    ) -> Result<T, String> {
        observe(|| self.ensure_current(), work).await
    }

    pub(crate) async fn inventory(&self) -> Result<Vec<String>, InventoryError> {
        #[derive(Deserialize)]
        struct Model {
            name: String,
        }
        #[derive(Deserialize)]
        struct Models {
            models: Vec<Model>,
        }
        let request = self
            .request(Method::GET, "api/tags")
            .map_err(InventoryError::Failed)?;
        let response = request
            .timeout(Duration::from_secs(3))
            .send()
            .await
            .map_err(|error| {
                if error.is_connect() {
                    InventoryError::Unavailable
                } else {
                    InventoryError::Failed(
                        "Ollama inventory request failed. Retry the configured server.".into(),
                    )
                }
            })?;
        let bytes = bounded_body(response, 1024 * 1024, "inventory")
            .await
            .map_err(InventoryError::Failed)?;
        let parsed: Models = serde_json::from_slice(&bytes).map_err(|_| {
            InventoryError::Failed(
                "Ollama returned an invalid model inventory. Check the server and retry.".into(),
            )
        })?;
        if parsed.models.len() > 4096 {
            return Err(InventoryError::Failed(
                "Ollama model inventory exceeded its model count limit.".into(),
            ));
        }
        let mut models = Vec::new();
        for model in parsed.models {
            crate::refine_models::gguf::storage_key(&model.name).map_err(InventoryError::Failed)?;
            if !crate::external_llm::ollama_model_matches(&models, &model.name) {
                models.push(model.name);
            }
        }
        crate::external_llm::PREPARATIONS.observe_inventory(&self.provider, &models);
        Ok(models)
    }

    pub(crate) fn invalidate_preparation(&self, model: &str) {
        crate::external_llm::PREPARATIONS.invalidate(&self.provider, Some(model));
    }

    pub(crate) async fn delete(&self, model: &str) -> Result<(), String> {
        crate::refine_models::gguf::storage_key(model)?;
        let response = self.request(Method::DELETE, "api/delete")?
            .json(&serde_json::json!({"model":model})).timeout(Duration::from_secs(30))
            .send().await.map_err(|_| "Ollama deletion could not be confirmed. Refresh the configured server before retrying.")?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            let inventory = self.inventory().await.map_err(|error| error.to_string())?;
            if !crate::external_llm::ollama_model_matches(&inventory, model) {
                return Ok(());
            }
            return Err(
                "Ollama did not confirm deletion. Refresh its inventory before retrying.".into(),
            );
        }
        let body = bounded_body(response, 64 * 1024, "deletion").await?;
        if !body.iter().all(u8::is_ascii_whitespace) {
            let result: serde_json::Value = serde_json::from_slice(&body)
                .map_err(|_| "Ollama returned an invalid deletion response. Refresh its inventory before retrying.")?;
            if !result.is_object() || result.get("error").is_some() {
                return Err(
                    "Ollama did not confirm deletion. Check the configured server and retry."
                        .into(),
                );
            }
        }
        Ok(())
    }

    pub(crate) async fn pull(
        &self,
        model: &str,
        cancel: Option<&Arc<AtomicBool>>,
        emit: impl FnMut(super::pull::Progress),
    ) -> Result<(), String> {
        crate::refine_models::gguf::storage_key(model)?;
        let request = self
            .request(Method::POST, "api/pull")?
            .json(&serde_json::json!({"model":model,"stream":true}));
        super::pull::transfer(request, cancel, emit).await
    }

    pub(crate) async fn import(
        &self,
        entry: &Path,
        model: &str,
        cancel: &Arc<AtomicBool>,
        emit: impl FnMut(super::pull::Progress),
    ) -> Result<(), String> {
        crate::refine_models::gguf::storage_key(model)?;
        let entry = entry.to_path_buf();
        let files = tokio::task::spawn_blocking(move || {
            crate::refine_models::gguf::files_for_entry(&entry)
        })
        .await
        .map_err(|_| "Cannot inspect the installed GGUF files.")??;
        let mut digests = serde_json::Map::new();
        for path in files {
            let digest = crate::artifact_download::cancellable(
                Some(cancel),
                crate::artifact_download::sha256_file(&path),
            )
            .await??;
            let operation = format!("api/blobs/sha256:{digest}");
            let response = crate::artifact_download::cancellable(
                Some(cancel),
                self.request(Method::HEAD, &operation)?
                    .timeout(Duration::from_secs(30))
                    .send(),
            )
            .await?
            .map_err(|_| "Could not check the Ollama import blob.")?;
            if response.status() == reqwest::StatusCode::NOT_FOUND {
                let file = tokio::fs::File::open(&path)
                    .await
                    .map_err(|_| "Cannot open the installed GGUF file for import.")?;
                let length = file
                    .metadata()
                    .await
                    .map_err(|_| "Cannot inspect the GGUF import file.")?
                    .len();
                let stream = futures_util::stream::try_unfold(file, |mut file| async {
                    let mut bytes = vec![0u8; 256 * 1024];
                    let count = file.read(&mut bytes).await?;
                    bytes.truncate(count);
                    Ok::<_, std::io::Error>((count != 0).then_some((bytes, file)))
                });
                let request = self
                    .request(Method::POST, &operation)?
                    .header(reqwest::header::CONTENT_LENGTH, length)
                    .body(reqwest::Body::wrap_stream(stream))
                    .timeout(Duration::from_secs(3600));
                let response = crate::artifact_download::cancellable(Some(cancel), request.send())
                    .await?
                    .map_err(|_| {
                        "Ollama import upload was interrupted. Retry to reuse any completed blobs."
                    })?;
                crate::artifact_download::cancellable(
                    Some(cancel),
                    bounded_body(response, 64 * 1024, "blob upload"),
                )
                .await??;
            } else if !response.status().is_success() {
                return Err(format!(
                    "Ollama blob check failed (HTTP {}). Check the configured server and retry.",
                    response.status().as_u16()
                ));
            }
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or("Invalid GGUF import filename.")?;
            digests.insert(name.into(), format!("sha256:{digest}").into());
        }
        let request = self
            .request(Method::POST, "api/create")?
            .json(&serde_json::json!({"model":model,"files":digests,"stream":true}));
        super::pull::transfer(request, Some(cancel), emit).await
    }
}

async fn observe<T>(
    current: impl Fn() -> Result<(), String>,
    work: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    current()?;
    let changed = async {
        loop {
            tokio::time::sleep(Duration::from_millis(25)).await;
            if let Err(issue) = current() {
                break issue;
            }
        }
    };
    let result = tokio::select! {
        biased;
        issue = changed => return Err(issue),
        result = work => result,
    };
    current()?;
    result
}

async fn bounded_body(
    mut response: reqwest::Response,
    limit: usize,
    operation: &str,
) -> Result<Vec<u8>, String> {
    if !response.status().is_success() {
        return Err(format!(
            "Ollama {operation} failed (HTTP {}). Check the configured server and retry.",
            response.status().as_u16()
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| format!("Ollama {operation} response was interrupted."))?
    {
        if bytes.len() + chunk.len() > limit {
            return Err(format!(
                "Ollama {operation} response exceeded its size limit."
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests;
