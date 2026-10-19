use super::super::ModelManager;
use super::*;
use crate::artifact_install::{read_receipt, DirectoryInstall, VerifiedSource};
use std::sync::atomic::Ordering;

fn model(engine: EngineType) -> ModelInfo {
    ModelInfo {
        id: "fixture-stt".into(),
        name: "Fixture".into(),
        description: String::new(),
        filename: "fixture.bin".into(),
        url: Some("https://publisher.test/model.bin".into()),
        sha256: None,
        size_mb: 1,
        is_downloaded: false,
        is_downloading: false,
        is_directory: !matches!(engine, EngineType::Whisper),
        engine_type: engine,
        accuracy_score: 0.0,
        speed_score: 0.0,
        supports_translation: false,
        is_recommended: false,
        supported_languages: vec![],
        is_custom: false,
        storage_location: None,
        resolved_artifact: None,
    }
}

fn whisper() -> Vec<u8> {
    let mut bytes = b"lmgg".to_vec();
    bytes.extend(51_865_u32.to_le_bytes());
    bytes.extend([0; 128]);
    bytes
}

fn source(bytes: &[u8]) -> VerifiedSource {
    VerifiedSource::new(
        "https://publisher.test/model.bin".into(),
        hex::encode(Sha256::digest(bytes)),
        bytes.len() as u64,
    )
    .unwrap()
}

fn put(root: &Path, name: &str, bytes: &[u8]) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

#[test]
fn single_file_payload_and_receipt_are_one_atomic_generation() {
    let temp = tempfile::tempdir().unwrap();
    let model = model(EngineType::Whisper);
    let destination = target(temp.path(), &model).unwrap();
    let first = DirectoryInstall::begin(&destination, &model.id, None).unwrap();
    put(first.stage(), &model.filename, &whisper());
    first
        .activate(vec![source(&whisper())], |stage| validate(stage, &model))
        .unwrap();
    let generation = read_receipt(&destination).unwrap().generation;
    assert_eq!(
        resolved(temp.path(), &model),
        Some(destination.join(&model.filename))
    );

    let invalid = vec![b'x'; whisper().len()];
    let replacement = DirectoryInstall::begin(&destination, &model.id, None).unwrap();
    put(replacement.stage(), &model.filename, &invalid);
    assert!(replacement
        .activate(vec![source(&invalid)], |stage| validate(stage, &model))
        .is_err());
    assert_eq!(read_receipt(&destination).unwrap().generation, generation);
    assert_eq!(
        fs::read(destination.join(&model.filename)).unwrap(),
        whisper()
    );
}

#[test]
fn cancellation_before_commit_keeps_previous_model_and_receipt() {
    let temp = tempfile::tempdir().unwrap();
    let model = model(EngineType::Whisper);
    let destination = target(temp.path(), &model).unwrap();
    let first = DirectoryInstall::begin(&destination, &model.id, None).unwrap();
    put(first.stage(), &model.filename, &whisper());
    first
        .activate(vec![source(&whisper())], |stage| validate(stage, &model))
        .unwrap();
    let generation = read_receipt(&destination).unwrap().generation;
    let cancel = Arc::new(AtomicBool::new(false));
    let next = DirectoryInstall::begin(&destination, &model.id, Some(cancel.clone())).unwrap();
    put(next.stage(), &model.filename, &whisper());
    cancel.store(true, Ordering::Relaxed);
    assert!(next
        .activate(vec![source(&whisper())], |stage| validate(stage, &model))
        .is_err());
    assert_eq!(read_receipt(&destination).unwrap().generation, generation);
}

#[test]
fn managed_container_cannot_be_confused_with_import_or_staging() {
    let temp = tempfile::tempdir().unwrap();
    let model = model(EngineType::Whisper);
    let managed = target(temp.path(), &model).unwrap();
    put(&managed, &model.filename, &whisper());
    assert!(resolved(temp.path(), &model).is_none()); // No commit receipt.
    put(temp.path(), &model.filename, &whisper());
    assert_eq!(
        resolved(temp.path(), &model),
        Some(temp.path().join(&model.filename))
    );
    assert!(!managed.to_string_lossy().contains(&model.id));
    assert_eq!(model.filename, "fixture.bin");
}

