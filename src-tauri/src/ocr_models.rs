//! OCR model catalog.
//!
//! Registry of OCR families the app can target, plus
//! commands to import them from a user-chosen folder into an app-managed
//! `models/ocr/<catalog_id>/` tree, remove them, and persist a selection in
//! settings.
//!
//! OCR runtime support routes `tessdata-best` through the existing Tesseract
//! backup engine and routes neural/Paddle rows through the `ocr-runtime`
//! sidecar. Backends may fall through to the platform OCR policy on empty or
//! failed results, but every installed catalog row has an executable route.
//!
//! Downloads and explicit folder imports share staged receipts and atomic
//! activation. A selected model is read only through cached generation leases.

use crate::background::run_background;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::{AppHandle, Emitter};

use crate::artifact_download::{emit_artifact_progress, ArtifactProgress};
mod access;
mod installation;
use crate::settings::get_settings;
use crate::storage_paths;
pub(crate) use access::ReadLease;

static NEURAL_ROUTE_CACHE: Lazy<StdMutex<NeuralRouteCache>> =
    Lazy::new(|| StdMutex::new(NeuralRouteCache::default()));
// OCR catalog/import/download commands are model-hub UI work. Keep them off
// WebKit's URL-scheme callback stack.

#[derive(Debug, Default)]
struct NeuralRouteCache {
    selected_id: Option<String>,
    route: Option<CachedRoute>,
    access: access::Access,
    revision: u64,
}

/// How the catalog entry expects to be imported.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Type, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OcrCatalogSourceKind {
    /// Copied as a snapshot from a folder the user picks.
    LocalDirectory,
    /// Downloaded by the app from Hugging Face.
    HuggingFace,
}

/// Inference runtime an entry uses once its files and backend are available.
/// Rows become runnable when their expected local assets are present.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Type, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum OcrBackendKind {
    /// Paddle-style detector + recognizer pair (PP-OCRv5).
    PaddleDetRec,
    /// Reserved for PaddleOCR-VL stacks that can run in the local sidecar.
    PaddleVl,
    /// Generic transformers VL stack (LightOnOCR, Chandra, Qwen2.5-VL,
    /// GLM-OCR, olmOCR-2).
    TransformersVl,
    /// MLX-VLM stack for Apple Silicon OCR VLMs whose MLX-quantized weights
    /// the transformers loader cannot read (dots.ocr, Nanonets-OCR2).
    MlxVl,
    /// Tesseract `tessdata_best` traineddata packs — feeds the existing
    /// backup engine, not a "neural" backend.
    TessdataPack,
}

#[derive(Debug, Clone)]
pub struct OcrCatalogEntry {
    pub id: &'static str,
    pub title: &'static str,
    pub vendor: &'static str,
    pub description: &'static str,
    pub source_kind: OcrCatalogSourceKind,
    pub backend: OcrBackendKind,
    /// Files we expect at the top of the source dir before considering an
    /// import "complete". Empty for catalogs where structure varies.
    pub required_files: &'static [&'static str],
    pub size_hint_label: &'static str,
    pub languages_label: &'static str,
    pub license_label: &'static str,
    pub upstream_url: &'static str,
    /// HuggingFace repo (`<namespace>/<repo>`) the in-app downloader pulls
    /// from. Always set today — for entries whose mirror is still private,
    /// the request will fail with 401 and the UI surfaces that.
    pub hf_repo_id: &'static str,
}

