//! Preserve a completed transcript when the queued output callback is dropped
//! or exits before it can report a delivery outcome.

use super::DeferredHistorySave;

pub(super) struct HistorySaveGuard<F: FnOnce(DeferredHistorySave)> {
    request: Option<DeferredHistorySave>,
    save: Option<F>,
}

impl<F: FnOnce(DeferredHistorySave)> HistorySaveGuard<F> {
    pub(super) fn new(request: DeferredHistorySave, save: F) -> Self {
        Self {
            request: Some(request),
            save: Some(save),
        }
    }

    pub(super) fn finish_output(mut self, report: crate::text_output::OutputReport) {
        if let Some(request) = self.request.as_mut() {
            if !report.allows_readback() || request.output_text.is_none() {
                request.tts_context = crate::tts::TtsHistoryContext::default();
            }
            request.output_report = Some(if request.output_text.is_some() {
                report.saved()
            } else {
                report
            });
        }
        self.save_once();
    }

    pub(super) fn update(&mut self, request: DeferredHistorySave) {
        self.request = Some(request);
    }
    pub(super) fn suppress_readback(&mut self) {
        if let Some(request) = self.request.as_mut() {
            request.tts_context = crate::tts::TtsHistoryContext::default();
        }
    }
    pub(super) fn begin_output(&mut self) {
        if let Some(request) = self.request.as_mut() {
            request.output_report = Some(crate::text_output::OutputReport::failure(
                crate::text_output::OutputOutcome::Uncertain,
                "Output was interrupted. Check the destination before inserting again.",
            ));
        }
    }

    /// Transfer recovery to durable pinned delivery without also saving an
    /// ordinary history row when this guard drops.
    pub(super) fn into_request(mut self) -> DeferredHistorySave {
        self.save.take();
        self.request
            .take()
            .expect("history request transferred once")
    }

    fn save_once(&mut self) {
        if let (Some(mut request), Some(save)) = (self.request.take(), self.save.take()) {
            let report = request.output_report.get_or_insert_with(|| {
                crate::text_output::OutputReport::new(crate::text_output::OutputOutcome::Cancelled)
            });
            if !report.allows_readback() || request.output_text.is_none() {
                request.tts_context = crate::tts::TtsHistoryContext::default();
            }
            save(request);
        }
    }
}

