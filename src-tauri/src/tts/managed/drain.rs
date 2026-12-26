//! One model/admission fence for owned preparation and prepared synthesis jobs.
use super::ModelLease;
use crate::owned_speech_runtime::SpeechRuntimeSession;
use std::sync::{atomic::AtomicBool, Arc};

type StopSession = Box<dyn FnOnce(Arc<SpeechRuntimeSession>) + Send>;

/// An aborted worker cannot release files while preparation is still live.
/// Exceptional teardown reaps the exact owned session on a background thread.
pub(super) struct DrainFence {
    pub(super) session: Arc<SpeechRuntimeSession>,
    pub(super) model: Option<ModelLease>,
    pub(super) stop: Option<StopSession>,
    pub(super) retained: Option<Box<dyn Send>>,
    pub(super) admission: Option<crate::artifact_download::PreparationLifetime>,
}
impl DrainFence {
    pub(super) fn binding(&self) -> &super::ModelBinding {
        self.model
            .as_ref()
            .expect("retained preparation model")
            .binding()
    }
    pub(super) fn acknowledged(&mut self) {
        self.stop = None;
    }
    pub(super) async fn reap(&mut self, cancelled: Arc<AtomicBool>) -> Result<(), String> {
        let stop = self.stop.take().expect("owned fallback");
        let model = self.model.take().expect("retained model");
        let session = self.session.clone();
        let admission = self.admission.take();
        let retained = self.retained.take();
        crate::artifact_download::spawn_preparation(Some(cancelled), move || {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| stop(session))).is_err() {
                std::mem::forget(model);
                std::mem::forget(admission);
                std::mem::forget(retained);
                return Err(
                    "Owned Speech teardown panicked; restart the app before changing model files."
                        .to_string(),
                );
            }
            drop(model);
            drop(admission);
            drop(retained);
            Ok(())
        })
        .await
        .map_err(|error| format!("Cannot drain the owned Speech session: {error}"))?
    }
}
impl Drop for DrainFence {
    fn drop(&mut self) {
        let (Some(stop), Some(model)) = (self.stop.take(), self.model.take()) else {
            return;
        };
        let retained = Arc::new(std::sync::Mutex::new(Some((
            stop,
            model,
            self.session.clone(),
            self.admission.take(),
            self.retained.take(),
        ))));
        let worker = retained.clone();
        if std::thread::Builder::new().name("speech-preparation-drain".into()).spawn(move || {
            let (stop, model, session, admission, retained) = worker.lock().unwrap_or_else(|e| e.into_inner()).take().expect("one teardown owner");
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| stop(session))).is_err() {
                std::mem::forget(model);
                std::mem::forget(admission);
                std::mem::forget(retained);
                log::error!("Speech preparation teardown panicked; model files remain reserved until restart.");
            }
        }).is_err() {
            std::mem::forget(retained);
            log::error!("Cannot supervise Speech preparation teardown; model files remain reserved until restart.");
        }
    }
}
