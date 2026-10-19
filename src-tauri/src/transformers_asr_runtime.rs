//! Canonical Granite/Cohere preparation and its private warm file-ASR contract.
use crate::owned_speech_runtime::SpeechProtocol;
use std::path::{Path, PathBuf};

#[derive(serde::Deserialize, PartialEq, Eq)]
struct Descriptor {
    #[serde(flatten)]
    protocol: SpeechProtocol,
    min_pcm_samples: usize,
    max_pcm_samples: usize,
    models: Vec<ModelDescriptor>,
}
#[derive(serde::Deserialize, PartialEq, Eq)]
struct ModelDescriptor {
    id: String,
    model_type: String,
    required_files: Vec<String>,
}
fn descriptor() -> &'static Descriptor {
    static DESCRIPTOR: std::sync::LazyLock<Descriptor> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../resources/python/vox_jot_transformers_asr/protocol.json"
        ))
        .expect("valid bundled Transformers ASR descriptor")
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
        .ok_or_else(|| "Unknown canonical Transformers ASR model.".into())
}

pub(crate) fn missing_model_files(id: &str, directory: &Path) -> Vec<String> {
    let Some(model) = descriptor().models.iter().find(|model| model.id == id) else {
        return vec!["canonical model descriptor".into()];
    };
    let mut missing: Vec<String> = model
        .required_files
        .iter()
        .filter(|name| !directory.join(name).is_file())
        .cloned()
        .collect();
    if missing.iter().any(|name| name == "config.json") {
        return missing;
    }
    let config = std::fs::read(directory.join("config.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    if config
        .as_ref()
        .and_then(|value| value["model_type"].as_str())
        != Some(model.model_type.as_str())
    {
        missing.push("config.json: canonical model type".into());
    }
    if !directory.join("model.safetensors").is_file()
        && directory.join("model.safetensors.index.json").is_file()
    {
        let index = std::fs::read(directory.join("model.safetensors.index.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
        match index
            .as_ref()
            .and_then(|value| value["weight_map"].as_object())
            .filter(|map| !map.is_empty())
        {
            Some(weights) => {
                let mut shards = std::collections::BTreeSet::new();
                for value in weights.values() {
                    let Some(name) = value.as_str().filter(|name| {
                        Path::new(name).file_name().and_then(|part| part.to_str()) == Some(*name)
                            && name.ends_with(".safetensors")
                    }) else {
                        missing.push("model.safetensors.index.json: confined shard path".into());
                        continue;
                    };
                    if !directory.join(name).is_file() {
                        shards.insert(name.to_string());
                    }
                }
                missing.extend(shards);
            }
            None => missing.push("model.safetensors.index.json: complete weight map".into()),
        }
    }
    missing
}
fn environment_spec() -> crate::owned_python_environment::PythonEnvironmentSpec {
    crate::owned_python_environment::PythonEnvironmentSpec {
        adapter_version: &protocol().adapter_version,
        requirements: include_str!("../resources/python/vox_jot_transformers_asr/requirements.txt"),
        imports: "import torch, torchaudio; from transformers import AutoProcessor, AutoModelForSpeechSeq2Seq, CohereAsrForConditionalGeneration, GraniteSpeechForConditionalGeneration; import numpy, librosa, fastapi, uvicorn, sentencepiece",
    }
}
pub(crate) fn environment_dir(data: &Path) -> PathBuf {
    data.join("transformers-asr-runtime")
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
        return Err("The bundled Transformers ASR adapter does not match this app.".into());
    }
    if !crate::owned_speech_runtime::runtime_protocol_is_current(core)
        || crate::owned_speech_runtime::managed_python_path(core).is_none()
    {
        return Err("Prepare the app-managed Python core through Model Hub.".into());
    }
    let mut command = std::process::Command::new(python);
    command
        .args(["-m", "vox_jot_transformers_asr.app"])
        .arg(core)
        .current_dir(adapter.parent().ok_or("Missing ASR adapter parent.")?)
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
    crate::owned_pcm::OwnedPcmModel::prepare_background(
        owner,
        session,
        source,
        canonical_model(id)?,
        gate,
        cancellation,
        crate::owned_pcm::PcmContract {
            label: "Transformers ASR",
            min_pcm_samples: descriptor().min_pcm_samples,
            max_pcm_samples: descriptor().max_pcm_samples,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_canonical_models_use_the_owned_pcm_contract() {
        for id in ["granite-speech-4-1-2b", "cohere-transcribe-03-2026"] {
            assert_eq!(canonical_model(id).unwrap(), id);
            assert!(crate::speech_analysis::model_uses_owned_transformers_asr(
                id
            ));
        }
        for id in [
            "ibm-granite/granite-speech-4.1-2b",
            "CohereLabs/cohere-transcribe-03-2026",
            "whisper-diarization",
            "",
        ] {
            assert!(canonical_model(id).is_err());
        }
        assert!(protocol()
            .capabilities
            .iter()
            .any(|value| value == "pcm-transcription"));
        assert_eq!(descriptor().models.len(), 2);
        assert_eq!(descriptor().max_pcm_samples, 16_000 * 7200);
    }
    #[test]
    fn snapshot_readiness_requires_native_type_processor_and_every_confined_shard() {
        let directory = tempfile::tempdir().unwrap();
        let id = "granite-speech-4-1-2b";
        let model = descriptor()
            .models
            .iter()
            .find(|model| model.id == id)
            .unwrap();
        for name in &model.required_files {
            std::fs::write(directory.path().join(name), "{}").unwrap();
        }
        let config = directory.path().join("config.json");
        std::fs::write(
            &config,
            serde_json::to_vec(&serde_json::json!({"model_type":"granite_speech"})).unwrap(),
        )
        .unwrap();
        let index = directory.path().join("model.safetensors.index.json");
        for shard in [
            "missing.safetensors",
            "../escape.safetensors",
            "/escape.safetensors",
            "unsafe.bin",
        ] {
            std::fs::write(
                &index,
                serde_json::to_vec(&serde_json::json!({"weight_map":{"parameter":shard}})).unwrap(),
            )
            .unwrap();
            assert!(!missing_model_files(id, directory.path()).is_empty());
        }
        std::fs::write(
            &index,
            serde_json::to_vec(
                &serde_json::json!({"weight_map":{"parameter":"weights.safetensors"}}),
            )
            .unwrap(),
        )
        .unwrap();
        std::fs::write(directory.path().join("weights.safetensors"), b"fixture").unwrap();
        assert!(missing_model_files(id, directory.path()).is_empty());
        std::fs::write(config, "{}").unwrap();
        assert!(!missing_model_files(id, directory.path()).is_empty());
        assert!(!missing_model_files("alias", directory.path()).is_empty());
    }

    #[cfg(not(feature = "ci-mock-transcription"))]
    #[test]
    #[ignore = "requires the managed Python core; installs the product environment outside inference"]
    fn real_fresh_app_managed_environment_prepares_and_cancelled_setup_stays_unready() {
        let core =
            PathBuf::from(std::env::var("VOX_JOT_TEST_TRANSFORMERS_CORE").expect("managed core"));
        let environment =
            PathBuf::from(std::env::var("VOX_JOT_TEST_TRANSFORMERS_ENV").expect("environment"));
        let started = std::time::Instant::now();
        let python = prepare_environment(&environment, &core, &|| false).unwrap();
        assert!(environment_is_prepared(&environment, &core));
        println!(
            "transformers_environment_ms={}",
            started.elapsed().as_millis()
        );
        let absent = tempfile::tempdir().unwrap();
        let cancelled = absent.path().join("cancelled");
        assert!(prepare_environment(&cancelled, &core, &|| true).is_err());
        assert!(!cancelled.exists());
        let output = std::process::Command::new(python).args(["-c", "import json,importlib.metadata; print(json.dumps({d.metadata['Name']:d.version for d in importlib.metadata.distributions()},sort_keys=True))"]).output().unwrap();
        assert!(output.status.success());
        println!(
            "transformers_packages={}",
            String::from_utf8_lossy(&output.stdout).trim()
        );
    }

    #[cfg(not(feature = "ci-mock-transcription"))]
    #[test]
    #[ignore = "requires both canonical snapshots, prepared managed environment and real PCM fixture"]
    fn real_owned_models_reuse_warm_weights_cancel_yield_restart_and_reap() {
        use crate::cancellation::Cancellation;
        use crate::inference_admission::{InferenceAdmission, Priority};
        use crate::owned_speech_runtime::OwnedSpeechRuntime;
        use std::sync::Arc;
        use std::time::{Duration, Instant};
        let core =
            PathBuf::from(std::env::var("VOX_JOT_TEST_TRANSFORMERS_CORE").expect("managed core"));
        let environment =
            PathBuf::from(std::env::var("VOX_JOT_TEST_TRANSFORMERS_ENV").expect("environment"));
        assert!(environment_is_prepared(&environment, &core));
        let python = crate::owned_python_environment::python(&environment);
        let root =
            PathBuf::from(std::env::var("VOX_JOT_TEST_TRANSFORMERS_MODELS").expect("models"));
        let audio_path =
            PathBuf::from(std::env::var("VOX_JOT_TEST_TRANSFORMERS_AUDIO").expect("fixture"));
        let mut wav = hound::WavReader::open(audio_path).unwrap();
        assert_eq!((wav.spec().sample_rate, wav.spec().channels), (16000, 1));
        let audio = wav
            .samples::<i16>()
            .map(|v| v.unwrap() as f32 / 32768.0)
            .collect::<Vec<_>>();
        let adapter =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/python/vox_jot_transformers_asr");
        let owner = Arc::new(OwnedSpeechRuntime::default());
        let gate = Arc::new(InferenceAdmission::default());
        let token = Cancellation::default();
        let cancelled = Cancellation::default();
        cancelled.cancel();
        for id in ["granite-speech-4-1-2b", "cohere-transcribe-03-2026"] {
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
            let mut texts = Vec::new();
            for _ in 0..3 {
                let start = Instant::now();
                let result = model
                    .transcribe_with_policy(
                        &audio,
                        16000,
                        &token,
                        true,
                        crate::managers::TranscriptionTextPolicy::ProviderText,
                    )
                    .unwrap();
                println!(
                    "{id}_inference_us={} text={}",
                    start.elapsed().as_micros(),
                    result.text
                );
                assert!(!result.text.trim().is_empty());
                assert_eq!(result.timing_ms.unwrap()["model_load"], 0);
                texts.push(result.text);
            }
            assert!(texts.iter().all(|text| text == &texts[0]));
            assert_eq!(owner.process_id(), Some(generation));
            assert!(model.transcribe(&audio, 16000, &cancelled, true).is_err());
            assert!(model.transcribe(&[], 16000, &token, true).is_err());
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
                assert!(model
                    .transcribe_with_policy(
                        &extended,
                        16000,
                        &worker_token,
                        true,
                        crate::managers::TranscriptionTextPolicy::ProviderText
                    )
                    .is_err());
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
