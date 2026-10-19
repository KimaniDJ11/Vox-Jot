//! Canonical CPU emotion preparation and its private warm PCM contract.
use crate::owned_speech_runtime::SpeechProtocol;
use std::path::{Path, PathBuf};

#[derive(serde::Deserialize, PartialEq, Eq)]
struct Descriptor {
    #[serde(flatten)]
    protocol: SpeechProtocol,
    min_pcm_samples: usize,
    max_pcm_samples: usize,
    model_id: String,
    labels: Vec<String>,
}
fn descriptor() -> &'static Descriptor {
    static DESCRIPTOR: std::sync::LazyLock<Descriptor> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../resources/python/vox_jot_emotion/protocol.json"
        ))
        .expect("valid bundled emotion descriptor")
    });
    &DESCRIPTOR
}
pub(crate) fn protocol() -> &'static SpeechProtocol {
    &descriptor().protocol
}
fn environment_spec() -> crate::owned_python_environment::PythonEnvironmentSpec {
    crate::owned_python_environment::PythonEnvironmentSpec {
        adapter_version: &protocol().adapter_version,
        requirements: include_str!("../resources/python/vox_jot_emotion/requirements.txt"),
        imports: "import torch, torchaudio, funasr, fastapi, uvicorn; from funasr import AutoModel",
    }
}
pub(crate) fn environment_dir(data: &Path) -> PathBuf {
    data.join("emotion-runtime")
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
pub(crate) fn valid_result(result: &crate::speech_analysis::EmotionResult) -> bool {
    result.source_model_id == descriptor().model_id
        && result.top_score.is_finite()
        && (0.0..=1.0).contains(&result.top_score)
        && result.scores.len() == descriptor().labels.len()
        && result.scores.iter().enumerate().all(|(index, score)| {
            !score.label.trim().is_empty()
                && score.label != "unknown"
                && descriptor().labels.contains(&score.label)
                && score.score.is_finite()
                && (0.0..=1.0).contains(&score.score)
                && !result.scores[..index]
                    .iter()
                    .any(|peer| peer.label == score.label)
        })
        && result
            .scores
            .iter()
            .any(|score| score.label == result.top_label && score.score == result.top_score)
        && result
            .scores
            .iter()
            .all(|score| score.score <= result.top_score)
}

#[cfg(not(feature = "ci-mock-transcription"))]
pub(crate) fn command(
    python: &Path,
    adapter: &Path,
    core: &Path,
) -> Result<std::process::Command, String> {
    let bundled = std::fs::read(adapter.join("protocol.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Descriptor>(&bytes).ok());
    if bundled.as_ref() != Some(descriptor()) || !adapter.join("app.py").is_file() {
        return Err("The bundled emotion adapter does not match this app.".into());
    }
    if !crate::owned_speech_runtime::runtime_protocol_is_current(core)
        || crate::owned_speech_runtime::managed_python_path(core).is_none()
    {
        return Err("Prepare the app-managed Python core through Model Hub.".into());
    }
    let mut command = std::process::Command::new(python);
    command
        .args(["-m", "vox_jot_emotion.app"])
        .arg(core)
        .current_dir(adapter.parent().ok_or("Missing emotion adapter parent.")?)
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
    gate: std::sync::Arc<crate::inference_admission::InferenceAdmission>,
    cancellation: &crate::cancellation::Cancellation,
) -> Result<crate::owned_pcm::OwnedPcmModel, String> {
    crate::owned_pcm::OwnedPcmModel::prepare(
        owner,
        session,
        source,
        crate::speech_analysis::EMOTION2VEC_PLUS_LARGE_ID,
        gate,
        cancellation,
        crate::owned_pcm::PcmContract {
            label: "Emotion2vec",
            min_pcm_samples: descriptor().min_pcm_samples,
            max_pcm_samples: descriptor().max_pcm_samples,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result() -> crate::speech_analysis::EmotionResult {
        crate::speech_analysis::EmotionResult {
            source_model_id: crate::speech_analysis::EMOTION2VEC_PLUS_LARGE_ID.into(),
            top_label: "neutral".into(),
            top_score: 0.8,
            scores: descriptor()
                .labels
                .iter()
                .map(|label| crate::speech_analysis::EmotionScore {
                    label: label.clone(),
                    score: if label == "neutral" { 0.8 } else { 0.02 },
                })
                .collect(),
        }
    }

    #[test]
    fn canonical_contract_rejects_partial_unknown_duplicate_and_non_finite_scores() {
        assert_eq!(
            descriptor().model_id,
            crate::speech_analysis::EMOTION2VEC_PLUS_LARGE_ID
        );
        assert!(protocol()
            .capabilities
            .iter()
            .any(|value| value == "pcm-emotion"));
        let good = result();
        assert!(valid_result(&good));
        for kind in [
            "missing",
            "alias",
            "duplicate",
            "unknown",
            "nan",
            "negative",
            "over_one",
            "wrong_top",
            "not_maximum",
        ] {
            let mut bad = good.clone();
            match kind {
                "missing" => {
                    bad.scores.pop();
                }
                "alias" => bad.source_model_id = "emotion2vec/emotion2vec_plus_large".into(),
                "duplicate" => bad.scores[0].label = bad.scores[1].label.clone(),
                "unknown" => bad.scores[0].label = "unknown".into(),
                "nan" => bad.scores[0].score = f32::NAN,
                "negative" => bad.scores[0].score = -0.1,
                "over_one" => bad.scores[0].score = 1.1,
                "wrong_top" => bad.top_score = 0.7,
                "not_maximum" => {
                    bad.top_label = bad.scores[0].label.clone();
                    bad.top_score = bad.scores[0].score;
                }
                _ => unreachable!(),
            }
            assert!(!valid_result(&bad), "{kind}");
        }
    }

    #[cfg(not(feature = "ci-mock-transcription"))]
    #[test]
    #[ignore = "requires the managed core and canonical emotion snapshot; performs fresh setup and real CPU inference"]
    fn real_owned_emotion_fresh_setup_warm_scores_cancel_and_independent_admission() {
        use crate::cancellation::Cancellation;
        use crate::inference_admission::{InferenceAdmission, Priority};
        use crate::owned_speech_runtime::OwnedSpeechRuntime;
        use std::sync::Arc;
        use std::time::{Duration, Instant};
        let core = PathBuf::from(std::env::var("VOX_JOT_TEST_EMOTION_CORE").expect("managed core"));
        let source = std::env::var("VOX_JOT_TEST_EMOTION_MODEL").expect("canonical model");
        let audio_path =
            std::env::var("VOX_JOT_TEST_EMOTION_AUDIO").expect("decoded audio fixture");
        let directory = tempfile::tempdir().unwrap();
        let environment = std::env::var("VOX_JOT_TEST_EMOTION_ENVIRONMENT")
            .map(PathBuf::from)
            .unwrap_or_else(|_| directory.path().join("environment"));
        let start = Instant::now();
        let python = prepare_environment(&environment, &core, &|| false).unwrap();
        println!(
            "emotion_fresh_environment_ms={}",
            start.elapsed().as_millis()
        );
        assert!(environment_is_prepared(&environment, &core));
        let cancelled = Cancellation::default();
        cancelled.cancel();
        assert!(
            prepare_environment(&directory.path().join("cancelled"), &core, &|| cancelled
                .is_cancelled())
            .is_err()
        );
        assert!(!directory.path().join("cancelled").exists());
        let packages = std::process::Command::new(&python).args(["-c", "import json, importlib.metadata; print(json.dumps({d.metadata['Name']:d.version for d in importlib.metadata.distributions()}, sort_keys=True))"]).output().unwrap();
        assert!(packages.status.success());
        println!(
            "emotion_packages={}",
            String::from_utf8_lossy(&packages.stdout).trim()
        );
        if let Ok(output) = std::env::var("VOX_JOT_TEST_EMOTION_PACKAGES") {
            std::fs::write(output, &packages.stdout).unwrap();
        }
        let adapter =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/python/vox_jot_emotion");
        let owner = Arc::new(OwnedSpeechRuntime::default());
        let gate = Arc::new(InferenceAdmission::default());
        let cancel = Cancellation::default();
        let start = Instant::now();
        let session = owner
            .ensure_started_with_protocol(protocol(), || command(&python, &adapter, &core))
            .unwrap();
        println!("emotion_coordinator_ms={}", start.elapsed().as_millis());
        // Cancellation during a cold model claim ends that generation, too.
        let loading_cancel = Arc::new(Cancellation::default());
        let (loading_owner, loading_gate, loading_session, loading_source, worker_cancel) = (
            owner.clone(),
            gate.clone(),
            session.clone(),
            source.clone(),
            loading_cancel.clone(),
        );
        let loading = std::thread::spawn(move || {
            let _admission = loading_gate
                .acquire(Priority::Background, &worker_cancel)
                .unwrap();
            assert!(prepare(
                loading_owner,
                loading_session,
                loading_source,
                loading_gate,
                &worker_cancel
            )
            .is_err());
        });
        std::thread::sleep(Duration::from_millis(30));
        let start = Instant::now();
        loading_cancel.cancel();
        loading.join().unwrap();
        println!("emotion_prepare_cancel_us={}", start.elapsed().as_micros());
        assert!(owner.process_id().is_none());
        let session = owner
            .ensure_started_with_protocol(protocol(), || command(&python, &adapter, &core))
            .unwrap();
        let original_pid = owner.process_id().unwrap();
        let mut wav = hound::WavReader::open(&audio_path).unwrap();
        assert_eq!((wav.spec().sample_rate, wav.spec().channels), (16000, 1));
        let audio = wav
            .samples::<i16>()
            .map(|sample| sample.unwrap() as f32 / 32768.0)
            .collect::<Vec<_>>();
        let admission = gate.acquire(Priority::Background, &cancel).unwrap();
        let start = Instant::now();
        let mut model = prepare(
            owner.clone(),
            session.clone(),
            source.clone(),
            gate.clone(),
            &cancel,
        )
        .unwrap();
        println!("emotion_model_prepare_ms={}", start.elapsed().as_millis());
        let first = model.classify_emotion(&audio, &cancel).unwrap();
        assert!(valid_result(&first.emotion));
        println!(
            "emotion_result={}",
            serde_json::to_string(&first.emotion).unwrap()
        );
        let mut timings = Vec::new();
        for _ in 0..5 {
            let start = Instant::now();
            let result = model.classify_emotion(&audio, &cancel).unwrap();
            timings.push(start.elapsed().as_micros());
            assert_eq!(result.emotion, first.emotion);
            assert_eq!(result.timing_ms.unwrap()["model_load"], 0);
        }
        println!("emotion_warm_us={timings:?}");
        assert!(model.classify_emotion(&audio, &cancelled).is_err());
        assert!(model.classify_emotion(&[], &cancel).is_err());
        assert!(model.classify_emotion(&[f32::NAN; 400], &cancel).is_err());
        assert_eq!(owner.process_id(), Some(original_pid));
        model.release_cached(&cancel).unwrap();
        let start = Instant::now();
        let model = prepare(
            owner.clone(),
            session.clone(),
            source.clone(),
            gate.clone(),
            &cancel,
        )
        .unwrap();
        println!("emotion_cached_reclaim_us={}", start.elapsed().as_micros());
        // A queued CPU request cancels without evicting the active model.
        let queued_cancel = Arc::new(Cancellation::default());
        let queued_gate = gate.clone();
        let worker_cancel = queued_cancel.clone();
        let queued = std::thread::spawn(move || {
            assert!(queued_gate
                .acquire(Priority::Background, &worker_cancel)
                .is_err())
        });
        std::thread::sleep(Duration::from_millis(10));
        queued_cancel.cancel();
        queued.join().unwrap();
        assert_eq!(owner.process_id(), Some(original_pid));
        // Occupied emotion admission cannot serialize a different speech resource.
        let independent = Arc::new(InferenceAdmission::default());
        let start = Instant::now();
        let unrelated = independent.acquire(Priority::Dictation, &cancel).unwrap();
        println!(
            "emotion_independent_admission_us={}",
            start.elapsed().as_micros()
        );
        drop(unrelated);
        drop(admission);
        let interrupted = Arc::new(Cancellation::default());
        let worker_cancel = interrupted.clone();
        let worker_gate = gate.clone();
        let long_audio = audio.repeat(8);
        let worker = std::thread::spawn(move || {
            let _admission = worker_gate
                .acquire(Priority::Background, &worker_cancel)
                .unwrap();
            assert!(model.classify_emotion(&long_audio, &worker_cancel).is_err());
        });
        std::thread::sleep(Duration::from_millis(20));
        let start = Instant::now();
        interrupted.cancel();
        worker.join().unwrap();
        println!("emotion_cancel_us={}", start.elapsed().as_micros());
        assert!(owner.process_id().is_none());
        let replacement = owner
            .ensure_started_with_protocol(protocol(), || command(&python, &adapter, &core))
            .unwrap();
        owner.stop_session(&session);
        assert!(replacement.is_active());
        let mut model = prepare(
            owner.clone(),
            replacement,
            source.clone(),
            gate.clone(),
            &cancel,
        )
        .unwrap();
        assert!(valid_result(
            &model.classify_emotion(&audio, &cancel).unwrap().emotion
        ));
        model.release_cached(&cancel).unwrap();
        // Parallel callers acquire this same resource and reuse one warm generation.
        let mut workers = Vec::new();
        for _ in 0..2 {
            let (owner, gate, source, audio) =
                (owner.clone(), gate.clone(), source.clone(), audio.clone());
            let (python, adapter, core) = (python.clone(), adapter.clone(), core.clone());
            workers.push(std::thread::spawn(move || {
                let token = Cancellation::default();
                let _admission = gate.acquire(Priority::Background, &token).unwrap();
                let session = owner
                    .ensure_started_with_protocol(protocol(), || command(&python, &adapter, &core))
                    .unwrap();
                let mut model = prepare(owner.clone(), session, source, gate, &token).unwrap();
                let result = model.classify_emotion(&audio, &token).unwrap();
                assert!(valid_result(&result.emotion));
                assert_eq!(result.timing_ms.unwrap()["model_load"], 0);
                model.release_cached(&token).unwrap();
                owner.process_id().unwrap()
            }));
        }
        let pids = workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(pids[0], pids[1]);
        println!("emotion_concurrent_generation_pids={pids:?}");
        gate.close();
        owner.stop();
        assert!(owner.process_id().is_none());
        assert!(gate.acquire(Priority::Background, &cancel).is_err());
    }
}
