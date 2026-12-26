//! Reader archive transactions, independent of recording/inference/history.
//! Construction and request admission do no I/O. Only explicit Reader work
//! opens the database; extraction and provider setup never hold its mutex.
use super::{
    current_time_millis, is_valid_reader_id, ReaderDocument, ReaderDocumentCacheEnvelope,
    ReaderDocumentHandle, ReaderStoredDocument,
};
use arc_swap::{ArcSwap, ArcSwapOption};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, OnceLock, Weak,
};
use std::time::Duration;
use tauri::Manager;
use tokio::sync::{Mutex, Notify};

const MAX_DOCUMENTS: usize = 200;
const DATABASE: &str = "library.sqlite3";
mod cleanup;
mod leases;
pub(crate) use leases::DocumentUse;
use leases::Generation;

#[derive(Default)]
pub(crate) struct ReaderRepositories(OnceLock<Arc<Repository>>);

impl ReaderRepositories {
    pub(crate) fn close(app: &tauri::AppHandle) {
        if let Some(state) = app.try_state::<Self>() {
            if let Some(repository) = state.0.get() {
                drop(repository.begin_shutdown());
            }
        }
    }
    pub(crate) fn shutdown(app: &tauri::AppHandle, timeout: Duration) -> Result<(), String> {
        if let Some(state) = app.try_state::<Self>() {
            if let Some(repository) = state.0.get() {
                return repository.shutdown_and_drain(timeout);
            }
        }
        Ok(())
    }
    pub(crate) fn get(app: &tauri::AppHandle) -> Result<Arc<Repository>, String> {
        let state = app
            .try_state::<Self>()
            .ok_or("The Reader repository is unavailable.")?;
        if let Some(repository) = state.0.get() {
            return Ok(repository.clone());
        }
        let root = crate::storage_paths::reader_data_dir(app).map_err(error)?;
        Ok(state
            .0
            .get_or_init(|| {
                let mut repository = Repository::new(root);
                if let Some(policy) = app.try_state::<Arc<crate::audio_policy::AudioPolicy>>() {
                    repository.policy = Arc::downgrade(&policy);
                }
                Arc::new(repository)
            })
            .clone())
    }
}

#[derive(Default)]
struct State {
    closed: bool,
    connection: Option<Connection>,
    pending: HashMap<String, Weak<AtomicBool>>,
    removing: HashMap<String, Weak<()>>,
    generations: HashMap<String, Vec<Weak<Generation>>>,
    current: HashMap<String, ReaderDocumentHandle>,
}

pub(crate) struct Repository {
    root: PathBuf,
    state: Arc<Mutex<State>>,
    cleanup: Arc<cleanup::Owner>,
    active: ArcSwap<HashMap<String, Arc<Generation>>>,
    policy: Weak<crate::audio_policy::AudioPolicy>,
    removal_drained: Notify,
}

pub(super) struct ReadTicket {
    id: String,
    cancelled: Arc<AtomicBool>,
    _work: Arc<DocumentUse>,
    published: ArcSwapOption<Generation>,
}

impl ReadTicket {
    pub(super) fn cancellation(&self) -> &AtomicBool {
        &self.cancelled
    }
    pub(super) fn handle(&self) -> Result<ReaderDocumentHandle, String> {
        self.check()?;
        let generation = self
            .published
            .load_full()
            .ok_or("The Reader document did not publish a generation.")?;
        if !generation.is_valid() {
            return Err("This Reader document was replaced or removed.".into());
        }
        Ok(generation.handle.clone())
    }
    pub(super) fn check(&self) -> Result<(), String> {
        if self.cancelled.load(Ordering::Acquire) {
            Err("This Reader request was superseded or its document was removed.".into())
        } else {
            Ok(())
        }
    }
}

