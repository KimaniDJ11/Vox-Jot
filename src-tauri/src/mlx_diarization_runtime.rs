//! Canonical speaker models use one private warm worker, independent of ASR caches.
#[cfg(any(not(feature = "ci-mock-transcription"), test))]
use crate::owned_speech_runtime::SpeechProtocol;

#[cfg(any(not(feature = "ci-mock-transcription"), test))]
#[derive(serde::Deserialize, PartialEq, Eq)]
struct Descriptor {
    #[serde(flatten)]
    protocol: SpeechProtocol,
    max_pcm_samples: usize,
}
#[cfg(any(not(feature = "ci-mock-transcription"), test))]
fn descriptor() -> &'static Descriptor {
    static DESCRIPTOR: std::sync::LazyLock<Descriptor> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../resources/python/vox_jot_mlx_diarization/protocol.json"
        ))
        .expect("bundled diarization descriptor must be valid")
    });
    &DESCRIPTOR
}
#[cfg(any(not(feature = "ci-mock-transcription"), test))]
pub(crate) fn protocol() -> &'static SpeechProtocol {
    &descriptor().protocol
}
pub(crate) fn canonical_model(id: &str) -> Result<&'static str, String> {
    match id {
        "mlx-sortformer-4spk-v1" => Ok("mlx-sortformer-4spk-v1"),
        "mlx-sortformer-4spk-v2-1" => Ok("mlx-sortformer-4spk-v2-1"),
        _ => Err("Unknown canonical MLX diarization model.".into()),
    }
}