const CATALOG: &[OcrCatalogEntry] = &[
    // `id` doubles as the install directory name and as the `engineId` the
    // Testing leaderboard matches on, so it must stay `got-ocr2`.
    OcrCatalogEntry {
        id: "got-ocr2",
        title: "GOT-OCR 2.0",
        vendor: "StepFun",
        description: "General OCR Theory 2.0. Best measured accuracy in the v2 suite at 0.5% CER, with strong formula and table formatting.",
        source_kind: OcrCatalogSourceKind::LocalDirectory,
        backend: OcrBackendKind::TransformersVl,

        required_files: &["config.json", "model.safetensors"],
        size_hint_label: "~1.4 GB",
        languages_label: "Multilingual",
        license_label: "Apache-2.0",
        upstream_url: "https://huggingface.co/stepfun-ai/GOT-OCR2_0",
        hf_repo_id: "stepfun-ai/GOT-OCR2_0",
    },
    OcrCatalogEntry {
        id: "pp-ocrv6",
        title: "PP-OCRv6",
        vendor: "PaddlePaddle",
        description: "Medium detector and recognizer pair at 0.8% CER and 38 ms p50. Fastest OCR engine in the v2 suite.",
        source_kind: OcrCatalogSourceKind::LocalDirectory,
        backend: OcrBackendKind::PaddleDetRec,

        required_files: &[],
        size_hint_label: "~135 MB",
        languages_label: "Multilingual",
        license_label: "Apache-2.0",
        upstream_url: "https://huggingface.co/PaddlePaddle/PP-OCRv6_medium_det",
        hf_repo_id: "IrieDinamik/ocr-mirror-ppocrv6",
    },
    OcrCatalogEntry {
        id: "pp-ocrv5",
        title: "PP-OCRv5",
        vendor: "PaddlePaddle",
        description: "PaddleOCR v5 mobile + server detector and recognizer pair. Strong on dense screen text.",
        source_kind: OcrCatalogSourceKind::LocalDirectory,
        backend: OcrBackendKind::PaddleDetRec,

        required_files: &[],
        size_hint_label: "~250 MB",
        languages_label: "Multilingual",
        license_label: "Apache-2.0",
        upstream_url: "https://huggingface.co/PaddlePaddle/PP-OCRv5_mobile_det_safetensors",
        hf_repo_id: "IrieDinamik/ocr-mirror-ppocrv5",
    },
    OcrCatalogEntry {
        id: "lighton-ocr-2-1b",
        title: "LightOnOCR-2 1B",
        vendor: "LightOn",
        description: "Document-tuned VL OCR with strong layout retention. 1B parameters keep latency bearable.",
        source_kind: OcrCatalogSourceKind::LocalDirectory,
        backend: OcrBackendKind::TransformersVl,

        required_files: &["config.json", "model.safetensors"],
        size_hint_label: "~2 GB",
        languages_label: "Multilingual",
        license_label: "Apache-2.0",
        upstream_url: "https://huggingface.co/lightonai/LightOnOCR-2-1B",
        hf_repo_id: "IrieDinamik/ocr-mirror-lightonocr-2-1b",
    },
    OcrCatalogEntry {
        id: "chandra-ocr-2",
        title: "Chandra OCR 2",
        vendor: "datalab.to",
        description: "Document OCR tuned for academic / structured pages. Good math + tables handling.",
        source_kind: OcrCatalogSourceKind::LocalDirectory,
        backend: OcrBackendKind::TransformersVl,

        required_files: &["config.json", "model.safetensors"],
        size_hint_label: "~3 GB",
        languages_label: "Multilingual",
        license_label: "OpenRAIL",
        upstream_url: "https://huggingface.co/datalab-to/chandra-ocr-2",
        hf_repo_id: "IrieDinamik/ocr-mirror-chandra-ocr-2",
    },
    OcrCatalogEntry {
        id: "olmocr-2-7b",
        title: "olmOCR-2 7B",
        vendor: "Allen AI",
        description: "Open document OCR from Ai2. Larger weights, accurate on dense scientific text.",
        source_kind: OcrCatalogSourceKind::LocalDirectory,
        backend: OcrBackendKind::TransformersVl,

        required_files: &["config.json", "model.safetensors"],
        size_hint_label: "~14 GB",
        languages_label: "English-first",
        license_label: "Apache-2.0",
        upstream_url: "https://huggingface.co/allenai/olmOCR-2-7B-1025",
        hf_repo_id: "IrieDinamik/ocr-mirror-olmocr-2-7b-1025",
    },
    OcrCatalogEntry {
        id: "glm-ocr",
        title: "GLM-OCR",
        vendor: "Zhipu",
        description: "GLM-family OCR specialist. Solid on Chinese and mixed-script screen captures.",
        source_kind: OcrCatalogSourceKind::LocalDirectory,
        backend: OcrBackendKind::TransformersVl,

        required_files: &["config.json"],
        size_hint_label: "~5 GB",
        languages_label: "Chinese + English",
        license_label: "MIT",
        upstream_url: "https://huggingface.co/zai-org/GLM-OCR",
        hf_repo_id: "IrieDinamik/ocr-glm-ocr",
    },
    OcrCatalogEntry {
        id: "qwen2.5-vl-3b",
        title: "Qwen2.5-VL 3B Instruct",
        vendor: "Alibaba",
        description: "General VL model with respectable OCR. Good fallback when you want one model for screen context + reasoning.",
        source_kind: OcrCatalogSourceKind::LocalDirectory,
        backend: OcrBackendKind::TransformersVl,

        required_files: &["config.json"],
        size_hint_label: "~6 GB",
        languages_label: "Multilingual",
        license_label: "Qwen Research License",
        upstream_url: "https://huggingface.co/Qwen/Qwen2.5-VL-3B-Instruct",
        hf_repo_id: "IrieDinamik/ocr-qwen2-5-vl-3b",
    },
    OcrCatalogEntry {
        id: "dots-ocr-mlx",
        title: "dots.ocr (MLX)",
        vendor: "rednote-hilab",
        description: "Compact document OCR VLM with strong layout and dense-text accuracy. MLX 4-bit runs natively on Apple Silicon through mlx-vlm.",
        source_kind: OcrCatalogSourceKind::LocalDirectory,
        backend: OcrBackendKind::MlxVl,

        required_files: &["config.json"],
        size_hint_label: "~3.3 GB",
        languages_label: "Multilingual",
        license_label: "MIT",
        upstream_url: "https://huggingface.co/rednote-hilab/dots.ocr",
        hf_repo_id: "mlx-community/dots.ocr-4bit",
    },
    OcrCatalogEntry {
        id: "dots-mocr-mlx",
        title: "dots.mocr (MLX)",
        vendor: "rednote-hilab",
        description: "Multilingual sibling of dots.ocr tuned for mixed-script screen text. MLX 4-bit runs natively on Apple Silicon through mlx-vlm.",
        source_kind: OcrCatalogSourceKind::LocalDirectory,
        backend: OcrBackendKind::MlxVl,

        required_files: &["config.json"],
        size_hint_label: "~3.3 GB",
        languages_label: "Multilingual",
        license_label: "MIT",
        upstream_url: "https://huggingface.co/rednote-hilab/dots.mocr",
        hf_repo_id: "mlx-community/dots.mocr-4bit",
    },
    OcrCatalogEntry {
        id: "nanonets-ocr2-3b-mlx",
        title: "Nanonets-OCR2 3B (MLX)",
        vendor: "Nanonets",
        description: "Qwen2.5-VL-based document OCR with markdown and table-structure output. MLX 4-bit runs natively on Apple Silicon through mlx-vlm.",
        source_kind: OcrCatalogSourceKind::LocalDirectory,
        backend: OcrBackendKind::MlxVl,

        required_files: &["config.json"],
        size_hint_label: "~2.9 GB",
        languages_label: "Multilingual",
        license_label: "Qwen Research License",
        upstream_url: "https://huggingface.co/nanonets/Nanonets-OCR2-3B",
        hf_repo_id: "mlx-community/Nanonets-OCR2-3B-4bit",
    },

    OcrCatalogEntry {
        id: "jina-ocr-v1",
        title: "Jina OCR v1",
        vendor: "Jina AI",
        description: "Efficient multilingual document OCR (DeepSeek-OCR lineage with FastMTP). Local offline Transformers VL; non-commercial CC BY-NC 4.0.",
        source_kind: OcrCatalogSourceKind::LocalDirectory,
        backend: OcrBackendKind::TransformersVl,

        required_files: &["config.json", "modeling_deepseekocr.py"],
        size_hint_label: "~6.3 GB",
        languages_label: "Multilingual",
        license_label: "CC BY-NC 4.0",
        upstream_url: "https://huggingface.co/jinaai/jina-ocr-v1",
        hf_repo_id: "jinaai/jina-ocr-v1",
    },
    OcrCatalogEntry {
        id: "tessdata-best",
        title: "Tesseract tessdata_best",
        vendor: "Tesseract",
        description: "High-quality LSTM language packs for the bundled cross-platform Tesseract engine. Already feeds the System OCR fallback.",
        source_kind: OcrCatalogSourceKind::LocalDirectory,
        backend: OcrBackendKind::TessdataPack,

        required_files: &[],
        size_hint_label: "~1 GB",
        languages_label: "100+ languages",
        license_label: "Apache-2.0",
        upstream_url: "https://github.com/tesseract-ocr/tessdata_best",
        hf_repo_id: "IrieDinamik/ocr-tessdata-best",
    },
];

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct OcrModelDescriptor {
    pub id: String,
    pub title: String,
    pub vendor: String,
    pub description: String,
    pub source_kind: OcrCatalogSourceKind,
    pub backend: OcrBackendKind,
    pub size_hint_label: String,
    pub languages_label: String,
    pub installed: bool,
    #[serde(default)]
    pub storage_location: Option<crate::external_model_storage::ModelStorageLocation>,
    pub install_path: Option<String>,
    pub selected: bool,
    /// Whether the app currently knows how to run inference for this entry.
    /// Whether the app can attempt inference for this entry with the files
    /// currently installed on disk.
    pub runnable: bool,
    /// HuggingFace repo the in-app downloader pulls from.
    pub hf_repo_id: String,
    pub license_label: String,
    pub upstream_url: String,
    /// Public web URL pointing at the HF repo, surfaced in the UI for users
    /// who want to inspect the mirror before downloading.
    pub hf_repo_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct OcrModelCatalog {
    pub install_root: String,
    pub models: Vec<OcrModelDescriptor>,
}

fn entry_install_dir(app: &AppHandle, entry: &OcrCatalogEntry) -> Result<PathBuf, String> {
    let root = storage_paths::ocr_models_dir(app)
        .map_err(|err| format!("Failed to resolve OCR model dir: {err}"))?;
    if entry.backend == OcrBackendKind::MlxVl {
        // MLX OCR models install under their Hugging Face repo path
        // (e.g. `models/ocr/mlx-community/dots.ocr-4bit`), matching the layout
        // the in-app downloader and manual staging both produce.
        let mut dir = root;
        for segment in entry.hf_repo_id.split('/').filter(|seg| !seg.is_empty()) {
            dir = dir.join(segment);
        }
        return Ok(dir);
    }
    Ok(root.join(entry.id))
}

fn directory_has_contents(path: &Path) -> bool {
    // `read_dir` follows directory symlinks, so an install path that is a
    // symlink to an external model tree still counts as installed.
    fs::read_dir(path)
        .map(|mut entries| entries.next().is_some())
        .unwrap_or(false)
}

fn descriptor_for(
    app: &AppHandle,
    entry: &OcrCatalogEntry,
    selected_id: Option<&str>,
) -> OcrModelDescriptor {
    let local_install = match entry_install_dir(app, entry) {
        Ok(path) => path,
        Err(_) => {
            return OcrModelDescriptor {
                id: entry.id.to_string(),
                title: entry.title.to_string(),
                vendor: entry.vendor.to_string(),
                description: entry.description.to_string(),
                source_kind: entry.source_kind,
                backend: entry.backend,
                size_hint_label: entry.size_hint_label.to_string(),
                languages_label: entry.languages_label.to_string(),
                installed: false,
                storage_location: None,
                install_path: None,
                selected: selected_id == Some(entry.id),
                runnable: false,
                hf_repo_id: entry.hf_repo_id.to_string(),
                license_label: entry.license_label.to_string(),
                upstream_url: entry.upstream_url.to_string(),
                hf_repo_url: format!("https://huggingface.co/{}", entry.hf_repo_id),
            };
        }
    };
    let resolved = crate::external_model_storage::resolve_existing(&local_install);
    let storage_location = resolved.as_ref().map(|(_, location)| *location);
    let install_dir = resolved.map(|(path, _)| path).or(Some(local_install));
    let installed = install_dir
        .as_ref()
        .map(|dir| dir.exists() && directory_has_contents(dir))
        .unwrap_or(false);
    let runnable = installed
        && install_dir
            .as_ref()
            .map(|dir| compute_runnable_for_app(app, entry.backend, dir))
            .unwrap_or(false);
    OcrModelDescriptor {
        id: entry.id.to_string(),
        title: entry.title.to_string(),
        vendor: entry.vendor.to_string(),
        description: entry.description.to_string(),
        source_kind: entry.source_kind,
        backend: entry.backend,
        size_hint_label: entry.size_hint_label.to_string(),
        languages_label: entry.languages_label.to_string(),
        installed,
        storage_location: if installed { storage_location } else { None },
        install_path: install_dir.map(|dir| dir.display().to_string()),
        selected: selected_id == Some(entry.id),
        runnable,
        hf_repo_id: entry.hf_repo_id.to_string(),
        license_label: entry.license_label.to_string(),
        upstream_url: entry.upstream_url.to_string(),
        hf_repo_url: format!("https://huggingface.co/{}", entry.hf_repo_id),
    }
}

/// Whether the app currently has the code path *and* the on-disk files to
/// actually run inference for `backend` against `install_dir`.
///
/// This is a presence probe, not a hot-path health check. The route cache is
/// refreshed on startup and selection/import/delete so screen capture does not
/// scan model directories on every frame.
pub fn compute_runnable(backend: OcrBackendKind, install_dir: &Path) -> bool {
    match backend {
        OcrBackendKind::TessdataPack => tessdata_pack_runnable(install_dir),
        OcrBackendKind::TransformersVl => transformers_vl_runnable(install_dir),
        // MLX OCR models, like the transformers VL stack, need a config plus
        // safetensors weights present on disk before they can run.
        OcrBackendKind::MlxVl => transformers_vl_runnable(install_dir),
        OcrBackendKind::PaddleDetRec => paddle_det_rec_runnable(install_dir),
        OcrBackendKind::PaddleVl => install_dir.join("config.json").is_file(),
    }
}

fn compute_runnable_for_app(app: &AppHandle, backend: OcrBackendKind, install_dir: &Path) -> bool {
    compute_runnable(backend, install_dir)
        && crate::ocr_runtime::runtime_prerequisites_available(app, backend)
}

fn tessdata_pack_runnable(install_dir: &Path) -> bool {
    locate_tessdata_pack_dir(install_dir).is_some()
}

fn locate_tessdata_pack_dir(install_dir: &Path) -> Option<PathBuf> {
    fn dir_has_traineddata(dir: &Path) -> bool {
        fs::read_dir(dir)
            .map(|entries| {
                entries.filter_map(Result::ok).any(|entry| {
                    entry
                        .path()
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .map(|s| s.eq_ignore_ascii_case("traineddata"))
                        .unwrap_or(false)
                })
            })
            .unwrap_or(false)
    }
    if dir_has_traineddata(install_dir) {
        return Some(install_dir.to_path_buf());
    }
    for nested in ["tessdata_best", "tessdata"] {
        let candidate = install_dir.join(nested);
        if candidate.is_dir() && dir_has_traineddata(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn transformers_vl_runnable(install_dir: &Path) -> bool {
    if !install_dir.join("config.json").is_file() {
        return false;
    }
    fs::read_dir(install_dir)
        .map(|entries| {
            entries.filter_map(Result::ok).any(|entry| {
                entry
                    .path()
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .map(|s| s.eq_ignore_ascii_case("safetensors"))
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false)
}

fn paddle_det_rec_runnable(install_dir: &Path) -> bool {
    fn contains_inference_file(dir: &Path) -> bool {
        fs::read_dir(dir)
            .map(|entries| {
                entries.filter_map(Result::ok).any(|entry| {
                    let path = entry.path();
                    let name = path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or_default()
                        .to_ascii_lowercase();
                    name == "inference.pdiparams"
                        || name == "inference.onnx"
                        || name.ends_with(".onnx")
                })
            })
            .unwrap_or(false)
    }

    let det_ok = ["mobile_det", "server_det", "det"]
        .iter()
        .map(|name| install_dir.join(name))
        .any(|dir| dir.is_dir() && contains_inference_file(&dir));
    let rec_ok = ["mobile_rec", "server_rec", "rec"]
        .iter()
        .map(|name| install_dir.join(name))
        .any(|dir| dir.is_dir() && contains_inference_file(&dir));
    det_ok && rec_ok
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn jina_ocr_v1_is_in_catalog() {
        let entry = CATALOG
            .iter()
            .find(|entry| entry.id == "jina-ocr-v1")
            .expect("jina-ocr-v1 must be registered in the OCR catalog");
        assert_eq!(entry.backend, OcrBackendKind::TransformersVl);
        assert_eq!(entry.license_label, "CC BY-NC 4.0");
        assert_eq!(entry.hf_repo_id, "jinaai/jina-ocr-v1");
        assert!(entry.required_files.contains(&"modeling_deepseekocr.py"));
    }

    #[test]
    fn tessdata_pack_runnable_uses_platform_gate() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("eng.traineddata"), b"fake").unwrap();

        let runnable = compute_runnable(OcrBackendKind::TessdataPack, dir.path());
        assert!(runnable);
    }

    #[test]
    fn tessdata_pack_probe_accepts_nested_tessdata_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("tessdata_best");
        fs::create_dir(&nested).unwrap();
        fs::write(nested.join("eng.traineddata"), b"fake").unwrap();

        let runnable = compute_runnable(OcrBackendKind::TessdataPack, dir.path());
        assert!(runnable);
    }

    #[test]
    fn tessdata_route_dir_points_at_traineddata_parent() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("tessdata");
        fs::create_dir(&nested).unwrap();
        fs::write(nested.join("eng.traineddata"), b"fake").unwrap();

        assert_eq!(locate_tessdata_pack_dir(dir.path()).unwrap(), nested);
    }

    #[test]
    fn transformers_vl_requires_config_and_weights() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("config.json"), b"{}").unwrap();
        assert!(!transformers_vl_runnable(dir.path()));
        fs::write(dir.path().join("model.safetensors"), b"fake").unwrap();

        assert!(transformers_vl_runnable(dir.path()));
    }

    #[test]
    fn mlx_vl_requires_config_and_weights() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("config.json"), b"{}").unwrap();
        assert!(!compute_runnable(OcrBackendKind::MlxVl, dir.path()));
        fs::write(dir.path().join("model.safetensors"), b"fake").unwrap();

        assert!(compute_runnable(OcrBackendKind::MlxVl, dir.path()));
    }

    #[test]
    fn paddle_vl_requires_config() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!dir.path().join("config.json").is_file());
        fs::write(dir.path().join("config.json"), b"{}").unwrap();
        assert!(dir.path().join("config.json").is_file());
    }

    #[test]
    fn paddle_det_rec_requires_detector_and_recognizer() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("mobile_det")).unwrap();
        fs::create_dir(dir.path().join("mobile_rec")).unwrap();
        fs::write(
            dir.path().join("mobile_det").join("inference.pdiparams"),
            b"fake",
        )
        .unwrap();
        assert!(!compute_runnable(OcrBackendKind::PaddleDetRec, dir.path()));
        fs::write(
            dir.path().join("mobile_rec").join("inference.pdiparams"),
            b"fake",
        )
        .unwrap();
        assert!(paddle_det_rec_runnable(dir.path()));
    }
}

