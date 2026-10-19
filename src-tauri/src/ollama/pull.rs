//! A pull is confirmed by the provider's terminal record, never by transport
//! EOF. Network chunks are arbitrary byte fragments, including inside UTF-8.
use crate::{artifact_download, http_transport::Endpoint};
use std::sync::{atomic::AtomicBool, Arc};

#[derive(Clone, Copy)]
pub(crate) enum Completion {
    Transfer,
    RefineSelection,
}

pub(super) struct Progress {
    pub status: String,
    pub total: u64,
    pub completed: u64,
    pub percent: u32,
}

#[derive(Default)]
struct Records {
    pending: Vec<u8>,
}

impl Records {
    fn feed(&mut self, mut bytes: &[u8], emit: &mut impl FnMut(Progress)) -> Result<bool, String> {
        while !bytes.is_empty() {
            let newline = bytes.iter().position(|b| *b == b'\n');
            let end = newline.unwrap_or(bytes.len());
            if self.pending.len() + end > 1024 * 1024 {
                return Err("Ollama pull progress exceeded its record size limit.".into());
            }
            self.pending.extend_from_slice(&bytes[..end]);
            if newline.is_some() {
                let complete = Self::record(&self.pending, emit)?;
                self.pending.clear();
                if complete {
                    return Ok(true);
                }
                bytes = &bytes[end + 1..];
            } else {
                break;
            }
        }
        Ok(false)
    }

    fn finish(self, emit: &mut impl FnMut(Progress)) -> Result<(), String> {
        if Self::record(&self.pending, emit)? {
            return Ok(());
        }
        Err("Ollama ended the pull without confirming success. Check its status and retry.".into())
    }

    fn record(bytes: &[u8], emit: &mut impl FnMut(Progress)) -> Result<bool, String> {
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(false);
        }
        let value: serde_json::Value = serde_json::from_slice(bytes)
            .map_err(|_| "Ollama returned invalid or truncated pull progress.")?;
        if let Some(error) = value.get("error") {
            let message = error
                .as_str()
                .ok_or("Ollama returned an invalid error record.")?;
            return Err(format!(
                "Ollama pull failed: {}",
                message.chars().take(2048).collect::<String>()
            ));
        }
        let status = value
            .get("status")
            .and_then(|s| s.as_str())
            .filter(|s| !s.is_empty() && s.len() <= 4096)
            .ok_or("Ollama returned pull progress without a valid status.")?;
        let count = |key| match value.get(key) {
            None => Ok(0),
            Some(value) => value
                .as_u64()
                .ok_or("Ollama returned invalid pull byte counts."),
        };
        let total = count("total")?;
        let completed = count("completed")?;
        emit(Progress {
            status: status.into(),
            total,
            completed,
            percent: if total > 0 {
                ((completed as f64 / total as f64) * 100.0).min(100.0) as u32
            } else {
                0
            },
        });
        Ok(status == "success")
    }
}

pub(super) async fn download(
    endpoint: &Endpoint,
    model: &str,
    cancel: Option<&Arc<AtomicBool>>,
    mut emit: impl FnMut(Progress),
) -> Result<(), String> {
    artifact_download::ensure_download_not_cancelled(cancel)?;
    let request = endpoint
        .request(reqwest::Method::POST, endpoint.operation("api/pull")?)?
        .json(&serde_json::json!({ "model": model, "stream": true }));
    let mut response = artifact_download::cancellable(cancel, request.send())
        .await?
        .map_err(|_| "Could not connect to Ollama for model download.")?;
    if !response.status().is_success() {
        let status = response.status();
        let mut message = Vec::new();
        while message.len() < 16 * 1024 {
            let Some(bytes) = artifact_download::cancellable(cancel, response.chunk())
                .await?
                .map_err(|_| "Could not read the Ollama error response.")?
            else {
                break;
            };
            message.extend_from_slice(&bytes[..bytes.len().min(16 * 1024 - message.len())]);
        }
        return Err(format!(
            "Ollama pull failed ({status}): {}",
            String::from_utf8_lossy(&message).trim()
        ));
    }
    let mut records = Records::default();
    while let Some(bytes) = artifact_download::cancellable(cancel, response.chunk())
        .await?
        .map_err(|_| "The Ollama pull connection failed before completion.")?
    {
        if records.feed(&bytes, &mut emit)? {
            return Ok(());
        }
    }
    records.finish(&mut emit)
}

#[cfg(test)]
mod tests;