#[cfg(not(feature = "ci-mock-transcription"))]
pub(crate) fn command(
    python: &std::path::Path,
    adapter: &std::path::Path,
    core: &std::path::Path,
) -> Result<std::process::Command, String> {
    let bundled = std::fs::read(adapter.join("protocol.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Descriptor>(&bytes).ok());
    if bundled.as_ref() != Some(descriptor()) || !adapter.join("app.py").is_file() {
        return Err("The bundled MLX diarization adapter does not match this app.".into());
    }
    if !crate::owned_speech_runtime::runtime_protocol_is_current(core)
        || crate::owned_speech_runtime::managed_python_path(core).is_none()
    {
        return Err("Prepare the app-managed Python core through Model Hub.".into());
    }
    let mut command = std::process::Command::new(python);
    command
        .args(["-m", "vox_jot_mlx_diarization.app"])
        .arg(core)
        .current_dir(
            adapter
                .parent()
                .ok_or("Missing diarization adapter parent.")?,
        )
        .env("PYTHONUNBUFFERED", "1")
        .env("HF_HUB_OFFLINE", "1")
        .env("TRANSFORMERS_OFFLINE", "1")
        .env("TOKENIZERS_PARALLELISM", "false");
    Ok(command)
}

#[cfg(not(feature = "ci-mock-transcription"))]
pub(crate) fn prepare(
    owner: std::sync::Arc<crate::owned_speech_runtime::OwnedSpeechRuntime>,
    session: std::sync::Arc<crate::owned_speech_runtime::SpeechRuntimeSession>,
    source: String,
    id: &str,
    gate: std::sync::Arc<crate::inference_admission::InferenceAdmission>,
    cancellation: &crate::cancellation::Cancellation,
) -> Result<crate::owned_pcm::OwnedPcmModel, String> {
    crate::owned_pcm::OwnedPcmModel::prepare(
        owner,
        session,
        source,
        canonical_model(id)?,
        gate,
        cancellation,
        crate::owned_pcm::PcmContract {
            label: "Sortformer",
            min_pcm_samples: 1,
            max_pcm_samples: descriptor().max_pcm_samples,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn canonical_models_and_protocol_are_explicit() {
        assert!(protocol()
            .capabilities
            .iter()
            .any(|cap| cap == "pcm-diarization"));
        assert!(canonical_model("mlx-sortformer-4spk-v1").is_ok());
        assert!(canonical_model("mlx-sortformer-4spk-v2-1").is_ok());
        for id in [
            "unknown",
            "mlx-community/diar_sortformer_4spk-v1-fp16",
            "mlx-qwen3-asr",
        ] {
            assert!(canonical_model(id).is_err());
        }
    }

    #[cfg(all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "ci-mock-transcription")
    ))]
    #[test]
    #[ignore = "requires the managed Python core, two Sortformer snapshots and a speaker fixture; runs real GPU inference"]
    fn real_owned_sortformer_warm_results_cancellation_and_foreground_cache() {
        use crate::cancellation::Cancellation;
        use crate::inference_admission::{InferenceAdmission, Priority};
        use crate::owned_speech_runtime::OwnedSpeechRuntime;
        use std::path::{Path, PathBuf};
        use std::sync::Arc;
        use std::time::{Duration, Instant};
        let core = PathBuf::from(std::env::var("VOX_JOT_TEST_DIAR_CORE").expect("managed core"));
        let models = PathBuf::from(
            std::env::var("VOX_JOT_TEST_DIAR_MODELS").expect("canonical analysis store"),
        );
        let audio_path = std::env::var("VOX_JOT_TEST_DIAR_AUDIO").expect("speaker fixture");
        let mut wav = hound::WavReader::open(audio_path).unwrap();
        assert_eq!((wav.spec().sample_rate, wav.spec().channels), (16000, 1));
        let audio = wav
            .samples::<i16>()
            .map(|sample| sample.unwrap() as f32 / 32768.0)
            .collect::<Vec<_>>();
        let cancel = Cancellation::default();
        let directory = tempfile::tempdir().unwrap();
        let python = crate::mlx_runtime::prepare_environment(
            &directory.path().join("environment"),
            &core,
            &cancel,
            || false,
        )
        .unwrap();
        let adapter =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/python/vox_jot_mlx_diarization");
        let gate = Arc::new(InferenceAdmission::default());
        let foreground_owner = Arc::new(OwnedSpeechRuntime::default());
        let fg_adapter = adapter.parent().unwrap().join("vox_jot_mlx");
        let fg_session = foreground_owner
            .ensure_started_with_protocol(crate::mlx_runtime::protocol(), || {
                crate::mlx_runtime::command(&python, &fg_adapter, &core)
            })
            .unwrap();
        let fg_source =
            std::env::var("VOX_JOT_TEST_DIAR_FOREGROUND_MODEL").expect("installed Parakeet");
        let foreground = crate::mlx_runtime::MlxSttEngine::prepare(
            foreground_owner.clone(),
            fg_session,
            fg_source,
            gate.clone(),
            &cancel,
        )
        .unwrap();
        let foreground_pid = foreground_owner.process_id().unwrap();
        let owner = Arc::new(OwnedSpeechRuntime::default());
        for id in ["mlx-sortformer-4spk-v1", "mlx-sortformer-4spk-v2-1"] {
            let native_lease = gate.acquire(Priority::Background, &cancel).unwrap();
            let session = owner
                .ensure_started_with_protocol(protocol(), || command(&python, &adapter, &core))
                .unwrap();
            let pid = owner.process_id().unwrap();
            let source = models.join(id).to_string_lossy().into_owned();
            let started = Instant::now();
            let mut engine = prepare(
                owner.clone(),
                session.clone(),
                source.clone(),
                id,
                gate.clone(),
                &cancel,
            )
            .unwrap();
            println!(
                "sortformer_model={id} prepare_ms={} pid={pid}",
                started.elapsed().as_millis()
            );
            let first = engine.diarize(&audio, &cancel).unwrap();
            assert!(!first.speaker_turns.is_empty());
            assert!(first
                .speaker_turns
                .iter()
                .all(|turn| turn.source_model_id == id && turn.end_ms > turn.start_ms));
            println!(
                "sortformer_model={id} turns={} result={}",
                first.speaker_turns.len(),
                serde_json::to_string(&first.speaker_turns).unwrap()
            );
            let mut timings = Vec::new();
            for _ in 0..5 {
                let started = Instant::now();
                let result = engine.diarize(&audio, &cancel).unwrap();
                timings.push(started.elapsed().as_micros());
                assert_eq!(result.speaker_turns, first.speaker_turns);
                assert_eq!(result.timing_ms.unwrap()["model_load"], 0);
            }
            println!("sortformer_model={id} warm_us={timings:?}");
            let cancelled = Cancellation::default();
            cancelled.cancel();
            assert!(engine.diarize(&audio, &cancelled).is_err());
            assert!(engine.diarize(&[f32::NAN], &cancel).is_err());
            assert!(engine.diarize(&[], &cancel).is_err());
            assert!(session.is_active());
            engine.release_cached(&cancel).unwrap();
            let started = Instant::now();
            let engine = prepare(
                owner.clone(),
                session.clone(),
                source,
                id,
                gate.clone(),
                &cancel,
            )
            .unwrap();
            println!(
                "sortformer_model={id} cached_reclaim_us={}",
                started.elapsed().as_micros()
            );
            assert_eq!(owner.process_id(), Some(pid));
            drop(native_lease);
            let interrupted = Arc::new(Cancellation::default());
            let request_cancel = interrupted.clone();
            let request_gate = gate.clone();
            let request_audio = audio.clone();
            let worker = std::thread::spawn(move || {
                let _lease = request_gate
                    .acquire(Priority::Background, &request_cancel)
                    .unwrap();
                let result = engine.diarize(&request_audio, &request_cancel);
                assert!(result.is_err());
            });
            std::thread::sleep(Duration::from_millis(20));
            let started = Instant::now();
            interrupted.cancel();
            worker.join().unwrap();
            println!(
                "sortformer_model={id} cancel_us={}",
                started.elapsed().as_micros()
            );
            assert!(owner.process_id().is_none());
            assert_eq!(foreground_owner.process_id(), Some(foreground_pid));
            let foreground_lease = gate.acquire(Priority::Dictation, &cancel).unwrap();
            let started = Instant::now();
            let text = foreground
                .transcribe(&audio, 16000, &cancel, false)
                .unwrap();
            assert!(
                !text.text.trim().is_empty(),
                "retained foreground model must decode real speech"
            );
            println!(
                "sortformer_model={id} preserved_foreground_us={}",
                started.elapsed().as_micros()
            );
            assert_eq!(text.timing_ms.unwrap()["model_load"], 0);
            // A stale stop cannot tear down the next generation.
            let replacement = owner
                .ensure_started_with_protocol(protocol(), || command(&python, &adapter, &core))
                .unwrap();
            owner.stop_session(&session);
            assert!(replacement.is_active());
            drop(foreground_lease);
            let source = models.join(id).to_string_lossy().into_owned();
            let native_lease = gate.acquire(Priority::Background, &cancel).unwrap();
            let engine = prepare(
                owner.clone(),
                replacement,
                source,
                id,
                gate.clone(),
                &cancel,
            )
            .unwrap();
            drop(native_lease);
            let request_gate = gate.clone();
            let request_audio = [audio.as_slice(), audio.as_slice()].concat();
            let (started_request, ready) = std::sync::mpsc::channel();
            let worker = std::thread::spawn(move || {
                let cancellation = Cancellation::default();
                let _lease = request_gate
                    .acquire(Priority::Background, &cancellation)
                    .unwrap();
                started_request.send(()).unwrap();
                assert!(engine.diarize(&request_audio, &cancellation).is_err());
            });
            ready.recv_timeout(Duration::from_secs(2)).unwrap();
            std::thread::sleep(Duration::from_millis(5));
            let started = Instant::now();
            let recording = gate.reserve_dictation();
            worker.join().unwrap();
            println!(
                "sortformer_model={id} recording_preempt_us={}",
                started.elapsed().as_micros()
            );
            assert!(owner.process_id().is_none());
            assert_eq!(foreground_owner.process_id(), Some(foreground_pid));
            drop(recording);
        }
        drop(foreground);
        foreground_owner.stop();
        owner.stop();
        assert!(foreground_owner.process_id().is_none());
        assert!(owner.process_id().is_none());
    }
}
