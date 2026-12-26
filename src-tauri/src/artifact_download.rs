use futures_util::StreamExt;
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use specta::Type;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, Weak,
};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use tokio::fs as tokio_fs;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub const DOWNLOAD_CANCELLED_MESSAGE: &str = "Download cancelled.";

mod verified;
pub(crate) use verified::resolve_publisher_source;
pub(crate) mod archive;
pub(crate) mod hf;

static DOWNLOAD_JOBS: Lazy<Mutex<HashMap<String, JobRegistration>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

pub fn download_job_key(domain: &str, artifact_id: &str) -> String {
    format!("{domain}:{artifact_id}")
}

/// Own a registration until the actual job drains. A duplicate never replaces
/// the current token, and an old guard cannot unregister a newer generation.
pub(crate) struct DownloadJob {
    lifetime: Arc<JobLifetime>,
}

struct JobRegistration {
    flag: Arc<AtomicBool>,
    lifetime: Weak<JobLifetime>,
    accepting_cancel: bool,
    downloading: bool,
}

struct JobLifetime {
    key: String,
    flag: Arc<AtomicBool>,
}

pub(crate) struct DownloadScope {
    flag: Arc<AtomicBool>,
    armed: bool,
}
impl DownloadScope {
    pub(crate) fn new(flag: Option<Arc<AtomicBool>>) -> Self {
        Self {
            flag: flag.unwrap_or_else(|| Arc::new(AtomicBool::new(false))),
            armed: true,
        }
    }
    pub(crate) fn flag(&self) -> Arc<AtomicBool> {
        self.flag.clone()
    }
    pub(crate) fn finish(&mut self) {
        self.armed = false;
    }
}
impl Drop for DownloadScope {
    fn drop(&mut self) {
        if self.armed {
            self.flag.store(true, Ordering::Release);
        }
    }
}

impl DownloadJob {
    pub(crate) fn flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.lifetime.flag)
    }

    /// Seal the outcome only after native work has drained. A cancellation
    /// accepted before this point remains authoritative even after activation;
    /// later requests cannot change the completed operation's result.
    pub(crate) fn close_for_completion(&self) -> bool {
        let mut jobs = DOWNLOAD_JOBS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(job) = jobs
            .get_mut(&self.lifetime.key)
            .filter(|job| Arc::ptr_eq(&job.flag, &self.lifetime.flag))
        {
            job.accepting_cancel = false;
        }
        self.lifetime.flag.load(Ordering::Acquire)
    }
}

impl Drop for DownloadJob {
    fn drop(&mut self) {
        self.lifetime.flag.store(true, Ordering::Release);
    }
}

impl Drop for JobLifetime {
    fn drop(&mut self) {
        let mut jobs = DOWNLOAD_JOBS.lock().unwrap_or_else(|err| err.into_inner());
        if jobs
            .get(&self.key)
            .is_some_and(|job| Arc::ptr_eq(&job.flag, &self.flag))
        {
            jobs.remove(&self.key);
        }
    }
}

pub(crate) fn begin_download_job(domain: &str, artifact_id: &str) -> Result<DownloadJob, String> {
    begin_job(domain, artifact_id, true)
}

pub(crate) fn begin_mutation_job(domain: &str, artifact_id: &str) -> Result<DownloadJob, String> {
    begin_job(domain, artifact_id, false)
}

fn begin_job(domain: &str, artifact_id: &str, downloading: bool) -> Result<DownloadJob, String> {
    let key = download_job_key(domain, artifact_id);
    let flag = Arc::new(AtomicBool::new(false));
    let mut jobs = DOWNLOAD_JOBS.lock().unwrap_or_else(|err| err.into_inner());
    if jobs
        .get(&key)
        .is_some_and(|job| job.lifetime.strong_count() > 0)
    {
        return Err("This download is already running; cancel it or wait for it to finish.".into());
    }
    let lifetime = Arc::new(JobLifetime {
        key: key.clone(),
        flag: flag.clone(),
    });
    jobs.insert(
        key,
        JobRegistration {
            flag,
            lifetime: Arc::downgrade(&lifetime),
            accepting_cancel: downloading,
            downloading,
        },
    );
    Ok(DownloadJob { lifetime })
}

pub fn cancel_download_job(domain: &str, artifact_id: &str) -> bool {
    let key = download_job_key(domain, artifact_id);
    DOWNLOAD_JOBS
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .get(&key)
        .filter(|job| job.lifetime.strong_count() > 0 && job.accepting_cancel)
        .map(|job| {
            job.flag.store(true, Ordering::Relaxed);
            true
        })
        .unwrap_or(false)
}