pub(super) struct Removal {
    repository: Arc<Repository>,
    id: String,
    _claim: Option<Arc<()>>,
    generations: Vec<Arc<Generation>>,
    restore: Option<Arc<Generation>>,
    committed: bool,
}
impl Removal {
    pub(super) async fn complete(self, timeout: Duration) -> Result<(), String> {
        tokio::time::timeout(timeout, self.wait_drained()).await
            .map_err(|_| "The document was not removed because Reader work is still stopping. Retry after it finishes.".to_string())?;
        tokio::task::spawn_blocking(move || self.finish())
            .await
            .map_err(|error| format!("Reader removal worker failed: {error}"))?
    }
    pub(super) async fn wait_drained(&self) {
        for generation in &self.generations {
            generation.wait_drained().await;
        }
    }
    pub(super) fn finish(mut self) -> Result<(), String> {
        if self.generations.iter().any(|g| !g.is_drained()) {
            return Err("Reader work is still draining. Removal has not committed.".into());
        }
        let result = self.repository.finish_remove(&self.id);
        self.committed = result.is_ok();
        if !self.committed {
            if let Some(previous) = self.restore.take() {
                // Audio is disposable, but a failed database commit must leave
                // this still-stored book runnable without per-unit repair I/O.
                self.repository.restore_after_error(&previous);
            }
        }
        result
    }
}

impl Drop for Removal {
    fn drop(&mut self) {
        if !self.committed {
            if let Some(generation) = &self.restore {
                generation.restore();
            }
        }
        drop(self._claim.take());
        self.repository.removal_drained.notify_waiters();
        self.repository.cleanup.request();
    }
}

fn error(error: impl std::fmt::Display) -> String {
    format!("Reader library: {error}")
}

impl Repository {
    pub(super) fn new(root: PathBuf) -> Self {
        let state = Arc::new(Mutex::new(State::default()));
        let cleanup = cleanup::Owner::new(root.clone(), Arc::downgrade(&state));
        Self {
            root,
            state,
            cleanup,
            active: ArcSwap::from_pointee(HashMap::new()),
            policy: Weak::new(),
            removal_drained: Notify::new(),
        }
    }

    fn begin_shutdown(&self) -> Vec<Arc<Generation>> {
        let mut state = self.state.blocking_lock();
        state.closed = true;
        self.cleanup.close();
        let generations: Vec<_> = state
            .generations
            .values()
            .flatten()
            .filter_map(Weak::upgrade)
            .collect();
        for generation in &generations {
            generation.close();
        }
        self.active.store(Arc::new(HashMap::new()));
        state.current.clear();
        generations
    }

    pub(super) fn shutdown_and_drain(&self, timeout: Duration) -> Result<(), String> {
        let generations = self.begin_shutdown();
        tauri::async_runtime::block_on(async {
            tokio::time::timeout(timeout, async {
                for generation in generations {
                    generation.wait_drained().await;
                }
                loop {
                    let notified = self.removal_drained.notified();
                    tokio::pin!(notified);
                    notified.as_mut().enable();
                    if self
                        .state
                        .lock()
                        .await
                        .removing
                        .values()
                        .all(|claim| claim.strong_count() == 0)
                    {
                        break;
                    }
                    notified.await;
                }
                self.cleanup.wait_stopped().await;
            })
            .await
            .map_err(|_| {
                "Reader work is still draining. Retry shutdown after it finishes.".to_string()
            })
        })
    }

    fn track_generation(state: &mut State, generation: &Arc<Generation>) {
        state.generations.retain(|_, values| {
            values.retain(|value| value.strong_count() > 0);
            !values.is_empty()
        });
        state
            .generations
            .entry(generation.id.clone())
            .or_default()
            .push(Arc::downgrade(generation));
    }

    fn activate(&self, ticket: &ReadTicket, generation: String) -> Result<(), String> {
        ticket.check()?;
        uuid::Uuid::parse_str(&generation)
            .map_err(|_| "The Reader document generation is invalid.")?;
        let existing = self
            .active
            .load_full()
            .get(&generation)
            .cloned()
            .filter(|current| {
                current.id == ticket.id
                    && current.is_valid()
                    && current.cache.as_ref().is_ok_and(|path| path.is_dir())
            });
        let candidate = existing.unwrap_or_else(|| {
            let cache = leases::prepare_cache(&self.root, &ticket.id, &generation);
            Generation::new(ticket.id.clone(), generation, cache, self.policy.clone())
        });
        let mut state = self.state.blocking_lock();
        ticket.check()?;
        let previous = self.active.load_full();
        let current = previous
            .get(&candidate.handle)
            .filter(|g| g.id == ticket.id && g.is_valid() && g.cache.is_ok())
            .cloned()
            .unwrap_or(candidate);
        if previous
            .get(&current.handle)
            .is_none_or(|old| !Arc::ptr_eq(old, &current))
        {
            let mut next = (*previous).clone();
            if let Some(handle) = state
                .current
                .insert(ticket.id.clone(), current.handle.clone())
            {
                if let Some(old) = next.remove(&handle) {
                    old.retire();
                    self.cleanup.request();
                }
            }
            next.insert(current.handle.clone(), current.clone());
            Self::track_generation(&mut state, &current);
            self.active.store(Arc::new(next));
        }
        ticket.published.store(Some(current));
        Ok(())
    }