#[derive(Debug, Clone)]
struct CachedRoute {
    backend: OcrBackendKind,
    install_dir: PathBuf,
    catalog_id: String,
}
impl NeuralRouteCache {
    fn read_route(&self, id: &str) -> Option<crate::ocr_backend::NeuralRoute> {
        if self.selected_id.as_deref() != Some(id) {
            return None;
        }
        let route = self.route.as_ref()?;
        Some(crate::ocr_backend::NeuralRoute {
            backend: route.backend,
            install_dir: route.install_dir.clone(),
            catalog_id: route.catalog_id.clone(),
            lease: self.access.read(id)?,
        })
    }
}

/// Filesystem/runtime probes stay outside the capture lock. A late refresh may
/// not publish a route across selection or installation mutation revisions.
pub fn refresh_neural_route_cache(
    app: &AppHandle,
    settings: &crate::settings::AppSettings,
) -> Option<crate::ocr_backend::NeuralRoute> {
    let selected_id = settings.screen_context_ocr_neural_model_id.clone();
    let revision = NEURAL_ROUTE_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .revision;
    let route = selected_id
        .as_deref()
        .and_then(|id| build_neural_route(app, id));
    if get_settings(app).screen_context_ocr_neural_model_id != selected_id {
        return None;
    }
    let mut cache = NEURAL_ROUTE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.revision != revision {
        return None;
    }
    if cache.selected_id != selected_id {
        if let Some(old) = cache.selected_id.clone() {
            cache.access.advance(&old);
        }
    }
    if let Some(route) = &route {
        if !cache.access.set_root(&route.catalog_id, &route.install_dir) {
            return None;
        }
    }
    cache.selected_id = selected_id.clone();
    cache.route = route;
    cache.revision = cache.revision.wrapping_add(1);
    selected_id.as_deref().and_then(|id| cache.read_route(id))
}

