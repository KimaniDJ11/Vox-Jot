use quick_xml::escape::unescape;
use quick_xml::events::Event;
use quick_xml::{Reader, XmlVersion};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use specta::Type;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};

mod runtime;
use runtime::Python;
pub(crate) use runtime::{Profile as ReaderRuntimeProfile, ReaderRuntimes};
mod repository;
pub(crate) use repository::{DocumentUse, ReaderRepositories};
use repository::{ReadTicket, Repository};
mod page_render;
mod transform;
mod visits;
pub(crate) use visits::{ReaderVisits, ReaderWorkIntent, ReaderWorkKind};
use zip::ZipArchive;

const MAX_SECTION_CHARS: usize = 1_800;
// Resource limits for document import / page render. These bound memory, disk,
// and worker time so a huge or hostile document can't exhaust the host or stall
// a blocking worker. Extraction/render run in untrusted-input territory (the
// document is attacker-controllable), so every subprocess is time-boxed and its
// stdout is capped.
const MAX_READER_FILE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_READER_TEXT_CHARS: usize = 5_000_000;
const MAX_READER_FALLBACK_XML_BYTES: u64 = 64 * 1024 * 1024;
const READER_EXTRACT_TIMEOUT: Duration = Duration::from_secs(180);
const READER_RENDER_TIMEOUT: Duration = Duration::from_secs(60);
const READER_SETUP_TIMEOUT: Duration = Duration::from_secs(600);
const READER_REMOVE_DRAIN_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_READER_EXTRACT_STDOUT_BYTES: usize = 96 * 1024 * 1024;
const MAX_READER_RENDER_STDOUT_BYTES: usize = 48 * 1024 * 1024;
const NO_EXTRACTABLE_PDF_TEXT: &str =
    "This PDF opened, but Vox Jot could not find selectable text to read aloud.";

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ReaderDocumentKind {
    Pdf,
    Docx,
    Epub,
    Markdown,
    Text,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ReaderDocumentSection {
    pub index: usize,
    pub title: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ReaderDocumentBbox {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ReaderDocumentBlock {
    pub index: usize,
    pub text: String,
    pub kind: String,
    pub bbox: Option<ReaderDocumentBbox>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ReaderDocumentPage {
    pub index: usize,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub blocks: Vec<ReaderDocumentBlock>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ReaderDocument {
    pub id: String,
    pub path: String,
    pub name: String,
    pub kind: ReaderDocumentKind,
    pub size_bytes: u64,
    pub source_modified_ms: Option<u64>,
    pub word_count: usize,
    pub page_count: usize,
    pub extraction_engine: String,
    pub thumbnail_data_url: Option<String>,
    pub text: String,
    pub pages: Vec<ReaderDocumentPage>,
    pub sections: Vec<ReaderDocumentSection>,
}

/// Opaque durable content generation. Per-unit IPC retains one string argument;
/// its canonical book ID and cache namespace belong to the cached repository.
pub type ReaderDocumentHandle = String;

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ReaderOpenedDocument {
    #[serde(flatten)]
    pub document: ReaderDocument,
    pub handle: ReaderDocumentHandle,
}

/// A webview visit is separate from the durable content generation. Closing it
/// cancels that visit's background batches without retiring the stored book.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ReaderOpenedVisit {
    #[serde(flatten)]
    pub opened: ReaderOpenedDocument,
    pub visit: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ReaderStoredDocument {
    pub id: String,
    pub path: String,
    pub name: String,
    pub kind: ReaderDocumentKind,
    pub size_bytes: u64,
    pub source_modified_ms: Option<u64>,
    pub word_count: usize,
    pub page_count: usize,
    pub section_count: usize,
    pub extraction_engine: String,
    pub thumbnail_data_url: Option<String>,
    pub imported_at_ms: u64,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ReaderDocumentCacheEnvelope {
    source_path: String,
    source_size: u64,
    source_modified_ms: Option<u64>,
    cached_at_ms: u64,
    document: ReaderDocument,
}

#[tauri::command]
#[specta::specta]
pub fn reserve_reader_visit(app: AppHandle, window: tauri::Window) -> Result<String, String> {
    ReaderVisits::get(&app).reserve(window.label())
}

#[tauri::command]
#[specta::specta]
pub async fn read_reader_document(
    app: AppHandle,
    window: tauri::Window,
    source_path: String,
    visit: String,
) -> Result<ReaderOpenedVisit, String> {
    let visits = ReaderVisits::get(&app);
    let opening = visits.admit_open(window.label(), &visit)?;
    let opened =
        open_reader_document_owned(app.clone(), source_path, opening.cancelled.clone()).await?;
    opening.publish(opened.handle.clone())?;
    Ok(ReaderOpenedVisit { opened, visit })
}

/// Authenticated transports own independent requests, not a webview visit.
pub(crate) async fn open_reader_document(
    app: AppHandle,
    source_path: String,
) -> Result<ReaderOpenedDocument, String> {
    let cancellation = ReadCancellation(Arc::new(AtomicBool::new(false)));
    open_reader_document_owned(app, source_path, cancellation.0.clone()).await
}

/// Read callers own the waiter; the blocking worker owns its document/runtime
/// through actual setup/extraction/render drain. A dropped future cancels only
/// its flag. Shared by source opening and visit-owned page rendering.
struct ReadCancellation(Arc<AtomicBool>);
impl Drop for ReadCancellation {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

async fn open_reader_document_owned(
    app: AppHandle,
    source_path: String,
    cancelled: Arc<AtomicBool>,
) -> Result<ReaderOpenedDocument, String> {
    let repository = ReaderRepositories::get(&app)?;
    let ticket = repository
        .admit_read_with_flag(
            &reader_document_id(Path::new(&source_path)),
            cancelled.clone(),
        )
        .await?;
    tokio::task::spawn_blocking(move || {
        ticket.check()?;
        let extractor_path = resolve_reader_extractor(&app).ok();
        let document = read_reader_document_blocking(
            &source_path,
            extractor_path.as_deref(),
            Some(Python::Managed {
                app: &app,
                flag: &cancelled,
            }),
            Some((&repository, &ticket)),
        )?;
        if let Err(err) = app.emit("reader-library-changed", ()) {
            log::warn!("Reader library notification failed: {err}");
        }
        let handle = ticket.handle()?;
        Ok(ReaderOpenedDocument { document, handle })
    })
    .await
    .map_err(|err| format!("Reader document task failed: {err}"))?
}

#[tauri::command]
#[specta::specta]
pub fn close_reader_visit(app: AppHandle, window: tauri::Window, visit: String) {
    ReaderVisits::get(&app).close_visit(window.label(), &visit);
}

#[tauri::command]
#[specta::specta]
pub fn advance_reader_audio_context(
    app: AppHandle,
    window: tauri::Window,
    visit: String,
    revision: u64,
) -> Result<(), String> {
    ReaderVisits::get(&app).advance_audio(window.label(), &visit, revision)
}

#[tauri::command]
#[specta::specta]
pub fn cancel_reader_work(
    app: AppHandle,
    window: tauri::Window,
    work: ReaderWorkIntent,
) -> Result<(), String> {
    ReaderVisits::get(&app).cancel_work(window.label(), &work)
}

#[tauri::command]
#[specta::specta]
pub async fn list_reader_documents(app: AppHandle) -> Result<Vec<ReaderStoredDocument>, String> {
    tokio::task::spawn_blocking(move || ReaderRepositories::get(&app)?.list())
        .await
        .map_err(|err| format!("Reader library task failed: {err}"))?
}

#[tauri::command]
#[specta::specta]
pub async fn remove_reader_document(app: AppHandle, id: String) -> Result<(), String> {
    let repository = ReaderRepositories::get(&app)?;
    let removal = repository.admit_removal(&id).await?;
    // This owned control task survives a disconnected caller, including the
    // asynchronous drain wait before filesystem/database work is submitted.
    tokio::spawn(async move {
        removal.complete(READER_REMOVE_DRAIN_TIMEOUT).await?;
        if let Err(err) = app.emit("reader-library-changed", ()) {
            log::warn!("Reader library notification failed: {err}");
        }
        Ok(())
    })
    .await
    .map_err(|err| format!("Reader remove task failed: {err}"))?
}

#[tauri::command]
#[specta::specta]
pub async fn reader_transform_text(
    app: AppHandle,
    window: tauri::Window,
    work: ReaderWorkIntent,
    document: ReaderDocumentHandle,
    text: String,
    task: String,
) -> Result<String, String> {
    transform::for_visit(app, window.label(), work, document, text, task).await
}

pub(crate) async fn transform_reader_request(
    app: AppHandle,
    text: String,
    task: String,
) -> Result<String, String> {
    transform::for_request(app, text, task).await
}

fn read_reader_document_blocking(
    source_path: &str,
    extractor_path: Option<&Path>,
    python_path: Option<Python<'_>>,
    repository: Option<(&Repository, &ReadTicket)>,
) -> Result<ReaderDocument, String> {
    let not_cancelled = AtomicBool::new(false);
    let stop = repository
        .map(|(_, ticket)| ticket.cancellation())
        .unwrap_or(&not_cancelled);
    if stop.load(Ordering::Acquire) {
        return Err(ReaderHelperError::cancelled().to_string());
    }
    let path = PathBuf::from(source_path);
    let id = reader_document_id(&path);
    if !path.is_file() {
        if let Some((repository, ticket)) = repository {
            if let Some(cached) = repository.cached(ticket)? {
                repository.touch(ticket)?;
                return Ok(cached.document);
            }
        }
        return Err(format!("'{}' is not a readable file.", source_path));
    }

    let metadata = fs::metadata(&path)
        .map_err(|err| format!("Failed to inspect '{}': {err}", path.display()))?;
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("Document")
        .to_string();
    let kind = kind_from_path(&path)?;
    let source_modified_ms = metadata.modified().ok().and_then(system_time_millis);

    if let Some((repository, ticket)) = repository {
        if let Some(cached) = repository.cached(ticket)?.filter(|cached| {
            cached.source_size == metadata.len() && cached.source_modified_ms == source_modified_ms
        }) {
            let document = cached.document;
            // Don't serve a degraded cache (Rust fallback / placeholder — no
            // thumbnail, no layout) when the Python extractor is now available.
            // Re-extract so the preview + layout upgrade takes effect without the
            // user having to remove and re-add the document.
            let python_available = extractor_path.is_some() && python_path.is_some();
            let degraded = matches!(
                document.extraction_engine.as_str(),
                "rust-fallback" | "pdf-placeholder"
            );
            if !(degraded && python_available) {
                repository.touch(ticket)?;
                return Ok(document);
            }
        }
    }

    // Past the cache: any path below re-extracts, which reads the whole file.
    // Reject oversized documents before spending memory/CPU on extraction.
    if metadata.len() > MAX_READER_FILE_BYTES {
        return Err(format!(
            "This document is too large to open ({:.0} MB). The limit is {} MB.",
            metadata.len() as f64 / (1024.0 * 1024.0),
            MAX_READER_FILE_BYTES / (1024 * 1024)
        ));
    }

    if let (Some(extractor_path), Some(python_path)) = (extractor_path, python_path) {
        match extract_with_python(&path, extractor_path, python_path, stop) {
            Ok(extracted) => {
                let document = build_reader_document_from_extraction(
                    id,
                    &path,
                    metadata.len(),
                    source_modified_ms,
                    name,
                    kind,
                    extracted,
                )?;
                if let Some((repository, ticket)) = repository {
                    repository.save(ticket, &document)?;
                }
                return Ok(document);
            }
            Err(err) if err.prevents_fallback() => return Err(err.to_string()),
            Err(_) => {}
        }
    }

    if stop.load(Ordering::Acquire) {
        return Err(ReaderHelperError::cancelled().to_string());
    }
    let raw_text = match kind {
        ReaderDocumentKind::Pdf => match pdf_extract::extract_text(&path) {
            Ok(text) => text,
            Err(_) => {
                let document = placeholder_pdf_document(
                    id,
                    &path,
                    metadata.len(),
                    source_modified_ms,
                    name,
                    "pdf-placeholder",
                );
                if let Some((repository, ticket)) = repository {
                    repository.save(ticket, &document)?;
                }
                return Ok(document);
            }
        },
        ReaderDocumentKind::Docx => extract_docx_text(&path)?,
        ReaderDocumentKind::Epub => extract_epub_text(&path)?,
        ReaderDocumentKind::Markdown | ReaderDocumentKind::Text => read_plain_text(&path)?,
    };
    let text = truncate_reader_text(normalize_document_text(&raw_text));
    if text.is_empty() {
        if matches!(kind, ReaderDocumentKind::Pdf) {
            let document = placeholder_pdf_document(
                id,
                &path,
                metadata.len(),
                source_modified_ms,
                name,
                "pdf-placeholder",
            );
            if let Some((repository, ticket)) = repository {
                repository.save(ticket, &document)?;
            }
            return Ok(document);
        }
        return Err("No readable text was found in this document.".to_string());
    }
    let sections = split_reader_sections(&text);
    let pages = fallback_pages_from_text(&text);

    let document = ReaderDocument {
        id,
        path: path.to_string_lossy().to_string(),
        name,
        kind,
        size_bytes: metadata.len(),
        source_modified_ms,
        word_count: count_words(&text),
        page_count: pages.len(),
        extraction_engine: "rust-fallback".to_string(),
        thumbnail_data_url: None,
        text,
        pages,
        sections,
    };
    if let Some((repository, ticket)) = repository {
        repository.save(ticket, &document)?;
    }
    Ok(document)
}

#[derive(Debug, Deserialize)]
struct PythonReaderDocument {
    #[serde(default)]
    meta: HashMap<String, Value>,
    thumbnail: Option<PythonReaderThumbnail>,
    #[serde(default)]
    text: String,
    #[serde(default)]
    pages: Vec<PythonReaderPage>,
}

#[derive(Debug, Deserialize)]
struct PythonReaderThumbnail {
    mime_type: String,
    base64: String,
}

#[derive(Debug, Deserialize)]
struct PythonReaderPage {
    index: usize,
    width: Option<f64>,
    height: Option<f64>,
    #[serde(default)]
    blocks: Vec<PythonReaderBlock>,
}

#[derive(Debug, Deserialize)]
struct PythonReaderBlock {
    index: usize,
    text: String,
    #[serde(default = "default_block_kind")]
    kind: String,
    bbox: Option<ReaderDocumentBbox>,
}

fn default_block_kind() -> String {
    "content".to_string()
}

fn resolve_reader_extractor(app: &AppHandle) -> Result<PathBuf, String> {
    if let Ok(custom) = std::env::var("VOX_JOT_READER_EXTRACTOR") {
        let path = PathBuf::from(custom);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!(
            "VOX_JOT_READER_EXTRACTOR does not point to a file: {}",
            path.display()
        ));
    }

    crate::portable::resolve_resource(app, "resources/python/reader_extract.py")
        .map_err(|err| format!("Failed to resolve Reader extractor: {err}"))
}

/// Resolve a bundled Reader Python helper script (e.g. `reader_align.py`,
/// `reader_page.py`) by file name. A `VOX_JOT_<STEM>` env var (e.g.
/// `VOX_JOT_READER_ALIGN`) overrides the bundled path for dev/tests.
pub(crate) fn resolve_reader_script(app: &AppHandle, file_name: &str) -> Result<PathBuf, String> {
    let stem = Path::new(file_name)
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or(file_name);
    let env_key = format!("VOX_JOT_{}", stem.to_uppercase());
    if let Ok(custom) = std::env::var(&env_key) {
        let path = PathBuf::from(custom);
        if path.is_file() {
            return Ok(path);
        }
    }
    crate::portable::resolve_resource(app, &format!("resources/python/{file_name}"))
        .map_err(|err| format!("Failed to resolve Reader script '{file_name}': {err}"))
}

fn check_reader_setup(stop: &AtomicBool) -> Result<(), String> {
    if stop.load(Ordering::Acquire) {
        Err(ReaderHelperError::cancelled().to_string())
    } else {
        Ok(())
    }
}

fn run_reader_setup_command(
    command: Command,
    stop: &AtomicBool,
    label: &str,
) -> Result<(), String> {
    let output = crate::owned_command::run(
        command,
        stop,
        Some(READER_SETUP_TIMEOUT),
        crate::owned_command::Stdout::Tail,
    )
    .map_err(|err| format!("{label}: {err}"))?;
    check_reader_setup(stop)?;
    if output.status.success() {
        Ok(())
    } else {
        Err(command_stderr_or_status(label, &output))
    }
}

fn command_stderr_or_status(label: &str, output: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if stderr.is_empty() {
        format!("{label}: {}", output.status)
    } else {
        format!("{label}: {stderr}")
    }
}

#[cfg(test)]
fn fixture_reader_python() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .flat_map(|directory| ["python3", "python"].map(|name| directory.join(name)))
        .find(|path| path.is_file())
}

#[derive(Debug)]
struct ReaderHelperError {
    message: String,
    resource_limit: bool,
    cancelled: bool,
}

impl ReaderHelperError {
    fn recoverable(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            resource_limit: false,
            cancelled: false,
        }
    }

    fn resource_limit(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            resource_limit: true,
            cancelled: false,
        }
    }

    fn cancelled() -> Self {
        Self {
            message: "This Reader request was cancelled or replaced.".into(),
            resource_limit: false,
            cancelled: true,
        }
    }
    fn prevents_fallback(&self) -> bool {
        self.cancelled || self.resource_limit
    }
    #[cfg(test)]
    fn is_resource_limit(&self) -> bool {
        self.resource_limit
    }
}

impl std::fmt::Display for ReaderHelperError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// The shared owned-command supervisor retains the exact process tree through
/// cancellation/reap. Structured output is complete within the cap or fails.
fn run_reader_subprocess_capped(
    command: Command,
    timeout: Duration,
    max_stdout_bytes: usize,
    stop: &AtomicBool,
) -> Result<Vec<u8>, ReaderHelperError> {
    use crate::owned_command::{Failure, Stdout};
    let output = crate::owned_command::run(
        command,
        stop,
        Some(timeout),
        Stdout::Capped(max_stdout_bytes),
    )
    .map_err(|error| match error {
        Failure::Cancelled => ReaderHelperError::cancelled(),
        Failure::Timeout(_) => ReaderHelperError::resource_limit(
            "This document took too long to process and was stopped.",
        ),
        Failure::OutputLimit(_) => ReaderHelperError::resource_limit(
            "This document produced too much data to open safely.",
        ),
        Failure::Process(error) => ReaderHelperError::recoverable(error),
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(ReaderHelperError::recoverable(if stderr.is_empty() {
            format!("Reader helper exited with status {}", output.status)
        } else {
            stderr
        }));
    }
    Ok(output.stdout)
}

fn extract_with_python(
    path: &Path,
    extractor_path: &Path,
    python: Python<'_>,
    stop: &AtomicBool,
) -> Result<PythonReaderDocument, ReaderHelperError> {
    let (mut command, _runtime) = python.command().map_err(|error| {
        if stop.load(Ordering::Acquire) {
            ReaderHelperError::cancelled()
        } else {
            ReaderHelperError::recoverable(error)
        }
    })?;
    command
        .arg(extractor_path)
        .arg("--path")
        .arg(path)
        .env("PYTHONUNBUFFERED", "1");
    let stdout = run_reader_subprocess_capped(
        command,
        READER_EXTRACT_TIMEOUT,
        MAX_READER_EXTRACT_STDOUT_BYTES,
        stop,
    )?;
    serde_json::from_slice(&stdout).map_err(|err| {
        ReaderHelperError::recoverable(format!("Reader extractor returned invalid JSON: {err}"))
    })
}

fn build_reader_document_from_extraction(
    id: String,
    path: &Path,
    size_bytes: u64,
    source_modified_ms: Option<u64>,
    name: String,
    kind: ReaderDocumentKind,
    extracted: PythonReaderDocument,
) -> Result<ReaderDocument, String> {
    let text = normalize_document_text(&extracted.text);
    if text.is_empty() {
        if matches!(kind, ReaderDocumentKind::Pdf) {
            return Ok(placeholder_pdf_document(
                id,
                path,
                size_bytes,
                source_modified_ms,
                name,
                extracted
                    .meta
                    .get("engine")
                    .and_then(Value::as_str)
                    .unwrap_or("pymupdf-empty"),
            )
            .with_thumbnail(extracted.thumbnail));
        }
        return Err("No readable text was found in this document.".to_string());
    }
    let mut pages = extracted
        .pages
        .into_iter()
        .map(|page| ReaderDocumentPage {
            index: page.index,
            width: page.width,
            height: page.height,
            blocks: page
                .blocks
                .into_iter()
                .filter_map(|block| {
                    let block_text = normalize_document_text(&block.text);
                    if block_text.is_empty() {
                        return None;
                    }
                    Some(ReaderDocumentBlock {
                        index: block.index,
                        text: block_text,
                        kind: block.kind,
                        bbox: block.bbox,
                    })
                })
                .collect(),
        })
        .collect::<Vec<_>>();
    if pages.is_empty() {
        pages = fallback_pages_from_text(&text);
    }
    let page_count = pages.len();
    let extraction_engine = extracted
        .meta
        .get("engine")
        .and_then(Value::as_str)
        .unwrap_or("python")
        .to_string();
    let thumbnail_data_url = thumbnail_data_url(extracted.thumbnail);
    let sections = split_reader_sections(&text);

    Ok(ReaderDocument {
        id,
        path: path.to_string_lossy().to_string(),
        name,
        kind,
        size_bytes,
        source_modified_ms,
        word_count: count_words(&text),
        page_count,
        extraction_engine,
        thumbnail_data_url,
        text,
        pages,
        sections,
    })
}

fn placeholder_pdf_document(
    id: String,
    path: &Path,
    size_bytes: u64,
    source_modified_ms: Option<u64>,
    name: String,
    extraction_engine: &str,
) -> ReaderDocument {
    let text = NO_EXTRACTABLE_PDF_TEXT.to_string();
    let sections = split_reader_sections(&text);
    let pages = fallback_pages_from_text(&text);
    ReaderDocument {
        id,
        path: path.to_string_lossy().to_string(),
        name,
        kind: ReaderDocumentKind::Pdf,
        size_bytes,
        source_modified_ms,
        word_count: count_words(&text),
        page_count: pages.len(),
        extraction_engine: extraction_engine.to_string(),
        thumbnail_data_url: None,
        text,
        pages,
        sections,
    }
}

trait ReaderDocumentThumbnailExt {
    fn with_thumbnail(self, thumbnail: Option<PythonReaderThumbnail>) -> Self;
}

impl ReaderDocumentThumbnailExt for ReaderDocument {
    fn with_thumbnail(mut self, thumbnail: Option<PythonReaderThumbnail>) -> Self {
        self.thumbnail_data_url = thumbnail_data_url(thumbnail);
        self
    }
}

fn thumbnail_data_url(thumbnail: Option<PythonReaderThumbnail>) -> Option<String> {
    thumbnail.and_then(|thumbnail| {
        if thumbnail.mime_type.trim().is_empty() || thumbnail.base64.trim().is_empty() {
            None
        } else {
            Some(format!(
                "data:{};base64,{}",
                thumbnail.mime_type.trim(),
                thumbnail.base64.trim()
            ))
        }
    })
}

fn reader_document_id(path: &Path) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in path.to_string_lossy().as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

fn is_valid_reader_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn current_time_millis() -> u64 {
    system_time_millis(SystemTime::now()).unwrap_or(0)
}

fn system_time_millis(time: SystemTime) -> Option<u64> {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| duration.as_millis().try_into().ok())
}

fn kind_from_path(path: &Path) -> Result<ReaderDocumentKind, String> {
    match path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
        .as_deref()
    {
        Some("pdf") => Ok(ReaderDocumentKind::Pdf),
        Some("docx") => Ok(ReaderDocumentKind::Docx),
        Some("epub") => Ok(ReaderDocumentKind::Epub),
        Some("md") | Some("markdown") => Ok(ReaderDocumentKind::Markdown),
        Some("txt") | Some("text") => Ok(ReaderDocumentKind::Text),
        Some(ext) => Err(format!(
            "Unsupported Reader file type '.{ext}'. Use PDF, DOCX, EPUB, TXT, or MD."
        )),
        None => Err("Unsupported Reader file without an extension.".to_string()),
    }
}

fn read_plain_text(path: &Path) -> Result<String, String> {
    let file =
        File::open(path).map_err(|err| format!("Failed to read '{}': {err}", path.display()))?;
    let mut reader = file.take(MAX_READER_TEXT_CHARS as u64 + 1);
    let mut bytes = Vec::new();
    reader
        .read_to_end(&mut bytes)
        .map_err(|err| format!("Failed to read '{}': {err}", path.display()))?;
    Ok(String::from_utf8(bytes)
        .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).to_string()))
}

fn extract_docx_text(path: &Path) -> Result<String, String> {
    let file = File::open(path).map_err(|err| format!("Failed to open DOCX: {err}"))?;
    let mut archive = ZipArchive::new(file).map_err(|err| format!("Failed to read DOCX: {err}"))?;
    let mut xml = String::new();
    let mut body = archive
        .by_name("word/document.xml")
        .map_err(|err| format!("DOCX is missing word/document.xml: {err}"))?;
    if body.size() > MAX_READER_FALLBACK_XML_BYTES {
        return Err(format!(
            "DOCX body is too large to read safely; the limit is {} MB.",
            MAX_READER_FALLBACK_XML_BYTES / (1024 * 1024)
        ));
    }
    body.read_to_string(&mut xml)
        .map_err(|err| format!("Failed to read DOCX body: {err}"))?;
    xml_text(&xml, XmlFlavor::Docx).map(truncate_reader_text)
}

fn extract_epub_text(path: &Path) -> Result<String, String> {
    let file = File::open(path).map_err(|err| format!("Failed to open EPUB: {err}"))?;
    let mut archive = ZipArchive::new(file).map_err(|err| format!("Failed to read EPUB: {err}"))?;
    let mut entries = Vec::new();

    for index in 0..archive.len() {
        let Ok(file) = archive.by_index(index) else {
            continue;
        };
        let Ok(name) = file.name() else {
            continue;
        };
        let name = name.into_owned();
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".xhtml") || lower.ends_with(".html") || lower.ends_with(".htm") {
            entries.push(name);
        }
    }

    entries.sort();
    let mut out = String::new();
    let mut total_xml_bytes = 0u64;
    for name in entries {
        let mut entry = archive
            .by_name(&name)
            .map_err(|err| format!("Failed to read EPUB entry '{}': {err}", name))?;
        let entry_size = entry.size();
        if total_xml_bytes.saturating_add(entry_size) > MAX_READER_FALLBACK_XML_BYTES {
            break;
        }
        total_xml_bytes += entry_size;
        let mut xml = String::new();
        entry
            .read_to_string(&mut xml)
            .map_err(|err| format!("Failed to decode EPUB entry '{}': {err}", name))?;
        let text = xml_text(&xml, XmlFlavor::Html)?;
        if !text.trim().is_empty() {
            push_paragraph_break(&mut out);
            out.push_str(text.trim());
            out = truncate_reader_text(out);
            if reader_text_at_limit(&out) {
                break;
            }
        }
    }

    Ok(out)
}

