//! Canonical local Pyannote/Reverb speaker pipelines and warm PCM ownership.
use crate::owned_speech_runtime::SpeechProtocol;
use std::path::{Path, PathBuf};

#[derive(serde::Deserialize, PartialEq, Eq)]
struct Descriptor {
    #[serde(flatten)]
    protocol: SpeechProtocol,
    max_pcm_samples: usize,
    models: Vec<ModelDescriptor>,
}
#[derive(serde::Deserialize, PartialEq, Eq)]
struct ModelDescriptor {
    id: String,
    related_assets: Vec<RelatedAsset>,
    required_files: Vec<String>,
    components: serde_json::Value,
}
#[derive(Clone, serde::Deserialize, PartialEq, Eq)]
pub(crate) struct RelatedAsset {
    pub(crate) folder: String,
    pub(crate) repo_id: String,
    pub(crate) gated: bool,
}
fn descriptor() -> &'static Descriptor {
    static DESCRIPTOR: std::sync::LazyLock<Descriptor> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../resources/python/vox_jot_pyannote/protocol.json"
        ))
        .expect("valid bundled Pyannote speaker descriptor")
    });
    &DESCRIPTOR
}
pub(crate) fn protocol() -> &'static SpeechProtocol {
    &descriptor().protocol
}
pub(crate) fn model_ids() -> impl Iterator<Item = &'static str> {
    descriptor().models.iter().map(|model| model.id.as_str())
}
pub(crate) fn canonical_model(id: &str) -> Result<&'static str, String> {
    descriptor()
        .models
        .iter()
        .find(|candidate| candidate.id == id)
        .map(|model| model.id.as_str())
        .ok_or_else(|| "Unknown canonical Pyannote speaker model.".into())
}

pub(crate) fn missing_model_files(id: &str, directory: &Path) -> Vec<String> {
    let Some(model) = descriptor().models.iter().find(|model| model.id == id) else {
        return vec!["canonical speaker descriptor".into()];
    };
    model
        .required_files
        .iter()
        .filter(|name| !directory.join(name).is_file())
        .cloned()
        .collect()
}
pub(crate) fn related_assets(id: &str) -> &'static [RelatedAsset] {
    descriptor()
        .models
        .iter()
        .find(|model| model.id == id)
        .map(|model| model.related_assets.as_slice())
        .unwrap_or_default()
}