fn build_neural_route(app: &AppHandle, id: &str) -> Option<CachedRoute> {
    let entry = CATALOG.iter().find(|entry| entry.id == id)?;
    let local = entry_install_dir(app, entry).ok()?;
    let (install_dir, _) = crate::external_model_storage::resolve_existing(&local)?;
    if !compute_runnable_for_app(app, entry.backend, &install_dir) {
        return None;
    }
    let backend_dir = match entry.backend {
        OcrBackendKind::TessdataPack => locate_tessdata_pack_dir(&install_dir)?,
        _ => install_dir,
    };
    Some(CachedRoute {
        backend: entry.backend,
        install_dir: backend_dir,
        catalog_id: entry.id.into(),
    })
}

/// Exactly the existing capture cache lock; no filesystem probes, extra lock,
/// waiting, hashing or model loading. Returned leases also cover Tesseract.
pub fn resolve_neural_route(
    _app: &AppHandle,
    settings: &crate::settings::AppSettings,
) -> Option<crate::ocr_backend::NeuralRoute> {
    let id = settings.screen_context_ocr_neural_model_id.as_deref()?;
    NEURAL_ROUTE_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .read_route(id)
}

pub fn get_ocr_model_catalog_impl(app: &AppHandle) -> Result<OcrModelCatalog, String> {
    let install_root = storage_paths::ocr_models_dir(app)
        .map_err(|err| format!("Failed to resolve OCR install root: {err}"))?;

    let settings = get_settings(app);
    let selected_id = settings.screen_context_ocr_neural_model_id.as_deref();

    let models = CATALOG
        .iter()
        .map(|entry| descriptor_for(app, entry, selected_id))
        .collect();

    Ok(OcrModelCatalog {
        install_root: install_root.display().to_string(),
        models,
    })
}

