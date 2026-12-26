//! Prepared synthesis owns exactly one provider and its model/use/worker leases.
//! Catalog and download control work never competes for inference job slots.
use super::*;
use arc_swap::ArcSwap;
use std::sync::Weak;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, TryAcquireError};

const REQUESTS_PER_RUNTIME: usize = 6;
const OUTSTANDING_PER_RUNTIME: usize = 64;
const RESOURCE_COUNT: usize = 7;

fn resource_index(engine: TtsEngineKind) -> usize {
    match engine {
        TtsEngineKind::System => 0,
        TtsEngineKind::SherpaOnnx => 1,
        TtsEngineKind::Qwen3Native => 2,
        TtsEngineKind::MlxNative => 3,
        TtsEngineKind::Sidecar => 4,
        TtsEngineKind::LfmAudioGguf => 5,
        TtsEngineKind::VibeVoice => 6,
    }
}

struct ActiveJob {
    cancelled: Arc<AtomicBool>,
    outstanding: Arc<std::sync::atomic::AtomicUsize>,
}
impl Drop for ActiveJob {
    fn drop(&mut self) {
        self.outstanding.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(super) struct ExecutionLease {
    _permit: OwnedSemaphorePermit,
    _job: Arc<ActiveJob>,
    _retained: Option<Arc<dyn Send + Sync>>,
}

pub(super) struct SpeechJobs {
    slots: [Arc<Semaphore>; RESOURCE_COUNT],
    outstanding: [Arc<std::sync::atomic::AtomicUsize>; RESOURCE_COUNT],
    policy: Arc<crate::audio_policy::AudioPolicy>,
    active: ArcSwap<Vec<Weak<ActiveJob>>>,
    closed: AtomicBool,
}

impl SpeechJobs {
    pub(super) fn new(policy: Arc<crate::audio_policy::AudioPolicy>) -> Self {
        Self::with_capacity(policy, REQUESTS_PER_RUNTIME)
    }

    fn with_capacity(policy: Arc<crate::audio_policy::AudioPolicy>, capacity: usize) -> Self {
        Self {
            slots: std::array::from_fn(|_| Arc::new(Semaphore::new(capacity))),
            outstanding: std::array::from_fn(|_| Arc::new(std::sync::atomic::AtomicUsize::new(0))),
            policy,
            active: ArcSwap::from_pointee(Vec::new()),
            closed: AtomicBool::new(false),
        }
    }

    fn register(
        &self,
        engine: TtsEngineKind,
        cancelled: Arc<AtomicBool>,
    ) -> Result<Arc<ActiveJob>, String> {
        let outstanding = self.outstanding[resource_index(engine)].clone();
        outstanding
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < OUTSTANDING_PER_RUNTIME).then_some(n + 1)
            })
            .map_err(|_| "This speech engine is busy. Retry when an active job finishes.")?;
        let job = Arc::new(ActiveJob {
            cancelled,
            outstanding,
        });
        loop {
            let old = self.active.load_full();
            let mut next: Vec<_> = old
                .iter()
                .filter(|j| j.strong_count() > 0)
                .cloned()
                .collect();
            next.push(Arc::downgrade(&job));
            let previous = self.active.compare_and_swap(&old, Arc::new(next));
            if Arc::ptr_eq(&old, &previous) {
                return Ok(job);
            }
        }
    }

    fn check(&self, job: &ActiveJob) -> Result<(), String> {
        if self.closed.load(Ordering::Acquire) {
            job.cancelled.store(true, Ordering::Release);
            return Err("Speech execution is shutting down.".into());
        }
        check_cancelled(&job.cancelled)
    }

    async fn acquire(
        &self,
        engine: TtsEngineKind,
        job: &ActiveJob,
    ) -> Result<OwnedSemaphorePermit, String> {
        self.check(job)?;
        let slots = self.slots[resource_index(engine)].clone();
        match slots.clone().try_acquire_owned() {
            Ok(permit) => {
                self.check(job)?;
                return Ok(permit);
            }
            Err(TryAcquireError::Closed) => return Err("Speech execution is shutting down.".into()),
            Err(TryAcquireError::NoPermits) => {}
        }
        // Subscribe only on an already-queued path. Capture only sets its flag
        // and try_sends; the background observer publishes this notification.
        let mut changes = self.policy.cancellation_updates();
        let waiting = slots.acquire_owned();
        tokio::pin!(waiting);
        loop {
            self.check(job)?;
            tokio::select! {
                result = &mut waiting => {
                    let permit = result.map_err(|_| "Speech execution is shutting down.")?;
                    self.check(job)?;
                    return Ok(permit);
                }
                result = changes.changed() => {
                    result.map_err(|_| "Audio cancellation observer ended.")?;
                }
            }
        }
    }

    pub(super) async fn run<T, F>(
        &self,
        engine: TtsEngineKind,
        cancelled: Arc<AtomicBool>,
        retained: Option<Arc<dyn Send + Sync>>,
        task: F,
    ) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce(&tokio::runtime::Handle, Arc<ExecutionLease>) -> Result<T, String>
            + Send
            + 'static,
    {
        let job = self.register(engine, cancelled)?;
        let permit = self.acquire(engine, &job).await?;
        let handle = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            // The worker retains its slot and model uses through actual drain.
            check_cancelled(&job.cancelled)?;
            let lease = Arc::new(ExecutionLease {
                _permit: permit,
                _job: job,
                _retained: retained,
            });
            task(&handle, lease.clone())
        })
        .await
        .map_err(|error| format!("Speech worker failed: {error}"))?
    }

    pub(super) fn close(&self) {
        self.closed.store(true, Ordering::Release);
        for slots in &self.slots {
            slots.close();
        }
        for job in self.active.load().iter().filter_map(Weak::upgrade) {
            job.cancelled.store(true, Ordering::Release);
        }
        self.policy.request_observation();
    }
}

