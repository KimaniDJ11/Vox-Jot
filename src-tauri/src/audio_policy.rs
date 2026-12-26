//! One admission owner for dictation and audible playback. State changes never
//! take a blocking lock, emit a UI event, or wait for a player to drain.
use arc_swap::ArcSwap;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex, Weak,
};
use tauri::{Emitter, Manager};
use tokio::sync::{mpsc, watch};

#[derive(Clone, Debug, Serialize, Type, PartialEq, Eq)]
pub struct AudioPolicySnapshot {
    pub revision: u64,
    pub interruption_epoch: u64,
    pub recording: bool,
    pub active_session_id: Option<u64>,
    pub closed: bool,
}

#[derive(Serialize, Type)]
pub struct WebPlaybackSession {
    pub session_id: u64,
    pub policy: AudioPolicySnapshot,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct WebPlaybackIntent {
    pub window_epoch: u64,
    pub request_sequence: u64,
    pub interruption_epoch: u64,
}

#[derive(Serialize, Type)]
pub struct WebAudioPolicy {
    pub policy: AudioPolicySnapshot,
    pub window_epoch: u64,
    pub request_sequence: u64,
}

#[derive(Clone, Default)]
struct WindowRequests {
    epoch: u64,
    sequence: u64,
}

#[derive(Debug)]
struct WebOwner {
    window: String,
    epoch: u64,
    sequence: u64,
}

#[derive(Debug)]
struct Playback {
    id: u64,
    owner: Option<WebOwner>,
    cancelled: Arc<AtomicBool>,
}

#[derive(Default, Clone)]
struct State {
    revision: u64,
    interruption_epoch: u64,
    windows: Arc<HashMap<String, WindowRequests>>,
    recordings: Vec<u64>,
    active: Option<Arc<Playback>>,
    closed: bool,
}

pub struct AudioPolicy {
    state: ArcSwap<State>,
    native_output: Mutex<()>,
    next_id: AtomicU64,
    changed: mpsc::Sender<()>,
    cancellation_updates: watch::Sender<()>,
    // Taken once during app setup. Recording/playback transitions never touch
    // this startup-only mutex; a capacity-one nonblocking send coalesces updates.
    observer: Mutex<Option<mpsc::Receiver<()>>>,
}

impl Default for AudioPolicy {
    fn default() -> Self {
        let (changed, observer) = mpsc::channel(1);
        let (cancellation_updates, _) = watch::channel(());
        Self {
            state: ArcSwap::from_pointee(State::default()),
            native_output: Mutex::new(()),
            next_id: AtomicU64::new(1),
            changed,
            cancellation_updates,
            observer: Mutex::new(Some(observer)),
        }
    }
}

impl AudioPolicy {
    /// Queued jobs subscribe; only the background observer publishes. Recording
    /// never takes a watch/Notify lock or waits for an async request to drain.
    pub(crate) fn cancellation_updates(&self) -> watch::Receiver<()> {
        self.cancellation_updates.subscribe()
    }

    pub(crate) fn request_observation(&self) {
        let _ = self.changed.try_send(());
    }

    /// Resource retirement can cancel a web flag after its native render has
    /// completed. Advance the canonical playback state as well as the flag so
    /// the already-playing web media receives a new revision and stops.
    pub(crate) fn cancel_flags(&self, flags: &[Arc<AtomicBool>]) {
        for flag in flags {
            flag.store(true, Ordering::Release);
        }
        self.end_matching(|playback| {
            flags
                .iter()
                .any(|flag| Arc::ptr_eq(flag, &playback.cancelled))
        });
        self.request_observation();
    }

    pub(crate) fn publish_cancellations(&self) {
        self.cancellation_updates.send_replace(());
    }