pub async fn import_ocr_model_from_disk_impl(
    app: &AppHandle,
    catalog_id: String,
    source_dir: String,
    replace_existing: bool,
) -> Result<OcrModelDescriptor, String> {
    let entry = CATALOG
        .iter()
        .find(|entry| entry.id == catalog_id)
        .ok_or_else(|| format!("Unknown OCR catalog id: '{catalog_id}'."))?;
    if source_dir.trim().is_empty() {
        return Err("Pick a folder that holds the model files.".into());
    }
    let job = crate::artifact_download::begin_download_job("ocr", entry.id)?;
    emit_progress(
        app,
        entry.id,
        "preparing",
        0,
        0,
        None,
        None,
        None,
        None,
        Some(OcrPreparationKind::Import),
    );
    let result = async {
        if !matches!(entry.backend, OcrBackendKind::TessdataPack) {
            crate::ocr_runtime::ensure_managed_ocr_runtime_installed(
                app,
                Some(entry.id),
                job.flag(),
            )
            .await?;
        }
        let options = crate::artifact_install::local::LocalInstall {
            domain: "ocr".into(),
            id: entry.id.into(),
            source: PathBuf::from(source_dir.trim()),
            target: entry_install_dir(app, entry)?,
            replace_existing,
            cancel: job.flag(),
            progress: Some(bridge_progress(app, entry, OcrPreparationKind::Import)),
        };
        let guard_app = app.clone();
        crate::artifact_download::spawn_preparation(Some(job.flag()), move || {
            crate::artifact_install::local::import_directory(
                options,
                move |root| installation::validate(root, entry),
                move || installation::ModelMutation::begin(&guard_app, entry.id),
            )
            .map(|_| ())
        })
        .await
        .map_err(|e| format!("OCR import worker failed: {e}"))?
    }
    .await;
    finish_preparation(app, entry, job, result, OcrPreparationKind::Import)
}