pub(crate) fn active_download_jobs(domain: &str) -> Vec<String> {
    let prefix = format!("{domain}:");
    let mut ids: Vec<_> = DOWNLOAD_JOBS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(_, job)| job.lifetime.strong_count() > 0 && job.downloading)
        .filter_map(|(key, _)| key.strip_prefix(&prefix).map(str::to_string))
        .collect();
    ids.sort();
    ids
}

/// Observe this exact admitted job during exceptional preparation cleanup.
/// A newer request for the same artifact can never extend the old drain.
pub(crate) fn job_has_live_workers(flag: &Arc<AtomicBool>) -> bool {
    DOWNLOAD_JOBS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .values()
        .any(|job| Arc::ptr_eq(&job.flag, flag) && job.lifetime.strong_count() > 0)
}

/// Retain native admission through queued/running preparation even if its
/// awaiting request is abandoned. The caller's drop signals cancellation; the
/// last actual worker releases registration. No preparation work or new lock is
/// added to capture/inference paths.
pub(crate) struct PreparationLifetime {
    _lifetime: Option<Arc<JobLifetime>>,
}

pub(crate) fn retain_preparation(cancel: Option<&Arc<AtomicBool>>) -> PreparationLifetime {
    PreparationLifetime {
        _lifetime: cancel.and_then(|flag| {
            let jobs = DOWNLOAD_JOBS.lock().unwrap_or_else(|e| e.into_inner());
            jobs.values()
                .find(|job| Arc::ptr_eq(&job.flag, flag))
                .and_then(|job| job.lifetime.upgrade())
        }),
    }
}

