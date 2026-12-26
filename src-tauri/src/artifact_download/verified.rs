use super::cancellable;
use crate::artifact_install::VerifiedSource;
use reqwest::{Client, Url};
use serde::Deserialize;
use std::sync::{atomic::AtomicBool, Arc};

/// Resolve the publisher's immutable identity during installation only. Never
/// infer a checksum from downloaded bytes or trust a mutable file's length.
pub(crate) async fn resolve_publisher_source(
    url: &str,
    token: Option<&str>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<VerifiedSource, String> {
    let mut url = Url::parse(url).map_err(|_| "Invalid artifact source URL.")?;
    if url.scheme() != "https"
        || url.port().is_some_and(|port| port != 443)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
    {
        return Err("Artifacts need a credential-free HTTPS publisher URL.".into());
    }
    let client = Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| format!("Cannot prepare artifact verification: {e}"))?;
    let parts: Vec<String> = url
        .path_segments()
        .ok_or("Invalid artifact URL path.")?
        .map(str::to_string)
        .collect();
    match url.host_str() {
        Some("huggingface.co") if parts.len() >= 5 && parts[2] == "resolve" => {
            let mut request = client.head(url.clone());
            if let Some(token) = token {
                request = request.bearer_auth(token);
            }
            let response = cancellable(cancel, request.send())
                .await?
                .map_err(|_| "Cannot read the Hugging Face artifact manifest.")?;
            let headers = response.headers();
            let value = |key| headers.get(key).and_then(|v| v.to_str().ok());
            let sha256 = value("x-linked-etag").map(|v| v.trim_matches('"').to_string()).ok_or("This artifact has no publisher SHA-256; its existing installation was preserved.")?;
            let size = value("x-linked-size")
                .and_then(|v| v.parse().ok())
                .ok_or("This artifact has no publisher size.")?;
            let revision = value("x-repo-commit")
                .filter(|v| v.len() == 40 && v.bytes().all(|b| b.is_ascii_hexdigit()))
                .ok_or("This artifact has no immutable Hugging Face revision.")?;
            let mut pinned = parts.clone();
            pinned[3] = revision.to_string();
            url.set_path(&format!("/{}", pinned.join("/")));
            VerifiedSource::new(url.to_string(), sha256, size)
        }
        Some("github.com")
            if parts.len() == 6 && parts[2] == "releases" && parts[3] == "download" =>
        {
            let api = format!(
                "https://api.github.com/repos/{}/{}/releases/tags/{}",
                parts[0], parts[1], parts[4]
            );
            let response = cancellable(
                cancel,
                client
                    .get(api)
                    .header(reqwest::header::USER_AGENT, "VoxJot-artifact-installer")
                    .send(),
            )
            .await?
            .map_err(|_| "Cannot read the GitHub release manifest.")?;
            if !response.status().is_success() {
                return Err(format!(
                    "Cannot verify the publisher release: HTTP {}.",
                    response.status()
                ));
            }
            let mut response = response;
            let mut body = Vec::new();
            while let Some(chunk) = cancellable(cancel, response.chunk())
                .await?
                .map_err(|_| "Cannot read release manifest.")?
            {
                if body.len() + chunk.len() > 4 * 1024 * 1024 {
                    return Err("Publisher release manifest is too large.".into());
                }
                body.extend_from_slice(&chunk);
            }
            #[derive(Deserialize)]
            struct Asset {
                name: String,
                digest: Option<String>,
                size: u64,
                browser_download_url: String,
            }
            #[derive(Deserialize)]
            struct Release {
                assets: Vec<Asset>,
            }
            let release: Release =
                serde_json::from_slice(&body).map_err(|_| "Invalid publisher release manifest.")?;
            let asset = release
                .assets
                .into_iter()
                .find(|a| a.name == parts[5] && a.browser_download_url == url.as_str())
                .ok_or("The verified archive is absent from this publisher release.")?;
            let sha256 = asset
                .digest
                .as_deref()
                .and_then(|d| d.strip_prefix("sha256:"))
                .ok_or("The publisher release does not provide this archive's SHA-256.")?;
            VerifiedSource::new(url.to_string(), sha256.to_string(), asset.size)
        }
        _ => Err("This archive source has no supported publisher verification contract.".into()),
    }
}