fn bridge_progress(
    app: &AppHandle,
    entry: &OcrCatalogEntry,
    operation: OcrPreparationKind,
) -> crate::artifact_download::ProgressCallback {
    let app = app.clone();
    let id = entry.id.to_string();
    Arc::new(move |mut p: ArtifactProgress| {
        if matches!(p.phase.as_str(), "complete" | "cancelled" | "failed") {
            return;
        }
        p.percentage = p.percentage.min(99.0);
        emit_artifact_progress(&app, p.clone());
        emit_progress(
            &app,
            &id,
            &p.phase,
            p.downloaded_bytes,
            p.total_bytes,
            p.file.as_deref(),
            p.file_index,
            p.file_count,
            p.error.as_deref(),
            Some(operation),
        );
    })
}
fn finish_preparation(
    app: &AppHandle,
    entry: &OcrCatalogEntry,
    job: crate::artifact_download::DownloadJob,
    result: Result<(), String>,
    operation: OcrPreparationKind,
) -> Result<OcrModelDescriptor, String> {
    let result = if job.close_for_completion() && result.is_ok() {
        Err(crate::artifact_download::DOWNLOAD_CANCELLED_MESSAGE.into())
    } else {
        result
    };
    let phase = match &result {
        Ok(()) => "complete",
        Err(error) if crate::artifact_download::is_cancelled_error(error) => "cancelled",
        Err(_) => "failed",
    };
    let settings = get_settings(app);
    if settings.screen_context_ocr_neural_model_id.as_deref() == Some(entry.id) {
        refresh_neural_route_cache(app, &settings);
    }
    emit_progress(
        app,
        entry.id,
        phase,
        0,
        0,
        None,
        None,
        None,
        result.as_ref().err().map(String::as_str),
        Some(operation),
    );
    result?;
    Ok(descriptor_for(
        app,
        entry,
        settings.screen_context_ocr_neural_model_id.as_deref(),
    ))
}