fn reader_text_at_limit(text: &str) -> bool {
    text.chars().count() >= MAX_READER_TEXT_CHARS
}

fn truncate_reader_text(text: String) -> String {
    if !reader_text_at_limit(&text) {
        return text;
    }
    text.chars().take(MAX_READER_TEXT_CHARS).collect()
}

#[derive(Debug, Clone, Copy)]
enum XmlFlavor {
    Docx,
    Html,
}

fn xml_text(xml: &str, flavor: XmlFlavor) -> Result<String, String> {
    let mut reader = Reader::from_reader(Cursor::new(xml.as_bytes()));
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();
    let mut text = String::new();
    let mut skip_depth = 0usize;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(event)) => {
                let tag = local_name(event.local_name().into_inner());
                if should_skip_tag(&tag) {
                    skip_depth += 1;
                } else if skip_depth == 0 && should_break_before(&tag, flavor) {
                    push_paragraph_break(&mut text);
                }
            }
            Ok(Event::End(event)) => {
                let tag = local_name(event.local_name().into_inner());
                if skip_depth > 0 && should_skip_tag(&tag) {
                    skip_depth -= 1;
                } else if skip_depth == 0 && should_break_after(&tag, flavor) {
                    push_paragraph_break(&mut text);
                }
            }
            Ok(Event::Empty(event)) => {
                if skip_depth == 0 {
                    let tag = local_name(event.local_name().into_inner());
                    if should_break_after(&tag, flavor) {
                        push_paragraph_break(&mut text);
                    }
                }
            }
            Ok(Event::Text(event)) => {
                if skip_depth == 0 {
                    let decoded = event.xml_content(XmlVersion::default());
                    let unescaped = unescape(&decoded)
                        .map_err(|err| format!("Failed to decode document XML entities: {err}"))?;
                    push_text(&mut text, unescaped.as_ref());
                }
            }
            Ok(Event::CData(event)) => {
                if skip_depth == 0 {
                    let decoded = event.xml_content(XmlVersion::default());
                    push_text(&mut text, decoded.as_ref());
                }
            }
            Err(err) => return Err(format!("Failed to parse document XML: {err}")),
            _ => {}
        }
        buf.clear();
    }

    Ok(text)
}

