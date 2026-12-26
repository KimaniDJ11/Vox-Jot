//! MLX STT carries a negotiated owned session and server-owned model lease.
//! No fixed port, health adoption, global lease map, endpoint repair or replay.

use crate::owned_speech_runtime::SpeechProtocol;
use std::path::{Path, PathBuf};
#[cfg(all(test, unix))]
use std::process::Command;
#[cfg(all(test, unix))]
use std::time::Duration;

#[cfg(any(
    not(feature = "ci-mock-transcription"),
    all(test, target_os = "macos", target_arch = "aarch64")
))]
mod engine;
#[cfg(not(feature = "ci-mock-transcription"))]
pub(crate) use engine::{command, MlxSttEngine};

pub(crate) fn protocol() -> &'static SpeechProtocol {
    &descriptor().protocol
}

#[derive(serde::Deserialize, PartialEq, Eq)]
struct MlxDescriptor {
    #[serde(flatten)]
    protocol: SpeechProtocol,
    max_pcm_samples: usize,
}
fn descriptor() -> &'static MlxDescriptor {
    static PROTOCOL: std::sync::LazyLock<MlxDescriptor> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../resources/python/vox_jot_mlx/protocol.json"
        ))
        .expect("bundled MLX protocol must be valid")
    });
    &PROTOCOL
}

pub(crate) fn environment_dir(app_data: &Path) -> PathBuf {
    app_data
        .join("mlx-stt-runtime")
        .join(&protocol().adapter_version)
        .join("environment")
}

fn environment_spec() -> crate::owned_python_environment::PythonEnvironmentSpec {
    crate::owned_python_environment::PythonEnvironmentSpec {
        adapter_version: &protocol().adapter_version,
        requirements: include_str!("../resources/python/vox_jot_mlx/requirements.txt"),
        imports: "import mlx.core, mlx_audio, numpy, transformers, jinja2, fastapi, uvicorn, websockets; from mlx_audio.stt import utils; from mlx_audio.vad import load; assert fastapi.__version__ == '0.143.0'; assert jinja2.__version__ == '3.1.6'",
    }
}
pub(crate) fn environment_is_prepared(environment: &Path, core: &Path) -> bool {
    crate::owned_python_environment::is_prepared(environment, core, &environment_spec())
}
pub(crate) fn prepare_environment(
    environment: &Path,
    core: &Path,
    cancellation: &crate::cancellation::Cancellation,
    shutdown: impl Fn() -> bool,
) -> Result<PathBuf, String> {
    crate::owned_python_environment::prepare(environment, core, &environment_spec(), &|| {
        cancellation.is_cancelled() || shutdown()
    })
}

#[cfg(all(test, unix))]
mod tests {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    use super::engine::{command, MlxSttEngine};
    use super::*;
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    use crate::owned_speech_runtime::OwnedSpeechRuntime;
    use std::sync::Arc;