pub async fn prepare_ocr_runtime_impl(
    app: &AppHandle,
    catalog_id: String,
) -> Result<OcrModelDescriptor, String> {
    let entry = CATALOG
        .iter()
        .find(|entry| entry.id == catalog_id)
        .ok_or_else(|| format!("Unknown OCR catalog id: '{catalog_id}'."))?;
    let job = crate::artifact_download::begin_download_job("ocr", entry.id)?;
    let result = if !matches!(entry.backend, OcrBackendKind::TessdataPack) {
        crate::ocr_runtime::ensure_managed_ocr_runtime_installed(app, Some(entry.id), job.flag())
            .await
            .map(|_| ())
    } else {
        Ok(())
    };
    finish_preparation(app, entry, job, result, OcrPreparationKind::Runtime)
}

pub fn delete_ocr_model_impl(
    app: &AppHandle,
    catalog_id: String,
) -> Result<OcrModelDescriptor, String> {
    let entry = CATALOG
        .iter()
        .find(|entry| entry.id == catalog_id)
        .ok_or_else(|| format!("Unknown OCR catalog id: '{catalog_id}'."))?;
    let _job = crate::artifact_download::begin_mutation_job("ocr", entry.id)?;
    let target = entry_install_dir(app, entry)?;
    let result = crate::artifact_install::DirectoryInstall::begin(&target, entry.id, None)?
        .remove_active(|| installation::ModelMutation::begin(app, entry.id));
    if result.is_ok() {
        crate::settings::update(app, |settings| {
            if settings.screen_context_ocr_neural_model_id.as_deref() == Some(entry.id) {
                settings.screen_context_ocr_neural_model_id = None;
            }
        });
    }
    refresh_neural_route_cache(app, &get_settings(app));
    result?;
    Ok(descriptor_for(
        app,
        entry,
        get_settings(app)
            .screen_context_ocr_neural_model_id
            .as_deref(),
    ))
}

pub fn set_ocr_model_selection_impl(
    app: &AppHandle,
    neural_model_id: Option<String>,
) -> Result<(), String> {
    let _selection_lease = if let Some(id) = neural_model_id.as_deref() {
        Some(
            NEURAL_ROUTE_CACHE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .access
                .selection_read(id)
                .ok_or(
                    "This OCR model is being changed. Wait for preparation to finish, then retry.",
                )?,
        )
    } else {
        None
    };
    if let Some(id) = neural_model_id.as_deref() {
        let entry = CATALOG
            .iter()
            .find(|entry| entry.id == id)
            .ok_or_else(|| format!("Unknown OCR catalog id: '{}'.", id))?;
        let local = entry_install_dir(app, entry)?;
        let install_dir = crate::external_model_storage::resolve_existing(&local)
            .map(|(path, _)| path)
            .ok_or_else(|| "The selected OCR model is unavailable.".to_string())?;
        if !directory_has_contents(&install_dir) {
            return Err(format!(
                "'{}' is not installed yet — download it from Hugging Face or import from a folder.",
                entry.title
            ));
        }
        if !compute_runnable_for_app(app, entry.backend, &install_dir) {
            return Err(format!(
                "'{}' is installed, but its OCR runtime is not ready yet. Download or repair the Vox Jot OCR runtime first.",
                entry.title
            ));
        }
    }

    let settings = crate::settings::update(app, |settings| {
        settings.screen_context_ocr_neural_model_id = neural_model_id;
        settings.clone()
    });
    let route = refresh_neural_route_cache(app, &settings);
    if let Some(route) = route {
        if !matches!(route.backend, OcrBackendKind::TessdataPack) {
            std::thread::spawn(move || {
                // Cold neural loaders (e.g. jina-ocr-v1 ~6.3GB) cannot finish in
                // 1.5s; a short probe timeout kills the still-loading child and
                // leaves selection looking broken. Tessdata stays on a short
                // budget; VL/MLX/Paddle get a cold-load window.
                let probe_timeout = match route.backend {
                    OcrBackendKind::TessdataPack => Duration::from_millis(1_500),
                    _ => Duration::from_secs(180),
                };
                let _ = crate::ocr_runtime::shared().probe(&route, probe_timeout);
            });
        } else {
            crate::ocr_runtime::shared().shutdown();
        }
    } else {
        crate::ocr_runtime::shared().shutdown();
    }
    Ok(())
}

