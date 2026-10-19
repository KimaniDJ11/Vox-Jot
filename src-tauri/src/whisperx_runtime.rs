//! Canonical WhisperX preparation and its private warm file-ASR contract.
use crate::owned_speech_runtime::SpeechProtocol;
use std::path::{Path, PathBuf};

#[derive(serde::Deserialize, PartialEq, Eq)]
struct Descriptor {
    #[serde(flatten)]
    protocol: SpeechProtocol,
    min_pcm_samples: usize,
    max_pcm_samples: usize,
    assets: Vec<BundledAsset>,
    models: Vec<ModelDescriptor>,
}
#[derive(serde::Deserialize, PartialEq, Eq)]
struct BundledAsset {
    path: String,
    sha256: String,
    bytes: u64,
}
#[derive(serde::Deserialize, PartialEq, Eq)]
struct ModelDescriptor {
    id: String,
    required_files: Vec<String>,
    speaker: SpeakerComponent,
}
#[derive(serde::Deserialize, PartialEq, Eq)]
pub(crate) struct SpeakerComponent {
    pub(crate) model_id: String,
    pub(crate) folder: String,
    repo_id: String,
}
pub(crate) fn speaker_component() -> &'static SpeakerComponent {
    &descriptor().models[0].speaker
}
pub(crate) fn related_assets() -> Vec<crate::pyannote_runtime::RelatedAsset> {
    let speaker = speaker_component();
    let mut assets = vec![crate::pyannote_runtime::RelatedAsset {
        folder: speaker.folder.clone(),
        repo_id: speaker.repo_id.clone(),
        gated: true,
    }];
    assets.extend(
        crate::pyannote_runtime::related_assets(&speaker.model_id)
            .iter()
            .map(|asset| crate::pyannote_runtime::RelatedAsset {
                folder: format!("{}/{}", speaker.folder, asset.folder),
                repo_id: asset.repo_id.clone(),
                gated: asset.gated,
            }),
    );
    assets
}
fn descriptor() -> &'static Descriptor {
    static DESCRIPTOR: std::sync::LazyLock<Descriptor> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../resources/python/vox_jot_whisperx/protocol.json"
        ))
        .expect("valid bundled WhisperX ASR descriptor")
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
        .ok_or_else(|| "Unknown canonical WhisperX ASR model.".into())
}

pub(crate) fn missing_model_files(id: &str, directory: &Path) -> Vec<String> {
    let Some(model) = descriptor().models.iter().find(|model| model.id == id) else {
        return vec!["canonical model descriptor".into()];
    };
    let mut missing: Vec<String> = model
        .required_files
        .iter()
        .filter(|name| {
            directory
                .join(name)
                .metadata()
                .map_or(true, |metadata| !metadata.is_file() || metadata.len() == 0)
        })
        .cloned()
        .collect();
    missing.extend(
        crate::pyannote_runtime::missing_model_files(
            &model.speaker.model_id,
            &directory.join(&model.speaker.folder),
        )
        .into_iter()
        .map(|name| format!("{}/{}", model.speaker.folder, name)),
    );
    missing
}

