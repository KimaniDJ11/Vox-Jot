//! One visible preview, bound to its parent operation, with scoped cleanup.

use crate::cancellation::Cancellation;
use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::oneshot;

#[derive(Debug)]
pub struct PreviewResolution {
    pub accepted: bool,
    pub final_text: Option<String>,
}

struct PendingPreview {
    id: String,
    cancellation: Arc<Cancellation>,
    sender: oneshot::Sender<PreviewResolution>,
}

#[derive(Default)]
pub struct PreviewManager {
    pending: Arc<Mutex<Option<PendingPreview>>>,
    counter: AtomicU64,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PreviewError {
    Cancelled,
    Closed,
    TimedOut,
    PresentationFailed(String),
}

pub(crate) struct PreviewRequest {
    pub(crate) id: String,
    pending: Arc<Mutex<Option<PendingPreview>>>,
    cancellation: Arc<Cancellation>,
    receiver: Option<oneshot::Receiver<PreviewResolution>>,
}

impl PreviewManager {
    pub(crate) fn create_request(&self, cancellation: Arc<Cancellation>) -> PreviewRequest {
        let id = format!("preview-{}", self.counter.fetch_add(1, Ordering::Relaxed));
        let (sender, receiver) = oneshot::channel();
        // Replacing the one visible preview closes the superseded waiter.
        // A late response cannot be routed to the new request.
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replace(PendingPreview {
                id: id.clone(),
                cancellation: cancellation.clone(),
                sender,
            });
        PreviewRequest {
            id,
            pending: self.pending.clone(),
            cancellation,
            receiver: Some(receiver),
        }
    }

    pub fn resolve_request(
        &self,
        request_id: &str,
        accepted: bool,
        final_text: Option<String>,
    ) -> Result<(), String> {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if pending
            .as_ref()
            .is_none_or(|request| request.id != request_id)
        {
            return Err(format!(
                "Preview request '{request_id}' is no longer active"
            ));
        }
        let request = pending.take().expect("matched pending request");
        if request.cancellation.is_cancelled() {
            return Err(format!("Preview request '{request_id}' was cancelled"));
        }
        request
            .sender
            .send(PreviewResolution {
                accepted,
                final_text,
            })
            .map_err(|_| format!("Preview request '{request_id}' is no longer active"))
    }

    pub(crate) fn cancel_current(&self) {
        if let Some(request) = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            request.cancellation.cancel();
        }
    }
}

impl PreviewRequest {
    pub(crate) async fn present_and_wait(
        mut self,
        present: impl FnOnce() -> Result<(), String>,
        timeout: Duration,
    ) -> Result<PreviewResolution, PreviewError> {
        if self.cancellation.is_cancelled() {
            return Err(PreviewError::Cancelled);
        }
        // Serialize presentation with replacement. Otherwise a superseded
        // task could emit its old modal after the new request was presented.
        let presentation = {
            let pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if pending.as_ref().is_none_or(|request| request.id != self.id) {
                return Err(PreviewError::Closed);
            }
            present().map_err(PreviewError::PresentationFailed)
        };
        presentation?;
        let receiver = self.receiver.take().expect("preview receiver owned once");
        let result = tokio::select! {
            biased;
            _ = self.cancellation.cancelled() => Err(PreviewError::Cancelled),
            result = tokio::time::timeout(timeout, receiver) => match result {
                Ok(Ok(resolution)) => Ok(resolution),
                Ok(Err(_)) => Err(PreviewError::Closed),
                Err(_) => Err(PreviewError::TimedOut),
            }
        };
        if self.cancellation.is_cancelled() {
            Err(PreviewError::Cancelled)
        } else {
            result
        }
    }
}

impl Drop for PreviewRequest {
    fn drop(&mut self) {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if pending
            .as_ref()
            .is_some_and(|request| request.id == self.id)
        {
            pending.take();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancellation_ends_preview_without_waiting_for_timeout() {
        let manager = PreviewManager::default();
        let cancellation = Arc::new(Cancellation::default());
        let request = manager.create_request(cancellation.clone());
        let id = request.id.clone();
        let child = tokio::spawn(request.present_and_wait(|| Ok(()), Duration::from_secs(300)));
        tokio::task::yield_now().await;
        cancellation.cancel();
        assert_eq!(
            tokio::time::timeout(Duration::from_millis(100), child)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err(),
            PreviewError::Cancelled
        );
        assert!(manager
            .resolve_request(&id, true, Some("late text".into()))
            .is_err());
        assert!(manager.pending.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn presentation_failure_never_accepts_or_leaves_a_request() {
        let manager = PreviewManager::default();
        let request = manager.create_request(Arc::new(Cancellation::default()));
        let id = request.id.clone();
        assert_eq!(
            request
                .present_and_wait(
                    || Err("webview unavailable".into()),
                    Duration::from_secs(300)
                )
                .await
                .unwrap_err(),
            PreviewError::PresentationFailed("webview unavailable".into())
        );
        assert!(manager.resolve_request(&id, true, None).is_err());
    }

    #[tokio::test]
    async fn supersession_and_duplicate_response_cannot_resolve_another_preview() {
        let manager = PreviewManager::default();
        let old = manager.create_request(Arc::new(Cancellation::default()));
        let old_id = old.id.clone();
        let current = manager.create_request(Arc::new(Cancellation::default()));
        assert_eq!(
            old.present_and_wait(
                || panic!("superseded preview must not be presented"),
                Duration::from_secs(300)
            )
            .await
            .unwrap_err(),
            PreviewError::Closed
        );
        assert!(manager.resolve_request(&old_id, true, None).is_err());
        let id = current.id.clone();
        let waiter = tokio::spawn(current.present_and_wait(|| Ok(()), Duration::from_secs(300)));
        tokio::task::yield_now().await;
        manager
            .resolve_request(&id, true, Some("edited".into()))
            .unwrap();
        assert!(manager.resolve_request(&id, false, None).is_err());
        let resolution = waiter.await.unwrap().unwrap();
        assert!(resolution.accepted);
        assert_eq!(resolution.final_text.as_deref(), Some("edited"));
    }

    #[tokio::test]
    async fn timeout_and_dropped_child_clear_only_their_own_request() {
        let manager = PreviewManager::default();
        let request = manager.create_request(Arc::new(Cancellation::default()));
        assert_eq!(
            request
                .present_and_wait(|| Ok(()), Duration::ZERO)
                .await
                .unwrap_err(),
            PreviewError::TimedOut
        );
        assert!(manager.pending.lock().unwrap().is_none());
        let old = manager.create_request(Arc::new(Cancellation::default()));
        let current = manager.create_request(Arc::new(Cancellation::default()));
        drop(old);
        let id = current.id.clone();
        let waiter = tokio::spawn(current.present_and_wait(|| Ok(()), Duration::from_secs(300)));
        tokio::task::yield_now().await;
        manager.resolve_request(&id, false, None).unwrap();
        assert!(!waiter.await.unwrap().unwrap().accepted);
    }
}
