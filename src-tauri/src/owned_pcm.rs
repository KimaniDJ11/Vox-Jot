//! One PCM execution owner for authenticated warm local speech adapters.
use crate::cancellation::Cancellation;
use crate::inference_admission::InferenceAdmission;
use crate::owned_speech_runtime::{OwnedSpeechRuntime, SpeechRuntimeSession};
use serde::Deserialize;
use std::sync::Arc;
use std::time::Duration;
#[derive(Clone, Copy)]
pub(crate) struct PcmContract {
    pub label: &'static str,
    pub max_pcm_samples: usize,
    pub min_pcm_samples: usize,
}
#[derive(Deserialize)]
struct ModelState {
    ready: bool,
    leases: usize,
    lease_id: String,
    released: bool,
}
#[derive(Debug, Deserialize)]
pub(crate) struct TranscriptionResponse {
    pub text: String,
    #[serde(default)]
    pub segments: Vec<crate::helpers::subtitles::TimedSegment>,
    lease_id: String,
    #[serde(default, rename = "_vox_jot_timing_ms")]
    pub(crate) timing_ms: Option<serde_json::Value>,
}
#[derive(Debug, Deserialize)]
#[cfg(not(feature = "ci-mock-transcription"))]
pub(crate) struct DiarizationResponse {
    pub speaker_turns: Vec<crate::speech_analysis::SpeakerTurn>,
    lease_id: String,
    #[serde(default, rename = "_vox_jot_timing_ms")]
    pub(crate) timing_ms: Option<serde_json::Value>,
}
#[derive(Debug, Deserialize)]
#[cfg(not(feature = "ci-mock-transcription"))]
pub(crate) struct EmotionResponse {
    pub emotion: crate::speech_analysis::EmotionResult,
    lease_id: String,
    #[serde(default, rename = "_vox_jot_timing_ms")]
    pub(crate) timing_ms: Option<serde_json::Value>,
}
trait PcmResponse: for<'de> Deserialize<'de> {
    fn lease_id(&self) -> &str;
    fn timing_ms(&self) -> Option<&serde_json::Value>;
}
impl PcmResponse for TranscriptionResponse {
    fn lease_id(&self) -> &str {
        &self.lease_id
    }
    fn timing_ms(&self) -> Option<&serde_json::Value> {
        self.timing_ms.as_ref()
    }
}
#[cfg(not(feature = "ci-mock-transcription"))]
impl PcmResponse for DiarizationResponse {
    fn lease_id(&self) -> &str {
        &self.lease_id
    }
    fn timing_ms(&self) -> Option<&serde_json::Value> {
        self.timing_ms.as_ref()
    }
}
#[cfg(not(feature = "ci-mock-transcription"))]
impl PcmResponse for EmotionResponse {
    fn lease_id(&self) -> &str {
        &self.lease_id
    }
    fn timing_ms(&self) -> Option<&serde_json::Value> {
        self.timing_ms.as_ref()
    }
}
pub(crate) struct PcmClaim {
    pub owner: Arc<OwnedSpeechRuntime>,
    pub session: Arc<SpeechRuntimeSession>,
    pub source: String,
    pub backend: &'static str,
    pub lease_id: String,
}
pub(crate) struct OwnedPcmModel {
    owner: Arc<OwnedSpeechRuntime>,
    session: Arc<SpeechRuntimeSession>,
    source: String,
    backend: &'static str,
    gate: Arc<InferenceAdmission>,
    lease_id: String,
    registered: bool,
    contract: PcmContract,
}
enum RequestFailure {
    Rejected(String),
    Uncertain(String),
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum CancelPolicy {
    Preempt,
    Drain,
}
struct PcmOptions {
    operation: PcmOperation,
    cancel: CancelPolicy,
}
enum PcmOperation {
    Transcription {
        text: crate::managers::TranscriptionTextPolicy,
        segments: bool,
    },
    #[cfg(not(feature = "ci-mock-transcription"))]
    Diarization,
    #[cfg(not(feature = "ci-mock-transcription"))]
    Emotion,
}
impl OwnedPcmModel {
    pub(crate) fn prepare(
        owner: Arc<OwnedSpeechRuntime>,
        session: Arc<SpeechRuntimeSession>,
        source: String,
        backend: &'static str,
        gate: Arc<InferenceAdmission>,
        cancellation: &Cancellation,
        contract: PcmContract,
    ) -> Result<Self, String> {
        Self::prepare_claim(
            PcmClaim {
                owner,
                session,
                source,
                backend,
                lease_id: uuid::Uuid::new_v4().to_string(),
            },
            gate,
            cancellation,
            contract,
            false,
        )
    }

