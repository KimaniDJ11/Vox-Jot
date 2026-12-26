//! Versioned app-managed Higgs audio preparation and its canonical backend contract.
use crate::owned_speech_runtime::SpeechProtocol;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

#[cfg(any(
    not(feature = "ci-mock-transcription"),
    all(test, target_os = "macos", target_arch = "aarch64")
))]
mod engine;
#[cfg(not(feature = "ci-mock-transcription"))]
pub(crate) use engine::{command, HiggsSttEngine};

pub(crate) fn protocol() -> &'static SpeechProtocol {
    &descriptor().protocol
}

#[derive(Deserialize, PartialEq, Eq)]
struct HiggsDescriptor {
    #[serde(flatten)]
    protocol: SpeechProtocol,
    max_pcm_samples: usize,
    min_pcm_samples: usize,
}
fn descriptor() -> &'static HiggsDescriptor {
    static PROTOCOL: LazyLock<HiggsDescriptor> = LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../resources/python/vox_jot_higgs/protocol.json"
        ))
        .expect("valid bundled Higgs protocol")
    });
    &PROTOCOL
}
fn environment_spec() -> crate::owned_python_environment::PythonEnvironmentSpec {
    crate::owned_python_environment::PythonEnvironmentSpec {
        adapter_version: &protocol().adapter_version,
        requirements: include_str!("../resources/python/vox_jot_higgs/requirements.txt"),
        imports: "import torch, torchaudio, transformers, accelerate, librosa, soundfile, fastapi, uvicorn; from transformers import Qwen3ForCausalLM, WhisperFeatureExtractor",
    }
}
pub(crate) fn environment_dir(data: &Path) -> PathBuf {
    data.join("higgs-audio-runtime")
        .join(&protocol().adapter_version)
        .join("environment")
}
pub(crate) fn environment_is_prepared(environment: &Path, core: &Path) -> bool {
    crate::owned_python_environment::is_prepared(environment, core, &environment_spec())
}
pub(crate) fn prepare_environment(
    environment: &Path,
    core: &Path,
    cancelled: &impl Fn() -> bool,
) -> Result<PathBuf, String> {
    crate::owned_python_environment::prepare(environment, core, &environment_spec(), cancelled)
}
#[cfg(any(test, not(feature = "ci-mock-transcription")))]
pub(crate) fn backend_for_model(model: &str) -> Result<&'static str, String> {
    match model {
        "higgs-audio-v3-stt" => Ok("transformers"),
        _ => Err("Unknown canonical Higgs audio model.".into()),
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_canonical_higgs_id_selects_a_backend() {
        assert_eq!(
            backend_for_model("higgs-audio-v3-stt").unwrap(),
            "transformers"
        );
        assert!(backend_for_model("bosonai/higgs-audio-v3-stt").is_err());
    }

    #[test]
    #[ignore = "requires a packaged Python core and canonical Higgs snapshot; performs fresh managed setup and real inference"]
    fn real_owned_higgs_pcm_claims_policies_cancellation_and_restart() {
        use super::engine::{command, HiggsSttEngine};
        use crate::cancellation::Cancellation;
        use crate::inference_admission::{InferenceAdmission, Priority};
        use crate::owned_speech_runtime::OwnedSpeechRuntime;
        use std::process::Command;
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        let core = PathBuf::from(std::env::var("VOX_JOT_TEST_HIGGS_CORE").expect("packaged core"));
        let model = std::env::var("VOX_JOT_TEST_HIGGS_MODEL").expect("canonical local model");
        let model_id = std::env::var("VOX_JOT_TEST_HIGGS_ID").expect("canonical model id");
        let backend = backend_for_model(&model_id).unwrap();
        let audio_path = std::env::var("VOX_JOT_TEST_HIGGS_AUDIO").expect("synthetic speech");
        let directory = tempfile::tempdir().unwrap();
        let environment = directory.path().join("environment");
        let start = Instant::now();
        let python = prepare_environment(&environment, &core, &|| false).unwrap();
        println!("higgs_fresh_environment_ms={}", start.elapsed().as_millis());
        assert!(environment_is_prepared(&environment, &core));
        let packages = Command::new(&python).args(["-c", "import importlib.metadata, json; print(json.dumps({d.metadata['Name']:d.version for d in importlib.metadata.distributions()}, sort_keys=True))"]).output().unwrap();
        assert!(packages.status.success());
        println!(
            "higgs_packages={}",
            String::from_utf8(packages.stdout).unwrap().trim()
        );
        let adapter = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/python/vox_jot_higgs");
        let owner = Arc::new(OwnedSpeechRuntime::default());
        let foreign_legacy_listener = std::net::TcpListener::bind(("127.0.0.1", 8038))
            .expect("the legacy fixed-port fixture must be available");
        let start = Instant::now();
        let session = owner
            .ensure_started_with_protocol(protocol(), || command(&python, &adapter, &core))
            .unwrap();
        println!("higgs_owned_coordinator_ms={}", start.elapsed().as_millis());
        let original_pid = owner.process_id().unwrap();
        let token = Cancellation::default();
        let gate = Arc::new(InferenceAdmission::default());
        let start = Instant::now();
        let mut first = HiggsSttEngine::prepare(
            owner.clone(),
            session.clone(),
            model.clone(),
            backend,
            gate.clone(),
            &token,
        )
        .unwrap();
        println!("higgs_model_prepare_ms={}", start.elapsed().as_millis());
        assert!(first.is_ready());
        let peer = HiggsSttEngine::prepare(
            owner.clone(),
            session.clone(),
            model.clone(),
            backend,
            gate.clone(),
            &token,
        )
        .unwrap();
        let cancelled = Cancellation::default();
        cancelled.cancel();
        assert!(HiggsSttEngine::prepare(
            owner.clone(),
            session.clone(),
            model.clone(),
            backend,
            gate.clone(),
            &cancelled
        )
        .is_err());
        assert!(HiggsSttEngine::prepare(
            owner.clone(),
            session.clone(),
            format!("{model}-other"),
            backend,
            gate.clone(),
            &token
        )
        .is_err());
        assert_eq!(
            owner.process_id(),
            Some(original_pid),
            "rejected/cancelled preparation stopped a live peer"
        );
        first.release_and_unload_before_replacement().unwrap();
        let mut reader = hound::WavReader::open(audio_path).unwrap();
        assert_eq!(
            (
                reader.spec().channels,
                reader.spec().sample_rate,
                reader.spec().bits_per_sample
            ),
            (1, 16000, 16)
        );
        let audio = reader
            .samples::<i16>()
            .map(|value| value.unwrap() as f32 / 32768.0)
            .collect::<Vec<_>>();
        let start = Instant::now();
        let result = peer.transcribe(&audio, 16000, &token, false).unwrap();
        println!(
            "higgs_first_pcm_us={} text={}",
            start.elapsed().as_micros(),
            result.text
        );
        let normalize = |text: &str| {
            text.chars()
                .filter(|c| c.is_alphanumeric() || c.is_whitespace())
                .collect::<String>()
                .to_lowercase()
        };
        assert_eq!(normalize(&result.text).trim(), "where is that");
        let start = Instant::now();
        let file_text = peer
            .transcribe_with_policy(
                &audio,
                16000,
                &token,
                false,
                crate::managers::TranscriptionTextPolicy::ProviderText,
            )
            .unwrap()
            .text;
        assert_eq!(normalize(&file_text).trim(), "where is that");
        println!(
            "higgs_file_policy_us={} text={file_text}",
            start.elapsed().as_micros()
        );
        assert!(peer.transcribe(&[f32::NAN], 16000, &token, false).is_err());
        assert!(peer
            .transcribe(
                &vec![0.0; descriptor().max_pcm_samples + 1],
                16000,
                &token,
                false
            )
            .err()
            .unwrap()
            .contains("no partial transcript"));
        assert_eq!(
            owner.process_id(),
            Some(original_pid),
            "rejected PCM revoked a ready model"
        );

        let independent = OwnedSpeechRuntime::default();
        let independent_session = independent
            .ensure_started_with_protocol(crate::managed_speech_runtime::protocol(), || {
                crate::managed_speech_runtime::command(
                    &core,
                    &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("resources/python/vox_jot_speech"),
                    &directory.path().join("independent-models"),
                    &directory.path().join("independent-state"),
                    &directory.path().join("independent-profiles"),
                )
            })
            .unwrap();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let probe_barrier = barrier.clone();
        let probe = std::thread::spawn(move || {
            probe_barrier.wait();
            let mut worst = 0;
            for _ in 0..20 {
                let start = Instant::now();
                crate::owned_speech_runtime::speech_block_on(async {
                    independent_session
                        .request(
                            crate::owned_speech_runtime::SpeechOperation::Session,
                            Duration::from_secs(2),
                        )
                        .unwrap()
                        .send()
                        .await
                        .unwrap()
                        .error_for_status()
                        .unwrap();
                })
                .unwrap();
                worst = worst.max(start.elapsed().as_micros());
            }
            worst
        });
        barrier.wait();
        let mut times = Vec::new();
        for _ in 0..20 {
            let start = Instant::now();
            assert_eq!(
                normalize(&peer.transcribe(&audio, 16000, &token, false).unwrap().text).trim(),
                "where is that"
            );
            times.push(start.elapsed().as_micros());
        }
        times.sort_unstable();
        println!(
            "higgs_warm_20_p50_us={} p95_us={} independent_session_worst_us={}",
            times[10],
            times[19],
            probe.join().unwrap()
        );
        assert_eq!(owner.process_id(), Some(original_pid));
        independent.stop();

        // Real background inference holds the same existing native resource
        // until recording demand revokes and reaps this exact generation.
        let (sent, received) = std::sync::mpsc::channel();
        let worker_gate = gate.clone();
        let long_audio = audio
            .iter()
            .copied()
            .cycle()
            .take(16000 * 25)
            .collect::<Vec<_>>();
        let worker = std::thread::spawn(move || {
            let token = Cancellation::default();
            let _admission = worker_gate.acquire(Priority::Background, &token).unwrap();
            sent.send(()).unwrap();
            let result = peer.transcribe(&long_audio, 16000, &token, true);
            assert!(!peer.is_ready());
            result.map(|response| response.text)
        });
        received.recv_timeout(Duration::from_secs(2)).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let start = Instant::now();
        let recording = gate.reserve_dictation();
        assert!(worker.join().unwrap().unwrap_err().contains("recording") || !session.is_active());
        let foreground = gate.acquire(Priority::Dictation, &token).unwrap();
        println!(
            "higgs_recording_preempt_to_admission_us={}",
            start.elapsed().as_micros()
        );
        assert!(start.elapsed() < Duration::from_millis(250));
        assert!(!session.is_active());
        assert_eq!(owner.process_id(), None);
        drop(foreground);
        drop(recording);

        let restarted = owner
            .ensure_started_with_protocol(protocol(), || command(&python, &adapter, &core))
            .unwrap();
        let engine = HiggsSttEngine::prepare(
            owner.clone(),
            restarted.clone(),
            model.clone(),
            backend,
            gate.clone(),
            &token,
        )
        .unwrap();
        owner.stop_session(&session);
        assert!(
            restarted.is_active(),
            "a stale stop revoked the replacement"
        );
        let cancel = Arc::new(Cancellation::default());
        let worker_cancel = cancel.clone();
        let worker = std::thread::spawn(move || {
            engine
                .transcribe(&audio, 16000, &worker_cancel, false)
                .map(|response| response.text)
        });
        std::thread::sleep(Duration::from_millis(20));
        let start = Instant::now();
        cancel.cancel();
        assert!(worker.join().unwrap().is_err());
        println!(
            "higgs_explicit_cancel_to_reap_us={}",
            start.elapsed().as_micros()
        );
        assert!(!restarted.is_active());
        assert_eq!(owner.process_id(), None);
        let closing_session = owner
            .ensure_started_with_protocol(protocol(), || command(&python, &adapter, &core))
            .unwrap();
        let engine = HiggsSttEngine::prepare(
            owner.clone(),
            closing_session.clone(),
            model,
            backend,
            gate.clone(),
            &token,
        )
        .unwrap();
        let audio = vec![0.1; 16000 * 25];
        let closing_worker = std::thread::spawn(move || {
            engine.transcribe(&audio, 16000, &Cancellation::default(), false)
        });
        std::thread::sleep(Duration::from_millis(20));
        let start = Instant::now();
        gate.close();
        assert!(closing_worker.join().unwrap().is_err());
        assert!(!closing_session.is_active());
        assert_eq!(owner.process_id(), None);
        println!("higgs_shutdown_to_reap_us={}", start.elapsed().as_micros());
        // Recording also preempts a cold file-job model claim/setup, not just
        // inference. The exact child must be reaped before releasing admission.
        let gate = Arc::new(InferenceAdmission::default());
        let preparing_session = owner
            .ensure_started_with_protocol(protocol(), || command(&python, &adapter, &core))
            .unwrap();
        let bg_owner = owner.clone();
        let bg_session = preparing_session.clone();
        let bg_gate = gate.clone();
        let bg_source = std::env::var("VOX_JOT_TEST_HIGGS_MODEL").unwrap();
        let (sent, received) = std::sync::mpsc::channel();
        let preparation = std::thread::spawn(move || {
            let parent = Cancellation::default();
            let _lease = bg_gate.acquire(Priority::Background, &parent).unwrap();
            let scope =
                crate::model_preparation::BackgroundPreparation::start(bg_gate.clone(), &parent)
                    .unwrap();
            sent.send(()).unwrap();
            let result = HiggsSttEngine::prepare(
                bg_owner.clone(),
                bg_session.clone(),
                bg_source,
                backend,
                bg_gate,
                &scope.token(),
            );
            assert!(result.is_err());
            assert!(!bg_session.is_active());
            assert_eq!(bg_owner.process_id(), None);
        });
        received.recv_timeout(Duration::from_secs(2)).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let started = Instant::now();
        let recording = gate.reserve_dictation();
        preparation.join().unwrap();
        let foreground = gate
            .acquire(Priority::Dictation, &Cancellation::default())
            .unwrap();
        println!(
            "higgs_background_prepare_preempt_us={}",
            started.elapsed().as_micros()
        );
        assert!(started.elapsed() < Duration::from_millis(250));
        drop(foreground);
        drop(recording);
        owner.stop();
        assert_eq!(foreign_legacy_listener.local_addr().unwrap().port(), 8038);
        let connection =
            std::net::TcpStream::connect(foreign_legacy_listener.local_addr().unwrap()).unwrap();
        assert!(foreign_legacy_listener.accept().is_ok());
        drop(connection);
    }
}