    fn resolve(&self, handle: &ReaderDocumentHandle) -> Result<Arc<Generation>, String> {
        if uuid::Uuid::parse_str(handle).is_err() {
            return Err("Invalid Reader document handle.".into());
        }
        self.active
            .load()
            .get(handle)
            .filter(|g| g.is_valid())
            .cloned()
            .ok_or_else(|| {
                "This Reader document is not open, was replaced or was removed. Open it again."
                    .into()
            })
    }

    pub(crate) fn use_document(
        &self,
        handle: &ReaderDocumentHandle,
        cancelled: Arc<AtomicBool>,
    ) -> Result<Arc<DocumentUse>, String> {
        self.resolve(handle)?.acquire(cancelled)
    }

    pub(crate) fn use_audio(
        &self,
        handle: &ReaderDocumentHandle,
        cancelled: Arc<AtomicBool>,
    ) -> Result<Arc<DocumentUse>, String> {
        let generation = self.resolve(handle)?;
        generation.cache.as_ref().map_err(Clone::clone)?;
        generation.acquire(cancelled)
    }

    pub(crate) fn check_audio(&self, handle: &ReaderDocumentHandle) -> Result<(), String> {
        self.resolve(handle)?
            .cache
            .as_ref()
            .map(|_| ())
            .map_err(Clone::clone)
    }

    fn restore_after_error(&self, previous: &Arc<Generation>) {
        if self.state.blocking_lock().closed {
            return;
        }
        let cache = leases::prepare_cache(&self.root, &previous.id, &previous.handle);
        let replacement = Generation::new(
            previous.id.clone(),
            previous.handle.clone(),
            cache,
            self.policy.clone(),
        );
        let mut state = self.state.blocking_lock();
        let current = self.active.load_full();
        if current
            .get(&previous.handle)
            .is_some_and(|g| Arc::ptr_eq(g, previous))
        {
            let mut next = (*current).clone();
            next.insert(previous.handle.clone(), replacement.clone());
            Self::track_generation(&mut state, &replacement);
            self.active.store(Arc::new(next));
        }
    }

    // Admission precedes executor submission. Contention yields this Reader
    // control task instead of blocking a shared async worker on database I/O.
    #[cfg(test)]
    pub(super) async fn admit_read(&self, id: &str) -> Result<ReadTicket, String> {
        self.admit_read_with_flag(id, Arc::new(AtomicBool::new(false)))
            .await
    }

    pub(super) async fn admit_read_with_flag(
        &self,
        id: &str,
        cancelled: Arc<AtomicBool>,
    ) -> Result<ReadTicket, String> {
        let mut state = self.state.lock().await;
        self.begin_locked(&mut state, id, cancelled)
    }

    #[cfg(test)]
    pub(super) fn begin(&self, id: &str) -> Result<ReadTicket, String> {
        let mut state = self.state.blocking_lock();
        self.begin_locked(&mut state, id, Arc::new(AtomicBool::new(false)))
    }