    /// Background preparation must yield during cold loading as well as inference.
    #[cfg(not(feature = "ci-mock-transcription"))]
    pub(crate) fn prepare_background(
        owner: Arc<OwnedSpeechRuntime>,
        session: Arc<SpeechRuntimeSession>,
        source: String,
        backend: &'static str,
        gate: Arc<InferenceAdmission>,
        cancellation: &Cancellation,
        contract: PcmContract,
    ) -> Result<Self, String> {
        Self::prepare_claim(
            PcmClaim {
                owner,
                session,
                source,
                backend,
                lease_id: uuid::Uuid::new_v4().to_string(),
            },
            gate,
            cancellation,
            contract,
            true,
        )
    }

    fn prepare_claim(
        claim: PcmClaim,
        gate: Arc<InferenceAdmission>,
        cancellation: &Cancellation,
        contract: PcmContract,
        background: bool,
    ) -> Result<Self, String> {
        if cancellation.is_cancelled() {
            return Err("Speech preparation was cancelled.".into());
        }
        let mut engine = Self {
            owner: claim.owner,
            session: claim.session,
            source: claim.source,
            backend: claim.backend,
            gate,
            lease_id: claim.lease_id,
            registered: false,
            contract,
        };
        let bytes = engine.request(
            || {
                Ok(engine
                    .session
                    .adapter_post("runtime/models", Duration::from_secs(300))?
                    .json(&serde_json::json!({
                        "action": "acquire",
                        "model": engine.source,
                        "backend": engine.backend,
                        "lease_id": engine.lease_id,
                    })))
            },
            cancellation,
            background,
        )?;
        let state: ModelState = serde_json::from_slice(&bytes).map_err(|_| {
            engine.owner.preempt_session(&engine.session);
            "Invalid Speech model claim response."
        })?;
        if !state.ready || state.leases == 0 || state.lease_id != engine.lease_id || state.released
        {
            engine.owner.preempt_session(&engine.session);
            return Err("Speech preparation was not confirmed.".into());
        }
        engine.registered = true;
        Ok(engine)
    }