fn check_cancelled(flag: &AtomicBool) -> Result<(), String> {
    if flag.load(Ordering::Acquire) {
        Err("Speech rendering was cancelled.".into())
    } else {
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub(super) struct SpeechSettings {
    pub(super) settings: AppSettings,
    effective_override: Option<AppSettings>,
}
impl SpeechSettings {
    fn effective(&self) -> &AppSettings {
        self.effective_override.as_ref().unwrap_or(&self.settings)
    }

    pub(super) fn capture(manager: &TtsManager, request: &SpeakRequest) -> Self {
        let settings = get_settings(&manager.app_handle);
        let preset = manager.preset_override_for_request(&settings, request);
        Self::from_settings(settings, preset)
    }

    fn from_settings(settings: AppSettings, preset: Option<TtsVoicePreset>) -> Self {
        let effective_override =
            preset.map(|preset| effective_tts_settings_for_preset(&settings, preset));
        Self {
            settings,
            effective_override,
        }
    }
}

/// Only the chosen provider context exists. Unsupported context combinations
/// cannot reach inference, and preparation is shared by playback and rendering.
enum PreparedEngine {
    System(runtime::SystemSpeechContext),
    Sherpa(SherpaContext),
    Qwen3(Qwen3Context),
    Mlx(MlxAudioContext),
    Speech(SidecarTransport),
    Lfm(crate::lfm_audio_gguf::LfmAudioGgufContext),
}

pub(super) enum Delivery {
    Files,
    Playback {
        manager: Arc<TtsManager>,
        ticket: TtsPlaybackTicket,
        device: Option<String>,
        volume: f32,
    },
}

struct PreparedSynthesis {
    engine: PreparedEngine,
    chunks: Vec<String>,
    locale: Option<String>,
    voice: Option<VoiceInfo>,
    preferred_voice: Option<String>,
    provider: String,
    model: Option<String>,
    profile: Option<String>,
    tuning: TtsVoiceTuningSettings,
    cancelled: Arc<AtomicBool>,
    _model_use: Arc<TtsModelUseGuard>,
}

impl PreparedSynthesis {
    async fn prepare(
        manager: &TtsManager,
        request: SpeakRequest,
        snapshot: SpeechSettings,
        kind: TtsEngineKind,
        cancelled: Arc<AtomicBool>,
        preview_playback: bool,
        execution: Arc<ExecutionLease>,
    ) -> Result<Self, String> {
        check_cancelled(&cancelled)?;
        let SpeechSettings {
            settings,
            effective_override,
        } = snapshot;
        let effective = effective_override.unwrap_or(settings);
        let locale = normalize_locale(request.locale.as_deref());
        let provider = manager.selected_provider_id(&effective);
        let model = manager.selected_model_id(&effective);
        let profile = effective.tts_profile_id().map(str::to_owned);
        if matches!(kind, TtsEngineKind::Sidecar | TtsEngineKind::VibeVoice) {
            if let Some(id) = profile.as_deref() {
                tts_profiles::validate_voice_profile_paths_for_use(&manager.app_handle, id)?;
            }
        }
        let model_use = Arc::new(manager.track_model_use(&provider, model.as_deref()));
        let chunks = chunk_text(request.text.trim());
        // Preserve the explicit preview preparation policy. File rendering does
        // not introduce an extra warm-up RPC or network round trip.
        let speech = if matches!(kind, TtsEngineKind::Sidecar | TtsEngineKind::VibeVoice) {
            if preview_playback
                && is_preview_trigger(request.trigger.as_deref())
                && provider_uses_managed_speech_runtime(&provider)
            {
                manager
                    .prepare_sidecar_provider(&provider, model.as_deref(), cancelled.clone())
                    .await?;
                check_cancelled(&cancelled)?;
            }
            Some(
                manager
                    .prepare_sidecar_transport(
                        &provider,
                        model.as_deref(),
                        crate::http_transport::Access::from_privacy(effective.local_privacy_mode),
                        Some(Box::new((execution.clone(), model_use.clone()))),
                    )
                    .await?,
            )
        } else {
            None
        };
        check_cancelled(&cancelled)?;
        let voice = manager.select_voice(
            &effective,
            kind,
            locale.as_deref(),
            request.preferred_voice_id.as_deref(),
        )?;
        let engine = match kind {
            TtsEngineKind::System => {
                PreparedEngine::System(runtime::SystemSpeechContext::for_app(&manager.app_handle)?)
            }
            TtsEngineKind::SherpaOnnx => PreparedEngine::Sherpa(
                manager
                    .prepare_sherpa_context(locale.as_deref(), voice.as_ref())
                    .await?,
            ),
            TtsEngineKind::Qwen3Native => PreparedEngine::Qwen3(
                manager
                    .prepare_qwen3_context(&effective, locale.as_deref(), voice.as_ref())
                    .await?,
            ),
            TtsEngineKind::MlxNative => PreparedEngine::Mlx(
                manager
                    .prepare_mlx_audio_context(&effective, locale.as_deref(), cancelled.clone())
                    .await?,
            ),
            TtsEngineKind::Sidecar | TtsEngineKind::VibeVoice => {
                PreparedEngine::Speech(speech.ok_or("The Speech transport was not prepared.")?)
            }
            TtsEngineKind::LfmAudioGguf => PreparedEngine::Lfm(manager.prepare_lfm_context()?),
        };
        check_cancelled(&cancelled)?;
        let preferred_voice = request
            .preferred_voice_id
            .or_else(|| voice.as_ref().map(|v| v.id.clone()))
            .or_else(|| {
                (kind != TtsEngineKind::VibeVoice)
                    .then(|| effective.tts_voice_id().map(str::to_owned))
                    .flatten()
            })
            .or_else(|| {
                (kind == TtsEngineKind::VibeVoice)
                    .then(|| vibevoice::selected_voice_id(&effective).map(str::to_string))
                    .flatten()
            });
        let preferred_voice = if kind == TtsEngineKind::MlxNative {
            preferred_voice.filter(|id| is_valid_mlx_voice_id(id))
        } else {
            preferred_voice
        };
        let tuning = effective
            .tts_voice()
            .map(|voice| voice.tuning.clone())
            .unwrap_or_default();
        info!(
            "Preparing {} speech chunk(s) with {:?}, model {:?}, trigger {:?}",
            chunks.len(),
            kind,
            model,
            request.trigger
        );
        Ok(Self {
            engine,
            chunks,
            locale,
            voice,
            preferred_voice,
            provider,
            model,
            profile,
            tuning,
            cancelled,
            _model_use: model_use,
        })
    }

    fn synthesize(&self, chunk: &str, final_chunk: bool) -> Result<PathBuf, String> {
        check_cancelled(&self.cancelled)?;
        match &self.engine {
            PreparedEngine::System(context) => synthesize_system_chunk(
                context,
                chunk,
                self.locale.as_deref(),
                self.voice.as_ref(),
                self.tuning.tempo_rate,
                &self.cancelled,
            ),
            PreparedEngine::Sherpa(context) => {
                synthesize_sherpa_chunk(chunk, context, self.tuning.tempo_rate, &self.cancelled)
            }
            PreparedEngine::Qwen3(context) => {
                synthesize_qwen3_chunk(chunk, context, &self.tuning, &self.cancelled)
            }
            PreparedEngine::Mlx(context) => synthesize_mlx_audio_chunk(
                chunk,
                context,
                self.preferred_voice.as_deref(),
                self.voice.as_ref(),
                &self.tuning,
                &self.cancelled,
            ),
            PreparedEngine::Speech(transport) => synthesize_sidecar_chunk(
                transport,
                chunk,
                &self.provider,
                self.model.as_deref(),
                self.profile.as_deref(),
                self.locale.as_deref(),
                self.preferred_voice.as_deref(),
                self.voice.as_ref(),
                &self.tuning,
                &self.cancelled,
                final_chunk,
            ),
            PreparedEngine::Lfm(context) => synthesize_lfm_audio_gguf_chunk(
                chunk,
                context,
                self.preferred_voice.as_deref(),
                &self.cancelled,
            ),
        }
    }

    fn execute(self, delivery: Delivery) -> Result<RenderedAudioFiles, String> {
        let mut files = RenderedAudioFiles::default();
        for (index, chunk) in self.chunks.iter().enumerate() {
            check_cancelled(&self.cancelled)?;
            let file = RenderedAudioFiles::from(vec![
                self.synthesize(chunk, index + 1 == self.chunks.len())?
            ]);
            check_cancelled(&self.cancelled)?;
            match &delivery {
                Delivery::Files => files.0.extend(file.into_paths()),
                Delivery::Playback {
                    manager,
                    ticket,
                    device,
                    volume,
                } => {
                    if index == 0 {
                        manager.emit_playback_status(ticket, TtsPlaybackPhase::Speaking);
                    }
                    let _output = manager.audio_policy.native_output();
                    check_cancelled(&self.cancelled)?;
                    crate::audio_playback::play_audio_file_with_stop(
                        &file.as_ref()[0],
                        device.clone(),
                        *volume,
                        &self.cancelled,
                    )
                    .map_err(|error| format!("Failed to play speech audio: {error}"))?;
                }
            }
        }
        check_cancelled(&self.cancelled)?;
        Ok(files)
    }
}

impl TtsManager {
    pub(super) async fn run_synthesis(
        self: &Arc<Self>,
        request: SpeakRequest,
        snapshot: SpeechSettings,
        cancelled: Arc<AtomicBool>,
        delivery: Delivery,
        retained: Option<Arc<dyn Send + Sync>>,
    ) -> Result<RenderedAudioFiles, String> {
        check_cancelled(&cancelled)?;
        let locale = normalize_locale(request.locale.as_deref());
        let kind = self.resolve_engine_kind(snapshot.effective(), locale.as_deref())?;
        let manager = self.clone();
        let playback = matches!(&delivery, Delivery::Playback { .. });
        self.jobs
            .run(
                kind,
                cancelled.clone(),
                retained,
                move |handle, execution| {
                    let plan = handle.block_on(PreparedSynthesis::prepare(
                        &manager, request, snapshot, kind, cancelled, playback, execution,
                    ))?;
                    plan.execute(delivery)
                },
            )
            .await
    }
}

#[cfg(test)]
mod tests;
