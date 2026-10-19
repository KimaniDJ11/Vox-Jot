//! Settings Coach owns only its live views and complete successful exchanges.
//! Request cleanup is scoped; an old response cannot mutate a reopened view.
use crate::cancellation::Cancellation;
use crate::settings;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tauri::AppHandle;
mod catalog;
mod provider;
const MAX_SESSIONS: usize = 16;
const MAX_MESSAGES: usize = 20;
const MAX_HISTORY_BYTES: usize = 32 * 1024;
const MAX_QUESTION_BYTES: usize = 8 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
pub(crate) struct SettingsCoachAction {
    pub label: String,
    pub section_id: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, specta::Type, PartialEq, Eq)]
pub(crate) struct SettingsCoachReply {
    pub answer: String,
    pub actions: Vec<SettingsCoachAction>,
}
#[derive(Serialize)]
struct SettingsCatalogEntry {
    key: String,
    label: String,
    description: String,
    current_value: String,
    category: String,
    setting_section: String,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
struct Message {
    role: &'static str,
    content: String,
}
struct Session {
    window: String,
    messages: VecDeque<Message>,
    active: Option<Arc<Cancellation>>,
}
#[derive(Default)]
struct State {
    sessions: HashMap<String, Session>,
    closed: bool,
    native_active: bool,
}
#[derive(Default)]
pub(crate) struct SettingsCoach {
    state: Arc<Mutex<State>>,
    drained: Arc<Condvar>,
}
impl SettingsCoach {
    pub(crate) fn open(&self, window: &str) -> Result<String, String> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return Err("Settings Coach is shutting down.".into());
        }
        if state.sessions.len() >= MAX_SESSIONS {
            return Err(
                "Too many Settings Coach views are open. Close another view and retry.".into(),
            );
        }
        let id = uuid::Uuid::new_v4().to_string();
        state.sessions.insert(
            id.clone(),
            Session {
                window: window.to_string(),
                messages: VecDeque::new(),
                active: None,
            },
        );
        Ok(id)
    }
    pub(crate) fn close(&self, window: &str, id: &str) {
        let session = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.sessions.get(id).is_some_and(|s| s.window == window) {
                state.sessions.remove(id)
            } else {
                None
            }
        };
        if let Some(token) = session.and_then(|s| s.active) {
            token.cancel();
        }
    }
    pub(crate) fn end_window(&self, window: &str) {
        let sessions = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let ids = state
                .sessions
                .iter()
                .filter(|(_, s)| s.window == window)
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>();
            ids.into_iter()
                .filter_map(|id| state.sessions.remove(&id))
                .collect::<Vec<_>>()
        };
        for token in sessions.into_iter().filter_map(|s| s.active) {
            token.cancel();
        }
    }
    pub(crate) fn shutdown(&self) {
        let sessions = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.closed = true;
            std::mem::take(&mut state.sessions)
        };
        for token in sessions.into_values().filter_map(|s| s.active) {
            token.cancel();
        }
    }
    pub(crate) fn shutdown_and_drain(&self, timeout: Duration) -> Result<(), String> {
        self.shutdown();
        let started = Instant::now();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while state.native_active {
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return Err("Settings Coach's native model is still finishing. Retry Quit after it finishes.".into());
            }
            state = self
                .drained
                .wait_timeout(state, remaining)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        Ok(())
    }

    // Apple inference cannot be forcibly interrupted through its synchronous
    // system bridge. Only its worker releases occupancy, including on panic.
    #[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
    async fn native_answer<F>(
        &self,
        cancellation: Arc<Cancellation>,
        work: F,
    ) -> Result<String, String>
    where
        F: FnOnce() -> Result<String, String> + Send + 'static,
    {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed || cancellation.is_cancelled() {
                return Err("Settings Coach request was cancelled.".into());
            }
            if state.native_active {
                return Err("Apple Intelligence is still answering another Settings Coach question. Please retry when it finishes.".into());
            }
            state.native_active = true;
        }
        struct NativeLease {
            state: Arc<Mutex<State>>,
            drained: Arc<Condvar>,
        }
        impl Drop for NativeLease {
            fn drop(&mut self) {
                self.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .native_active = false;
                self.drained.notify_all();
            }
        }
        let lease = NativeLease {
            state: self.state.clone(),
            drained: self.drained.clone(),
        };
        tokio::task::spawn_blocking(move || {
            let _lease = lease;
            if cancellation.is_cancelled() {
                return Err("Settings Coach request was cancelled.".into());
            }
            let result = work();
            if cancellation.is_cancelled() {
                Err("Settings Coach request was cancelled.".into())
            } else {
                result
            }
        })
        .await
        .map_err(|_| "Settings Coach's native model worker ended. Please retry.")?
    }
    pub(crate) async fn ask(
        &self,
        app: &AppHandle,
        window: &str,
        id: &str,
        question: String,
    ) -> Result<SettingsCoachReply, String> {
        let settings = settings::get_settings(app);
        let catalog = catalog::catalog(&settings);
        self.exchange(window, id, question, &catalog, |messages, cancellation| {
            provider::answer(self, app, settings, messages, cancellation)
        })
        .await
    }
    async fn exchange<F, Fut>(
        &self,
        window: &str,
        id: &str,
        question: String,
        catalog: &[SettingsCatalogEntry],
        answer: F,
    ) -> Result<SettingsCoachReply, String>
    where
        F: FnOnce(Vec<Message>, Arc<Cancellation>) -> Fut,
        Fut: Future<Output = Result<String, String>>,
    {
        let question = question.trim().to_string();
        if question.is_empty() {
            return Err("Enter a question for Settings Coach.".into());
        }
        if question.len() > MAX_QUESTION_BYTES {
            return Err("The question is too long. Shorten it and retry.".into());
        }
        let token = Arc::new(Cancellation::default());
        let history = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let session = state
                .sessions
                .get_mut(id)
                .filter(|s| s.window == window)
                .ok_or("This Settings Coach view has closed. Reopen it to ask another question.")?;
            if session.active.is_some() {
                return Err("Settings Coach is already answering this view's question.".into());
            }
            session.active = Some(token.clone());
            session.messages.clone()
        };
        let mut operation = Exchange {
            state: self.state.clone(),
            id: id.to_string(),
            token,
            complete: false,
        };
        let prompt = format!("You are Vox Jot's settings coach. Help the user find and configure settings. When mentioning a specific setting, wrap the setting section ID in [[SETTING:section_id]] markers. Stay grounded in the catalog below and do not invent settings.\n\nSettings catalog:\n{}", serde_json::to_string(catalog).map_err(|e| e.to_string())?);
        let mut messages = Vec::with_capacity(history.len() + 2);
        messages.push(Message {
            role: "system",
            content: prompt,
        });
        messages.extend(history);
        messages.push(Message {
            role: "user",
            content: question.clone(),
        });
        let raw = tokio::select! {
            biased;
            _ = operation.token.cancelled() => return Err("Settings Coach request was cancelled.".into()),
            result = answer(messages, operation.token.clone()) => result?,
        };
        let reply = parse_reply(&raw, catalog)?;
        operation.commit(question, &reply.answer)?;
        Ok(reply)
    }
}
struct Exchange {
    state: Arc<Mutex<State>>,
    id: String,
    token: Arc<Cancellation>,
    complete: bool,
}
impl Exchange {
    fn commit(&mut self, question: String, answer: &str) -> Result<(), String> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let session = state
            .sessions
            .get_mut(&self.id)
            .ok_or("Settings Coach request was cancelled.")?;
        if self.token.is_cancelled()
            || !session
                .active
                .as_ref()
                .is_some_and(|t| Arc::ptr_eq(t, &self.token))
        {
            return Err("Settings Coach request was cancelled.".into());
        }
        session.messages.push_back(Message {
            role: "user",
            content: question,
        });
        session.messages.push_back(Message {
            role: "assistant",
            content: answer.to_string(),
        });
        while session.messages.len() > MAX_MESSAGES
            || session
                .messages
                .iter()
                .map(|m| m.content.len())
                .sum::<usize>()
                > MAX_HISTORY_BYTES
        {
            session.messages.pop_front();
            session.messages.pop_front();
        }
        session.active = None;
        self.complete = true;
        Ok(())
    }
}
impl Drop for Exchange {
    fn drop(&mut self) {
        if self.complete {
            return;
        }
        self.token.cancel();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(session) = state.sessions.get_mut(&self.id) {
            if session
                .active
                .as_ref()
                .is_some_and(|t| Arc::ptr_eq(t, &self.token))
            {
                session.active = None;
            }
        }
    }
}
fn parse_reply(raw: &str, catalog: &[SettingsCatalogEntry]) -> Result<SettingsCoachReply, String> {
    static MARKER: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\[\[SETTING:([^\]]+)\]\]").expect("constant marker"));
    let mut actions = Vec::new();
    for capture in MARKER.captures_iter(raw) {
        let section = &capture[1];
        if let Some(setting) = catalog
            .iter()
            .find(|setting| setting.setting_section == section)
        {
            if !actions
                .iter()
                .any(|a: &SettingsCoachAction| a.section_id == section)
            {
                actions.push(SettingsCoachAction {
                    label: format!("Open {}", setting.category),
                    section_id: section.to_string(),
                });
            }
        }
    }
    let answer = MARKER.replace_all(raw, "").trim().to_string();
    if answer.is_empty() {
        return Err("Settings Coach returned no answer. Please retry.".into());
    }
    Ok(SettingsCoachReply { answer, actions })
}
#[cfg(test)]
mod tests;