    /// Only native audio workers enter this gate, immediately before playback.
    /// Recording/admission/status never wait for device or decoder drain.
    pub fn native_output(&self) -> std::sync::MutexGuard<'_, ()> {
        self.native_output
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn id(&self) -> u64 {
        // IDs never reset when a player finishes; stale cleanup cannot release
        // a replacement. A process cannot practically exhaust the JS safe range.
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    fn replace(&self, current: &Arc<State>, mut next: State) -> bool {
        next.revision = current.revision + 1;
        let cancel_previous = current
            .active
            .as_ref()
            .filter(|old| next.active.as_ref().is_none_or(|next| next.id != old.id));
        let previous = self.state.compare_and_swap(current, Arc::new(next));
        if !Arc::ptr_eq(current, &previous) {
            return false;
        }
        if let Some(old) = cancel_previous {
            old.cancelled.store(true, Ordering::Release);
        }
        let _ = self.changed.try_send(());
        true
    }

    pub fn snapshot(&self) -> AudioPolicySnapshot {
        Self::snapshot_state(&self.state.load())
    }

    fn snapshot_state(state: &State) -> AudioPolicySnapshot {
        AudioPolicySnapshot {
            revision: state.revision,
            interruption_epoch: state.interruption_epoch,
            recording: !state.recordings.is_empty(),
            active_session_id: state.active.as_ref().map(|p| p.id),
            closed: state.closed,
        }
    }

    fn begin_session(
        &self,
        owner: Option<WebOwner>,
        intent: Option<&WebPlaybackIntent>,
    ) -> Result<Arc<Playback>, String> {
        self.begin_session_with_flag(owner, intent, Arc::new(AtomicBool::new(false)))
    }

    fn begin_session_with_flag(
        &self,
        owner: Option<WebOwner>,
        intent: Option<&WebPlaybackIntent>,
        cancelled: Arc<AtomicBool>,
    ) -> Result<Arc<Playback>, String> {
        let playback = Arc::new(Playback {
            id: self.id(),
            owner,
            cancelled,
        });
        loop {
            if playback.cancelled.load(Ordering::Acquire) {
                return Err("Audio playback was cancelled or replaced.".into());
            }
            let current = self.state.load_full();
            if current.closed {
                return Err("Audio playback is shutting down.".into());
            }
            // Check inside the CAS retry loop: simultaneous current/prefetch
            // requests must converge on the same live owner after one wins.
            if let Some(owner) = &playback.owner {
                if let Some(active) = current.active.as_ref().filter(|active| {
                    active.owner.as_ref().is_some_and(|active_owner| {
                        active_owner.window == owner.window
                            && active_owner.epoch == owner.epoch
                            && active_owner.sequence == owner.sequence
                    })
                }) {
                    if !active.cancelled.load(Ordering::Acquire) {
                        return Ok(active.clone());
                    }
                }
            }
            if !current.recordings.is_empty() {
                return Err("Stop recording before playing audio.".into());
            }
            if let (Some(owner), Some(intent)) = (&playback.owner, intent) {
                let window = current
                    .windows
                    .get(&owner.window)
                    .cloned()
                    .unwrap_or_default();
                if window.epoch != intent.window_epoch
                    || intent.request_sequence <= window.sequence
                    || intent.interruption_epoch != current.interruption_epoch
                {
                    return Err(
                        "Audio playback was cancelled or replaced. Press Play again.".into(),
                    );
                }
            }
            let mut next = State {
                active: Some(playback.clone()),
                ..(*current).clone()
            };
            if let Some(owner) = &playback.owner {
                Arc::make_mut(&mut next.windows).insert(
                    owner.window.clone(),
                    WindowRequests {
                        epoch: owner.epoch,
                        sequence: owner.sequence,
                    },
                );
            }
            if self.replace(&current, next) {
                return Ok(playback);
            }
        }
    }

    fn lease(self: &Arc<Self>, playback: Arc<Playback>, release_on_drop: bool) -> PlaybackLease {
        PlaybackLease(Arc::new(PlaybackLeaseInner {
            policy: Arc::downgrade(self),
            playback,
            release_on_drop,
        }))
    }

    pub fn begin_playback(self: &Arc<Self>) -> Result<PlaybackLease, String> {
        Ok(self.lease(self.begin_session(None, None)?, true))
    }

    /// Reader visits and native playback share the actual job flag. No relay,
    /// polling, or new control lock is needed before synthesis or interruption.
    pub(crate) fn begin_playback_with_flag(
        self: &Arc<Self>,
        flag: Arc<AtomicBool>,
    ) -> Result<PlaybackLease, String> {
        Ok(self.lease(self.begin_session_with_flag(None, None, flag)?, true))
    }

    /// A window's request watermark rejects late/reordered/cancelled begin
    /// commands. The interruption epoch also fences queued work after Stop or
    /// a recording that has already ended. No model/runtime work starts here.
    pub fn begin_web(&self, window: &str, intent: &WebPlaybackIntent) -> Result<u64, String> {
        Ok(self
            .begin_session(
                Some(WebOwner {
                    window: window.to_owned(),
                    epoch: intent.window_epoch,
                    sequence: intent.request_sequence,
                }),
                Some(intent),
            )?
            .id)
    }

    pub fn window_snapshot(&self, window: &str) -> WebAudioPolicy {
        let state = self.state.load();
        let requests = state.windows.get(window).cloned().unwrap_or_default();
        WebAudioPolicy {
            policy: Self::snapshot_state(&state),
            window_epoch: requests.epoch,
            request_sequence: requests.sequence,
        }
    }

    fn web_session(&self, window: &str, id: u64) -> Result<Arc<Playback>, String> {
        self.state
            .load()
            .active
            .as_ref()
            .filter(|p| p.id == id && p.owner.as_ref().is_some_and(|owner| owner.window == window))
            .filter(|p| !p.cancelled.load(Ordering::Acquire))
            .cloned()
            .ok_or_else(|| "Audio playback was cancelled or replaced.".into())
    }

    pub fn web_cancellation(&self, window: &str, id: u64) -> Result<Arc<AtomicBool>, String> {
        Ok(self.web_session(window, id)?.cancelled.clone())
    }

    pub fn web_playback(self: &Arc<Self>, window: &str, id: u64) -> Result<PlaybackLease, String> {
        // The window owns this session until it handles command completion or
        // error. Worker drop must not publish an interruption before that result
        // reaches its caller and thereby suppress a real file/decoder failure.
        Ok(self.lease(self.web_session(window, id)?, false))
    }

    pub fn end_web(&self, window: &str, intent: &WebPlaybackIntent) {
        loop {
            let current = self.state.load_full();
            let requests = current.windows.get(window).cloned().unwrap_or_default();
            if requests.epoch != intent.window_epoch {
                return;
            }
            let matches = current.active.as_ref().is_some_and(|p| {
                p.owner.as_ref().is_some_and(|owner| {
                    owner.window == window
                        && owner.epoch == intent.window_epoch
                        && owner.sequence == intent.request_sequence
                })
            });
            if !matches && requests.sequence >= intent.request_sequence {
                return;
            }
            let mut next = (*current).clone();
            Arc::make_mut(&mut next.windows).insert(
                window.to_owned(),
                WindowRequests {
                    epoch: requests.epoch,
                    sequence: requests.sequence.max(intent.request_sequence),
                },
            );
            if matches {
                next.active = None;
            }
            if self.replace(&current, next) {
                return;
            }
        }
    }

    pub fn end_window(&self, window: &str) {
        let epoch = self.id();
        loop {
            let current = self.state.load_full();
            let mut next = (*current).clone();
            Arc::make_mut(&mut next.windows)
                .insert(window.to_owned(), WindowRequests { epoch, sequence: 0 });
            if current
                .active
                .as_ref()
                .is_some_and(|p| p.owner.as_ref().is_some_and(|owner| owner.window == window))
            {
                next.active = None;
            }
            if self.replace(&current, next) {
                return;
            }
        }
    }

    fn end_matching(&self, matches: impl Fn(&Playback) -> bool) {
        loop {
            let current = self.state.load_full();
            let Some(_) = current.active.as_ref().filter(|p| matches(p)) else {
                return;
            };
            let next = State {
                active: None,
                ..(*current).clone()
            };
            if self.replace(&current, next) {
                return;
            }
        }
    }

    pub fn stop(&self) {
        loop {
            let current = self.state.load_full();
            if current.closed {
                return;
            }
            let next = State {
                active: None,
                interruption_epoch: current.interruption_epoch + 1,
                ..(*current).clone()
            };
            if self.replace(&current, next) {
                return;
            }
        }
    }

    pub fn begin_recording(self: &Arc<Self>, interrupt: bool) -> Result<RecordingLease, String> {
        let id = self.id();
        loop {
            let current = self.state.load_full();
            if current.closed {
                return Err("Audio capture is shutting down.".into());
            }
            let mut next = (*current).clone();
            next.recordings.push(id);
            next.interruption_epoch += 1;
            if interrupt {
                next.active = None;
            }
            if self.replace(&current, next) {
                return Ok(RecordingLease {
                    policy: self.clone(),
                    id,
                });
            }
        }
    }

    pub fn close(&self) {
        loop {
            let current = self.state.load_full();
            if current.closed {
                return;
            }
            let next = State {
                closed: true,
                active: None,
                interruption_epoch: current.interruption_epoch + 1,
                ..(*current).clone()
            };
            if self.replace(&current, next) {
                return;
            }
        }
    }

    /// Coalesced notifications and status/overlay cleanup run off the capture
    /// path. Revisions let web players reject delayed/out-of-order events.
    pub fn observe(self: &Arc<Self>, app: tauri::AppHandle) {
        let Some(mut observer) = self
            .observer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        else {
            return;
        };
        let policy = self.clone();
        tauri::async_runtime::spawn(async move {
            while observer.recv().await.is_some() {
                policy.publish_cancellations();
                let snapshot = policy.snapshot();
                if let Some(tts) = app.try_state::<Arc<crate::tts::TtsManager>>() {
                    tts.synchronize_audio_policy();
                }
                if let Err(error) = app.emit("audio-policy-changed", &snapshot) {
                    log::warn!("Could not publish audio playback state: {error}");
                }
                if snapshot.closed {
                    break;
                }
            }
        });
    }
}

#[derive(Clone, Debug)]
pub struct PlaybackLease(Arc<PlaybackLeaseInner>);

#[derive(Debug)]
struct PlaybackLeaseInner {
    policy: Weak<AudioPolicy>,
    playback: Arc<Playback>,
    release_on_drop: bool,
}

impl PlaybackLease {
    pub(crate) fn cancel(&self) {
        if let Some(policy) = self.0.policy.upgrade() {
            policy.end_matching(|p| p.id == self.0.playback.id);
        }
    }
    pub fn id(&self) -> u64 {
        self.0.playback.id
    }
    pub fn cancellation(&self) -> Arc<AtomicBool> {
        self.0.playback.cancelled.clone()
    }
}

impl Drop for PlaybackLeaseInner {
    fn drop(&mut self) {
        if !self.release_on_drop {
            return;
        }
        if let Some(policy) = self.policy.upgrade() {
            policy.end_matching(|p| p.id == self.playback.id);
        }
    }
}

pub struct RecordingLease {
    policy: Arc<AudioPolicy>,
    id: u64,
}

impl Drop for RecordingLease {
    fn drop(&mut self) {
        loop {
            let current = self.policy.state.load_full();
            let mut next = (*current).clone();
            next.recordings.retain(|id| *id != self.id);
            if next.recordings.len() == current.recordings.len() {
                return;
            }
            if self.policy.replace(&current, next) {
                return;
            }
        }
    }
}

#[tauri::command]
#[specta::specta]
pub fn get_audio_policy(app: tauri::AppHandle, window: tauri::Window) -> WebAudioPolicy {
    app.state::<Arc<AudioPolicy>>()
        .window_snapshot(window.label())
}

#[tauri::command]
#[specta::specta]
pub fn begin_audio_playback(
    app: tauri::AppHandle,
    window: tauri::Window,
    intent: WebPlaybackIntent,
) -> Result<WebPlaybackSession, String> {
    let policy = app.state::<Arc<AudioPolicy>>();
    let session_id = policy.begin_web(window.label(), &intent)?;
    Ok(WebPlaybackSession {
        session_id,
        policy: policy.snapshot(),
    })
}

#[tauri::command]
#[specta::specta]
pub fn end_audio_playback(app: tauri::AppHandle, window: tauri::Window, intent: WebPlaybackIntent) {
    app.state::<Arc<AudioPolicy>>()
        .end_web(window.label(), &intent);
}

#[cfg(test)]
mod tests;