fn local_name(raw: &str) -> String {
    raw.rsplit(':').next().unwrap_or(raw).to_ascii_lowercase()
}

fn should_skip_tag(tag: &str) -> bool {
    matches!(
        tag,
        "script" | "style" | "svg" | "math" | "head" | "metadata" | "meta"
    )
}

fn should_break_before(tag: &str, flavor: XmlFlavor) -> bool {
    match flavor {
        XmlFlavor::Docx => matches!(tag, "p" | "tr" | "tbl"),
        XmlFlavor::Html => matches!(
            tag,
            "p" | "section"
                | "article"
                | "chapter"
                | "div"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "li"
                | "tr"
                | "blockquote"
        ),
    }
}

fn should_break_after(tag: &str, flavor: XmlFlavor) -> bool {
    match flavor {
        XmlFlavor::Docx => matches!(tag, "p" | "br" | "tr" | "tbl"),
        XmlFlavor::Html => matches!(
            tag,
            "p" | "section"
                | "article"
                | "chapter"
                | "div"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "li"
                | "br"
                | "tr"
                | "blockquote"
        ),
    }
}

fn push_text(out: &mut String, value: &str) {
    let trimmed = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.is_empty() {
        return;
    }
    if !out.is_empty() && !out.ends_with([' ', '\n']) {
        out.push(' ');
    }
    out.push_str(&trimmed);
}