    fn request(
        &self,
        request: impl FnOnce() -> Result<reqwest::RequestBuilder, String>,
        cancellation: &Cancellation,
        background: bool,
    ) -> Result<Vec<u8>, String> {
        self.request_with_limit(
            request,
            cancellation,
            background,
            256 * 1024,
            CancelPolicy::Preempt,
        )
    }
    fn request_with_limit(
        &self,
        request: impl FnOnce() -> Result<reqwest::RequestBuilder, String>,
        cancellation: &Cancellation,
        background: bool,
        maximum_bytes: usize,
        cancel_policy: CancelPolicy,
    ) -> Result<Vec<u8>, String> {
        let dispatched = std::cell::Cell::new(false);
        let result = crate::owned_speech_runtime::speech_block_on(async {
            // One existing transport operation replaces WAV/base64/JSON/file
            // work. Only competing background work checks recording demand;
            // ordinary dictation adds no timer, RPC or preparation await.
            let pending = async {
                let request = request().map_err(RequestFailure::Rejected)?;
                dispatched.set(true);
                let mut response = request.send().await.map_err(|err| RequestFailure::Uncertain(format!("Speech request failed: {err}")))?;
                if !response.status().is_success() {
                    let status = response.status();
                    let detail = response.chunk().await.map_err(|err| RequestFailure::Uncertain(err.to_string()))?.unwrap_or_default();
                    let message = format!("Speech request failed ({status}): {}", String::from_utf8_lossy(&detail[..detail.len().min(1500)]));
                    return Err(if status.is_client_error() { RequestFailure::Rejected(message) } else { RequestFailure::Uncertain(message) });
                }
                let mut bytes = Vec::new();
                while let Some(chunk) = response.chunk().await.map_err(|err| RequestFailure::Uncertain(format!("Speech response failed: {err}")))? {
                    if bytes.len().saturating_add(chunk.len()) > maximum_bytes {
                        return Err(RequestFailure::Uncertain("Speech returned an oversized transcription response.".into()));
                    }
                    bytes.extend_from_slice(&chunk);
                }
                Ok(bytes)
            };
            tokio::pin!(pending);
            let demand = async {
                match background {
                    true => loop {
                        if self.gate.background_must_yield() { break; }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    },
                    false => std::future::pending::<()>().await,
                }
            };
            let cancelled = async {
                if cancel_policy == CancelPolicy::Preempt { cancellation.cancelled().await }
                else { std::future::pending::<()>().await }
            };
            tokio::select! {
                biased;
                _=cancelled=>Err(RequestFailure::Uncertain("Speech transcription was cancelled.".into())),
                _=self.gate.closed()=>Err(RequestFailure::Uncertain("Speech audio is shutting down.".into())),
                _=demand=>Err(RequestFailure::Uncertain("Speech background work yielded to recording.".into())),
                result=&mut pending=>result,
            }
        }).map_err(RequestFailure::Uncertain).and_then(|result| result);
        let result = if (cancel_policy == CancelPolicy::Preempt && cancellation.is_cancelled())
            || self.gate.is_closed()
            || (background && self.gate.background_must_yield())
        {
            Err(RequestFailure::Uncertain(
                "Speech transcription was cancelled.".into(),
            ))
        } else {
            result
        };
        match result {
            Ok(bytes) => Ok(bytes),
            Err(RequestFailure::Rejected(message)) => Err(message),
            Err(RequestFailure::Uncertain(message)) => {
                // An interrupted upload/GPU request is uncertain. Reap this exact
                // child while native admission is still held; never replay it or
                // release admission while the old GPU work might still run.
                if dispatched.get() {
                    self.owner.preempt_session(&self.session);
                }
                Err(message)
            }
        }
    }

    pub(crate) fn transcribe(
        &self,
        audio: &[f32],
        sample_rate: u32,
        cancellation: &Cancellation,
        background: bool,
    ) -> Result<TranscriptionResponse, String> {
        self.transcribe_with_policy(
            audio,
            sample_rate,
            cancellation,
            background,
            crate::managers::TranscriptionTextPolicy::Dictation,
        )
    }
    pub(crate) fn transcribe_with_policy(
        &self,
        audio: &[f32],
        sample_rate: u32,
        cancellation: &Cancellation,
        background: bool,
        policy: crate::managers::TranscriptionTextPolicy,
    ) -> Result<TranscriptionResponse, String> {
        self.transcribe_with_segments(audio, sample_rate, cancellation, background, policy, false)
    }
    pub(crate) fn transcribe_with_segments(
        &self,
        audio: &[f32],
        sample_rate: u32,
        cancellation: &Cancellation,
        background: bool,
        policy: crate::managers::TranscriptionTextPolicy,
        collect_segments: bool,
    ) -> Result<TranscriptionResponse, String> {
        self.execute_pcm(
            audio,
            sample_rate,
            cancellation,
            background,
            PcmOptions {
                operation: PcmOperation::Transcription {
                    text: policy,
                    segments: collect_segments,
                },
                cancel: CancelPolicy::Preempt,
            },
        )
    }

    /// A bounded partial already in inference drains under its existing lease.
    /// Cancellation suppresses its result without evicting final dictation's
    /// warmed model. Shutdown and transport failure still reap the exact child.
    pub(crate) fn transcribe_partial(
        &self,
        audio: &[f32],
        sample_rate: u32,
        cancellation: &Cancellation,
    ) -> Result<TranscriptionResponse, String> {
        self.execute_pcm(
            audio,
            sample_rate,
            cancellation,
            false,
            PcmOptions {
                operation: PcmOperation::Transcription {
                    text: crate::managers::TranscriptionTextPolicy::Dictation,
                    segments: false,
                },
                cancel: CancelPolicy::Drain,
            },
        )
    }