#[test]
fn invalid_catalog_paths_fail_before_preparation() {
    let temp = tempfile::tempdir().unwrap();
    let mut model = model(EngineType::Whisper);
    for filename in [
        "../bad.bin",
        "/bad.bin",
        "a/b.bin",
        ".hidden.bin",
        "a\\b.bin",
        "C:/bad.bin",
    ] {
        model.filename = filename.into();
        assert!(target(temp.path(), &model).is_err(), "{filename}");
    }
}

#[test]
fn whisper_requires_supported_header_and_vocabulary() {
    let temp = tempfile::tempdir().unwrap();
    let model = model(EngineType::Whisper);
    for bytes in [vec![], b"GGUF0000".to_vec(), b"lmgg\0\0\0\0".to_vec()] {
        put(temp.path(), &model.filename, &bytes);
        assert!(validate(temp.path(), &model).is_err());
    }
    put(temp.path(), &model.filename, &whisper());
    assert!(validate(temp.path(), &model).is_ok());
}

#[test]
fn archive_layout_and_gigaam_names_are_materialized_only_before_commit() {
    let temp = tempfile::tempdir().unwrap();
    let model = model(EngineType::GigaAM);
    put(
        temp.path(),
        "publisher-wrapper/v3_e2e_ctc.int8.onnx",
        b"graph",
    );
    put(
        temp.path(),
        "publisher-wrapper/v3_e2e_ctc_vocab.txt",
        b"vocabulary",
    );
    prepare_archive(temp.path(), &model).unwrap();
    assert!(temp.path().join("model.int8.onnx").is_file());
    assert!(!temp.path().join("publisher-wrapper").exists());
    assert!(!temp.path().join("v3_e2e_ctc.int8.onnx").exists());
    fs::write(temp.path().join("vocab.txt"), []).unwrap();
    assert!(validate(temp.path(), &model).is_err());
}

#[test]
fn onnx_installation_matches_each_native_loader_file_contract() {
    let cases = [
        (
            EngineType::Parakeet,
            vec![
                "encoder-model.int8.onnx",
                "decoder_joint-model.int8.onnx",
                "nemo128.onnx",
                "vocab.txt",
            ],
        ),
        (
            EngineType::Moonshine,
            vec![
                "encoder_model.onnx",
                "decoder_model_merged.onnx",
                "tokenizer.json",
            ],
        ),
        (
            EngineType::SenseVoice,
            vec!["model.int8.onnx", "tokens.txt"],
        ),
        (EngineType::GigaAM, vec!["model.onnx", "vocab.txt"]),
    ];
    for (engine, names) in cases {
        let temp = tempfile::tempdir().unwrap();
        let model = model(engine);
        for name in &names {
            put(temp.path(), name, b"payload");
        }
        assert!(validate(temp.path(), &model).is_ok());
        for name in names {
            let path = temp.path().join(name);
            let bytes = fs::read(&path).unwrap();
            fs::remove_file(&path).unwrap();
            assert!(validate(temp.path(), &model).is_err(), "{name}");
            fs::write(path, bytes).unwrap();
        }
    }
}

#[test]
fn streaming_uses_fp32_ort_preference_and_requires_real_configuration() {
    let temp = tempfile::tempdir().unwrap();
    let model = model(EngineType::MoonshineStreaming);
    for name in ["frontend", "encoder", "adapter", "cross_kv", "decoder_kv"] {
        put(temp.path(), &format!("{name}.ort"), b"payload");
    }
    put(temp.path(), "streaming_config.json", b"{}");
    put(temp.path(), "tokenizer.bin", b"payload");
    assert!(validate(temp.path(), &model).is_ok());
    put(temp.path(), "streaming_config.json", b"invalid");
    assert!(validate(temp.path(), &model).is_err());
    fs::remove_file(temp.path().join("encoder.ort")).unwrap();
    put(temp.path(), "streaming_config.json", b"{}");
    put(temp.path(), "encoder.int8.onnx", b"payload");
    assert!(validate(temp.path(), &model).is_err());
    put(temp.path(), "encoder.onnx", b"payload");
    assert!(validate(temp.path(), &model).is_ok());
}

#[test]
fn runtime_snapshot_is_not_installed_for_an_empty_directory() {
    let temp = tempfile::tempdir().unwrap();
    let model = model(EngineType::MlxAudioStt);
    assert!(validate(temp.path(), &model).is_err());
    put(temp.path(), "config.json", b"{}");
    assert!(validate(temp.path(), &model).is_err());
    put(temp.path(), "model.safetensors", b"payload");
    assert!(validate(temp.path(), &model).is_ok());
}