impl<F: FnOnce(DeferredHistorySave)> Drop for HistorySaveGuard<F> {
    fn drop(&mut self) {
        self.save_once();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::managers::history::TranslationHistoryContext;
    use crate::tts::TtsHistoryContext;
    use std::sync::{mpsc, Arc};

    fn request() -> DeferredHistorySave {
        DeferredHistorySave {
            audio_samples: Arc::new(vec![0.1, 0.2]),
            transcription_text: "Keep this transcript".into(),
            post_processed_text: Some("Keep this transcript.".into()),
            post_process_prompt: None,
            dictionary_hits: vec![],
            output_text: Some("Keep this transcript.".into()),
            output_report: None,
            translation_context: TranslationHistoryContext::default(),
            tts_context: TtsHistoryContext::default(),
            screen_context_metadata: None,
            field_snapshot_app_id: Some("com.apple.TextEdit".into()),
        }
    }

    #[test]
    fn dropping_an_inflight_output_preserves_uncertainty_and_never_claims_insertion() {
        let (tx, rx) = mpsc::channel();
        let mut guard = HistorySaveGuard::new(request(), move |request| tx.send(request).unwrap());
        guard.begin_output();
        drop(guard);
        let saved = rx.recv().unwrap();
        assert_eq!(
            saved.output_report.unwrap().outcome,
            crate::text_output::OutputOutcome::Uncertain
        );
        assert_eq!(saved.output_text.as_deref(), Some("Keep this transcript."));
        assert!(saved.tts_context.tts_requested.is_none());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn rejected_output_callback_preserves_history_without_claiming_delivery() {
        let (tx, rx) = mpsc::channel();
        let request = request();
        let audio = Arc::clone(&request.audio_samples);
        let guard = HistorySaveGuard::new(request, move |request| tx.send(request).unwrap());
        // A rejected run_on_main_thread dispatch drops its callback without
        // ever executing it. Exercise that ownership path, not just Drop.
        let callback = move || {
            guard.finish_output(crate::text_output::OutputReport::new(
                crate::text_output::OutputOutcome::Confirmed,
            ))
        };
        drop(callback);
        let saved = rx.recv().unwrap();
        assert_eq!(saved.transcription_text, "Keep this transcript");
        assert_eq!(
            saved.post_processed_text.as_deref(),
            Some("Keep this transcript.")
        );
        assert!(Arc::ptr_eq(&saved.audio_samples, &audio));
        assert_eq!(saved.output_text.as_deref(), Some("Keep this transcript."));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn cancelled_output_callback_saves_once_without_claiming_delivery() {
        let (tx, rx) = mpsc::channel();
        let guard = HistorySaveGuard::new(request(), move |request| tx.send(request).unwrap());
        let callback = move || {
            let _guard = guard;
            // An early cancellation return must still preserve the result.
        };
        callback();
        assert_eq!(
            rx.recv().unwrap().output_text.as_deref(),
            Some("Keep this transcript.")
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn successful_output_saves_the_delivered_text_exactly_once() {
        let (tx, rx) = mpsc::channel();
        HistorySaveGuard::new(request(), move |request| tx.send(request).unwrap()).finish_output(
            crate::text_output::OutputReport::new(crate::text_output::OutputOutcome::Confirmed),
        );
        assert_eq!(
            rx.recv().unwrap().output_text.as_deref(),
            Some("Keep this transcript.")
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn failed_output_saves_the_result_exactly_once() {
        let (tx, rx) = mpsc::channel();
        HistorySaveGuard::new(request(), move |request| tx.send(request).unwrap()).finish_output(
            crate::text_output::OutputReport::new(crate::text_output::OutputOutcome::Failed),
        );
        let saved = rx.recv().unwrap();
        assert_eq!(saved.transcription_text, "Keep this transcript");
        assert_eq!(saved.output_text.as_deref(), Some("Keep this transcript."));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn blocked_output_without_a_candidate_never_claims_requested_readback() {
        let (tx, rx) = mpsc::channel();
        let mut request = request();
        request.output_text = None;
        request.tts_context.tts_requested = Some(true);
        HistorySaveGuard::new(request, move |request| tx.send(request).unwrap()).finish_output(
            crate::text_output::OutputReport::new(crate::text_output::OutputOutcome::Skipped),
        );
        let saved = rx.recv().unwrap();
        assert!(saved.output_text.is_none());
        assert!(saved.tts_context.tts_requested.is_none());
        assert_eq!(
            saved.output_report.unwrap().outcome,
            crate::text_output::OutputOutcome::Skipped
        );
    }

    #[test]
    fn processing_recovery_is_enriched_and_transferred_without_duplicate_history() {
        let (tx, rx) = mpsc::channel();
        let mut initial = request();
        initial.post_processed_text = None;
        initial.output_text = None;
        let mut guard = HistorySaveGuard::new(initial, move |request| tx.send(request).unwrap());
        guard.update(request());
        let pinned = guard.into_request();
        assert_eq!(
            pinned.post_processed_text.as_deref(),
            Some("Keep this transcript.")
        );
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn cancelled_preview_preserves_the_already_completed_transcript() {
        use crate::{cancellation::Cancellation, post_processing::PreviewManager};
        use std::time::Duration;
        let (tx, rx) = mpsc::channel();
        let cancellation = Arc::new(Cancellation::default());
        let manager = PreviewManager::default();
        let preview = manager.create_request(cancellation.clone());
        let id = preview.id.clone();
        let child = tokio::spawn(async move {
            let _recovery =
                HistorySaveGuard::new(request(), move |request| tx.send(request).unwrap());
            preview
                .present_and_wait(|| Ok(()), Duration::from_secs(300))
                .await
        });
        tokio::task::yield_now().await;
        cancellation.cancel();
        assert!(tokio::time::timeout(Duration::from_millis(100), child)
            .await
            .unwrap()
            .unwrap()
            .is_err());
        let saved = rx.try_recv().unwrap();
        assert_eq!(saved.transcription_text, "Keep this transcript");
        assert_eq!(saved.output_text.as_deref(), Some("Keep this transcript."));
        assert!(manager.resolve_request(&id, true, None).is_err());
        assert!(rx.try_recv().is_err());
    }
}