    #[cfg(unix)]
    #[test]
    fn setup_cancellation_reaps_only_its_owned_process_group() {
        let directory = tempfile::tempdir().unwrap();
        let child_pid_file = directory.path().join("owned-child.pid");
        let mut foreign = Command::new("/bin/sleep").arg("60").spawn().unwrap();
        let cancellation = Arc::new(crate::cancellation::Cancellation::default());
        let cancel = Arc::clone(&cancellation);
        let path = child_pid_file.clone();
        let worker = std::thread::spawn(move || {
            let mut command = Command::new("/bin/sh");
            command
                .arg("-c")
                .arg("sleep 60 & echo $! > \"$1\"; wait")
                .arg("owned-setup")
                .arg(path);
            crate::owned_python_environment::run_setup(command, &|| cancel.is_cancelled())
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let pid = loop {
            if let Some(pid) = std::fs::read_to_string(&child_pid_file)
                .ok()
                .and_then(|text| text.trim().parse::<i32>().ok())
            {
                break Some(pid);
            }
            if std::time::Instant::now() >= deadline {
                break None;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        let start = std::time::Instant::now();
        cancellation.cancel();
        assert!(worker.join().unwrap().unwrap_err().contains("cancelled"));
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(foreign.try_wait().unwrap().is_none());
        foreign.kill().unwrap();
        foreign.wait().unwrap();
        let pid = pid.expect("the owned setup did not start its descendant");
        // A dead descendant may briefly be a zombie before the OS reaps it;
        // it cannot keep running after the private group's cancellation.
        let state = Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "stat="])
            .output()
            .unwrap();
        let state = String::from_utf8_lossy(&state.stdout);
        assert!(
            state.trim().is_empty() || state.trim().starts_with('Z'),
            "owned descendant survived: {state}"
        );
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    #[ignore = "requires a packaged Python core and installed Parakeet model; performs real managed setup/inference"]
    fn real_owned_mlx_preparation_leases_pcm_and_restart() {
        let core = PathBuf::from(std::env::var("VOX_JOT_TEST_MLX_CORE").expect("packaged core"));
        let model = std::env::var("VOX_JOT_TEST_MLX_MODEL").expect("installed model");
        let audio_path = std::env::var("VOX_JOT_TEST_MLX_AUDIO").expect("test speech");
        let directory = tempfile::tempdir().unwrap();
        let environment = directory.path().join("environment");
        let cancellation = crate::cancellation::Cancellation::default();
        let start = std::time::Instant::now();
        let python = prepare_environment(&environment, &core, &cancellation, || false).unwrap();
        println!(
            "fresh_mlx_environment_prepare_ms={}",
            start.elapsed().as_millis()
        );
        assert!(environment_is_prepared(&environment, &core));
        let installed = Command::new(&python).args(["-c", "import importlib.metadata, json; print(json.dumps({d.metadata['Name']: d.version for d in importlib.metadata.distributions()}, sort_keys=True))"]).output().unwrap();
        assert!(installed.status.success());
        println!(
            "mlx_environment_packages={}",
            String::from_utf8(installed.stdout).unwrap().trim()
        );
        let adapter = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/python/vox_jot_mlx");
        let owner = Arc::new(OwnedSpeechRuntime::default());
        let start = std::time::Instant::now();
        let session = owner
            .ensure_started_with_protocol(protocol(), || command(&python, &adapter, &core))
            .unwrap();
        println!(
            "owned_mlx_coordinator_prepare_ms={}",
            start.elapsed().as_millis()
        );
        let original_pid = owner.process_id().unwrap();
        let gate = Arc::new(crate::inference_admission::InferenceAdmission::default());
        assert!(owner
            .ensure_started(|| panic!("mismatched protocol must not adopt the cached MLX adapter"))
            .is_err());
        let start = std::time::Instant::now();
        let mut first = MlxSttEngine::prepare(
            Arc::clone(&owner),
            Arc::clone(&session),
            model.clone(),
            gate.clone(),
            &cancellation,
        )
        .unwrap();
        println!("owned_mlx_model_prepare_ms={}", start.elapsed().as_millis());
        let peer = MlxSttEngine::prepare(
            Arc::clone(&owner),
            Arc::clone(&session),
            model.clone(),
            gate.clone(),
            &cancellation,
        )
        .unwrap();
        let cancelled = crate::cancellation::Cancellation::default();
        cancelled.cancel();
        assert!(MlxSttEngine::prepare(
            Arc::clone(&owner),
            Arc::clone(&session),
            model.clone(),
            gate.clone(),
            &cancelled
        )
        .is_err());
        assert_eq!(
            original_pid,
            owner.process_id().unwrap(),
            "cancelled preparation stopped a peer's model"
        );
        first.release_and_unload_before_replacement().unwrap();
        let mut reader = hound::WavReader::open(audio_path).unwrap();
        let spec = reader.spec();
        assert_eq!(spec.sample_rate, 16000);
        assert_eq!(spec.channels, 1);
        let audio = reader
            .samples::<i16>()
            .map(|sample| sample.unwrap() as f32 / 32768.0)
            .collect::<Vec<_>>();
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
        assert_ne!(original_pid, independent.process_id().unwrap());
        let start_barrier = Arc::new(std::sync::Barrier::new(2));
        let barrier = Arc::clone(&start_barrier);
        let independent_requests = std::thread::spawn(move || {
            barrier.wait();
            let mut worst = 0;
            for _ in 0..20 {
                let start = std::time::Instant::now();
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
                std::thread::sleep(Duration::from_millis(2));
            }
            worst
        });
        start_barrier.wait();
        let mut timings = Vec::new();
        for index in 0..21 {
            let start = std::time::Instant::now();
            let response = peer
                .transcribe(&audio, 16000, &cancellation, false)
                .unwrap();
            let elapsed = start.elapsed().as_micros();
            if index == 0 {
                println!("owned_mlx_first_pcm_us={elapsed}");
            } else {
                timings.push(elapsed);
            }
            let normalized: String = response
                .text
                .chars()
                .filter(|c| c.is_alphanumeric() || c.is_whitespace())
                .flat_map(char::to_lowercase)
                .collect();
            assert_eq!(
                normalized.trim(),
                "where is that",
                "real provider did not transcribe the fixture's expected words"
            );
            assert!(
                response.segments.is_empty(),
                "dictation requested file segment work"
            );
            if index == 0 {
                println!("real_mlx_transcript={}", response.text);
            }
        }
        timings.sort_unstable();
        println!(
            "owned_mlx_warm_pcm n=20 p50_us={} p95_us={}",
            timings[9], timings[18]
        );
        let independent_worst = independent_requests.join().unwrap();
        assert!(
            independent_worst < 2_000_000,
            "unrelated runtime was blocked by MLX inference"
        );
        println!("concurrent_independent_session n=20 worst_us={independent_worst}");
        independent.stop();
        let file_start = std::time::Instant::now();
        let file_result = peer
            .transcribe_with_segments(
                &audio,
                16000,
                &cancellation,
                false,
                crate::managers::TranscriptionTextPolicy::ProviderText,
                true,
            )
            .unwrap();
        println!(
            "owned_mlx_file_pcm_us={} segments={}",
            file_start.elapsed().as_micros(),
            file_result.segments.len()
        );
        assert!(!file_result.text.trim().is_empty());
        if std::env::var("VOX_JOT_TEST_MLX_TIMESTAMPS").as_deref() != Ok("false") {
            assert!(
                !file_result.segments.is_empty(),
                "real timed provider lost its file timestamps"
            );
            assert!(file_result
                .segments
                .iter()
                .all(|segment| segment.end_ms >= segment.start_ms));
            assert!(crate::helpers::subtitles::to_srt(&file_result.segments).contains(" --> "));
        }
        let cancelled = crate::cancellation::Cancellation::default();
        cancelled.cancel();
        assert!(peer.transcribe(&audio, 16000, &cancelled, false).is_err());
        assert!(peer
            .transcribe(&[f32::NAN], 16000, &cancellation, false)
            .is_err());
        assert_eq!(
            original_pid,
            owner.process_id().unwrap(),
            "validation error revoked a valid peer"
        );
        let background_audio = audio.repeat(20);
        let background_peer = Arc::new(peer);
        let partial_peer = background_peer.clone();
        let partial_cancel = Arc::new(crate::cancellation::Cancellation::default());
        let request_cancel = partial_cancel.clone();
        let partial_gate = gate.clone();
        let partial_audio = audio.repeat(10);
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let request_barrier = barrier.clone();
        let partial = std::thread::spawn(move || {
            let _lease = partial_gate.try_partial().expect("warm partial resource");
            request_barrier.wait();
            partial_peer.transcribe_partial(&partial_audio, 16000, &request_cancel)
        });
        barrier.wait();
        std::thread::sleep(Duration::from_millis(20));
        let drain_started = std::time::Instant::now();
        partial_cancel.cancel();
        assert!(partial.join().unwrap().is_err());
        assert_eq!(
            original_pid,
            owner.process_id().unwrap(),
            "partial cancellation evicted final dictation's warm model"
        );
        assert!(background_peer.is_ready());
        let drain_us = drain_started.elapsed().as_micros();
        let warm_final = std::time::Instant::now();
        assert!(!background_peer
            .transcribe(&audio, 16000, &cancellation, false)
            .unwrap()
            .text
            .is_empty());
        println!(
            "partial_cancel_drained_us={} preserved_warm_final_us={}",
            drain_us,
            warm_final.elapsed().as_micros()
        );
        let worker_peer = background_peer.clone();
        let worker_gate = gate.clone();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let worker_barrier = barrier.clone();
        let worker = std::thread::spawn(move || {
            let cancellation = crate::cancellation::Cancellation::default();
            let _lease = worker_gate
                .acquire(
                    crate::inference_admission::Priority::Background,
                    &cancellation,
                )
                .unwrap();
            worker_barrier.wait();
            worker_peer.transcribe(&background_audio, 16000, &cancellation, true)
        });
        barrier.wait();
        std::thread::sleep(Duration::from_millis(20));
        let recording_start = std::time::Instant::now();
        let reservation = gate.reserve_dictation();
        let recording = gate
            .acquire(
                crate::inference_admission::Priority::Dictation,
                &cancellation,
            )
            .unwrap();
        assert!(worker.join().unwrap().is_err());
        println!(
            "owned_mlx_background_recording_preempt_us={}",
            recording_start.elapsed().as_micros()
        );
        assert!(
            owner.process_id().is_none(),
            "interrupted inference survived foreground admission"
        );
        drop(recording);
        reservation.release();
        let mut peer = Arc::try_unwrap(background_peer)
            .ok()
            .expect("background claim was retained");
        peer.release_and_unload_before_replacement().unwrap();
        owner.stop();
        assert!(session
            .blocking_post("runtime/models", Duration::from_secs(1))
            .is_err());
        let restarted = owner
            .ensure_started_with_protocol(protocol(), || command(&python, &adapter, &core))
            .unwrap();
        let restarted_pid = owner.process_id().unwrap();
        assert_ne!(original_pid, restarted_pid);
        owner.stop_session(&session); // Stale cleanup cannot stop the new child.
        assert_eq!(restarted_pid, owner.process_id().unwrap());
        assert!(restarted
            .adapter_post("runtime/models", Duration::from_secs(1))
            .is_ok());
        owner.stop();
        assert!(owner.process_id().is_none());
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    #[ignore = "requires the packaged core and all six canonical file MLX snapshots; performs real file inference and cancellation"]
    fn real_owned_mlx_file_catalog_models_keep_timed_results_and_cancel() {
        let core = PathBuf::from(std::env::var("VOX_JOT_TEST_MLX_CORE").expect("packaged core"));
        let root =
            PathBuf::from(std::env::var("VOX_JOT_TEST_MLX_MODELS").expect("canonical STT store"));
        let audio_path = std::env::var("VOX_JOT_TEST_MLX_AUDIO").expect("test speech");
        let directory = tempfile::tempdir().unwrap();
        let cancellation = crate::cancellation::Cancellation::default();
        let python = prepare_environment(
            &directory.path().join("environment"),
            &core,
            &cancellation,
            || false,
        )
        .unwrap();
        let adapter = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/python/vox_jot_mlx");
        let owner = Arc::new(OwnedSpeechRuntime::default());
        let mut reader = hound::WavReader::open(audio_path).unwrap();
        assert_eq!(
            (reader.spec().sample_rate, reader.spec().channels),
            (16000, 1)
        );
        let audio = reader
            .samples::<i16>()
            .map(|sample| sample.unwrap() as f32 / 32768.0)
            .collect::<Vec<_>>();
        let gate = Arc::new(crate::inference_admission::InferenceAdmission::default());
        let foreground_owner = Arc::new(OwnedSpeechRuntime::default());
        let foreground_session = foreground_owner
            .ensure_started_with_protocol(protocol(), || command(&python, &adapter, &core))
            .unwrap();
        let foreground_source = root.join("MLX/mlx-community/parakeet-tdt-0.6b-v3");
        let foreground = MlxSttEngine::prepare(
            foreground_owner.clone(),
            foreground_session,
            foreground_source.to_string_lossy().into_owned(),
            gate.clone(),
            &cancellation,
        )
        .unwrap();
        let foreground_pid = foreground_owner.process_id().unwrap();
        assert!(!foreground
            .transcribe(&audio, 16000, &cancellation, false)
            .unwrap()
            .text
            .is_empty());
        for id in [
            "mlx-qwen3-asr-0.6b",
            "mlx-qwen3-asr",
            "mlx-fireredasr2-aed",
            "mlx-vibevoice-asr-bf16",
            "mlx-nemotron-asr-streaming-0.6b",
            "mlx-mega-asr",
        ] {
            assert!(crate::speech_analysis::model_uses_owned_asr(id));
            let source = root
                .join(crate::shared_model_assets::shared_model_primary_relative_path(id).unwrap());
            assert!(
                crate::shared_model_assets::shared_model_has_required_files(id, &source),
                "{id} is incomplete"
            );
            let session = owner
                .ensure_started_with_protocol(protocol(), || command(&python, &adapter, &core))
                .unwrap();
            let operation = gate
                .acquire(
                    crate::inference_admission::Priority::Background,
                    &cancellation,
                )
                .unwrap();
            let model_start = std::time::Instant::now();
            let engine = Arc::new(
                MlxSttEngine::prepare(
                    owner.clone(),
                    session,
                    source.to_string_lossy().into_owned(),
                    gate.clone(),
                    &cancellation,
                )
                .unwrap(),
            );
            let pid = owner.process_id().unwrap();
            println!(
                "file_model id={id} prepare_ms={}",
                model_start.elapsed().as_millis()
            );
            let mut times = Vec::new();
            for iteration in 0..6 {
                let start = std::time::Instant::now();
                let response = engine
                    .transcribe_with_segments(
                        &audio,
                        16000,
                        &cancellation,
                        false,
                        crate::managers::TranscriptionTextPolicy::ProviderText,
                        true,
                    )
                    .unwrap();
                times.push(start.elapsed().as_micros());
                assert!(
                    !response.text.trim().is_empty(),
                    "{id} returned empty file text"
                );
                assert!(
                    !response.text.trim_start().starts_with(['[', '{']),
                    "{id} leaked structured data as text"
                );
                assert!(response
                    .segments
                    .iter()
                    .all(|segment| segment.end_ms >= segment.start_ms));
                if id == "mlx-vibevoice-asr-bf16" {
                    assert!(
                        !response.segments.is_empty(),
                        "VibeVoice lost its structured timed segments"
                    );
                }
                assert_eq!(response.timing_ms.as_ref().unwrap()["model_load"], 0);
                assert_eq!(response.timing_ms.as_ref().unwrap()["temp_wav_write"], 0);
                assert_eq!(pid, owner.process_id().unwrap());
                if iteration == 0 {
                    println!(
                        "file_result id={id} segments={} text={}",
                        response.segments.len(),
                        response.text
                    );
                }
            }
            println!("file_warm id={id} timings_us={times:?}");
            let plain = engine
                .transcribe(&audio, 16000, &cancellation, false)
                .unwrap();
            assert!(
                !plain.text.trim().starts_with(['[', '{']),
                "{id} returned JSON to text-only dictation"
            );
            assert!(
                plain.segments.is_empty(),
                "{id} converted file timestamps during dictation"
            );
            drop(operation);
            let cancel = Arc::new(crate::cancellation::Cancellation::default());
            let request_cancel = cancel.clone();
            let peer = engine.clone();
            let request_gate = gate.clone();
            let long_audio = audio.repeat(20);
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let request_barrier = barrier.clone();
            let worker = std::thread::spawn(move || {
                let _lease = request_gate
                    .acquire(
                        crate::inference_admission::Priority::Background,
                        &request_cancel,
                    )
                    .unwrap();
                request_barrier.wait();
                peer.transcribe_with_segments(
                    &long_audio,
                    16000,
                    &request_cancel,
                    true,
                    crate::managers::TranscriptionTextPolicy::ProviderText,
                    true,
                )
            });
            barrier.wait();
            std::thread::sleep(Duration::from_millis(20));
            let cancel_start = std::time::Instant::now();
            cancel.cancel();
            assert!(
                worker.join().unwrap().is_err(),
                "{id} published cancelled file text"
            );
            println!(
                "file_cancel id={id} elapsed_us={}",
                cancel_start.elapsed().as_micros()
            );
            assert!(
                owner.process_id().is_none(),
                "{id} left inference running after cancellation"
            );
            assert!(!engine.is_ready());
            drop(engine);
            let _dictation = gate
                .acquire(
                    crate::inference_admission::Priority::Dictation,
                    &cancellation,
                )
                .unwrap();
            assert_eq!(
                foreground_owner.process_id(),
                Some(foreground_pid),
                "{id} evicted the warmed foreground process"
            );
            let warm_start = std::time::Instant::now();
            let result = foreground
                .transcribe(&audio, 16000, &cancellation, false)
                .unwrap();
            assert_eq!(result.timing_ms.as_ref().unwrap()["model_load"], 0);
            assert_eq!(result.text.trim(), "Where is that?");
            println!(
                "foreground_after_file id={id} warm_us={} retained_pid={foreground_pid}",
                warm_start.elapsed().as_micros()
            );
        }
        owner.stop();
        drop(foreground);
        foreground_owner.stop();
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    #[ignore = "requires the packaged core and canonical Voxtral realtime model; performs real streaming/drain inference"]
    fn real_owned_mlx_persistent_completion_cancellation_and_reuse() {
        use base64::Engine;
        let core = PathBuf::from(std::env::var("VOX_JOT_TEST_MLX_CORE").expect("packaged core"));
        let model =
            std::env::var("VOX_JOT_TEST_MLX_REALTIME_MODEL").expect("installed realtime model");
        let audio_path = std::env::var("VOX_JOT_TEST_MLX_AUDIO").expect("test speech");
        let directory = tempfile::tempdir().unwrap();
        let cancellation = crate::cancellation::Cancellation::default();
        let python = prepare_environment(
            &directory.path().join("environment"),
            &core,
            &cancellation,
            || false,
        )
        .unwrap();
        let adapter = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/python/vox_jot_mlx");
        let owner = Arc::new(OwnedSpeechRuntime::default());
        let session = owner
            .ensure_started_with_protocol(protocol(), || command(&python, &adapter, &core))
            .unwrap();
        let started = std::time::Instant::now();
        let mut engine = MlxSttEngine::prepare(
            Arc::clone(&owner),
            session,
            model,
            Arc::new(crate::inference_admission::InferenceAdmission::default()),
            &cancellation,
        )
        .unwrap();
        println!(
            "realtime_model_prepare_ms={}",
            started.elapsed().as_millis()
        );
        let process_id = owner.process_id().unwrap();
        let mut reader = hound::WavReader::open(audio_path).unwrap();
        assert_eq!(reader.spec().sample_rate, 16000);
        assert_eq!(reader.spec().channels, 1);
        let samples = reader
            .samples::<i16>()
            .map(Result::unwrap)
            .collect::<Vec<_>>();
        let pcm = samples
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect::<Vec<_>>();
        let audio = samples
            .iter()
            .map(|sample| *sample as f32 / 32768.0)
            .collect::<Vec<_>>();
        let normalize = |text: &str| {
            text.chars()
                .filter(|c| c.is_alphanumeric() || c.is_whitespace())
                .flat_map(char::to_lowercase)
                .collect::<String>()
        };
        let send = |socket: &mut tungstenite::WebSocket<
            tungstenite::stream::MaybeTlsStream<std::net::TcpStream>,
        >,
                    message: serde_json::Value| {
            socket
                .send(tungstenite::Message::Text(message.to_string().into()))
                .unwrap()
        };
        for _ in 0..2 {
            let mut stream = engine.realtime_session();
            let (mut socket, _) = tungstenite::connect(stream.request().unwrap()).unwrap();
            if let tungstenite::stream::MaybeTlsStream::Plain(tcp) = socket.get_mut() {
                tcp.set_read_timeout(Some(Duration::from_secs(90))).unwrap();
            }
            let created = socket.read().unwrap();
            assert!(
                matches!(created, tungstenite::Message::Text(text) if serde_json::from_str::<serde_json::Value>(text.as_str()).unwrap()["type"] == "session.created")
            );
            let start = std::time::Instant::now();
            send(
                &mut socket,
                serde_json::json!({"type":"input_audio_buffer.append", "audio":base64::engine::general_purpose::STANDARD.encode(&pcm)}),
            );
            send(
                &mut socket,
                serde_json::json!({"type":"input_audio_buffer.commit"}),
            );
            let transcript = loop {
                if let tungstenite::Message::Text(text) = socket.read().unwrap() {
                    let message: serde_json::Value = serde_json::from_str(text.as_str()).unwrap();
                    assert_ne!(message["type"], "error", "provider error: {message}");
                    if message["type"] == "conversation.item.input_audio_transcription.completed" {
                        assert_eq!(message["lease_id"], stream.lease_id());
                        break message["transcript"].as_str().unwrap().to_string();
                    }
                }
            };
            stream.confirm_drained();
            assert_eq!(normalize(&transcript).trim(), "where is that");
            println!(
                "realtime_fixture_append_to_completed_us={} transcript={transcript}",
                start.elapsed().as_micros()
            );
            let _ = socket.close(None);
        }
        // Commit may finish before the queued cancel is observed. Its exact
        // completion is also proof of drain and must retain the warm worker.
        let mut stream = engine.realtime_session();
        let (mut socket, _) = tungstenite::connect(stream.request().unwrap()).unwrap();
        assert!(matches!(
            socket.read().unwrap(),
            tungstenite::Message::Text(_)
        ));
        send(
            &mut socket,
            serde_json::json!({"type":"input_audio_buffer.append", "audio":base64::engine::general_purpose::STANDARD.encode(&pcm)}),
        );
        send(
            &mut socket,
            serde_json::json!({"type":"input_audio_buffer.commit"}),
        );
        stream.cancel(&mut socket).unwrap();
        assert_eq!(owner.process_id(), Some(process_id));
        println!("realtime_cancel_after_commit_confirmed=true");
        let mut stream = engine.realtime_session();
        let (mut socket, _) = tungstenite::connect(stream.request().unwrap()).unwrap();
        let created = socket.read().unwrap();
        assert!(
            matches!(created, tungstenite::Message::Text(text) if serde_json::from_str::<serde_json::Value>(text.as_str()).unwrap()["type"] == "session.created")
        );
        send(
            &mut socket,
            serde_json::json!({"type":"input_audio_buffer.append", "audio":base64::engine::general_purpose::STANDARD.encode(&pcm[..2560])}),
        );
        let cancelled = std::time::Instant::now();
        stream.cancel(&mut socket).unwrap();
        println!(
            "realtime_cancel_confirmed_us={}",
            cancelled.elapsed().as_micros()
        );
        assert_eq!(process_id, owner.process_id().unwrap());
        let response = engine
            .transcribe(&audio, 16000, &cancellation, false)
            .unwrap();
        assert_eq!(normalize(&response.text).trim(), "where is that");
        println!("realtime_after_cancel_pcm={}", response.text);
        assert!(engine.is_ready());
        // An abandoned decoder must be reaped before its native resource
        // admission can be released; it cannot leave a warm but busy engine.
        let stream = engine.realtime_session();
        let (mut socket, _) = tungstenite::connect(stream.request().unwrap()).unwrap();
        assert!(matches!(
            socket.read().unwrap(),
            tungstenite::Message::Text(_)
        ));
        let abandoned = std::time::Instant::now();
        drop(stream);
        assert!(abandoned.elapsed() < Duration::from_secs(3));
        assert!(owner.process_id().is_none());
        assert!(!engine.is_ready());
        println!(
            "realtime_unconfirmed_drain_reaped_us={}",
            abandoned.elapsed().as_micros()
        );
        // A revoked generation is already reaped, so release never replays
        // through another process or blocks a later cold preparation.
        engine.release_and_unload_before_replacement().unwrap();
        owner.stop();
    }
}