#[test]
fn system_models_have_no_downloadable_file_recipe() {
    let temp = tempfile::tempdir().unwrap();
    for engine in [EngineType::AppleSpeech, EngineType::AppleSpeechStreaming] {
        assert!(validate(temp.path(), &model(engine)).is_err());
    }
}

#[test]
fn every_downloadable_native_catalog_row_has_a_confined_installation_recipe() {
    let root = tempfile::tempdir().unwrap();
    let catalog = ModelManager::catalog();
    assert!(catalog.contains_key("apple-speech-analyzer"));
    for model in catalog.values().filter(|m| m.url.is_some()) {
        let destination = target(root.path(), model).unwrap();
        assert!(destination.starts_with(root.path()), "{}", model.id);
        assert!(!model.is_custom);
        let url = model.url.as_deref().unwrap();
        assert!(
            url.starts_with("https://") || url.starts_with("hf-snapshot://"),
            "{}",
            model.id
        );
        assert_eq!(
            model.is_directory,
            !matches!(model.engine_type, EngineType::Whisper)
        );
    }
    assert_eq!(catalog["moonshine-tiny-streaming-en"].size_mb, 113);
}

#[tokio::test]
async fn unsupported_publisher_cannot_replace_an_existing_model() {
    let temp = tempfile::tempdir().unwrap();
    let model = model(EngineType::Whisper);
    put(temp.path(), &model.filename, &whisper());
    let result = install(
        temp.path(),
        model.clone(),
        None,
        Arc::new(AtomicBool::new(false)),
        Arc::new(|_| {}),
    )
    .await;
    assert!(result.is_err());
    assert_eq!(
        fs::read(temp.path().join(&model.filename)).unwrap(),
        whisper()
    );
}

