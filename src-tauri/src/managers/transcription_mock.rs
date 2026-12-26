// CI-only mock TranscriptionManager - avoids whisper/Vulkan dependencies.
// Selected by ci-mock-transcription. Admission/cancellation remain real;
// native/provider inference is deliberately not claimed by this variant.

use crate::cancellation::Cancellation;
use crate::helpers::subtitles::TimedSegment;
use crate::inference_admission::{DictationReservation, InferenceAdmission, Priority};
use crate::managers::audio::AudioRecordingManager;
use crate::managers::model::ModelManager;
use crate::settings::AppSettings;
use crate::transcription_resources::{ExecutionOwner, Lane, ResourceKey, TranscriptionResources};
use anyhow::Result;
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;
use tauri::AppHandle;

#[derive(Clone)]
pub struct TranscriptionManager {
    resources: Arc<TranscriptionResources<MockResource>>,
    lane: Lane,
}

struct MockResource {
    admission: Arc<InferenceAdmission>,
}
impl ExecutionOwner for MockResource {
    fn admission(&self) -> &Arc<InferenceAdmission> {
        &self.admission
    }
}

pub struct TranscriptionTiming {
    pub model_id: String,
    pub audio_duration_ms: u64,
    pub model_ready_at_entry: bool,
    pub model_ready_wait_ms: u64,
    pub inference_ms: u64,
    pub total_ms: u64,
}

pub struct TimedTranscription {
    pub text: String,
    pub segments: Vec<TimedSegment>,
    pub asr_prompt_biasing_used: bool,
    pub timing: TranscriptionTiming,
}

impl TranscriptionManager {
    pub(crate) fn resource_admission(&self, key: ResourceKey) -> Arc<InferenceAdmission> {
        self.resources.owner(key).admission.clone()
    }

    pub fn new(_app_handle: &AppHandle, model_manager: Arc<ModelManager>) -> Result<Self> {
        Ok(Self {
            resources: Arc::new(TranscriptionResources::new(
                model_manager.cached_engine_types(),
                Arc::new(AtomicUsize::new(ResourceKey::NativeForeground as usize)),
                |_, admission| Ok(MockResource { admission }),
            )?),
            lane: Lane::Foreground,
        })
    }

    pub fn background(&self) -> Self {
        Self {
            resources: self.resources.clone(),
            lane: Lane::Background,
        }
    }

    pub fn is_model_loaded(&self) -> bool {
        false
    }

    pub fn supports_asr_context_hints(&self, _model_id: &str) -> bool {
        false
    }

    pub(crate) fn unload_model(&self, cancellation: &Cancellation) -> Result<()> {
        for owner in ResourceKey::ALL
            .into_iter()
            .filter(|key| key.is_background_owner() == (self.lane == Lane::Background))
            .map(|key| self.resources.owner(key))
        {
            let _lease = owner
                .admission
                .acquire(Priority::Background, cancellation)?;
        }
        Ok(())
    }

    pub(crate) fn load_model(&self, model_id: &str, cancellation: &Cancellation) -> Result<()> {
        let owner = self.resources.for_model(model_id, self.lane);
        let _lease = owner
            .admission
            .acquire(Priority::Background, cancellation)?;
        Ok(())
    }

    pub(crate) fn preload_model(&self, _model_id: &str, _parent: Option<&Cancellation>) {}

    pub(crate) fn start_partial_provider(
        &self,
        _binding_id: &str,
        _settings: Arc<AppSettings>,
        _session: Arc<crate::actions::session::DictationSession>,
        _recording_manager: Arc<AudioRecordingManager>,
    ) {
    }

    pub fn finish_partial_provider(
        &self,
        _session_id: u64,
        _binding_id: &str,
        _model_id: &str,
        _audio: Arc<Vec<f32>>,
    ) -> Option<(String, u64)> {
        None
    }

    pub fn stop_partial_provider(&self) {}

    pub(crate) fn model_snapshot(&self) -> (bool, Option<String>) {
        (false, None)
    }
    pub(crate) fn catalog_readiness(
        &self,
        _model: &str,
        installed: bool,
    ) -> crate::model_platform::ModelReadiness {
        crate::model_platform::ModelReadiness {
            state: if installed {
                crate::model_platform::ModelReadinessState::Installed
            } else {
                crate::model_platform::ModelReadinessState::Missing
            },
            issues: vec![],
            active: false,
        }
    }

    pub fn get_current_model(&self) -> Option<String> {
        None
    }

    pub fn last_activity_ms(&self) -> u64 {
        0
    }

    pub(crate) fn reserve_dictation(&self, model: &str) -> DictationReservation {
        self.resources.select_foreground(model);
        self.resources.reserve(model)
    }

    pub(crate) fn retarget_dictation(
        &self,
        reservation: &DictationReservation,
        model: &str,
    ) -> bool {
        if !self.resources.retarget(reservation, model) {
            return false;
        }
        self.resources.select_foreground(model);
        true
    }

    pub(crate) fn transcribe_with_settings_timed(
        &self,
        _audio: Arc<Vec<f32>>,
        settings: AppSettings,
        _hints: Option<&crate::context_hints::AsrContextHints>,
        cancellation: &Cancellation,
    ) -> Result<TimedTranscription> {
        let owner = self
            .resources
            .for_model(&settings.selected_model, Lane::Foreground);
        let _lease = owner.admission.acquire(Priority::Dictation, cancellation)?;
        Ok(TimedTranscription {
            text: String::new(),
            segments: Vec::new(),
            asr_prompt_biasing_used: false,
            timing: TranscriptionTiming {
                model_id: settings.selected_model,
                audio_duration_ms: 0,
                model_ready_at_entry: false,
                model_ready_wait_ms: 0,
                inference_ms: 0,
                total_ms: 0,
            },
        })
    }

    pub fn finalize_streamed_transcription(
        &self,
        _audio: Arc<Vec<f32>>,
        settings: AppSettings,
        raw_text: String,
        streaming_finalize_ms: u64,
    ) -> TimedTranscription {
        TimedTranscription {
            text: raw_text,
            segments: Vec::new(),
            asr_prompt_biasing_used: false,
            timing: TranscriptionTiming {
                model_id: settings.selected_model,
                audio_duration_ms: 0,
                model_ready_at_entry: true,
                model_ready_wait_ms: 0,
                inference_ms: streaming_finalize_ms,
                total_ms: streaming_finalize_ms,
            },
        }
    }

    pub(crate) fn transcribe_with_segments_and_settings(
        &self,
        _audio: Arc<Vec<f32>>,
        settings: AppSettings,
        _text_policy: crate::managers::TranscriptionTextPolicy,
        cancellation: &Cancellation,
    ) -> Result<(String, Vec<TimedSegment>)> {
        let owner = self
            .resources
            .for_model(&settings.selected_model, self.lane);
        let _lease = owner
            .admission
            .acquire(Priority::Background, cancellation)?;
        Ok((String::new(), Vec::new()))
    }

    pub(crate) fn close(&self) {
        if self.lane == Lane::Foreground {
            for owner in self.resources.all() {
                owner.admission.close();
            }
        } else {
            self.resources
                .owner(ResourceKey::NativeBackground)
                .admission
                .close();
        }
    }

    pub fn shutdown(&self) {
        self.close();
        if self.lane == Lane::Foreground {
            for owner in self.resources.all() {
                owner.admission.drain();
            }
        } else {
            self.resources
                .owner(ResourceKey::NativeBackground)
                .admission
                .drain();
        }
    }
}