fn push_paragraph_break(out: &mut String) {
    let trimmed_len = out.trim_end().len();
    out.truncate(trimmed_len);
    if !out.is_empty() && !out.ends_with("\n\n") {
        out.push_str("\n\n");
    }
}

fn normalize_document_text(text: &str) -> String {
    let mut out = String::new();
    let mut blank_pending = false;

    for raw_line in text.lines() {
        let line = raw_line.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            blank_pending = true;
            continue;
        }
        if !out.is_empty() {
            if blank_pending {
                out.push_str("\n\n");
            } else {
                out.push('\n');
            }
        }
        out.push_str(&line);
        blank_pending = false;
    }

    out.trim().to_string()
}

fn split_reader_sections(text: &str) -> Vec<ReaderDocumentSection> {
    let mut sections = Vec::new();
    let mut current = String::new();

    for paragraph in text.split("\n\n") {
        let paragraph = paragraph.trim();
        if paragraph.is_empty() {
            continue;
        }
        let next_len = current.len() + paragraph.len() + if current.is_empty() { 0 } else { 2 };
        if !current.is_empty() && next_len > MAX_SECTION_CHARS {
            push_section(&mut sections, &current);
            current.clear();
        }
        if !current.is_empty() {
            current.push_str("\n\n");
        }
        current.push_str(paragraph);
    }

    if !current.trim().is_empty() {
        push_section(&mut sections, &current);
    }

    sections
}

