//! A pull is confirmed by the provider's terminal record, never by transport
//! EOF. Network chunks are arbitrary byte fragments, including inside UTF-8.
use crate::artifact_download;
use std::sync::{atomic::AtomicBool, Arc};

#[derive(Clone, Copy)]
pub(crate) enum Completion {
    Transfer,
    RefineSelection,
}

pub(crate) struct Progress {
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
            let _message = error
                .as_str()
                .ok_or("Ollama returned an invalid error record.")?;
            return Err(
                "Ollama model transfer failed. Check the configured server and retry.".into(),
            );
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

pub(super) async fn transfer(
    request: reqwest::RequestBuilder,
    cancel: Option<&Arc<AtomicBool>>,
    mut emit: impl FnMut(Progress),
) -> Result<(), String> {
    artifact_download::ensure_download_not_cancelled(cancel)?;
    let mut response = artifact_download::cancellable(
        cancel,
        tokio::time::timeout(std::time::Duration::from_secs(60), request.send()),
    )
    .await?
    .map_err(|_| "Ollama model transfer did not respond. Check the server and retry.")?
    .map_err(|_| "Could not connect to Ollama for model download.")?;
    if !response.status().is_success() {
        return Err(format!(
            "Ollama model transfer failed (HTTP {}). Check the configured server and retry.",
            response.status().as_u16()
        ));
    }
    let mut records = Records::default();
    while let Some(bytes) = artifact_download::cancellable(
        cancel,
        tokio::time::timeout(std::time::Duration::from_secs(120), response.chunk()),
    )
    .await?
    .map_err(|_| "Ollama model transfer stopped reporting progress. Check the server and retry.")?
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