pub(super) fn spawn_preparation<T: Send + 'static>(
    cancel: Option<Arc<AtomicBool>>,
    work: impl FnOnce() -> T + Send + 'static,
) -> tokio::task::JoinHandle<T> {
    let lifetime = retain_preparation(cancel.as_ref());
    tokio::task::spawn_blocking(move || {
        let _lifetime = lifetime;
        work()
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ArtifactProgress {
    pub domain: String,
    pub artifact_id: String,
    pub phase: String,
    pub file: Option<String>,
    pub file_index: Option<usize>,
    pub file_count: Option<usize>,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub percentage: f64,
    pub error: Option<String>,
}

pub type ProgressCallback = Arc<dyn Fn(ArtifactProgress) + Send + Sync>;
pub type HfFileFilter = Arc<dyn Fn(&str) -> bool + Send + Sync>;

#[derive(Clone)]
pub(crate) enum HfValidation {
    RequiredFiles(Vec<String>),
    SharedModel(String),
}

impl HfValidation {
    pub(crate) fn check(&self, root: &Path) -> Result<(), String> {
        match self {
            Self::RequiredFiles(files) => {
                for path in files {
                    let path = safe_join(root, path)?;
                    if !path.metadata().is_ok_and(|m| m.is_file() && m.len() > 0) {
                        return Err("The publisher snapshot is missing required installation files; the prior model was preserved.".into());
                    }
                }
                Ok(())
            }
            Self::SharedModel(id) => {
                if crate::shared_model_assets::is_shared_model_asset(id)
                    && !crate::shared_model_assets::shared_model_has_required_files(id, root)
                {
                    return Err(format!("The {id} snapshot is missing required files; the prior model was preserved."));
                }
                Ok(())
            }
        }
    }
}

#[derive(Clone)]
pub struct HfRepoDownloadOptions {
    pub domain: String,
    pub artifact_id: String,
    pub repo_id: String,
    pub final_dir: PathBuf,
    pub token: Option<String>,
    pub(crate) validation: HfValidation,
    pub cancel_flag: Option<Arc<AtomicBool>>,
    pub file_filter: Option<HfFileFilter>,
    pub progress: Option<ProgressCallback>,
}

/// A download credential is bound to the origin that issued it. A verified
/// publisher URL may change hosts; its credential must never follow that change.
#[derive(Clone)]
pub struct DownloadAuthorization {
    origin: String,
    token: String,
}

impl DownloadAuthorization {
    pub(crate) fn for_origin(origin: &str, token: Option<String>) -> Option<Self> {
        let origin = reqwest::Url::parse(origin)
            .ok()?
            .origin()
            .ascii_serialization();
        let token = token?.trim().to_string();
        if token.is_empty() {
            return None;
        }
        Some(Self { origin, token })
    }

    pub(crate) fn hugging_face(token: Option<String>) -> Option<Self> {
        Self::for_origin("https://huggingface.co", token)
    }

    fn applies_to(&self, url: &str) -> bool {
        reqwest::Url::parse(url).is_ok_and(|url| {
            url.origin().ascii_serialization() == self.origin
                && url.username().is_empty()
                && url.password().is_none()
        })
    }
}

#[derive(Clone)]
pub struct FileDownloadOptions {
    pub domain: String,
    pub artifact_id: String,
    pub url: String,
    pub partial_path: PathBuf,
    pub final_path: PathBuf,
    pub expected_sha256: Option<String>,
    pub expected_size: Option<u64>,
    pub authorization: Option<DownloadAuthorization>,
    pub cancel_flag: Option<Arc<AtomicBool>>,
    pub progress: Option<ProgressCallback>,
}

pub fn default_hf_file_filter(path: &str) -> bool {
    !path.starts_with('.')
        && !path.contains("/.cache/")
        && !path.starts_with(".cache/")
        && !path.contains("/.git/")
        && !path.starts_with(".git/")
        && !path
            .split('/')
            .any(|part| part.starts_with("._") || part == "__MACOSX")
}

/// Percent-encode each path segment of a Hugging Face repo-relative path.
///
/// Segments are encoded individually so `/` stays a separator. Anything outside
/// the unreserved set is escaped, since filenames containing `#`, `?`, or `%`
/// would otherwise produce a malformed URL and a failed download.
pub fn encode_hf_path(rel_path: &str) -> String {
    fn encode_segment(segment: &str) -> String {
        let mut encoded = String::with_capacity(segment.len());
        for byte in segment.as_bytes() {
            match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    encoded.push(*byte as char)
                }
                _ => encoded.push_str(&format!("%{byte:02X}")),
            }
        }
        encoded
    }

    rel_path
        .split('/')
        .map(encode_segment)
        .collect::<Vec<_>>()
        .join("/")
}

pub fn emit_artifact_progress(app: &AppHandle, progress: ArtifactProgress) {
    let _ = app.emit("artifact-download-progress", progress);
}

pub fn progress(
    domain: &str,
    artifact_id: &str,
    phase: &str,
    file: Option<&str>,
    file_index: Option<usize>,
    file_count: Option<usize>,
    downloaded_bytes: u64,
    total_bytes: u64,
    error: Option<&str>,
) -> ArtifactProgress {
    let percentage = if total_bytes > 0 {
        ((downloaded_bytes as f64 / total_bytes as f64) * 100.0).clamp(0.0, 100.0)
    } else {
        0.0
    };

    ArtifactProgress {
        domain: domain.to_string(),
        artifact_id: artifact_id.to_string(),
        phase: phase.to_string(),
        file: file.map(str::to_string),
        file_index,
        file_count,
        downloaded_bytes,
        total_bytes,
        percentage,
        error: error.map(str::to_string),
    }
}

fn emit_file(options: &FileDownloadOptions, progress: ArtifactProgress) {
    if let Some(callback) = &options.progress {
        callback(progress);
    }
}

pub fn ensure_download_not_cancelled(cancel_flag: Option<&Arc<AtomicBool>>) -> Result<(), String> {
    if cancel_flag.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(DOWNLOAD_CANCELLED_MESSAGE.to_string());
    }
    Ok(())
}

fn ensure_not_cancelled(cancel_flag: Option<&Arc<AtomicBool>>) -> Result<(), String> {
    ensure_download_not_cancelled(cancel_flag)
}

pub fn is_cancelled_error(error: &str) -> bool {
    error == DOWNLOAD_CANCELLED_MESSAGE
}

/// Legacy download callers pass an atomic flag. Poll only while network IO is
/// pending, off every speech hot path, so cancellation can close a stalled HTTP
/// exchange instead of waiting for its request timeout or another body chunk.
pub(crate) async fn cancellable<T>(
    cancel: Option<&Arc<AtomicBool>>,
    work: impl std::future::Future<Output = T>,
) -> Result<T, String> {
    ensure_download_not_cancelled(cancel)?;
    if cancel.is_none() {
        return Ok(work.await);
    }
    tokio::pin!(work);
    loop {
        tokio::select! {
            biased;
            _ = tokio::time::sleep(Duration::from_millis(25)) => ensure_download_not_cancelled(cancel)?,
            result = &mut work => { ensure_download_not_cancelled(cancel)?; return Ok(result); }
        }
    }
}