fn environment_spec() -> crate::owned_python_environment::PythonEnvironmentSpec {
    crate::owned_python_environment::PythonEnvironmentSpec {
        adapter_version: &protocol().adapter_version,
        requirements: include_str!("../resources/python/vox_jot_whisperx/requirements.txt"),
        imports: "import torch, torchaudio, omegaconf, ctranslate2, pyannote.audio, fastapi, uvicorn; from transformers import Pipeline; from faster_whisper import WhisperModel",
    }
}
fn validate_bundled_assets(adapter: &Path) -> Result<(), String> {
    use sha2::Digest;
    for asset in &descriptor().assets {
        let bytes = std::fs::read(adapter.join(&asset.path))
            .map_err(|_| "The bundled WhisperX assets are missing.")?;
        if bytes.len() as u64 != asset.bytes
            || hex::encode(sha2::Sha256::digest(&bytes)) != asset.sha256
        {
            return Err("The bundled WhisperX assets failed integrity validation.".into());
        }
    }
    Ok(())
}
#[cfg(any(test, not(feature = "ci-mock-transcription")))]
pub(crate) fn canonical_speaker_turns(
    mut turns: Vec<crate::speech_analysis::SpeakerTurn>,
) -> Vec<crate::speech_analysis::SpeakerTurn> {
    for turn in &mut turns {
        turn.source_model_id = descriptor().models[0].id.clone();
    }
    turns
}
pub(crate) fn environment_dir(data: &Path) -> PathBuf {
    data.join("whisperx-runtime")
        .join(&protocol().adapter_version)
        .join("environment")
}
pub(crate) fn environment_is_prepared(environment: &Path, core: &Path) -> bool {
    crate::owned_python_environment::is_prepared(environment, core, &environment_spec())
}
pub(crate) fn prepare_environment(
    environment: &Path,
    core: &Path,
    adapter: &Path,
    cancelled: &impl Fn() -> bool,
) -> Result<PathBuf, String> {
    if cancelled() {
        return Err("WhisperX setup was cancelled.".into());
    }
    if environment_is_prepared(environment, core) {
        return Ok(crate::owned_python_environment::python(environment));
    }
    // Bundled model/feature integrity is prepared once outside inference.
    validate_bundled_assets(adapter)?;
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
        return Err("The bundled WhisperX ASR adapter does not match this app.".into());
    }
    if !crate::owned_speech_runtime::runtime_protocol_is_current(core)
        || crate::owned_speech_runtime::managed_python_path(core).is_none()
    {
        return Err("Prepare the app-managed Python core through Model Hub.".into());
    }
    let mut command = std::process::Command::new(python);
    command
        .args(["-m", "vox_jot_whisperx.app"])
        .arg(core)
        .current_dir(adapter.parent().ok_or("Missing ASR adapter parent.")?)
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
            label: "WhisperX ASR",
            min_pcm_samples: descriptor().min_pcm_samples,
            max_pcm_samples: descriptor().max_pcm_samples,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn canonical_checkpoint_requires_every_local_asset_and_no_empty_files() {
        let id = "whisper-diarization";
        assert_eq!(canonical_model(id).unwrap(), id);
        for alias in ["large-v3", "Systran/faster-whisper-large-v3", "unknown"] {
            assert!(canonical_model(alias).is_err());
        }
        let directory = tempfile::tempdir().unwrap();
        let missing = missing_model_files(id, directory.path());
        assert_eq!(missing.len(), 8);
        for name in missing {
            let path = directory.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"fixture").unwrap();
        }
        assert!(missing_model_files(id, directory.path()).is_empty());
        std::fs::write(directory.path().join("tokenizer.json"), b"").unwrap();
        assert_eq!(
            missing_model_files(id, directory.path()),
            vec!["tokenizer.json"]
        );
        assert!(protocol()
            .capabilities
            .iter()
            .any(|cap| cap == "timed-transcription"));
        assert_eq!(descriptor().assets.len(), 2);
    }
    #[test]
    fn bundled_assets_fail_integrity_before_preparation_and_preserve_speaker_data() {
        let absent = tempfile::tempdir().unwrap();
        assert!(validate_bundled_assets(absent.path()).is_err());
        std::fs::create_dir_all(absent.path().join("assets")).unwrap();
        std::fs::write(absent.path().join("assets/pytorch_model.bin"), b"truncated").unwrap();
        assert!(validate_bundled_assets(absent.path()).is_err());
        let output = canonical_speaker_turns(vec![crate::speech_analysis::SpeakerTurn {
            source_model_id: "pyannote-3-1".into(),
            speaker_id: "A".into(),
            start_ms: 10,
            end_ms: 25,
            confidence: None,
        }]);
        assert_eq!(output[0].source_model_id, "whisper-diarization");
        assert_eq!(output[0].speaker_id, "A");
        assert_eq!((output[0].start_ms, output[0].end_ms), (10, 25));
    }
    #[cfg(not(feature = "ci-mock-transcription"))]
    #[test]
    #[ignore = "requires the complete combined canonical model, prepared speaker environment and real PCM fixture"]
    fn real_combined_speaker_model_reuses_weights_and_keeps_whisperx_provenance() {
        use crate::cancellation::Cancellation;
        use crate::inference_admission::{InferenceAdmission, Priority};
        use crate::owned_speech_runtime::OwnedSpeechRuntime;
        use std::sync::Arc;
        use std::time::Instant;
        let core = PathBuf::from(std::env::var("VOX_JOT_TEST_WHISPERX_CORE").unwrap());
        let environment =
            PathBuf::from(std::env::var("VOX_JOT_TEST_WHISPERX_SPEAKER_ENV").unwrap());
        assert!(crate::pyannote_runtime::environment_is_prepared(
            &environment,
            &core
        ));
        let python = crate::owned_python_environment::python(&environment);
        let adapter =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/python/vox_jot_pyannote");
        let model_root = PathBuf::from(std::env::var("VOX_JOT_TEST_WHISPERX_MODELS").unwrap())
            .join("whisper-diarization");
        assert!(missing_model_files("whisper-diarization", &model_root).is_empty());
        let speaker = speaker_component();
        let source = model_root
            .join(&speaker.folder)
            .to_string_lossy()
            .into_owned();
        let mut reader =
            hound::WavReader::open(std::env::var("VOX_JOT_TEST_WHISPERX_AUDIO").unwrap()).unwrap();
        let audio = reader
            .samples::<i16>()
            .map(|sample| sample.unwrap() as f32 / 32768.0)
            .collect::<Vec<_>>();
        let owner = Arc::new(OwnedSpeechRuntime::default());
        let gate = Arc::new(InferenceAdmission::default());
        let token = Cancellation::default();
        let _admission = gate.acquire(Priority::Background, &token).unwrap();
        let session = owner
            .ensure_started_with_protocol(crate::pyannote_runtime::protocol(), || {
                crate::pyannote_runtime::command(&python, &adapter, &core)
            })
            .unwrap();
        let start = Instant::now();
        let mut model = crate::pyannote_runtime::prepare(
            owner.clone(),
            session.clone(),
            source,
            speaker.model_id.as_str(),
            gate,
            &token,
        )
        .unwrap();
        println!("whisper_speaker_prepare_ms={}", start.elapsed().as_millis());
        for _ in 0..3 {
            let start = Instant::now();
            let response = model.diarize(&audio, &token).unwrap();
            let turns = canonical_speaker_turns(response.speaker_turns);
            println!(
                "whisper_speaker_inference_us={} turns={:?}",
                start.elapsed().as_micros(),
                turns
            );
            assert!(!turns.is_empty());
            assert!(turns
                .iter()
                .all(|turn| turn.source_model_id == "whisper-diarization"
                    && turn.start_ms < turn.end_ms
                    && turn.end_ms <= audio.len() as u64 * 1000 / 16000 + 1));
            assert_eq!(response.timing_ms.unwrap()["model_load"], 0);
        }
        model.release_cached(&token).unwrap();
        owner.stop();
        assert!(!session.is_active());
    }
    #[cfg(not(feature = "ci-mock-transcription"))]
    #[test]
    #[ignore = "requires the managed Python core; installs the product environment outside inference"]
    fn real_fresh_app_managed_environment_prepares_and_cancelled_setup_stays_unready() {
        let core =
            PathBuf::from(std::env::var("VOX_JOT_TEST_WHISPERX_CORE").expect("managed core"));
        let environment =
            PathBuf::from(std::env::var("VOX_JOT_TEST_WHISPERX_ENV").expect("environment"));
        let started = std::time::Instant::now();
        let adapter =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/python/vox_jot_whisperx");
        let python = prepare_environment(&environment, &core, &adapter, &|| false).unwrap();
        assert!(environment_is_prepared(&environment, &core));
        println!("whisperx_environment_ms={}", started.elapsed().as_millis());
        let absent = tempfile::tempdir().unwrap();
        let cancelled = absent.path().join("cancelled");
        assert!(prepare_environment(&cancelled, &core, &adapter, &|| true).is_err());
        assert!(!cancelled.exists());
        let output = std::process::Command::new(python).args(["-c", "import json,importlib.metadata; print(json.dumps({d.metadata['Name']:d.version for d in importlib.metadata.distributions()},sort_keys=True))"]).output().unwrap();
        assert!(output.status.success());
        println!(
            "whisperx_packages={}",
            String::from_utf8_lossy(&output.stdout).trim()
        );
    }

    #[cfg(not(feature = "ci-mock-transcription"))]
    #[test]
    #[ignore = "requires the canonical snapshot, prepared managed environment and real PCM fixture"]
    fn real_owned_models_reuse_warm_weights_cancel_yield_restart_and_reap() {
        use crate::cancellation::Cancellation;
        use crate::inference_admission::{InferenceAdmission, Priority};
        use crate::owned_speech_runtime::OwnedSpeechRuntime;
        use std::sync::Arc;
        use std::time::{Duration, Instant};
        let core =
            PathBuf::from(std::env::var("VOX_JOT_TEST_WHISPERX_CORE").expect("managed core"));
        let environment =
            PathBuf::from(std::env::var("VOX_JOT_TEST_WHISPERX_ENV").expect("environment"));
        assert!(environment_is_prepared(&environment, &core));
        let python = crate::owned_python_environment::python(&environment);
        let root = PathBuf::from(std::env::var("VOX_JOT_TEST_WHISPERX_MODELS").expect("models"));
        let audio_path =
            PathBuf::from(std::env::var("VOX_JOT_TEST_WHISPERX_AUDIO").expect("fixture"));
        let mut wav = hound::WavReader::open(audio_path).unwrap();
        assert_eq!((wav.spec().sample_rate, wav.spec().channels), (16000, 1));
        let audio = wav
            .samples::<i16>()
            .map(|v| v.unwrap() as f32 / 32768.0)
            .collect::<Vec<_>>();
        let adapter =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/python/vox_jot_whisperx");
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
            let mut texts = Vec::new();
            for _ in 0..3 {
                let start = Instant::now();
                let result = model
                    .transcribe_with_segments(
                        &audio,
                        16000,
                        &token,
                        true,
                        crate::managers::TranscriptionTextPolicy::ProviderText,
                        true,
                    )
                    .unwrap();
                println!(
                    "{id}_inference_us={} text={}",
                    start.elapsed().as_micros(),
                    result.text
                );
                assert!(!result.text.trim().is_empty());
                assert!(!result.segments.is_empty());
                assert!(result
                    .segments
                    .iter()
                    .all(|segment| segment.start_ms < segment.end_ms
                        && segment.end_ms <= audio.len() as u64 * 1000 / 16000 + 1));
                println!("{id}_segments={:?}", result.segments);
                assert_eq!(
                    session.execution_device(),
                    Some(crate::owned_speech_runtime::SpeechExecutionDevice::Cpu)
                );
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
                    .transcribe_with_segments(
                        &extended,
                        16000,
                        &worker_token,
                        true,
                        crate::managers::TranscriptionTextPolicy::ProviderText,
                        true,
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