fn environment_spec() -> crate::owned_python_environment::PythonEnvironmentSpec {
    crate::owned_python_environment::PythonEnvironmentSpec {
        adapter_version: &protocol().adapter_version,
        requirements: include_str!("../resources/python/vox_jot_pyannote/requirements.txt"),
        imports: "import os; os.environ[\"PYANNOTE_METRICS_ENABLED\"]=\"0\"; import torch, torchaudio, pyannote.audio, numpy, yaml, fastapi, uvicorn",
    }
}
pub(crate) fn environment_dir(data: &Path) -> PathBuf {
    data.join("pyannote-runtime")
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
        return Err("The bundled Pyannote speaker adapter does not match this app.".into());
    }
    if !crate::owned_speech_runtime::runtime_protocol_is_current(core)
        || crate::owned_speech_runtime::managed_python_path(core).is_none()
    {
        return Err("Prepare the app-managed Python core through Model Hub.".into());
    }
    let mut command = std::process::Command::new(python);
    command
        .args(["-m", "vox_jot_pyannote.app"])
        .arg(core)
        .current_dir(adapter.parent().ok_or("Missing speaker adapter parent.")?)
        .env("PYTHONUNBUFFERED", "1")
        .env_remove("HF_TOKEN")
        .env_remove("HUGGINGFACE_HUB_TOKEN")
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
    crate::owned_pcm::OwnedPcmModel::prepare_background(
        owner,
        session,
        source,
        canonical_model(id)?,
        gate,
        cancellation,
        crate::owned_pcm::PcmContract {
            label: "Pyannote speaker",
            min_pcm_samples: 1,
            max_pcm_samples: descriptor().max_pcm_samples,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn canonical_speakers_require_every_local_component() {
        for id in model_ids() {
            let dir = tempfile::tempdir().unwrap();
            assert_eq!(canonical_model(id).unwrap(), id);
            let missing = missing_model_files(id, dir.path());
            assert!(missing.contains(&"config.yaml".to_string()));
            assert!(missing
                .iter()
                .any(|path| path.ends_with("pytorch_model.bin")));
            for name in &missing {
                let path = dir.path().join(name);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, b"fixture").unwrap();
            }
            assert!(missing_model_files(id, dir.path()).is_empty());
        }
        for alias in [
            "Revai/reverb-diarization-v2",
            "pyannote/speaker-diarization-3.1",
            "",
        ] {
            assert!(canonical_model(alias).is_err());
        }
        assert!(protocol()
            .capabilities
            .iter()
            .any(|name| name == "execution-device"));
        assert_eq!(
            related_assets("reverb-diarization-v2")[0].folder,
            "embedding"
        );
        assert!(related_assets("pyannote-community-1").is_empty());
    }
    #[cfg(not(feature = "ci-mock-transcription"))]
    #[test]
    #[ignore = "requires the managed Python core; installs the product environment outside inference"]
    fn real_fresh_app_managed_environment_prepares_and_cancelled_setup_stays_unready() {
        let core =
            PathBuf::from(std::env::var("VOX_JOT_TEST_PYANNOTE_CORE").expect("managed core"));
        let environment =
            PathBuf::from(std::env::var("VOX_JOT_TEST_PYANNOTE_ENV").expect("environment"));
        let started = std::time::Instant::now();
        let python = prepare_environment(&environment, &core, &|| false).unwrap();
        assert!(environment_is_prepared(&environment, &core));
        println!("pyannote_environment_ms={}", started.elapsed().as_millis());
        let absent = tempfile::tempdir().unwrap();
        let cancelled = absent.path().join("cancelled");
        assert!(prepare_environment(&cancelled, &core, &|| true).is_err());
        assert!(!cancelled.exists());
        let output = std::process::Command::new(python).args(["-c", "import json,importlib.metadata; print(json.dumps({d.metadata['Name']:d.version for d in importlib.metadata.distributions()},sort_keys=True))"]).output().unwrap();
        assert!(output.status.success());
        println!(
            "pyannote_packages={}",
            String::from_utf8_lossy(&output.stdout).trim()
        );
    }
    #[cfg(not(feature = "ci-mock-transcription"))]
    #[test]
    #[ignore = "requires three complete canonical speaker snapshots, prepared managed environment and real PCM fixture"]
    fn real_owned_models_reuse_warm_weights_cancel_yield_restart_and_reap() {
        use crate::cancellation::Cancellation;
        use crate::inference_admission::{InferenceAdmission, Priority};
        use crate::owned_speech_runtime::OwnedSpeechRuntime;
        use std::sync::Arc;
        use std::time::{Duration, Instant};
        let core =
            PathBuf::from(std::env::var("VOX_JOT_TEST_PYANNOTE_CORE").expect("managed core"));
        let environment =
            PathBuf::from(std::env::var("VOX_JOT_TEST_PYANNOTE_ENV").expect("environment"));
        assert!(environment_is_prepared(&environment, &core));
        let python = crate::owned_python_environment::python(&environment);
        let root = PathBuf::from(std::env::var("VOX_JOT_TEST_PYANNOTE_MODELS").expect("models"));
        let audio_path =
            PathBuf::from(std::env::var("VOX_JOT_TEST_PYANNOTE_AUDIO").expect("fixture"));
        let mut wav = hound::WavReader::open(audio_path).unwrap();
        assert_eq!((wav.spec().sample_rate, wav.spec().channels), (16000, 1));
        let audio = wav
            .samples::<i16>()
            .map(|v| v.unwrap() as f32 / 32768.0)
            .collect::<Vec<_>>();
        let adapter =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/python/vox_jot_pyannote");
        let owner = Arc::new(OwnedSpeechRuntime::default());
        let gate = Arc::new(InferenceAdmission::default());
        let token = Cancellation::default();
        let cancelled = Cancellation::default();
        cancelled.cancel();
        for id in model_ids() {
            let source = root.join(id).to_string_lossy().into_owned();
            let admission = gate.acquire(Priority::Background, &token).unwrap();
            let session = owner
                .ensure_started_with_protocol(protocol(), || command(&python, &adapter, &core))
                .unwrap();
            let generation = owner.process_id().unwrap();
            let start = Instant::now();
            let mut model = prepare(
                owner.clone(),
                session.clone(),
                source.clone(),
                id,
                gate.clone(),
                &token,
            )
            .unwrap();
            println!("{id}_prepare_ms={}", start.elapsed().as_millis());
            let mut outputs = Vec::new();
            for _ in 0..3 {
                let start = Instant::now();
                let result = model.diarize(&audio, &token).unwrap();
                println!(
                    "{id}_inference_us={} turns={:?}",
                    start.elapsed().as_micros(),
                    result.speaker_turns
                );
                assert!(!result.speaker_turns.is_empty());
                let duration_ms = (audio.len() as u64) * 1000 / 16_000;
                assert!(result
                    .speaker_turns
                    .iter()
                    .all(|turn| turn.source_model_id == id
                        && turn.start_ms < turn.end_ms
                        && turn.end_ms <= duration_ms + 1));
                assert_eq!(result.timing_ms.unwrap()["model_load"], 0);
                outputs.push(result.speaker_turns);
            }
            assert!(outputs.iter().all(|turns| turns == &outputs[0]));
            assert_eq!(owner.process_id(), Some(generation));
            assert!(model.diarize(&audio, &cancelled).is_err());
            assert!(model.diarize(&[], &token).is_err());
            assert_eq!(owner.process_id(), Some(generation));
            model.release_cached(&token).unwrap();
            let start = Instant::now();
            let model = prepare(
                owner.clone(),
                session.clone(),
                source.clone(),
                id,
                gate.clone(),
                &token,
            )
            .unwrap();
            println!("{id}_cached_reclaim_us={}", start.elapsed().as_micros());
            drop(admission);
            let interrupted = Arc::new(Cancellation::default());
            let (worker_token, worker_gate) = (interrupted.clone(), gate.clone());
            let extended = audio.repeat(3);
            let worker = std::thread::spawn(move || {
                let _admission = worker_gate
                    .acquire(Priority::Background, &worker_token)
                    .unwrap();
                assert!(model.diarize(&extended, &worker_token).is_err());
            });
            std::thread::sleep(Duration::from_millis(50));
            let start = Instant::now();
            interrupted.cancel();
            worker.join().unwrap();
            println!("{id}_active_cancel_us={}", start.elapsed().as_micros());
            assert!(owner.process_id().is_none());
            let next = owner
                .ensure_started_with_protocol(protocol(), || command(&python, &adapter, &core))
                .unwrap();
            owner.stop_session(&session);
            assert!(next.is_active());
            // Recording demand interrupts a dispatched cold model load, too.
            let (worker_gate, worker_owner, worker_session, worker_source) =
                (gate.clone(), owner.clone(), next.clone(), source.clone());
            let loading = std::thread::spawn(move || {
                let token = Cancellation::default();
                let _admission = worker_gate.acquire(Priority::Background, &token).unwrap();
                assert!(prepare(
                    worker_owner,
                    worker_session,
                    worker_source,
                    id,
                    worker_gate,
                    &token
                )
                .is_err());
            });
            std::thread::sleep(Duration::from_millis(50));
            let start = Instant::now();
            let recording = gate.reserve_dictation();
            loading.join().unwrap();
            println!("{id}_cold_yield_us={}", start.elapsed().as_micros());
            assert!(owner.process_id().is_none());
            drop(recording);
        }
        gate.close();
        owner.stop();
        assert!(owner.process_id().is_none());
    }
}