/// Explicit source diagnostic: temporary verified assets, real native CPU
/// inference and a second actual transfer. This is not installed-app acceptance
/// or a ranked benchmark; no application model store is changed.
#[cfg(not(feature = "ci-mock-transcription"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "Opt-in public Whisper download and native inference diagnostic"]
async fn real_whisper_install_receipt_load_and_inference_during_a_second_transfer() {
    use std::time::Instant;
    use transcribe_rs::whisper_cpp::{WhisperEngine, WhisperInferenceParams, WhisperLoadParams};
    assert_eq!(
        std::env::var("VOX_JOT_REAL_STT_DIAGNOSTIC").as_deref(),
        Ok("1")
    );
    let temp = tempfile::tempdir().unwrap();
    let model = ModelManager::catalog().remove("tiny").unwrap();
    let started = Instant::now();
    install(
        temp.path(),
        model.clone(),
        None,
        Arc::new(AtomicBool::new(false)),
        Arc::new(|_| {}),
    )
    .await
    .unwrap();
    let preparation_ms = started.elapsed().as_secs_f64() * 1000.0;
    let receipt = read_receipt(&target(temp.path(), &model).unwrap()).unwrap();
    let path = resolved(temp.path(), &model).unwrap();
    let started = Instant::now();
    let mut engine = WhisperEngine::load_with_params(
        &path,
        WhisperLoadParams {
            use_gpu: false,
            ..Default::default()
        },
    )
    .unwrap();
    let load_ms = started.elapsed().as_secs_f64() * 1000.0;
    let clip = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../test-data/audio-regression/clips/2035-147960-0015.wav");
    let mut reader = hound::WavReader::open(clip).unwrap();
    assert_eq!(reader.spec().sample_rate, 16_000);
    assert_eq!(reader.spec().channels, 1);
    let samples: Vec<f32> = reader
        .samples::<i16>()
        .map(|v| v.unwrap() as f32 / 32768.0)
        .collect();
    let params = WhisperInferenceParams {
        language: Some("en".into()),
        n_threads: 2,
        ..Default::default()
    };
    let mut idle = Vec::new();
    let mut under_transfer = Vec::new();
    let mut texts = Vec::new();
    for _ in 0..3 {
        let started = Instant::now();
        let text = engine.transcribe_with(&samples, &params).unwrap().text;
        idle.push(started.elapsed().as_secs_f64() * 1000.0);
        assert!(!text.trim().is_empty());
        texts.push(text);
    }
    let second = tempfile::tempdir().unwrap();
    let second_root = second.path().to_path_buf();
    let second_model = model.clone();
    let first_chunk = Arc::new(tokio::sync::Notify::new());
    let body_bytes = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let chunk_event = first_chunk.clone();
    let byte_event = body_bytes.clone();
    let transfer = tokio::spawn(async move {
        install(
            &second_root,
            second_model,
            None,
            Arc::new(AtomicBool::new(false)),
            Arc::new(move |event| {
                if event.phase == "downloading" && event.downloaded_bytes > 0 {
                    byte_event.store(event.downloaded_bytes, Ordering::Relaxed);
                    chunk_event.notify_one();
                }
            }),
        )
        .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(30), first_chunk.notified())
        .await
        .unwrap();
    let mut overlap = Vec::new();
    for _ in 0..3 {
        let active_at_start = !transfer.is_finished();
        let bytes_at_start = body_bytes.load(Ordering::Relaxed);
        let started = Instant::now();
        let text = engine.transcribe_with(&samples, &params).unwrap().text;
        under_transfer.push(started.elapsed().as_secs_f64() * 1000.0);
        overlap.push(serde_json::json!({"active_at_start": active_at_start, "active_at_end": !transfer.is_finished(), "bytes_at_start": bytes_at_start, "bytes_at_end": body_bytes.load(Ordering::Relaxed)}));
        assert!(!text.trim().is_empty());
        texts.push(text);
    }
    transfer.await.unwrap().unwrap();
    eprintln!(
        "STT_REAL_DIAGNOSTIC {}",
        serde_json::json!({
            "artifact_id": receipt.artifact_id, "sources": receipt.sources,
            "files": receipt.files, "bytes": receipt.bytes,
            "preparation_ms": preparation_ms, "cpu_load_ms": load_ms,
            "idle_inference_ms": idle, "concurrent_transfer_inference_ms": under_transfer,
        "transfer_overlap": overlap,
            "public_corpus_transcripts": texts, "installed_app": false, "rank_eligible": false,
        })
    );
    drop(engine);
    second.close().unwrap();
    temp.close().unwrap();
}

#[cfg(not(feature = "ci-mock-transcription"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "Opt-in public Moonshine archive and native ONNX inference diagnostic"]
async fn real_streaming_archive_install_receipt_and_native_inference() {
    use std::time::Instant;
    use transcribe_rs::{
        onnx::{moonshine::StreamingModel, Quantization},
        SpeechModel, TranscribeOptions,
    };
    assert_eq!(
        std::env::var("VOX_JOT_REAL_STT_DIAGNOSTIC").as_deref(),
        Ok("1")
    );
    let temp = tempfile::tempdir().unwrap();
    let model = ModelManager::catalog()
        .remove("moonshine-tiny-streaming-en")
        .unwrap();
    let started = Instant::now();
    install(
        temp.path(),
        model.clone(),
        None,
        Arc::new(AtomicBool::new(false)),
        Arc::new(|_| {}),
    )
    .await
    .unwrap();
    let preparation_ms = started.elapsed().as_secs_f64() * 1000.0;
    let path = resolved(temp.path(), &model).unwrap();
    let receipt = read_receipt(&path).unwrap();
    let started = Instant::now();
    let mut engine = StreamingModel::load(&path, 1, &Quantization::FP32).unwrap();
    let load_ms = started.elapsed().as_secs_f64() * 1000.0;
    let clip = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../test-data/audio-regression/clips/2035-147960-0015.wav");
    let mut reader = hound::WavReader::open(clip).unwrap();
    assert_eq!(reader.spec().sample_rate, 16_000);
    assert_eq!(reader.spec().channels, 1);
    let samples: Vec<f32> = reader
        .samples::<i16>()
        .map(|v| v.unwrap() as f32 / 32768.0)
        .collect();
    let started = Instant::now();
    let text = engine
        .transcribe(&samples, &TranscribeOptions::default())
        .unwrap()
        .text;
    let inference_ms = started.elapsed().as_secs_f64() * 1000.0;
    assert!(!text.trim().is_empty());
    eprintln!(
        "STT_ARCHIVE_DIAGNOSTIC {}",
        serde_json::json!({
            "artifact_id": receipt.artifact_id, "sources": receipt.sources,
            "files": receipt.files, "bytes": receipt.bytes,
            "preparation_ms": preparation_ms, "cpu_load_ms": load_ms,
            "inference_ms": inference_ms, "public_corpus_transcript": text,
            "installed_app": false, "rank_eligible": false,
        })
    );
    drop(engine);
    temp.close().unwrap();
}