fn fallback_pages_from_text(text: &str) -> Vec<ReaderDocumentPage> {
    let blocks = text
        .split("\n\n")
        .filter_map(|paragraph| {
            let text = paragraph.trim();
            if text.is_empty() {
                return None;
            }
            Some(text.to_string())
        })
        .enumerate()
        .map(|(index, text)| ReaderDocumentBlock {
            index,
            text,
            kind: "content".to_string(),
            bbox: None,
        })
        .collect::<Vec<_>>();

    if blocks.is_empty() {
        Vec::new()
    } else {
        vec![ReaderDocumentPage {
            index: 0,
            width: None,
            height: None,
            blocks,
        }]
    }
}

fn push_section(sections: &mut Vec<ReaderDocumentSection>, text: &str) {
    let index = sections.len();
    let title = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .map(|line| {
            let trimmed = line.trim();
            if trimmed.chars().count() > 72 {
                format!("{}...", trimmed.chars().take(69).collect::<String>())
            } else {
                trimmed.to_string()
            }
        })
        .unwrap_or_else(|| format!("Section {}", index + 1));

    sections.push(ReaderDocumentSection {
        index,
        title,
        text: text.trim().to_string(),
    });
}

fn count_words(text: &str) -> usize {
    text.split_whitespace()
        .filter(|word| !word.trim().is_empty())
        .count()
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ReaderRenderedWord {
    pub text: String,
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ReaderRenderedPage {
    pub index: usize,
    /// Page width/height in PDF points; word bboxes are in the same space, so
    /// the frontend overlays words as percentages independent of render scale.
    pub width: f64,
    pub height: f64,
    pub scale: f32,
    pub image_data_url: String,
    pub words: Vec<ReaderRenderedWord>,
}

#[derive(Deserialize)]
struct PythonRenderedImage {
    mime_type: String,
    base64: String,
}

#[derive(Deserialize)]
struct PythonRenderedPage {
    index: usize,
    width: f64,
    height: f64,
    scale: f32,
    image: PythonRenderedImage,
    words: Vec<ReaderRenderedWord>,
}

/// Render a single PDF page to a PNG (data URL) with per-word bounding boxes for
/// the reader's page view (geometry-based highlighting). Reads the original file
/// recorded in the cached document envelope.
#[tauri::command]
#[specta::specta]
pub async fn render_reader_page(
    app: AppHandle,
    window: tauri::Window,
    work: ReaderWorkIntent,
    document: ReaderDocumentHandle,
    page_index: u32,
    scale: Option<f32>,
) -> Result<ReaderRenderedPage, String> {
    page_render::for_visit(app, window.label(), work, document, page_index, scale).await
}

fn render_reader_page_blocking(
    python: Python<'_>,
    script: &Path,
    pdf_path: &Path,
    page_index: u32,
    scale: f32,
    stop: &AtomicBool,
) -> Result<ReaderRenderedPage, String> {
    let (mut command, _runtime) = python.command()?;
    command
        .arg(script)
        .arg("--path")
        .arg(pdf_path)
        .arg("--page")
        .arg(page_index.to_string())
        .arg("--scale")
        .arg(format!("{scale}"))
        .env("PYTHONUNBUFFERED", "1");
    let stdout = run_reader_subprocess_capped(
        command,
        READER_RENDER_TIMEOUT,
        MAX_READER_RENDER_STDOUT_BYTES,
        stop,
    )
    .map_err(|err| err.to_string())?;
    let parsed: PythonRenderedPage = serde_json::from_slice(&stdout)
        .map_err(|err| format!("Reader page renderer returned invalid JSON: {err}"))?;
    if parsed.index != page_index as usize {
        return Err("Reader page renderer returned a different page. Retry rendering.".into());
    }
    Ok(ReaderRenderedPage {
        index: parsed.index,
        width: parsed.width,
        height: parsed.height,
        scale: parsed.scale,
        image_data_url: format!(
            "data:{};base64,{}",
            parsed.image.mime_type, parsed.image.base64
        ),
        words: parsed.words,
    })
}

fn words_from_cached_layout_page(
    document: &ReaderDocument,
    page_index: usize,
    rendered_width: f64,
    rendered_height: f64,
) -> Vec<ReaderRenderedWord> {
    let Some(page) = document.pages.iter().find(|page| page.index == page_index) else {
        return Vec::new();
    };
    let x_scale = page
        .width
        .filter(|width| *width > 0.0)
        .map(|width| rendered_width / width)
        .unwrap_or(1.0);
    let y_scale = page
        .height
        .filter(|height| *height > 0.0)
        .map(|height| rendered_height / height)
        .unwrap_or(1.0);

    let mut words = Vec::new();
    for block in &page.blocks {
        let Some(bbox) = block.bbox.as_ref() else {
            continue;
        };
        let lines: Vec<&str> = block
            .text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        if lines.is_empty() || bbox.x1 <= bbox.x0 || bbox.y1 <= bbox.y0 {
            continue;
        }
        let line_height = (bbox.y1 - bbox.y0) / lines.len() as f64;
        for (line_index, line) in lines.iter().enumerate() {
            let line_words: Vec<&str> = line.split_whitespace().collect();
            if line_words.is_empty() {
                continue;
            }
            let total_units: usize = line_words
                .iter()
                .map(|word| word.chars().count().max(1))
                .sum::<usize>()
                + line_words.len().saturating_sub(1);
            let unit_width = (bbox.x1 - bbox.x0) / total_units.max(1) as f64;
            let mut x = bbox.x0;
            let y0 = bbox.y0 + line_height * line_index as f64;
            let y1 = if line_index + 1 == lines.len() {
                bbox.y1
            } else {
                y0 + line_height
            };
            let y_padding = ((y1 - y0) * 0.12).max(0.0);
            for (word_index, word) in line_words.iter().enumerate() {
                let width = unit_width * word.chars().count().max(1) as f64;
                let x0 = x;
                let x1 = (x + width).min(bbox.x1);
                if x1 > x0 {
                    words.push(ReaderRenderedWord {
                        text: (*word).to_string(),
                        x0: clamp_page_coord(x0 * x_scale, rendered_width),
                        y0: clamp_page_coord((y0 + y_padding) * y_scale, rendered_height),
                        x1: clamp_page_coord(x1 * x_scale, rendered_width),
                        y1: clamp_page_coord((y1 - y_padding) * y_scale, rendered_height),
                    });
                }
                x = x1;
                if word_index + 1 < line_words.len() {
                    x = (x + unit_width).min(bbox.x1);
                }
            }
        }
    }
    words
}

fn clamp_page_coord(value: f64, max: f64) -> f64 {
    if max.is_finite() && max > 0.0 {
        value.clamp(0.0, max)
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::tempdir;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    #[test]
    fn split_reader_sections_preserves_paragraph_groups() {
        let text = "Intro paragraph.\n\nSecond paragraph with more words.";
        let sections = split_reader_sections(text);

        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].index, 0);
        assert!(sections[0].text.contains("Intro paragraph."));
        assert!(sections[0].text.contains("Second paragraph"));
    }

    #[test]
    fn cached_layout_blocks_provide_page_word_fallback() {
        let document = ReaderDocument {
            id: "doc".to_string(),
            path: "/tmp/doc.pdf".to_string(),
            name: "doc.pdf".to_string(),
            kind: ReaderDocumentKind::Pdf,
            size_bytes: 1,
            source_modified_ms: None,
            word_count: 4,
            page_count: 1,
            extraction_engine: "pymupdf-ocr".to_string(),
            thumbnail_data_url: None,
            text: "Hello world\nSecond line".to_string(),
            pages: vec![ReaderDocumentPage {
                index: 0,
                width: Some(100.0),
                height: Some(200.0),
                blocks: vec![ReaderDocumentBlock {
                    index: 0,
                    text: "Hello world\nSecond line".to_string(),
                    kind: "content".to_string(),
                    bbox: Some(ReaderDocumentBbox {
                        x0: 10.0,
                        y0: 20.0,
                        x1: 90.0,
                        y1: 60.0,
                    }),
                }],
            }],
            sections: Vec::new(),
        };

        let words = words_from_cached_layout_page(&document, 0, 200.0, 400.0);
        let texts: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();

        assert_eq!(texts, vec!["Hello", "world", "Second", "line"]);
        assert!(words[0].x0 < words[1].x0);
        assert!(words[2].y0 > words[0].y0);
        assert!(words.iter().all(|word| word.x0 >= 0.0 && word.x1 <= 200.0));
    }

    #[test]
    fn docx_text_extraction_reads_document_xml() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("sample.docx");
        let file = File::create(&path).unwrap();
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default();
        zip.start_file("word/document.xml", options).unwrap();
        zip.write_all(
            br#"<w:document><w:body><w:p><w:r><w:t>Hello reader</w:t></w:r></w:p><w:p><w:r><w:t>Second line</w:t></w:r></w:p></w:body></w:document>"#,
        )
        .unwrap();
        zip.finish().unwrap();

        let text = normalize_document_text(&extract_docx_text(&path).unwrap());
        assert!(text.contains("Hello reader"));
        assert!(text.contains("Second line"));
    }

    #[test]
    fn epub_text_extraction_reads_html_entries() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("sample.epub");
        let file = File::create(&path).unwrap();
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default();
        zip.start_file("OPS/chapter.xhtml", options).unwrap();
        zip.write_all(
            br#"<html><head><title>Skip</title></head><body><h1>Chapter One</h1><p>Local voices read this.</p></body></html>"#,
        )
        .unwrap();
        zip.finish().unwrap();

        let text = normalize_document_text(&extract_epub_text(&path).unwrap());
        assert!(text.contains("Chapter One"));
        assert!(text.contains("Local voices read this."));
        assert!(!text.contains("Skip"));
    }

    #[test]
    fn txt_reader_document_builds_metadata_and_sections() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        fs::write(&path, "First note.\n\nSecond note.").unwrap();

        let document =
            read_reader_document_blocking(path.to_str().unwrap(), None, None, None).unwrap();

        assert_eq!(document.name, "notes.txt");
        assert!(matches!(document.kind, ReaderDocumentKind::Text));
        assert_eq!(document.word_count, 4);
        assert_eq!(document.sections.len(), 1);
        assert_eq!(document.page_count, 1);
        assert_eq!(document.extraction_engine, "rust-fallback");
        assert_eq!(document.pages[0].blocks.len(), 2);
    }

    #[test]
    fn python_reader_extractor_output_builds_layout_pages() {
        let Some(_) = fixture_reader_python() else {
            return;
        };
        let dir = tempdir().unwrap();
        let document_path = dir.path().join("notes.txt");
        fs::write(&document_path, "unused").unwrap();
        let extractor_path = dir.path().join("reader_extract.py");
        fs::write(
            &extractor_path,
            r#"
import json
print(json.dumps({
  "meta": {"engine": "test-python"},
  "text": "Hello from python.",
  "pages": [{
    "index": 0,
    "width": 100.0,
    "height": 200.0,
    "blocks": [{
      "index": 0,
      "text": "Hello from python.",
      "kind": "content",
      "bbox": {"x0": 1.0, "y0": 2.0, "x1": 3.0, "y1": 4.0}
    }]
  }]
}))
"#,
        )
        .unwrap();

        let document = read_reader_document_blocking(
            document_path.to_str().unwrap(),
            Some(extractor_path.as_path()),
            fixture_reader_python().as_deref().map(Python::Fixture),
            None,
        )
        .unwrap();

        assert_eq!(document.extraction_engine, "test-python");
        assert_eq!(document.page_count, 1);
        assert_eq!(document.pages[0].blocks[0].kind, "content");
        assert_eq!(document.pages[0].blocks[0].bbox.as_ref().unwrap().x0, 1.0);
    }

    #[test]
    fn python_reader_extractor_failure_falls_back_to_rust_text() {
        let Some(_) = fixture_reader_python() else {
            return;
        };
        let dir = tempdir().unwrap();
        let document_path = dir.path().join("notes.txt");
        fs::write(&document_path, "Fallback text.").unwrap();
        let extractor_path = dir.path().join("reader_extract.py");
        fs::write(
            &extractor_path,
            r#"
import sys
print("missing dependency", file=sys.stderr)
raise SystemExit(2)
"#,
        )
        .unwrap();

        let document = read_reader_document_blocking(
            document_path.to_str().unwrap(),
            Some(extractor_path.as_path()),
            fixture_reader_python().as_deref().map(Python::Fixture),
            None,
        )
        .unwrap();

        assert_eq!(document.text, "Fallback text.");
        assert_eq!(document.extraction_engine, "rust-fallback");
        assert_eq!(document.page_count, 1);
    }

    #[test]
    fn reader_helper_timeout_is_fatal_resource_limit() {
        let Some(python) = fixture_reader_python() else {
            return;
        };
        let dir = tempdir().unwrap();
        let script = dir.path().join("slow.py");
        fs::write(&script, "import time\ntime.sleep(1)\nprint('{}')\n").unwrap();
        let mut command = Command::new(python);
        command.arg(&script);

        let err = run_reader_subprocess_capped(
            command,
            Duration::from_millis(30),
            1024,
            &AtomicBool::new(false),
        )
        .unwrap_err();

        assert!(err.is_resource_limit());
        assert!(err.to_string().contains("too long"));
    }

    #[test]
    fn reader_helper_stdout_cap_is_fatal_resource_limit() {
        let Some(python) = fixture_reader_python() else {
            return;
        };
        let dir = tempdir().unwrap();
        let script = dir.path().join("large.py");
        fs::write(&script, "print('x' * 2048)\n").unwrap();
        let mut command = Command::new(python);
        command.arg(&script);

        let err = run_reader_subprocess_capped(
            command,
            Duration::from_secs(5),
            64,
            &AtomicBool::new(false),
        )
        .unwrap_err();

        assert!(err.is_resource_limit());
        assert!(err.to_string().contains("too much data"));
    }

    #[test]
    fn oversized_reader_file_is_rejected_before_extraction() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("huge.txt");
        let file = File::create(&path).unwrap();
        file.set_len(MAX_READER_FILE_BYTES + 1).unwrap();

        let err = read_reader_document_blocking(path.to_str().unwrap(), None, None, None)
            .expect_err("oversized file should be rejected");

        assert!(err.contains("too large"));
    }

    #[test]
    fn pdf_without_selectable_text_still_opens_as_reader_document() {
        let dir = tempdir().unwrap();
        let document_path = dir.path().join("scanned.pdf");
        fs::write(&document_path, b"%PDF-1.4\n").unwrap();

        let mut meta = HashMap::new();
        meta.insert("engine".to_string(), Value::String("pymupdf".to_string()));
        let document = build_reader_document_from_extraction(
            "pdf-empty".to_string(),
            &document_path,
            42,
            None,
            "scanned.pdf".to_string(),
            ReaderDocumentKind::Pdf,
            PythonReaderDocument {
                meta,
                thumbnail: Some(PythonReaderThumbnail {
                    mime_type: "image/png".to_string(),
                    base64: "abc123".to_string(),
                }),
                text: String::new(),
                pages: vec![PythonReaderPage {
                    index: 0,
                    width: Some(612.0),
                    height: Some(792.0),
                    blocks: Vec::new(),
                }],
            },
        )
        .unwrap();

        assert_eq!(document.name, "scanned.pdf");
        assert_eq!(document.extraction_engine, "pymupdf");
        assert!(document.text.contains("could not find selectable text"));
        assert_eq!(
            document.thumbnail_data_url.as_deref(),
            Some("data:image/png;base64,abc123")
        );
    }

    #[test]
    fn reader_cache_persists_document_and_library_entry() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        fs::write(&path, "Cached reader text.").unwrap();
        let repository = std::sync::Arc::new(Repository::new(dir.path().join("reader-data")));
        let ticket = repository.begin(&reader_document_id(&path)).unwrap();
        let document = read_reader_document_blocking(
            path.to_str().unwrap(),
            None,
            None,
            Some((&repository, &ticket)),
        )
        .unwrap();
        assert_eq!(
            repository.cached(&ticket).unwrap().unwrap().document.text,
            "Cached reader text."
        );
        let library = repository.list().unwrap();
        assert_eq!(library.len(), 1);
        assert_eq!(library[0].id, document.id);
        drop(ticket);
        repository.remove(&document.id).unwrap();
        assert!(repository.list().unwrap().is_empty());
        assert!(repository.document(&document.id).unwrap().is_none());
    }

    #[test]
    fn reader_cache_opens_when_original_file_is_missing() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("portable.md");
        fs::write(&path, "Cached after import.").unwrap();
        let repository = std::sync::Arc::new(Repository::new(dir.path().join("reader-data")));
        let ticket = repository.begin(&reader_document_id(&path)).unwrap();

        let document = read_reader_document_blocking(
            path.to_str().unwrap(),
            None,
            None,
            Some((&repository, &ticket)),
        )
        .unwrap();
        fs::remove_file(&path).unwrap();

        let cached = read_reader_document_blocking(
            path.to_str().unwrap(),
            None,
            None,
            Some((&repository, &ticket)),
        )
        .unwrap();

        assert_eq!(cached.id, document.id);
        assert_eq!(cached.text, "Cached after import.");
    }
}

#[cfg(all(test, unix))]
mod helper_tests;

#[cfg(all(test, unix))]
mod encoder_tests;