    #[cfg(not(feature = "ci-mock-transcription"))]
    pub(crate) fn diarize(
        &self,
        audio: &[f32],
        cancellation: &Cancellation,
    ) -> Result<DiarizationResponse, String> {
        self.execute_pcm(
            audio,
            16000,
            cancellation,
            true,
            PcmOptions {
                operation: PcmOperation::Diarization,
                cancel: CancelPolicy::Preempt,
            },
        )
    }

    #[cfg(not(feature = "ci-mock-transcription"))]
    pub(crate) fn classify_emotion(
        &self,
        audio: &[f32],
        cancellation: &Cancellation,
    ) -> Result<EmotionResponse, String> {
        let response: EmotionResponse = self.execute_pcm(
            audio,
            16000,
            cancellation,
            false,
            PcmOptions {
                operation: PcmOperation::Emotion,
                cancel: CancelPolicy::Preempt,
            },
        )?;
        if !crate::emotion_runtime::valid_result(&response.emotion) {
            self.owner.preempt_session(&self.session);
            return Err("Emotion analysis returned invalid model provenance or scores.".into());
        }
        Ok(response)
    }

    fn execute_pcm<T: PcmResponse>(
        &self,
        audio: &[f32],
        sample_rate: u32,
        cancellation: &Cancellation,
        background: bool,
        options: PcmOptions,
    ) -> Result<T, String> {
        if cancellation.is_cancelled() {
            return Err("Speech transcription was cancelled.".into());
        }
        if sample_rate != 16000 || audio.len() < self.contract.min_pcm_samples {
            return Err("Speech requires non-empty 16 kHz audio.".into());
        }
        if audio.len() > self.contract.max_pcm_samples {
            return Err(format!(
                "{} accepts up to {} seconds per request; no partial transcript was returned.",
                self.contract.label,
                self.contract.max_pcm_samples / 16000
            ));
        }
        let byte_len = std::mem::size_of_val(audio);
        #[cfg(target_endian = "little")]
        let bytes = unsafe { std::slice::from_raw_parts(audio.as_ptr().cast::<u8>(), byte_len) };
        #[cfg(not(target_endian = "little"))]
        let storage = audio
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect::<Vec<_>>();
        #[cfg(not(target_endian = "little"))]
        let bytes = storage.as_slice();
        let (endpoint, maximum_bytes, text_policy, collect_segments) = match options.operation {
            PcmOperation::Transcription { text, segments } => (
                "v1/audio/transcriptions/pcm",
                if segments {
                    8 * 1024 * 1024
                } else {
                    256 * 1024
                },
                Some(match text {
                    crate::managers::TranscriptionTextPolicy::Dictation => "dictation",
                    crate::managers::TranscriptionTextPolicy::ProviderText => "provider_text",
                }),
                segments,
            ),
            #[cfg(not(feature = "ci-mock-transcription"))]
            PcmOperation::Diarization => ("v1/audio/diarization/pcm", 8 * 1024 * 1024, None, false),
            #[cfg(not(feature = "ci-mock-transcription"))]
            PcmOperation::Emotion => ("v1/audio/emotion/pcm", 256 * 1024, None, false),
        };
        let query = [
            ("model", self.source.as_str()),
            ("backend", self.backend),
            ("lease_id", self.lease_id.as_str()),
            ("sample_rate", "16000"),
            ("text_policy", text_policy.unwrap_or_default()),
        ];
        let request = || {
            let mut request = self
                .session
                .adapter_post(endpoint, Duration::from_secs(300))?
                .query(&query[..if text_policy.is_some() { 5 } else { 4 }])
                .header("content-type", "application/octet-stream")
                .body(bytes.to_vec());
            if collect_segments {
                request = request.query(&[("collect_segments", "true")]);
            }
            Ok(request)
        };
        let bytes = self.request_with_limit(
            request,
            cancellation,
            background,
            maximum_bytes,
            options.cancel,
        )?;
        let response: T = serde_json::from_slice(&bytes).map_err(|_| {
            self.owner.preempt_session(&self.session);
            "Invalid Speech transcription response."
        })?;
        if response.lease_id() != self.lease_id {
            self.owner.preempt_session(&self.session);
            return Err("Speech returned another operation's transcription.".into());
        }
        if options.cancel == CancelPolicy::Drain && cancellation.is_cancelled() {
            return Err("Speech partial transcription was cancelled after draining.".into());
        }
        if let Some(timing) = response.timing_ms() {
            log::debug!("Speech PCM adapter timing: {timing}");
        }
        Ok(response)
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.registered && self.session.is_active()
    }
    #[cfg(not(feature = "ci-mock-transcription"))]
    pub(crate) fn readiness_signal(&self) -> std::sync::Weak<std::sync::atomic::AtomicBool> {
        self.session.readiness_signal()
    }
    pub(crate) fn streaming_claim(&self) -> PcmClaim {
        PcmClaim {
            owner: self.owner.clone(),
            session: self.session.clone(),
            source: self.source.clone(),
            backend: self.backend,
            lease_id: self.lease_id.clone(),
        }
    }
    #[cfg(not(feature = "ci-mock-transcription"))]
    pub(crate) fn release_cached(&mut self, cancellation: &Cancellation) -> Result<(), String> {
        let request = || {
            Ok(self
                .session
                .adapter_post("runtime/models", Duration::from_secs(5))?
                .json(&serde_json::json!({
                    "action": "release", "lease_id": self.lease_id, "unload": false,
                })))
        };
        let result = (|| {
            let bytes =
                self.request_with_limit(request, cancellation, true, 8192, CancelPolicy::Preempt)?;
            let state: ModelState =
                serde_json::from_slice(&bytes).map_err(|_| "Invalid cached model release.")?;
            if state.lease_id != self.lease_id
                || !state.released
                || (state.leases > 0 && !state.ready)
            {
                return Err("Speech cached release was not confirmed.".into());
            }
            Ok(())
        })();
        self.registered = false;
        if result.is_err() {
            self.owner.preempt_session(&self.session);
        }
        result
    }
    pub(crate) fn release_and_unload_before_replacement(&mut self) -> Result<(), String> {
        if !self.registered {
            return Ok(());
        }
        self.registered = false;
        if !self.session.is_active() {
            return Ok(());
        }
        let result = (|| {
            let mut response = self.session.blocking_post("runtime/models", Duration::from_secs(5))?
                .header("content-type", "application/json")
                .send(serde_json::to_vec(&serde_json::json!({"action":"release","lease_id":self.lease_id,"unload":true})).expect("valid model release"))
                .map_err(|err| format!("Speech model release failed: {err}"))?;
            let body = response
                .body_mut()
                .with_config()
                .limit(8192)
                .read_to_string()
                .map_err(|err| err.to_string())?;
            let state: ModelState = serde_json::from_str(&body)
                .map_err(|_| "Invalid Speech model release response.")?;
            if state.lease_id != self.lease_id
                || !state.released
                || state.ready != (state.leases > 0)
            {
                return Err("Speech model release was not confirmed.".into());
            }
            Ok(())
        })();
        if result.is_err() {
            self.owner.preempt_session(&self.session);
        }
        result
    }
}
impl Drop for OwnedPcmModel {
    fn drop(&mut self) {
        if let Err(error) = self.release_and_unload_before_replacement() {
            log::warn!("Speech model release failed; its owned child was reaped: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::TranscriptionResponse;
    #[test]
    fn confirmed_pcm_response_preserves_timing_and_real_file_segments() {
        let response: TranscriptionResponse = serde_json::from_str(
            r#"{"text":"ready","lease_id":"current","segments":[{"start_ms":123,"end_ms":456,"text":"ready"}],"_vox_jot_timing_ms":{"model_load":0,"inference":12.5}}"#,
        ).unwrap();
        assert_eq!(response.text, "ready");
        assert_eq!(response.lease_id, "current");
        assert_eq!(response.segments[0].start_ms, 123);
        assert_eq!(response.segments[0].end_ms, 456);
        assert_eq!(
            response.timing_ms.as_ref().unwrap()["inference"].as_f64(),
            Some(12.5)
        );
        let dictation: TranscriptionResponse =
            serde_json::from_str(r#"{"text":"ready","lease_id":"current"}"#).unwrap();
        assert!(dictation.segments.is_empty());
        assert!(
            serde_json::from_str::<TranscriptionResponse>(r#"{"text":"unconfirmed"}"#).is_err()
        );
    }
}