    fn begin_locked(
        &self,
        state: &mut State,
        id: &str,
        cancelled: Arc<AtomicBool>,
    ) -> Result<ReadTicket, String> {
        if cancelled.load(Ordering::Acquire) {
            return Err("This Reader request was cancelled or replaced.".into());
        }
        if state.closed {
            return Err("Reader is shutting down.".into());
        }
        if !is_valid_reader_id(id) {
            return Err("Invalid Reader document id.".into());
        }
        if state
            .removing
            .get(id)
            .is_some_and(|claim| claim.strong_count() > 0)
        {
            return Err(
                "This Reader document is being removed. Retry when removal finishes.".into(),
            );
        }
        state.removing.retain(|_, claim| claim.strong_count() > 0);
        state
            .pending
            .retain(|_, request| request.strong_count() > 0);
        if let Some(old) = state
            .pending
            .insert(id.into(), Arc::downgrade(&cancelled))
            .and_then(|old| old.upgrade())
        {
            old.store(true, Ordering::Release);
        }
        let generation = Generation::new(
            id.into(),
            uuid::Uuid::new_v4().to_string(),
            Err("An opening request has no audio cache.".into()),
            self.policy.clone(),
        );
        let work = generation.acquire(cancelled.clone())?;
        Self::track_generation(state, &generation);
        Ok(ReadTicket {
            id: id.into(),
            cancelled,
            _work: work,
            published: ArcSwapOption::empty(),
        })
    }