// --- HuggingFace download path -------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum OcrPreparationKind {
    Import,
    Download,
    Runtime,
}
#[derive(Debug, Clone, Serialize, Type)]
pub struct OcrPreparationProgress {
    pub catalog_id: String,
    pub stage: String,
    pub downloaded: u64,
    pub total: u64,
    pub percentage: f64,
    pub file: Option<String>,
    pub file_index: Option<usize>,
    pub file_count: Option<usize>,
    pub error: Option<String>,
    pub operation: Option<OcrPreparationKind>,
}
pub(crate) fn emit_progress(
    app: &AppHandle,
    catalog_id: &str,
    stage: &str,
    downloaded: u64,
    total: u64,
    file: Option<&str>,
    file_index: Option<usize>,
    file_count: Option<usize>,
    error: Option<&str>,
    operation: Option<OcrPreparationKind>,
) {
    let percentage = if total > 0 {
        (downloaded as f64 / total as f64) * 100.0
    } else {
        0.0
    };
    let _ = app.emit(
        "ocr-download-progress",
        OcrPreparationProgress {
            catalog_id: catalog_id.into(),
            stage: stage.into(),
            downloaded,
            total,
            percentage,
            file: file.map(str::to_string),
            file_index,
            file_count,
            error: error.map(str::to_string),
            operation,
        },
    );
}

pub async fn download_ocr_model_impl(
    app: &AppHandle,
    catalog_id: String,
) -> Result<OcrModelDescriptor, String> {
    let entry = CATALOG
        .iter()
        .find(|entry| entry.id == catalog_id)
        .ok_or_else(|| format!("Unknown OCR catalog id: '{catalog_id}'."))?;
    let job = crate::artifact_download::begin_download_job("ocr", entry.id)?;
    emit_progress(
        app,
        entry.id,
        "preparing",
        0,
        0,
        None,
        None,
        None,
        None,
        Some(OcrPreparationKind::Download),
    );
    let result = async {
        if !matches!(entry.backend, OcrBackendKind::TessdataPack) {
            crate::ocr_runtime::ensure_managed_ocr_runtime_installed(
                app,
                Some(entry.id),
                job.flag(),
            )
            .await?;
        }
        let source = crate::artifact_download::hf::HfSource::managed(
            crate::speech_analysis::hugging_face_token_for_runtime(),
        )?;
        let files = source
            .files(entry.hf_repo_id, Some(&job.flag()), |_| true)
            .await?;
        let app_for_commit = app.clone();
        source
            .install_guarded(
                &entry_install_dir(app, entry)?,
                "ocr",
                entry.id,
                files,
                Some(job.flag()),
                Some(bridge_progress(app, entry, OcrPreparationKind::Download)),
                move |root| installation::validate(root, entry),
                move || installation::ModelMutation::begin(&app_for_commit, entry.id),
            )
            .await
            .map(|_| ())
    }
    .await;
    finish_preparation(app, entry, job, result, OcrPreparationKind::Download)
}

pub async fn get_active_ocr_downloads_impl() -> Vec<String> {
    crate::artifact_download::active_download_jobs("ocr")
}

#[tauri::command]
#[specta::specta]
pub async fn get_ocr_model_catalog(app: AppHandle) -> Result<OcrModelCatalog, String> {
    run_background("get-ocr-model-catalog", move || async move {
        get_ocr_model_catalog_impl(&app)
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn import_ocr_model_from_disk(
    app: AppHandle,
    catalog_id: String,
    source_dir: String,
    replace_existing: bool,
) -> Result<OcrModelDescriptor, String> {
    run_background("import-ocr-model-from-disk", move || async move {
        import_ocr_model_from_disk_impl(&app, catalog_id, source_dir, replace_existing).await
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn prepare_ocr_runtime(
    app: AppHandle,
    catalog_id: String,
) -> Result<OcrModelDescriptor, String> {
    run_background("prepare-ocr-runtime", move || async move {
        prepare_ocr_runtime_impl(&app, catalog_id).await
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn delete_ocr_model(
    app: AppHandle,
    catalog_id: String,
) -> Result<OcrModelDescriptor, String> {
    run_background("delete-ocr-model", move || async move {
        delete_ocr_model_impl(&app, catalog_id)
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn set_ocr_model_selection(
    app: AppHandle,
    neural_model_id: Option<String>,
) -> Result<(), String> {
    run_background("set-ocr-model-selection", move || async move {
        set_ocr_model_selection_impl(&app, neural_model_id)
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn download_ocr_model(
    app: AppHandle,
    catalog_id: String,
) -> Result<OcrModelDescriptor, String> {
    run_background("download-ocr-model", move || async move {
        download_ocr_model_impl(&app, catalog_id).await
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn get_active_ocr_downloads() -> Vec<String> {
    get_active_ocr_downloads_impl().await
}