async fn local_file_len(path: &Path) -> Result<Option<u64>, String> {
    match tokio_fs::metadata(path).await {
        Ok(metadata) if metadata.is_file() => Ok(Some(metadata.len())),
        Ok(_) => Ok(None),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("Failed to inspect {}: {err}", path.display())),
    }
}

pub(crate) fn safe_join(root: &Path, rel_path: &str) -> Result<PathBuf, String> {
    let path = Path::new(rel_path);
    let mut safe = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => safe.push(part),
            Component::CurDir => {}
            _ => return Err(format!("Unsafe artifact path: {rel_path}")),
        }
    }
    if safe.as_os_str().is_empty() {
        return Err("Artifact path is empty.".to_string());
    }
    Ok(root.join(safe))
}

pub(crate) async fn download_hf_repo(
    options: HfRepoDownloadOptions,
) -> Result<crate::artifact_install::InstallReceipt, String> {
    let source = hf::HfSource::managed(options.token.clone())?;
    let filter = options.file_filter.clone();
    if let Some(emit) = &options.progress {
        emit(progress(
            &options.domain,
            &options.artifact_id,
            "preparing",
            None,
            None,
            None,
            0,
            0,
            None,
        ));
    }
    let files = source
        .files(&options.repo_id, options.cancel_flag.as_ref(), |path| {
            filter.as_ref().is_none_or(|filter| filter(path))
        })
        .await?;
    source
        .install(
            &options.final_dir,
            &options.domain,
            &options.artifact_id,
            files,
            options.cancel_flag,
            options.progress,
            move |root| options.validation.check(root),
        )
        .await
}

