//! Neural OCR runtime router.
//!
//! `screen_context::capture_now` resolves a `NeuralRoute` from settings +
//! catalog and hands it to the platform capture function alongside the
//! captured frame. That platform function calls `run` here; on empty result
//! or any backend failure it falls through to the existing
//! `ScreenContextOcrEngine` policy, so current behaviour is preserved when no
//! neural model is selected.
//!
//! macOS uses a capture-only Swift bridge when a selected OCR backend needs
//! pixels. If that backend returns nothing or fails, the fused Vision path
//! remains the fallback.
use std::path::PathBuf;
use std::time::Duration;

use crate::ocr_models::OcrBackendKind;
use crate::screen_context::NativeScreenContextSnippet;
use crate::screen_context_ocr_backup::{run_tesseract_ocr_with_tessdata, OcrFrame};
use crate::settings::OcrQualityMode;

/// What the screen-context worker decided to try first this capture.
/// Resolved once per capture in `capture_now` and passed to the platform
/// `native_capture_screen_context` so the capture-then-OCR path stays
/// in one place per OS.
#[derive(Debug, Clone)]
pub struct NeuralRoute {
    pub backend: OcrBackendKind,
    pub install_dir: PathBuf,
    pub catalog_id: String,
    pub(crate) lease: crate::ocr_models::ReadLease,
}

#[derive(Debug)]
pub enum OcrError {
    /// Backend ran but failed (timeout, missing files, malformed output).
    Backend(String),
}

impl std::fmt::Display for OcrError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OcrError::Backend(msg) => write!(f, "{}", msg),
        }
    }
}

pub struct NeuralOcrRequest<'a> {
    pub route: &'a NeuralRoute,
    pub frame: &'a OcrFrame<'a>,
    pub quality: OcrQualityMode,
    pub timeout: Duration,
}

/// Run a neural backend over the captured frame. Returns the snippet shape
/// the rest of the screen-context pipeline already understands so callers
/// drop straight into `clip_snippets_by_word_budget`.
pub fn run(req: NeuralOcrRequest) -> Result<Vec<NativeScreenContextSnippet>, OcrError> {
    if !req.route.lease.valid() {
        return Err(OcrError::Backend(
            "The OCR model selection was replaced or is being changed.".into(),
        ));
    }
    match req.route.backend {
        OcrBackendKind::TessdataPack => run_tesseract_ocr_with_tessdata(
            req.frame,
            req.quality,
            req.timeout,
            Some(&req.route.install_dir),
        )
        .map_err(OcrError::Backend),
        OcrBackendKind::TransformersVl
        | OcrBackendKind::MlxVl
        | OcrBackendKind::PaddleDetRec
        | OcrBackendKind::PaddleVl => crate::ocr_runtime::shared()
            .run_ocr(req.route, req.frame, 0, req.timeout)
            .map_err(OcrError::Backend),
    }
}
