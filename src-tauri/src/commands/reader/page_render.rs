//! Window/visit/page-owned rendering. Dropped waiters cancel actual work, while
//! the blocking worker retains its document and runtime until process reap.
use super::*;

async fn run_owned<T: Send + 'static>(
    flag: Arc<AtomicBool>,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    check_reader_setup(&flag)?;
    let _interest = ReadCancellation(flag.clone());
    tokio::task::spawn_blocking(move || {
        check_reader_setup(&flag)?;
        // Captured document/runtime resources belong to this actual worker.
        let result = work();
        check_reader_setup(&flag)?;
        result
    })
    .await
    .map_err(|err| format!("Reader page render task failed: {err}"))?
}

pub(super) async fn for_visit(
    app: AppHandle,
    window: &str,
    work: ReaderWorkIntent,
    document: ReaderDocumentHandle,
    page_index: u32,
    scale: Option<f32>,
) -> Result<ReaderRenderedPage, String> {
    let repository = ReaderRepositories::get(&app)?;
    let flag = Arc::new(AtomicBool::new(false));
    let claim = ReaderVisits::get(&app).admit(
        &repository,
        window,
        &work,
        ReaderWorkKind::Page(page_index),
        &document,
        flag.clone(),
    )?;
    run_owned(flag, move || {
        claim.check()?;
        let envelope = repository.document_for(&claim)?;
        if !matches!(envelope.document.kind, ReaderDocumentKind::Pdf) {
            return Err("Page view is only available for PDF documents.".into());
        }
        if page_index as usize >= envelope.document.page_count {
            return Err("This page is outside the Reader document.".into());
        }
        let source_path = matching_source(&envelope)?;
        let python =
            ReaderRuntimes::ensure(&app, ReaderRuntimeProfile::Extract, claim.cancelled.clone())?;
        let script = resolve_reader_script(&app, "reader_page.py")?;
        let mut page = render_reader_page_blocking(
            Python::Prepared(&python),
            &script,
            &source_path,
            page_index,
            scale.unwrap_or(2.0),
            &claim.cancelled,
        )?;
        claim.check()?;
        matching_source(&envelope)?;
        if page.words.is_empty() {
            page.words = words_from_cached_layout_page(
                &envelope.document,
                page_index as usize,
                page.width,
                page.height,
            );
        }
        Ok(page)
    })
    .await
}

// Use the repository's existing source-version contract. The original file
// remains required; this does not claim to archive or cryptographically pin it.
fn matching_source(envelope: &ReaderDocumentCacheEnvelope) -> Result<PathBuf, String> {
    let path = PathBuf::from(&envelope.source_path);
    let metadata = fs::metadata(&path)
        .ok()
        .filter(|m| m.is_file())
        .ok_or("The original file is no longer available, so its pages can't be rendered.")?;
    if metadata.len() != envelope.source_size
        || metadata.modified().ok().and_then(system_time_millis) != envelope.source_modified_ms
    {
        return Err("The original document changed. Reopen it to render its current pages.".into());
    }
    Ok(path)
}

#[cfg(test)]
mod tests;