pub async fn download_file(options: FileDownloadOptions) -> Result<(), String> {
    ensure_not_cancelled(options.cancel_flag.as_ref())?;
    let client = reqwest::Client::new();
    if let Some(parent) = options.partial_path.parent() {
        tokio_fs::create_dir_all(parent)
            .await
            .map_err(|err| format!("Failed to create {}: {err}", parent.display()))?;
    }

    let mut resume_from = local_file_len(&options.partial_path).await?.unwrap_or(0);
    emit_file(
        &options,
        progress(
            &options.domain,
            &options.artifact_id,
            "downloading",
            None,
            None,
            None,
            resume_from,
            options.expected_size.unwrap_or(0),
            None,
        ),
    );

    if options.expected_size.is_some_and(|size| resume_from > size) {
        tokio_fs::remove_file(&options.partial_path)
            .await
            .map_err(|e| e.to_string())?;
        resume_from = 0;
    }
    let mut response = cancellable(
        options.cancel_flag.as_ref(),
        get_file_with_optional_auth(&client, &options.url, Some(resume_from), &options),
    )
    .await?
    .map_err(|_| format!("Failed to download {}.", options.artifact_id))?;
    let status = response.status();
    if resume_from > 0 && status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
        let _ = tokio_fs::remove_file(&options.partial_path).await;
        resume_from = 0;
        response = cancellable(
            options.cancel_flag.as_ref(),
            get_file_with_optional_auth(&client, &options.url, None, &options),
        )
        .await?
        .map_err(|_| format!("Failed to restart {}.", options.artifact_id))?;
    }
    let status = response.status();
    let is_resuming = resume_from > 0 && status == reqwest::StatusCode::PARTIAL_CONTENT;
    if !status.is_success() {
        return Err(format!(
            "Failed to download {}: HTTP {}",
            options.artifact_id, status
        ));
    }
    if status == reqwest::StatusCode::PARTIAL_CONTENT {
        let valid = response
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("bytes "))
            .and_then(|v| v.split_once('/'))
            .and_then(|(range, total)| {
                range
                    .split_once('-')
                    .map(|(start, end)| (start, end, total))
            })
            .is_some_and(|(start, end, total)| {
                start.parse::<u64>().ok() == Some(resume_from)
                    && end
                        .parse::<u64>()
                        .ok()
                        .zip(total.parse::<u64>().ok())
                        .is_some_and(|(end, total)| {
                            end >= resume_from
                                && end < total
                                && options
                                    .expected_size
                                    .is_none_or(|expected| expected == total)
                        })
            });
        if !valid {
            return Err("The server returned an invalid download resume range; existing installation preserved.".into());
        }
    }
    if resume_from > 0 && !is_resuming {
        let _ = tokio_fs::remove_file(&options.partial_path).await;
        resume_from = 0;
    }

    let response_total = if resume_from > 0 {
        resume_from.saturating_add(response.content_length().unwrap_or(0))
    } else {
        response
            .content_length()
            .or(options.expected_size)
            .unwrap_or(0)
    };
    let mut open_options = tokio_fs::OpenOptions::new();
    open_options.create(true).write(true);
    if is_resuming {
        open_options.append(true);
    } else {
        open_options.truncate(true);
    }
    let mut output = open_options
        .open(&options.partial_path)
        .await
        .map_err(|err| format!("Failed to open {}: {err}", options.partial_path.display()))?;

    let mut downloaded = resume_from;
    let mut stream = response.bytes_stream();
    let throttle = Duration::from_millis(200);
    let mut last_emit = Instant::now();
    while let Some(chunk) = cancellable(options.cancel_flag.as_ref(), stream.next()).await? {
        ensure_not_cancelled(options.cancel_flag.as_ref())?;
        let chunk =
            chunk.map_err(|_| "Download stream was interrupted; retry to resume.".to_string())?;
        output
            .write_all(&chunk)
            .await
            .map_err(|err| format!("Failed to write {}: {err}", options.partial_path.display()))?;
        downloaded = downloaded.saturating_add(chunk.len() as u64);
        if options
            .expected_size
            .is_some_and(|expected| downloaded > expected)
        {
            return Err("Downloaded data exceeds the publisher's file size.".into());
        }
        if last_emit.elapsed() >= throttle {
            emit_file(
                &options,
                progress(
                    &options.domain,
                    &options.artifact_id,
                    "downloading",
                    None,
                    None,
                    None,
                    downloaded,
                    response_total,
                    None,
                ),
            );
            last_emit = Instant::now();
        }
    }
    output
        .flush()
        .await
        .map_err(|err| format!("Failed to flush {}: {err}", options.partial_path.display()))?;

    drop(output);
    if (response_total > 0 && downloaded != response_total)
        || options
            .expected_size
            .is_some_and(|expected| downloaded != expected)
    {
        let _ = tokio_fs::remove_file(&options.partial_path).await;
        return Err(format!(
            "Download incomplete for {}: got {downloaded} bytes, expected {response_total}.",
            options.artifact_id
        ));
    }

    if let Some(expected_sha256) = options.expected_sha256.as_deref() {
        let actual = cancellable(
            options.cancel_flag.as_ref(),
            sha256_file(&options.partial_path),
        )
        .await??;
        if !actual.eq_ignore_ascii_case(expected_sha256.trim()) {
            let _ = tokio_fs::remove_file(&options.partial_path).await;
            return Err(format!(
                "SHA-256 mismatch for {}: expected {}, got {}.",
                options.artifact_id, expected_sha256, actual
            ));
        }
    }

    if let Some(parent) = options.final_path.parent() {
        tokio_fs::create_dir_all(parent)
            .await
            .map_err(|err| format!("Failed to create {}: {err}", parent.display()))?;
    }
    ensure_not_cancelled(options.cancel_flag.as_ref())?;
    tokio_fs::rename(&options.partial_path, &options.final_path)
        .await
        .map_err(|err| {
            format!(
                "Failed to finalize download ({} -> {}): {err}",
                options.partial_path.display(),
                options.final_path.display()
            )
        })?;

    emit_file(
        &options,
        progress(
            &options.domain,
            &options.artifact_id,
            "complete",
            None,
            None,
            None,
            downloaded,
            response_total,
            None,
        ),
    );

    Ok(())
}

async fn get_file_with_optional_auth(
    client: &reqwest::Client,
    url: &str,
    range_start: Option<u64>,
    options: &FileDownloadOptions,
) -> Result<reqwest::Response, String> {
    if let Some(authorization) = options
        .authorization
        .as_ref()
        .filter(|authorization| authorization.applies_to(url))
    {
        let mut request = client.get(url).bearer_auth(&authorization.token);
        if let Some(start) = range_start.filter(|start| *start > 0) {
            request = request.header(reqwest::header::RANGE, format!("bytes={start}-"));
        }
        return request
            .send()
            .await
            .map_err(|err| format!("authenticated request failed: {err}"));
    }

    crate::github_release::get_with_optional_github_auth(client, url, range_start)
        .await
        .map_err(|err| err.to_string())
}