    fn connection<'a>(&self, state: &'a mut State) -> Result<&'a mut Connection, String> {
        if state.connection.is_none() {
            fs::create_dir_all(&self.root).map_err(error)?;
            let path = self.root.join(DATABASE);
            if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
                return Err("The Reader database cannot be a symbolic link.".into());
            }
            let mut connection = Connection::open(path).map_err(error)?;
            connection
                .pragma_update(None, "journal_mode", "WAL")
                .map_err(error)?;
            connection
                .pragma_update(None, "synchronous", "FULL")
                .map_err(error)?;
            let version: u32 = connection
                .pragma_query_value(None, "user_version", |row| row.get(0))
                .map_err(error)?;
            match version {
                0 => self.bootstrap(&mut connection)?,
                1 => Self::upgrade_generations(&mut connection)?,
                2 => {}
                _ => return Err("The Reader database version is unsupported.".into()),
            }
            state.connection = Some(connection);
            self.cleanup.request();
        }
        Ok(state.connection.as_mut().expect("initialized connection"))
    }

    /// One transactional schema bootstrap preserves the existing native archive.
    /// After commit no normal read consults the retired JSON library or cache.
    fn bootstrap(&self, connection: &mut Connection) -> Result<(), String> {
        #[derive(Deserialize, Default)]
        #[serde(deny_unknown_fields)]
        struct NativeArchive {
            documents: Vec<ReaderStoredDocument>,
        }
        let archive: NativeArchive = match fs::read(self.root.join("library.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(error)?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => NativeArchive::default(),
            Err(err) => return Err(error(err)),
        };
        let tx = connection.transaction().map_err(error)?;
        tx.execute_batch("CREATE TABLE reader_documents (id TEXT PRIMARY KEY, metadata BLOB NOT NULL, document BLOB, sequence INTEGER NOT NULL, generation TEXT NOT NULL); CREATE INDEX reader_recent ON reader_documents(sequence DESC);").map_err(error)?;
        for (index, metadata) in archive
            .documents
            .iter()
            .take(MAX_DOCUMENTS)
            .rev()
            .enumerate()
        {
            if !is_valid_reader_id(&metadata.id) {
                return Err("The native Reader index contains an invalid document id.".into());
            }
            let cache = fs::read(
                self.root
                    .join("documents")
                    .join(format!("{}.json", metadata.id)),
            )
            .ok()
            .and_then(|bytes| serde_json::from_slice::<ReaderDocumentCacheEnvelope>(&bytes).ok())
            .filter(|cache| cache.document.id == metadata.id && cache.source_path == metadata.path);
            // A missing/damaged extraction cache can be recreated from the
            // original source. Preserve its metadata row; never empty the index.
            let payload = cache
                .as_ref()
                .map(serde_json::to_vec)
                .transpose()
                .map_err(error)?;
            tx.execute(
                "INSERT INTO reader_documents VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    metadata.id,
                    serde_json::to_vec(metadata).map_err(error)?,
                    payload,
                    index as i64 + 1,
                    uuid::Uuid::new_v4().to_string()
                ],
            )
            .map_err(error)?;
        }
        tx.pragma_update(None, "user_version", 2).map_err(error)?;
        tx.commit().map_err(error)
    }

    fn upgrade_generations(connection: &mut Connection) -> Result<(), String> {
        let tx = connection.transaction().map_err(error)?;
        tx.execute_batch(
            "ALTER TABLE reader_documents ADD COLUMN generation TEXT NOT NULL DEFAULT '';",
        )
        .map_err(error)?;
        let ids: Vec<String> = {
            let mut query = tx
                .prepare("SELECT id FROM reader_documents")
                .map_err(error)?;
            let rows = query
                .query_map([], |row| row.get(0))
                .map_err(error)?
                .collect::<Result<_, _>>()
                .map_err(error)?;
            rows
        };
        for id in ids {
            tx.execute(
                "UPDATE reader_documents SET generation=?1 WHERE id=?2",
                params![uuid::Uuid::new_v4().to_string(), id],
            )
            .map_err(error)?;
        }
        tx.pragma_update(None, "user_version", 2).map_err(error)?;
        tx.commit().map_err(error)
    }

    pub(super) fn list(&self) -> Result<Vec<ReaderStoredDocument>, String> {
        let bytes: Vec<Vec<u8>> = {
            let mut state = self.state.blocking_lock();
            let connection = self.connection(&mut state)?;
            let mut query = connection
                .prepare("SELECT metadata FROM reader_documents ORDER BY sequence DESC")
                .map_err(error)?;
            let rows = query
                .query_map([], |row| row.get::<_, Vec<u8>>(0))
                .map_err(error)?;
            rows.collect::<Result<_, _>>().map_err(error)?
        };
        let documents = bytes
            .into_iter()
            .map(|row| serde_json::from_slice(&row).map_err(error))
            .collect::<Result<Vec<_>, _>>()?;
        self.cleanup.request();
        Ok(documents)
    }

    fn payload(connection: &Connection, id: &str) -> Result<Option<(Vec<u8>, String)>, String> {
        connection
            .query_row(
                "SELECT document,generation FROM reader_documents WHERE id=?1",
                [id],
                |row| {
                    let data: Option<Vec<u8>> = row.get(0)?;
                    let generation: String = row.get(1)?;
                    Ok(data.map(|data| (data, generation)))
                },
            )
            .optional()
            .map_err(error)
            .map(Option::flatten)
    }

    #[cfg(test)]
    pub(super) fn document(&self, id: &str) -> Result<Option<ReaderDocumentCacheEnvelope>, String> {
        if !is_valid_reader_id(id) {
            return Err("Invalid Reader document id.".into());
        }
        let bytes = {
            let mut state = self.state.blocking_lock();
            if state
                .removing
                .get(id)
                .is_some_and(|claim| claim.strong_count() > 0)
            {
                return Err(
                    "This Reader document is being removed. Retry when removal finishes.".into(),
                );
            }
            Self::payload(self.connection(&mut state)?, id)?
        };
        bytes
            .map(|(bytes, _)| serde_json::from_slice(&bytes).map_err(error))
            .transpose()
    }

    pub(super) fn document_for(
        &self,
        claim: &DocumentUse,
    ) -> Result<ReaderDocumentCacheEnvelope, String> {
        claim.check()?;
        let bytes = {
            let mut state = self.state.blocking_lock();
            Self::payload(self.connection(&mut state)?, claim.document_id())?
                .filter(|(_, generation)| generation == claim.handle())
                .ok_or("This Reader document was replaced or removed.")?
                .0
        };
        claim.check()?;
        serde_json::from_slice(&bytes).map_err(error)
    }

    pub(super) fn cached(
        &self,
        ticket: &ReadTicket,
    ) -> Result<Option<ReaderDocumentCacheEnvelope>, String> {
        let bytes = {
            let mut state = self.state.blocking_lock();
            ticket.check()?;
            Self::payload(self.connection(&mut state)?, &ticket.id)?
        };
        // Decode large extraction payloads outside the transaction mutex.
        let document = bytes
            .map(|(bytes, generation)| {
                let document = serde_json::from_slice(&bytes).map_err(error)?;
                self.activate(ticket, generation)?;
                Ok::<_, String>(document)
            })
            .transpose()?;
        ticket.check()?;
        Ok(document)
    }

    pub(super) fn save(
        &self,
        ticket: &ReadTicket,
        document: &ReaderDocument,
    ) -> Result<(), String> {
        ticket.check()?;
        if document.id != ticket.id {
            return Err("The Reader request changed its document.".into());
        }
        let now = current_time_millis();
        let payload = serde_json::to_vec(&ReaderDocumentCacheEnvelope {
            source_path: document.path.clone(),
            source_size: document.size_bytes,
            source_modified_ms: document.source_modified_ms,
            cached_at_ms: now,
            document: document.clone(),
        })
        .map_err(error)?;
        let mut state = self.state.blocking_lock();
        ticket.check()?;
        let removing: HashSet<_> = state
            .removing
            .iter()
            .filter(|(_, claim)| claim.strong_count() > 0)
            .map(|(id, _)| id.clone())
            .collect();
        let connection = self.connection(&mut state)?;
        let tx = connection.transaction().map_err(error)?;
        let prior = Self::metadata(&tx, &document.id)?;
        let metadata = ReaderStoredDocument {
            id: document.id.clone(),
            path: document.path.clone(),
            name: document.name.clone(),
            kind: document.kind.clone(),
            size_bytes: document.size_bytes,
            source_modified_ms: document.source_modified_ms,
            word_count: document.word_count,
            page_count: document.page_count,
            section_count: document.sections.len(),
            extraction_engine: document.extraction_engine.clone(),
            thumbnail_data_url: document.thumbnail_data_url.clone(),
            imported_at_ms: prior.map_or(now, |p| p.imported_at_ms),
            updated_at_ms: now,
        };
        let sequence = Self::next_sequence(&tx)?;
        let generation = uuid::Uuid::new_v4().to_string();
        tx.execute("INSERT INTO reader_documents VALUES (?1,?2,?3,?4,?5) ON CONFLICT(id) DO UPDATE SET metadata=excluded.metadata,document=excluded.document,sequence=excluded.sequence,generation=excluded.generation", params![document.id,serde_json::to_vec(&metadata).map_err(error)?,payload,sequence,generation]).map_err(error)?;
        let retired: Vec<String> = {
            let mut query = tx
                .prepare("SELECT id FROM reader_documents ORDER BY sequence ASC")
                .map_err(error)?;
            let rows: Vec<String> = query
                .query_map([], |row| row.get(0))
                .map_err(error)?
                .collect::<Result<_, _>>()
                .map_err(error)?;
            let excess = rows.len().saturating_sub(MAX_DOCUMENTS);
            let retired: Vec<_> = rows
                .into_iter()
                .filter(|id| id != &document.id && !removing.contains(id))
                .take(excess)
                .collect();
            if retired.len() < excess {
                return Err(
                    "Reader removals are in progress. Retry this import after they finish.".into(),
                );
            }
            retired
        };
        for id in &retired {
            tx.execute("DELETE FROM reader_documents WHERE id=?1", [id])
                .map_err(error)?;
        }
        tx.commit().map_err(error)?;
        for id in retired {
            Self::cancel(&mut state, &id);
            self.retire(&mut state, &id);
        }
        self.retire_content(&mut state, &document.id);
        drop(state);
        self.activate(ticket, generation)
    }

    fn metadata(connection: &Connection, id: &str) -> Result<Option<ReaderStoredDocument>, String> {
        let bytes = connection
            .query_row(
                "SELECT metadata FROM reader_documents WHERE id=?1",
                [id],
                |row| row.get::<_, Vec<u8>>(0),
            )
            .optional()
            .map_err(error)?;
        bytes
            .map(|bytes| serde_json::from_slice(&bytes).map_err(error))
            .transpose()
    }

    fn next_sequence(connection: &Connection) -> Result<i64, String> {
        let current: i64 = connection
            .query_row(
                "SELECT COALESCE(MAX(sequence),0) FROM reader_documents",
                [],
                |row| row.get(0),
            )
            .map_err(error)?;
        current
            .checked_add(1)
            .ok_or_else(|| "Reader library sequence is exhausted.".into())
    }

    pub(super) fn touch(&self, ticket: &ReadTicket) -> Result<(), String> {
        let mut state = self.state.blocking_lock();
        ticket.check()?;
        let connection = self.connection(&mut state)?;
        let tx = connection.transaction().map_err(error)?;
        let mut metadata = Self::metadata(&tx, &ticket.id)?
            .ok_or("This document is no longer in the Reader library.")?;
        metadata.updated_at_ms = current_time_millis();
        tx.execute(
            "UPDATE reader_documents SET metadata=?1,sequence=?2 WHERE id=?3",
            params![
                serde_json::to_vec(&metadata).map_err(error)?,
                Self::next_sequence(&tx)?,
                ticket.id
            ],
        )
        .map_err(error)?;
        tx.commit().map_err(error)
    }

    fn cancel(state: &mut State, id: &str) {
        if let Some(request) = state.pending.remove(id).and_then(|w| w.upgrade()) {
            request.store(true, Ordering::Release);
        }
    }

    fn retire(&self, state: &mut State, id: &str) {
        if let Some(generations) = state.generations.get(id) {
            for generation in generations.iter().filter_map(Weak::upgrade) {
                generation.retire();
            }
        }
        self.retire_content(state, id);
    }

    fn retire_content(&self, state: &mut State, id: &str) {
        let previous = self.active.load_full();
        let mut next = (*previous).clone();
        if let Some(handle) = state.current.remove(id) {
            if let Some(generation) = next.remove(&handle) {
                generation.retire();
            }
        }
        self.active.store(Arc::new(next));
        // Persisted but unopened books have no active handle. Their retirement
        // must still wake cleanup without depending on a mounted library UI.
        self.cleanup.request();
    }

    pub(super) async fn admit_removal(self: &Arc<Self>, id: &str) -> Result<Removal, String> {
        let mut state = self.state.lock().await;
        self.removal_locked(&mut state, id)
    }

    #[cfg(test)]
    fn claim_removal(self: &Arc<Self>, id: &str) -> Result<Removal, String> {
        let mut state = self.state.blocking_lock();
        self.removal_locked(&mut state, id)
    }

    fn removal_locked(self: &Arc<Self>, state: &mut State, id: &str) -> Result<Removal, String> {
        if state.closed {
            return Err("Reader is shutting down.".into());
        }
        if !is_valid_reader_id(id) {
            return Err("Invalid Reader document id.".into());
        }
        state.removing.retain(|_, claim| claim.strong_count() > 0);
        if state.removing.contains_key(id) {
            return Err("This Reader document is already being removed.".into());
        }
        Self::cancel(state, id);
        let restore = state
            .current
            .get(id)
            .and_then(|handle| self.active.load_full().get(handle).cloned());
        let generations: Vec<_> = state
            .generations
            .get(id)
            .into_iter()
            .flatten()
            .filter_map(Weak::upgrade)
            .collect();
        for generation in &generations {
            generation.retire();
        }
        let claim = Arc::new(());
        state.removing.insert(id.into(), Arc::downgrade(&claim));
        Ok(Removal {
            repository: self.clone(),
            id: id.into(),
            _claim: Some(claim),
            generations,
            restore,
            committed: false,
        })
    }

    #[cfg(test)]
    pub(super) fn remove(self: &Arc<Self>, id: &str) -> Result<(), String> {
        self.claim_removal(id)?.finish()
    }

    fn finish_remove(&self, id: &str) -> Result<(), String> {
        {
            let mut state = self.state.blocking_lock();
            self.connection(&mut state)?;
        }
        // Potentially slow audio cleanup owns only this document. Other
        // library reads/imports never wait for its filesystem work.
        self.cleanup.remove_document_audio(id)?;
        let mut state = self.state.blocking_lock();
        let tx = self.connection(&mut state)?.transaction().map_err(error)?;
        tx.execute("DELETE FROM reader_documents WHERE id=?1", [id])
            .map_err(error)?;
        tx.commit().map_err(error)?;
        self.retire(&mut state, id);
        Ok(())
    }
}

impl Drop for Repository {
    fn drop(&mut self) {
        self.cleanup.close();
    }
}

#[cfg(test)]
mod tests;