pub(crate) async fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = tokio_fs::File::open(path)
        .await
        .map_err(|err| format!("Failed to open {} for checksum: {err}", path.display()))?;
    let mut hasher = Sha256::new();
    // This buffer lives across read().await. An inline array made every caller's
    // future exceed a megabyte even when no checksum/download was needed.
    // Allocate the bounded buffer only when verification actually runs.
    let mut buffer = vec![0_u8; 1024 * 1024];
    loop {
        let bytes_read = file
            .read(&mut buffer)
            .await
            .map_err(|err| format!("Failed to read {} for checksum: {err}", path.display()))?;
        if bytes_read == 0 {
            break;
        }
        hasher.update(&buffer[..bytes_read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

#[cfg(test)]
mod file_tests;

#[cfg(test)]
mod tests {
    use super::{
        begin_download_job, cancel_download_job, default_hf_file_filter, encode_hf_path, safe_join,
    };
    use std::path::Path;
    use std::sync::atomic::Ordering;

    #[test]
    fn checksum_streams_all_chunks_on_a_small_standard_stack() {
        fn layout<F, R>(_: F) -> usize
        where
            F: FnOnce(&'static Path) -> R,
        {
            std::mem::size_of::<R>()
        }
        // Fail before starting the small worker if an inline buffer regresses.
        let bytes = layout(super::sha256_file);
        assert!(bytes < 16 * 1024, "checksum future grew to {bytes} bytes");
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("multi-chunk.bin");
        let content: Vec<u8> = (0..2 * 1024 * 1024 + 73).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, content).unwrap();
        let worker = std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                runtime.block_on(async {
                    assert_eq!(
                        super::sha256_file(&path).await.unwrap(),
                        "4f1d274e7808483b6c4d7964f3527f657fc92930df3aadb246131654e47fc467"
                    );
                    let empty = directory.path().join("empty.bin");
                    std::fs::write(&empty, []).unwrap();
                    assert_eq!(
                        super::sha256_file(&empty).await.unwrap(),
                        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
                    );
                    assert!(super::sha256_file(&directory.path().join("missing.bin"))
                        .await
                        .unwrap_err()
                        .contains("checksum"));
                });
            })
            .unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn hf_path_encoding_preserves_segments() {
        assert_eq!(
            encode_hf_path("a dir/model file.bin"),
            "a%20dir/model%20file.bin"
        );
    }

    #[test]
    fn hf_path_encoding_escapes_url_delimiters() {
        // `#`, `?`, and `%` would otherwise truncate or corrupt the URL.
        assert_eq!(encode_hf_path("weights#1.bin"), "weights%231.bin");
        assert_eq!(encode_hf_path("q?uery.bin"), "q%3Fuery.bin");
        assert_eq!(encode_hf_path("100%.bin"), "100%25.bin");
        assert_eq!(
            encode_hf_path("dir/sub dir/a+b&c.bin"),
            "dir/sub%20dir/a%2Bb%26c.bin"
        );
    }

    #[test]
    fn hf_path_encoding_leaves_unreserved_characters_alone() {
        assert_eq!(
            encode_hf_path("Model-v1_2.3~final/weights.safetensors"),
            "Model-v1_2.3~final/weights.safetensors"
        );
    }

    #[test]
    fn hf_path_encoding_escapes_non_ascii_as_utf8() {
        assert_eq!(encode_hf_path("modèle.bin"), "mod%C3%A8le.bin");
    }

    #[test]
    fn default_filter_excludes_hidden_and_cache_entries() {
        assert!(!default_hf_file_filter(".gitattributes"));
        assert!(!default_hf_file_filter("foo/.cache/blob"));
        assert!(!default_hf_file_filter(".git/config"));
        assert!(default_hf_file_filter("model.safetensors"));
    }

    #[test]
    fn cancel_download_job_sets_registered_flag() {
        let job = begin_download_job("tts", "org/model").unwrap();
        let flag = job.flag();
        assert!(!flag.load(Ordering::Relaxed));
        assert!(cancel_download_job("tts", "org/model"));
        assert!(flag.load(Ordering::Relaxed));
        drop(job);
    }

    #[test]
    fn safe_join_rejects_traversal() {
        assert!(safe_join(Path::new("/tmp/root"), "../outside").is_err());
        assert!(safe_join(Path::new("/tmp/root"), "/absolute").is_err());
        assert_eq!(
            safe_join(Path::new("/tmp/root"), "nested/model.bin").unwrap(),
            Path::new("/tmp/root").join("nested/model.bin")
        );
    }
}
