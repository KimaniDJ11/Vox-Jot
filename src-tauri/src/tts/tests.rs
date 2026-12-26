#[test]
fn speech_future_layout_fits_standard_workers() {
    fn size<F, R>(_: F) -> usize
    where
        F: FnOnce(&'static super::TtsManager) -> R,
    {
        std::mem::size_of::<R>()
    }
    fn arc_size<F, R>(_: F) -> usize
    where
        F: FnOnce(&'static std::sync::Arc<super::TtsManager>) -> R,
    {
        std::mem::size_of::<R>()
    }
    for (name, bytes) in [
        (
            "sherpa_runtime",
            size(|m| m.ensure_sherpa_runtime_installed(None)),
        ),
        (
            "sherpa_prepare",
            size(|m| m.prepare_sherpa_context(None, None)),
        ),
        (
            "qwen_runtime",
            size(|m| m.ensure_qwen3_runtime_installed(None)),
        ),
        (
            "speech_runtime",
            size(|m| m.ensure_managed_speech_runtime_available("kokoro")),
        ),
        (
            "sidecar_prepare",
            size(|m| {
                m.prepare_sidecar_transport(
                    "kokoro",
                    Some("kokoro-82m-v1.0"),
                    crate::http_transport::Access::LocalOnly,
                    None,
                )
            }),
        ),
        (
            "download",
            arc_size(|m| {
                m.install_model(
                    super::Installation::begin("sherpa_pack", "tts-sherpa-zh-cn-melo").unwrap(),
                )
            }),
        ),
        (
            "render",
            arc_size(|m| {
                m.synthesize_to_temp_files(
                    super::default_preview_request(None, None),
                    std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                    None,
                )
            }),
        ),
    ] {
        println!("speech_future_layout {name}: {bytes} bytes");
        assert!(bytes < 64 * 1024, "{name} future grew to {bytes} bytes");
    }
}

use crate::settings::{
    TtsAutoReadbackMode, TtsAutoReadbackScope, TtsReadbackTextMode, TtsVoiceTuningSettings,
    TTS_PROVIDER_CHATTERBOX_ID, TTS_PROVIDER_MLX_BREEZE_TTS_ID, TTS_PROVIDER_MLX_HIGGS_AUDIO_ID,
    TTS_PROVIDER_MLX_INDEXTTS_ID, TTS_PROVIDER_MLX_IRODORI_TTS_ID, TTS_PROVIDER_MLX_KOKORO_ID,
    TTS_PROVIDER_MLX_LONGCAT_AUDIODIT_ID, TTS_PROVIDER_MLX_MELOTTS_ID,
    TTS_PROVIDER_MLX_MOSS_TTS_ID, TTS_PROVIDER_MLX_OMNIVOICE_ID, TTS_PROVIDER_MLX_ORPHEUS_ID,
    TTS_PROVIDER_MLX_OUTE_ID, TTS_PROVIDER_MLX_POCKET_TTS_ID, TTS_PROVIDER_MLX_SOPRANO_ID,
    TTS_PROVIDER_MLX_VIBEVOICE_ID, TTS_PROVIDER_MLX_ZONOS2_ID, TTS_PROVIDER_SUPERTONIC_ID,
};
use crate::translation::TranslationOrigin;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(super) fn mlx_model_files(
    definition: &super::MlxAudioTtsModelDefinition,
    root: &std::path::Path,
) -> super::assets::Lease {
    static ASSETS: std::sync::LazyLock<super::assets::Assets> =
        std::sync::LazyLock::new(super::assets::Assets::default);
    ASSETS
        .discover(
            &format!("{}:{}", definition.provider_id, definition.model_id),
            &super::assets::Selector {
                store: root.parent().unwrap().into(),
                routing_revision: 0,
            },
            &[root.into()],
            &super::install::Validation::MlxModel,
        )
        .unwrap()
        .unwrap()
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
#[ignore = "requires packaged core and canonical Kitten assets; real managed setup, voices, preset rendering, reuse and cancellation"]
fn real_owned_mlx_tts_catalog_preset_warm_chunks_and_cancellation() {
    use crate::inference_admission::InferenceAdmission;
    use crate::owned_speech_runtime::OwnedSpeechRuntime;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use std::time::{Duration, Instant};
    let core =
        std::path::PathBuf::from(std::env::var("VOX_JOT_TEST_MLX_CORE").expect("packaged core"));
    let models = std::path::PathBuf::from(
        std::env::var("VOX_JOT_TEST_MLX_TTS_MODELS").expect("installed models"),
    );
    let directory = tempfile::tempdir().unwrap();
    let started = Instant::now();
    let python = crate::mlx_tts_runtime::prepare_environment(
        &directory.path().join("environment"),
        &core,
        &|| false,
    )
    .unwrap();
    println!(
        "fresh_owned_tts_environment_ms={}",
        started.elapsed().as_millis()
    );
    let installed = std::process::Command::new(&python).args(["-c", "import importlib.metadata, json; print(json.dumps({d.metadata['Name']: d.version for d in importlib.metadata.distributions()}, sort_keys=True))"]).output().unwrap();
    assert!(installed.status.success());
    println!(
        "tts_environment_packages={}",
        String::from_utf8(installed.stdout).unwrap().trim()
    );
    let adapter =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/python/vox_jot_mlx_tts");
    let owner = std::sync::Arc::new(OwnedSpeechRuntime::default());
    let gate = Arc::new(InferenceAdmission::default());
    let readiness = Arc::new(crate::model_readiness::EngineReadiness::default());
    let cancelled = AtomicBool::new(false);
    let session = owner
        .ensure_started_with_protocol(crate::mlx_tts_runtime::protocol(), || {
            crate::mlx_tts_runtime::command(&python, &adapter, &core)
        })
        .unwrap();
    let pid = owner.process_id().unwrap();
    let definition =
        super::catalog::mlx_audio_tts_model_definition("kitten-tts-micro-0.8").unwrap();
    let source = models
        .join(definition.local_dir_names[0])
        .to_string_lossy()
        .into_owned();
    let identity_binding = mlx_model_files(definition, std::path::Path::new(&source))
        .binding()
        .clone();
    let identity = identity_binding.readiness_identity();
    let started = Instant::now();
    let preparation = crate::mlx_tts_runtime::TtsPreparation::new(
        readiness.clone(),
        definition.model_id,
        &identity_binding,
    );
    assert_eq!(
        readiness
            .for_model_with_identity(definition.model_id, true, Some(&identity))
            .state,
        crate::model_platform::ModelReadinessState::Preparing
    );
    let lease = crate::mlx_tts_runtime::MlxTtsLease::prepare(
        owner.clone(),
        session.clone(),
        mlx_model_files(definition, std::path::Path::new(&source)),
        models.to_string_lossy().into_owned(),
        gate.clone(),
        &cancelled,
        preparation,
    )
    .unwrap();
    assert_eq!(
        readiness
            .for_model_with_identity(definition.model_id, true, Some(&identity))
            .state,
        crate::model_platform::ModelReadinessState::Ready
    );
    assert!(
        !readiness
            .for_model_with_identity(definition.model_id, true, Some(&identity))
            .active
    );
    println!(
        "owned_tts_model_prepare_ms={}",
        started.elapsed().as_millis()
    );
    let voices = lease.voices(&cancelled).unwrap();
    assert_eq!(voices.len(), 8);
    assert!(voices.contains(&"expr-voice-2-f".to_string()));
    let preset = crate::settings::TtsVoicePreset {
        id: uuid::Uuid::new_v4().to_string(),
        label: "Native fixture".into(),
        provider_id: definition.provider_id.into(),
        model_id: definition.model_id.into(),
        voice_id: Some(voices[0].clone()),
        voice_profile_id: None,
        voice_label_snapshot: Some(voices[0].clone()),
        locale_snapshot: Some("en-US".into()),
        tuning: serde_json::from_value(serde_json::json!({"tempo_rate":1.0})).unwrap(),
    };
    let preview = super::default_preview_request(
        preset.voice_id.clone(),
        Some("Vox Jot reads this sentence clearly.".into()),
    );
    let settings = super::effective_tts_settings_for_preset(
        &crate::settings::get_default_settings(),
        preset.clone(),
    );
    assert_eq!(settings.tts_model_id(), Some(definition.model_id));
    let mut context = super::runtime::MlxAudioContext {
        supports_exaggeration: definition.control_profile.supports_exaggeration(),
        provider_id: definition.provider_id.into(),
        model_id: definition.model_id.into(),
        model_label: definition.label.into(),
        model: lease,
        clone_profile: None,
        language: "en".into(),
        supports_instruction_prompt: definition.supports_instruction_prompt,
    };
    let mut timings = Vec::new();
    let mut baseline_frames = 0;
    for index in 0..21 {
        let started = Instant::now();
        let synthesize = || {
            super::runtime::synthesize_mlx_audio_chunk(
                &preview.text,
                &context,
                preview.preferred_voice_id.as_deref(),
                None,
                &preset.tuning,
                &cancelled,
            )
        };
        let file = if index == 0 {
            let done = AtomicBool::new(false);
            std::thread::scope(|threads| {
                let observer = threads.spawn(|| {
                    while !done.load(Ordering::Acquire) {
                        if readiness
                            .for_model_with_identity(definition.model_id, true, Some(&identity))
                            .active
                        {
                            return true;
                        }
                        std::thread::yield_now();
                    }
                    false
                });
                let file = synthesize();
                done.store(true, Ordering::Release);
                assert!(
                    observer.join().unwrap(),
                    "actual synthesis never reported activity"
                );
                file.unwrap()
            })
        } else {
            synthesize().unwrap()
        };
        let elapsed = started.elapsed().as_micros();
        let mut wav = hound::WavReader::open(&file).unwrap();
        assert!(wav.duration() > 2400);
        assert_eq!(wav.spec().channels, 1);
        let mut peak = 0i32;
        for sample in wav.samples::<i16>() {
            peak = peak.max(i32::from(sample.unwrap()).abs());
        }
        assert!(peak > 100, "real provider output was effectively silent");
        if index == 0 {
            baseline_frames = wav.duration();
            println!("owned_tts_first_chunk_us={elapsed}");
        } else {
            timings.push(elapsed);
        }
        drop(wav);
        std::fs::remove_file(file).unwrap();
        assert_eq!(owner.process_id(), Some(pid));
    }
    timings.sort_unstable();
    println!(
        "owned_tts_warm_chunks n=20 p50_us={} p95_us={}",
        timings[9], timings[18]
    );
    for voice in &voices {
        let file = super::runtime::synthesize_mlx_audio_chunk(
            &preview.text,
            &context,
            Some(voice),
            None,
            &preset.tuning,
            &cancelled,
        )
        .unwrap();
        let mut wav = hound::WavReader::open(&file).unwrap();
        assert!(wav
            .samples::<i16>()
            .any(|sample| sample.unwrap().abs() > 100));
        drop(wav);
        std::fs::remove_file(file).unwrap();
    }
    println!("owned_tts_decodable_catalog_voices={}", voices.len());
    let peer = crate::mlx_tts_runtime::MlxTtsLease::prepare(
        owner.clone(),
        session.clone(),
        mlx_model_files(definition, std::path::Path::new(&source)),
        models.to_string_lossy().into_owned(),
        gate.clone(),
        &cancelled,
        crate::mlx_tts_runtime::TtsPreparation::new(
            readiness.clone(),
            definition.model_id,
            &identity_binding,
        ),
    )
    .unwrap();
    drop(peer);
    assert_eq!(
        readiness
            .for_model_with_identity(definition.model_id, true, Some(&identity))
            .state,
        crate::model_platform::ModelReadinessState::Ready
    );
    assert_eq!(context.model.voices(&cancelled).unwrap(), voices);
    assert_eq!(owner.process_id(), Some(pid));
    let mut faster = preset.tuning.clone();
    faster.tempo_rate = 1.4;
    let file = super::runtime::synthesize_mlx_audio_chunk(
        &preview.text,
        &context,
        preview.preferred_voice_id.as_deref(),
        None,
        &faster,
        &cancelled,
    )
    .unwrap();
    let frames = hound::WavReader::open(&file).unwrap().duration();
    assert!(
        frames < baseline_frames,
        "the preset's tempo control was not consumed"
    );
    std::fs::remove_file(file).unwrap();
    println!("owned_tts_tempo_frames normal={baseline_frames} faster={frames}");
    let recording = gate.reserve_dictation();
    let queued_gate = gate.clone();
    let queued_cancel = Arc::new(AtomicBool::new(false));
    let flag = queued_cancel.clone();
    let queued_owner = owner.clone();
    let queued_readiness = readiness.clone();
    let queued_session = session.clone();
    let dependencies = models.to_string_lossy().into_owned();
    let queued_binding = identity_binding.clone();
    let queued = std::thread::spawn(move || {
        crate::mlx_tts_runtime::MlxTtsLease::prepare(
            queued_owner,
            queued_session,
            mlx_model_files(definition, std::path::Path::new(&source)),
            dependencies,
            queued_gate,
            &flag,
            crate::mlx_tts_runtime::TtsPreparation::new(
                queued_readiness.clone(),
                definition.model_id,
                &queued_binding,
            ),
        )
    });
    std::thread::sleep(Duration::from_millis(30));
    let stopped = Instant::now();
    queued_cancel.store(true, Ordering::Release);
    assert!(queued.join().unwrap().err().unwrap().contains("cancelled"));
    assert!(stopped.elapsed() < Duration::from_millis(100));
    drop(recording);
    assert_eq!(owner.process_id(), Some(pid));
    let interrupted = AtomicBool::new(false);
    std::thread::scope(|threads| {
        let synthesis = threads.spawn(|| {
            context.model.synthesize(
                serde_json::json!({"text":"This speech must yield when dictation starts. ".repeat(200),"voice":voices[0]}),
                &interrupted,
            )
        });
        std::thread::sleep(Duration::from_millis(30));
        let started = Instant::now();
        let recording = gate.reserve_dictation();
        assert!(synthesis.join().unwrap().unwrap_err().contains("cancelled"));
        assert!(interrupted.load(Ordering::Acquire));
        assert!(owner.process_id().is_none());
        let dictation = gate
            .acquire(
                crate::inference_admission::Priority::Dictation,
                &crate::cancellation::Cancellation::default(),
            )
            .unwrap();
        assert!(started.elapsed() < Duration::from_millis(250));
        println!(
            "owned_tts_recording_preemption_and_dictation_admission_us={}",
            started.elapsed().as_micros()
        );
        drop(dictation);
        drop(recording);
    });
    // The interrupted request is never replayed. An explicit new request can
    // prepare a replacement after the recording resource is released.
    let after_recording = owner
        .ensure_started_with_protocol(crate::mlx_tts_runtime::protocol(), || {
            crate::mlx_tts_runtime::command(&python, &adapter, &core)
        })
        .unwrap();
    context.model = crate::mlx_tts_runtime::MlxTtsLease::prepare(
        owner.clone(),
        after_recording,
        mlx_model_files(definition, &models.join(definition.local_dir_names[0])),
        models.to_string_lossy().into_owned(),
        gate.clone(),
        &cancelled,
        crate::mlx_tts_runtime::TtsPreparation::new(
            readiness.clone(),
            definition.model_id,
            &identity_binding,
        ),
    )
    .unwrap();
    assert_eq!(context.model.voices(&cancelled).unwrap(), voices);
    // Cancel real work after the worker owns its model. Reaping, not an HTTP
    // future drop, confirms drain before another job can acquire the gate.
    let stop = Arc::new(AtomicBool::new(false));
    let signal = stop.clone();
    let cancellation = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        signal.store(true, Ordering::Release);
    });
    let started = Instant::now();
    let result=context.model.synthesize(serde_json::json!({"text":"This is a longer cancellation fixture. ".repeat(200),"voice":voices[0]}),&stop);
    cancellation.join().unwrap();
    assert!(result.unwrap_err().contains("cancelled"));
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(owner.process_id().is_none());
    assert_eq!(
        readiness
            .for_model_with_identity(definition.model_id, true, Some(&identity))
            .state,
        crate::model_platform::ModelReadinessState::Failed
    );
    assert!(gate.try_background().is_some());
    println!(
        "owned_tts_cancel_and_reap_us={}",
        started.elapsed().as_micros()
    );
    drop(context);
    let restarted = owner
        .ensure_started_with_protocol(crate::mlx_tts_runtime::protocol(), || {
            crate::mlx_tts_runtime::command(&python, &adapter, &core)
        })
        .unwrap();
    let restart_pid = owner.process_id().unwrap();
    assert_ne!(restart_pid, pid);
    let definition =
        super::catalog::mlx_audio_tts_model_definition("kitten-tts-micro-0.8").unwrap();
    let restart = crate::mlx_tts_runtime::MlxTtsLease::prepare(
        owner.clone(),
        restarted,
        mlx_model_files(definition, &models.join(definition.local_dir_names[0])),
        models.to_string_lossy().into_owned(),
        gate,
        &cancelled,
        crate::mlx_tts_runtime::TtsPreparation::new(
            readiness.clone(),
            definition.model_id,
            &identity_binding,
        ),
    )
    .unwrap();
    // A stale generation cannot terminate its replacement.
    owner.stop_session(&session);
    owner.preempt_session(&session);
    assert_eq!(owner.process_id(), Some(restart_pid));
    assert_eq!(restart.voices(&cancelled).unwrap(), voices);
    drop(restart);
    assert_eq!(
        readiness
            .for_model_with_identity(definition.model_id, true, Some(&identity))
            .state,
        crate::model_platform::ModelReadinessState::Installed
    );
    owner.stop();
}

use super::catalog::{
    mlx_audio_definition_available, mlx_audio_model_supports_inline_tags,
    mlx_audio_tts_model_definition, provider_is_mlx_audio, provider_uses_managed_speech_runtime,
    MANAGED_RUNTIME_MODEL_DEFINITIONS, MLX_AUDIO_TTS_MODEL_DEFINITIONS, PACK_DEFINITIONS,
    QWEN3_PACK_DEFINITIONS,
};
use super::chunking::chunk_text;
use super::readback::build_auto_speak_plan;
use super::sidecar::{build_sidecar_request_payload, sidecar_error_detail};
use super::voices::{
    is_valid_mlx_voice_id, mlx_voice_label, mlx_voice_locale, mlx_voice_locale_for_provider,
};

#[test]
fn chunk_text_splits_long_input() {
    let text = format!("{}\n\n{}", "hello ".repeat(250), "world ".repeat(250));
    let chunks = chunk_text(&text);
    assert!(chunks.len() >= 2);
    assert!(chunks.iter().all(|chunk| chunk.chars().count() <= 1200));
}

#[test]
fn auto_speak_plan_prefers_translated_block_when_requested() {
    let mut settings = crate::settings::get_default_settings();
    settings.tts_enabled = true;
    settings.tts_auto_readback_mode = TtsAutoReadbackMode::AfterOutput;
    settings.tts_auto_readback_scope = TtsAutoReadbackScope::DictationAndSelection;
    settings.tts_readback_text_mode = TtsReadbackTextMode::TranslatedBlock;

    let plan = build_auto_speak_plan(
        &settings,
        TranslationOrigin::Dictation,
        false,
        "hola\n\nhello",
        Some("hello"),
        Some("en".to_string()),
    );

    assert!(plan.should_speak);
    assert_eq!(plan.text, "hello");
    assert_eq!(plan.tts_status.as_deref(), Some("pending"));
}

#[test]
fn auto_speak_plan_respects_preview_only_mode() {
    let mut settings = crate::settings::get_default_settings();
    settings.tts_enabled = true;
    settings.tts_auto_readback_mode = TtsAutoReadbackMode::AfterPreviewConfirm;

    let without_preview = build_auto_speak_plan(
        &settings,
        TranslationOrigin::Dictation,
        false,
        "hello",
        None,
        Some("en".to_string()),
    );
    assert!(!without_preview.should_speak);

    let with_preview = build_auto_speak_plan(
        &settings,
        TranslationOrigin::Dictation,
        true,
        "hello",
        None,
        Some("en".to_string()),
    );
    assert!(with_preview.should_speak);
}

#[test]
fn qwen3_catalog_includes_clone_capable_base_pack() {
    let base_pack = QWEN3_PACK_DEFINITIONS
        .iter()
        .find(|definition| definition.id == "qwen3-0.6b-base")
        .expect("qwen3 clone-capable base pack should stay in the catalog");

    assert_eq!(base_pack.label, "Qwen3 0.6B Base");
    assert_eq!(base_pack.locale, "mul");
}

#[test]
fn sherpa_catalog_includes_curated_piper_packs() {
    let expected = [
        ("tts-sherpa-en-us-amy-medium", "en_US-amy-medium.onnx"),
        ("tts-sherpa-en-gb-alan-medium", "en_GB-alan-medium.onnx"),
        (
            "tts-sherpa-de-de-thorsten-medium",
            "de_DE-thorsten-medium.onnx",
        ),
        ("tts-sherpa-es-es-davefx-medium", "es_ES-davefx-medium.onnx"),
        ("tts-sherpa-fr-fr-siwis-medium", "fr_FR-siwis-medium.onnx"),
        ("tts-sherpa-it-it-paola-medium", "it_IT-paola-medium.onnx"),
        ("tts-sherpa-pt-br-faber-medium", "pt_BR-faber-medium.onnx"),
    ];

    for (pack_id, model_file) in expected {
        let pack = PACK_DEFINITIONS
            .iter()
            .find(|definition| definition.id == pack_id)
            .unwrap_or_else(|| panic!("{pack_id} should stay in the Sherpa pack catalog"));

        assert_eq!(pack.model_file, model_file);
        assert_eq!(pack.tokens_file, "tokens.txt");
        assert_eq!(pack.data_dir, Some("espeak-ng-data"));
        assert!(pack.source_url.contains("k2-fsa/sherpa-onnx/releases"));
    }
}

#[test]
fn managed_catalog_includes_chatterbox_turbo() {
    let turbo = MANAGED_RUNTIME_MODEL_DEFINITIONS
        .iter()
        .find(|definition| definition.model_id == "chatterbox-turbo")
        .expect("Chatterbox Turbo should stay in the managed TTS catalog");

    assert_eq!(turbo.provider_id, TTS_PROVIDER_CHATTERBOX_ID);
    assert_eq!(turbo.hf_repo_id, Some("ResembleAI/chatterbox-turbo"));
    assert_eq!(turbo.license_label, Some("MIT"));
    assert!(turbo.supports_voice_cloning);
    assert!(turbo.supports_inline_tags);
}

#[test]
fn managed_catalog_includes_chatterbox_multilingual() {
    let multilingual = MANAGED_RUNTIME_MODEL_DEFINITIONS
        .iter()
        .find(|definition| definition.model_id == "chatterbox-multilingual")
        .expect("Chatterbox Multilingual should stay in the managed TTS catalog");

    assert_eq!(multilingual.provider_id, TTS_PROVIDER_CHATTERBOX_ID);
    assert_eq!(multilingual.hf_repo_id, Some("ResembleAI/chatterbox"));
    assert_eq!(multilingual.license_label, Some("MIT"));
    assert_eq!(multilingual.locale, Some("mul"));
    assert!(multilingual.supported_languages.contains(&"fr"));
    assert!(multilingual.supported_languages.contains(&"zh"));
    assert!(multilingual.supports_voice_cloning);
    assert!(!multilingual.supports_inline_tags);
}

#[test]
fn managed_catalog_includes_supertonic_3() {
    let supertonic = MANAGED_RUNTIME_MODEL_DEFINITIONS
        .iter()
        .find(|definition| definition.model_id == "supertonic-3")
        .expect("Supertonic 3 should stay in the managed TTS catalog");

    assert_eq!(supertonic.provider_id, TTS_PROVIDER_SUPERTONIC_ID);
    assert_eq!(supertonic.hf_repo_id, Some("Supertone/supertonic-3"));
    assert_eq!(supertonic.engine_family, "supertonic");
    assert_eq!(supertonic.license_label, Some("OpenRAIL-M"));
    assert!(supertonic.model_dirs.contains(&"supertonic-3"));
    assert!(supertonic.supported_languages.contains(&"en"));
    assert!(supertonic.supported_languages.contains(&"ko"));
    assert!(supertonic.supported_languages.contains(&"vi"));
    assert!(!supertonic.supported_languages.contains(&"zh"));
    assert!(!supertonic.supports_voice_cloning);
    assert!(!supertonic.supports_instruction_prompt);
    assert!(supertonic.supports_inline_tags);
}

#[test]
fn managed_core_rejects_model_source_without_an_owned_interpreter() {
    let dir = tempfile::tempdir().expect("temp dir");
    let runtime_dir = dir.path().join("runtime");
    std::fs::create_dir_all(&runtime_dir).expect("runtime dir");
    std::fs::write(runtime_dir.join("app.py"), "").expect("app.py");
    std::fs::write(
        runtime_dir.join("config.py"),
        r#"EngineSpec(provider_id="openvoice", model_id="openvoice")
EngineSpec(provider_id="chatterbox", model_id="chatterbox")
"#,
    )
    .expect("config.py");

    assert!(!super::managed_speech_runtime_is_current(dir.path()));
}

#[test]
fn managed_core_acceptance_does_not_require_archived_model_metadata() {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(
        dir.path().join("protocol.json"),
        serde_json::to_string(crate::owned_speech_runtime::speech_protocol()).unwrap(),
    )
    .unwrap();
    let python_dir = if cfg!(windows) {
        dir.path().join(".python")
    } else {
        dir.path().join(".python/bin")
    };
    std::fs::create_dir_all(&python_dir).unwrap();
    std::fs::write(
        python_dir.join(if cfg!(windows) {
            "python.exe"
        } else {
            "python3"
        }),
        "",
    )
    .unwrap();
    assert!(super::managed_speech_runtime_is_current(dir.path()));
}

#[test]
#[ignore = "requires a self-contained artifact and installed canonical Supertonic assets"]
fn real_owned_managed_voice_prepare_and_chunk_synthesis() {
    use super::sidecar::{synthesize_sidecar_chunk, SidecarTransport};
    use crate::owned_speech_runtime::{OwnedSpeechRuntime, SpeechOperation};
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};
    let root = std::path::PathBuf::from(
        std::env::var("VOX_JOT_OWNED_SPEECH_RUNTIME_DIR").expect("runtime directory"),
    );
    let store = std::path::PathBuf::from(
        std::env::var("VOX_JOT_OWNED_SPEECH_MODEL_STORE").expect("canonical model store"),
    );
    let state = tempfile::tempdir().unwrap();
    assert!(MANAGED_RUNTIME_MODEL_DEFINITIONS
        .iter()
        .any(|model| model.provider_id == "supertonic" && model.model_id == "supertonic-3"));
    let owner = std::sync::Arc::new(OwnedSpeechRuntime::default());
    let session = owner
        .ensure_started_with_protocol(crate::managed_speech_runtime::protocol(), || {
            crate::managed_speech_runtime::command(
                &root,
                &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("resources/python/vox_jot_speech"),
                &store,
                state.path(),
                &state.path().join("profiles"),
            )
        })
        .unwrap();
    let cache = super::managed::RootCache::default();
    let definition = super::managed::definition("supertonic", "supertonic-3").unwrap();
    let model = cache
        .discover(definition, &store, &store.join(definition.install_subdir))
        .unwrap()
        .unwrap();
    let prepare_start = Instant::now();
    crate::owned_speech_runtime::speech_block_on(async {
        let result = session
            .request(SpeechOperation::Prepare, Duration::from_secs(600))
            .unwrap()
            .json(&{
                let mut body = serde_json::to_value(model.binding()).unwrap();
                body["preparation_revision"] = session.next_preparation_revision().into();
                body
            })
            .send()
            .await
            .unwrap();
        let status = result.status();
        let body = result.text().await.unwrap();
        assert!(status.is_success(), "preparation failed: {status} {body}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).unwrap()["status"],
            "ready"
        );
    })
    .unwrap();
    let job_runtime = tokio::runtime::Runtime::new().unwrap();
    let stopping_inventory = owner.clone();
    let inventory = super::managed::jobs::Job::new(
        session.clone(),
        model.clone(),
        None,
        job_runtime.handle().clone(),
        move |session| stopping_inventory.stop_session(&session),
    );
    let voices: Vec<serde_json::Value> = job_runtime
        .block_on(inventory.voices(model.binding(), &AtomicBool::new(false)))
        .unwrap();
    drop(inventory);
    assert_eq!(voices.len(), 10);
    assert!(voices.iter().any(|voice| voice["id"] == "F2"));
    println!(
        "real_provider_prepare_ms={}",
        prepare_start.elapsed().as_millis()
    );
    let stopping = owner.clone();
    let job = super::managed::jobs::Job::new(
        session.clone(),
        model.clone(),
        None,
        job_runtime.handle().clone(),
        move |session| stopping.stop_session(&session),
    );
    let transport = SidecarTransport::Managed {
        session,
        model,
        job,
    };
    let stop = AtomicBool::new(false);
    for index in 0..2 {
        let start = Instant::now();
        let output = synthesize_sidecar_chunk(
            &transport,
            "Hello. This is the Vox Jot owned runtime check.",
            "supertonic",
            Some("supertonic-3"),
            None,
            Some("en"),
            Some("F2"),
            None,
            &serde_json::from_value(serde_json::json!({})).unwrap(),
            &stop,
            index == 1,
        )
        .unwrap();
        let mut reader = hound::WavReader::open(&output).expect("real decodable WAV");
        assert!(reader.spec().sample_rate >= 8000);
        assert!(reader.duration() > reader.spec().sample_rate / 2);
        let frames = reader.duration();
        let sample_rate = reader.spec().sample_rate;
        assert!(
            match reader.spec().sample_format {
                hound::SampleFormat::Float => reader
                    .samples::<f32>()
                    .any(|sample| sample.unwrap().abs() > 0.0001),
                hound::SampleFormat::Int =>
                    reader.samples::<i32>().any(|sample| sample.unwrap() != 0),
            },
            "synthesis must return non-silent audio"
        );
        drop(reader);
        std::fs::remove_file(output).unwrap();
        println!(
            "real_provider_chunk={index} elapsed_ms={} frames={frames} sample_rate={sample_rate}",
            start.elapsed().as_millis()
        );
    }
    owner.stop();
    assert!(!owner.is_running());
}

#[test]
fn mlx_audio_model_root_requires_root_weight_file() {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("config.json"), "{}").expect("config");
    std::fs::create_dir_all(dir.path().join("embeddings")).expect("embeddings dir");
    std::fs::write(
        dir.path().join("embeddings").join("speaker.safetensors"),
        b"not model weights",
    )
    .expect("embedding");

    assert!(!super::TtsManager::mlx_audio_model_root_has_weights(
        dir.path()
    ));

    std::fs::write(dir.path().join("model.safetensors"), b"model weights").expect("weights");
    assert!(super::TtsManager::mlx_audio_model_root_has_weights(
        dir.path()
    ));
}

#[test]
fn managed_catalog_has_public_hf_fallbacks_for_private_release_models() {
    let openvoice = MANAGED_RUNTIME_MODEL_DEFINITIONS
        .iter()
        .find(|definition| definition.model_id == "openvoice")
        .expect("OpenVoice should stay in the managed TTS catalog");
    let kokoro = MANAGED_RUNTIME_MODEL_DEFINITIONS
        .iter()
        .find(|definition| definition.model_id == "kokoro-82m-v1.0")
        .expect("Kokoro 82M should stay in the managed TTS catalog");

    assert_eq!(openvoice.hf_repo_id, Some("IrieDinamik/OpenVoice"));
    assert_eq!(kokoro.hf_repo_id, Some("IrieDinamik/kokoro"));
}

#[test]
fn managed_catalog_providers_route_to_managed_speech_runtime() {
    for definition in MANAGED_RUNTIME_MODEL_DEFINITIONS.iter() {
        assert!(
            provider_uses_managed_speech_runtime(definition.provider_id),
            "{} ({}) must route through the managed Speech runtime",
            definition.label,
            definition.provider_id
        );
        assert!(
            !provider_is_mlx_audio(definition.provider_id),
            "{} ({}) must not be classified as mlx-audio",
            definition.label,
            definition.provider_id
        );
        assert!(
            definition.hf_repo_id.is_some(),
            "{} must have a Hugging Face fallback for model assets",
            definition.label
        );
    }
}

#[test]
fn mlx_catalog_providers_route_to_mlx_audio_runtime() {
    for definition in MLX_AUDIO_TTS_MODEL_DEFINITIONS {
        assert!(
            provider_is_mlx_audio(definition.provider_id),
            "{} ({}) must route through the mlx-audio runtime",
            definition.label,
            definition.provider_id
        );
        assert!(
            !provider_uses_managed_speech_runtime(definition.provider_id),
            "{} ({}) must not be classified as a managed Speech runtime provider",
            definition.label,
            definition.provider_id
        );
        assert_eq!(definition.engine_family, "mlx_audio");
        assert!(
            definition.hf_model_id.contains('/'),
            "{} must use a Hugging Face repo id",
            definition.label
        );
    }
}

#[test]
fn repaired_app_path_tts_models_are_not_catalog_blocked() {
    for model_id in [
        "kokoro-82m-v1.0",
        "xtts-v2",
        "kugel-audio-7b",
        "voxtral-tts-4b",
        "omnivoice",
    ] {
        assert!(
            super::app_path_blocked_tts_model_issue(model_id).is_none(),
            "{model_id} should be available after the installed-app runtime repairs"
        );
    }

    assert!(super::app_path_blocked_tts_model_issue("supertonic-3").is_none());
    assert!(super::app_path_blocked_tts_model_issue("kokoro-82m").is_none());
}

#[test]
fn outetts_catalog_uses_working_llama_checkpoint() {
    let definition = mlx_audio_tts_model_definition("outetts-1b-4bit")
        .expect("OuteTTS Llama model definition should remain discoverable");

    assert_eq!(
        definition.hf_model_id,
        "mlx-community/Llama-OuteTTS-1.0-1B-4bit"
    );
    assert_eq!(definition.local_dir_names, &["Llama-OuteTTS-1.0-1B-4bit"]);
    assert!(definition.supports_voice_cloning);
    assert!(mlx_audio_definition_available(definition));
}

#[test]
fn inline_tags_are_limited_to_nonverbal_mlx_models() {
    assert!(mlx_audio_model_supports_inline_tags("dia-1.6b"));
    assert!(mlx_audio_model_supports_inline_tags("bark-small"));
    assert!(mlx_audio_model_supports_inline_tags("breeze-tts-2-4bit"));
    assert!(mlx_audio_model_supports_inline_tags("breeze-tts-2-bf16"));
    assert!(!mlx_audio_model_supports_inline_tags("qwen3-tts-1.7b"));
    assert!(!mlx_audio_model_supports_inline_tags("kokoro-82m"));
}

#[test]
fn sidecar_payload_uses_preset_owned_identity_and_tuning() {
    let tuning = TtsVoiceTuningSettings {
        tempo_rate: 1.25,
        expressiveness: 0.6,
        exaggeration: 0.7,
        randomness: 0.3,
        guidance: 0.8,
        stability: 0.5,
        repetition_penalty: 1.6,
        style_instructions: Some("warm and steady".to_string()),
        advanced_overrides: std::collections::HashMap::new(),
    };

    let payload = build_sidecar_request_payload(
        "Hello world",
        "chatterbox",
        Some("chatterbox"),
        Some("profile-1"),
        Some("en-US"),
        Some("voice-123"),
        None,
        &tuning,
    );

    assert_eq!(payload["model"], "chatterbox");
    assert_eq!(payload["voice"], "voice-123");
    assert_eq!(payload["profile_id"], "profile-1");
    assert_eq!(payload["extra_controls"]["provider_id"], "chatterbox");
    assert_eq!(payload["extra_controls"]["model_id"], "chatterbox");
    assert_eq!(
        payload["extra_controls"]["tuning"]["tempo_rate"]
            .as_f64()
            .expect("tempo rate should serialize"),
        1.25
    );
    assert!(
        (payload["extra_controls"]["tuning"]["guidance"]
            .as_f64()
            .expect("guidance should serialize")
            - 0.8)
            .abs()
            < 0.0001
    );
    assert_eq!(
        payload["extra_controls"]["tuning"]["style_instructions"],
        "warm and steady"
    );
}

#[test]
fn sidecar_payload_maps_mlx_model_ids_to_huggingface_ids() {
    let tuning = TtsVoiceTuningSettings {
        tempo_rate: 1.0,
        expressiveness: 0.5,
        exaggeration: 0.5,
        randomness: 0.2,
        guidance: 1.0,
        stability: 0.5,
        repetition_penalty: 1.2,
        style_instructions: None,
        advanced_overrides: std::collections::HashMap::new(),
    };

    let payload = build_sidecar_request_payload(
        "Hello world",
        TTS_PROVIDER_MLX_KOKORO_ID,
        Some("kokoro-82m"),
        None,
        Some("en-US"),
        None,
        None,
        &tuning,
    );

    assert_eq!(payload["model"], "mlx-community/Kokoro-82M-bf16");
    assert_eq!(
        payload["extra_controls"]["model_id"],
        "mlx-community/Kokoro-82M-bf16"
    );
}

#[test]
fn sidecar_payload_maps_new_mlx_model_ids_to_huggingface_ids() {
    let tuning = TtsVoiceTuningSettings {
        tempo_rate: 1.0,
        expressiveness: 0.5,
        exaggeration: 0.5,
        randomness: 0.2,
        guidance: 1.0,
        stability: 0.5,
        repetition_penalty: 1.2,
        style_instructions: None,
        advanced_overrides: std::collections::HashMap::new(),
    };

    let payload = build_sidecar_request_payload(
        "Hello world",
        TTS_PROVIDER_MLX_POCKET_TTS_ID,
        Some("pocket-tts-4bit"),
        None,
        Some("en-US"),
        None,
        None,
        &tuning,
    );

    assert_eq!(payload["model"], "mlx-community/pocket-tts-4bit");
    assert_eq!(
        payload["extra_controls"]["model_id"],
        "mlx-community/pocket-tts-4bit"
    );
}

#[test]
fn sidecar_payload_maps_expanded_mlx_provider_catalog_to_huggingface_ids() {
    let tuning = TtsVoiceTuningSettings {
        tempo_rate: 1.0,
        expressiveness: 0.5,
        exaggeration: 0.5,
        randomness: 0.2,
        guidance: 1.0,
        stability: 0.5,
        repetition_penalty: 1.2,
        style_instructions: None,
        advanced_overrides: std::collections::HashMap::new(),
    };

    let cases: &[(&str, &str, &str)] = &[
        (
            TTS_PROVIDER_MLX_LONGCAT_AUDIODIT_ID,
            "longcat-audiodit-1b-4bit",
            "mlx-community/LongCat-AudioDiT-1B-4bit",
        ),
        (
            TTS_PROVIDER_MLX_SOPRANO_ID,
            "soprano-80m-4bit",
            "mlx-community/Soprano-80M-4bit",
        ),
        (
            TTS_PROVIDER_MLX_MELOTTS_ID,
            "melotts-english",
            "mlx-community/MeloTTS-English-MLX",
        ),
        (
            TTS_PROVIDER_MLX_HIGGS_AUDIO_ID,
            "higgs-audio-v2-3b-q6",
            "mlx-community/higgs-audio-v2-3B-mlx-q6",
        ),
        (
            TTS_PROVIDER_MLX_OUTE_ID,
            "outetts-1b-4bit",
            "mlx-community/Llama-OuteTTS-1.0-1B-4bit",
        ),
        (
            TTS_PROVIDER_MLX_MOSS_TTS_ID,
            "moss-tts-nano-100m",
            "mlx-community/MOSS-TTS-Nano-100M",
        ),
        (
            TTS_PROVIDER_MLX_IRODORI_TTS_ID,
            "irodori-tts-500m-v2-4bit",
            "mlx-community/Irodori-TTS-500M-v2-4bit",
        ),
        (
            TTS_PROVIDER_MLX_INDEXTTS_ID,
            "indextts-1-5",
            "mlx-community/IndexTTS-1.5",
        ),
        (
            TTS_PROVIDER_MLX_OMNIVOICE_ID,
            "omnivoice",
            "k2-fsa/OmniVoice",
        ),
        (
            TTS_PROVIDER_MLX_VIBEVOICE_ID,
            "vibevoice-realtime-0-5b-4bit-mlx",
            "mlx-community/VibeVoice-Realtime-0.5B-4bit",
        ),
        (
            TTS_PROVIDER_MLX_ORPHEUS_ID,
            "orpheus-3b-0.1-ft-4bit",
            "mlx-community/orpheus-3b-0.1-ft-4bit",
        ),
        (
            TTS_PROVIDER_MLX_ZONOS2_ID,
            "zonos2",
            "mlx-community/Zyphra-ZONOS2",
        ),
        (
            TTS_PROVIDER_MLX_BREEZE_TTS_ID,
            "breeze-tts-2-4bit",
            "mlx-community/Breeze-TTS-2-mlx-4bit",
        ),
    ];

    for (provider_id, model_id, expected_hf_id) in cases {
        let payload = build_sidecar_request_payload(
            "Hello world",
            provider_id,
            Some(model_id),
            None,
            Some("en-US"),
            None,
            None,
            &tuning,
        );

        assert_eq!(
            payload["model"], *expected_hf_id,
            "provider {} model {} should map to HF id {}",
            provider_id, model_id, expected_hf_id
        );
        assert_eq!(
            payload["extra_controls"]["model_id"], *expected_hf_id,
            "provider {} extra_controls.model_id should map to HF id {}",
            provider_id, expected_hf_id
        );
        assert_eq!(payload["extra_controls"]["provider_id"], *provider_id);
    }
}

#[test]
fn sidecar_error_detail_extracts_validation_detail_arrays() {
    let body = r#"{"detail":[{"loc":["body","text"],"msg":"ensure this value has at least 24 characters"}]}"#;

    assert_eq!(
        sidecar_error_detail(body),
        "body.text: ensure this value has at least 24 characters"
    );
}

#[test]
fn mlx_voice_sanitizer_rejects_placeholder_and_model_ids() {
    assert!(!is_valid_mlx_voice_id("__auto__"));
    assert!(!is_valid_mlx_voice_id("qwen3-tts-0.6b"));
    assert!(!is_valid_mlx_voice_id("pocket-tts-4bit"));
    assert!(!is_valid_mlx_voice_id(TTS_PROVIDER_MLX_KOKORO_ID));
    assert!(!is_valid_mlx_voice_id(TTS_PROVIDER_MLX_POCKET_TTS_ID));
    assert!(!is_valid_mlx_voice_id(TTS_PROVIDER_MLX_ORPHEUS_ID));
    assert!(is_valid_mlx_voice_id("af_heart"));
    assert!(is_valid_mlx_voice_id("tara"));
}

#[test]
fn mlx_voice_helpers_format_kokoro_voice_metadata() {
    assert_eq!(mlx_voice_label("af_heart"), "Heart");
    assert_eq!(mlx_voice_label("jf_gongitsune"), "Gongitsune");
    assert_eq!(mlx_voice_locale("af_heart"), Some("en-US"));
    assert_eq!(mlx_voice_locale("bf_isabella"), Some("en-GB"));
    assert_eq!(mlx_voice_locale("zf_xiaobei"), Some("zh-CN"));
}

#[test]
fn mlx_voice_helpers_resolve_locales_across_providers() {
    assert_eq!(
        mlx_voice_locale_for_provider("mlx_kokoro", "af_heart"),
        Some("en-US".to_string())
    );
    assert_eq!(
        mlx_voice_locale_for_provider("mlx_orpheus", "tara"),
        Some("en-US".to_string())
    );
    assert_eq!(
        mlx_voice_locale_for_provider("mlx_dia", "speaker_1"),
        Some("en-US".to_string())
    );
    assert_eq!(
        mlx_voice_locale_for_provider("mlx_irodori_tts", "default"),
        Some("ja-JP".to_string())
    );
    assert_eq!(
        mlx_voice_locale_for_provider("mlx_spark", "default"),
        Some("en/zh".to_string())
    );
    assert_eq!(
        mlx_voice_locale_for_provider("mlx_longcat_audiodit", "default"),
        Some("zh/en".to_string())
    );
    assert_eq!(
        mlx_voice_locale_for_provider("mlx_chatterbox", "default"),
        Some("mul".to_string())
    );
    assert_eq!(
        mlx_voice_locale_for_provider("mlx_bark", "default"),
        Some("mul".to_string())
    );
    assert_eq!(
        mlx_voice_locale_for_provider("mlx_breeze_tts", "S0"),
        Some("en/zh-TW".to_string())
    );
}

#[test]
fn stale_tts_request_cannot_play() {
    let policy = std::sync::Arc::new(crate::audio_policy::AudioPolicy::default());
    let mut tracker = super::TtsPlaybackTracker::default();
    let ticket_a = tracker.begin(policy.begin_playback().unwrap()).unwrap();
    assert_eq!(ticket_a.request_id, 1);
    assert!(!ticket_a
        .stop_flag
        .load(std::sync::atomic::Ordering::Relaxed));
    assert!(tracker.is_active(&ticket_a));

    // Request B arrives while Request A is in-flight
    let ticket_b = tracker.begin(policy.begin_playback().unwrap()).unwrap();
    assert_eq!(ticket_b.request_id, 2);
    assert!(!ticket_b
        .stop_flag
        .load(std::sync::atomic::Ordering::Relaxed));

    // Request A was invalidated: stop_flag was set to true and tracker.is_active(&ticket_a) is false
    assert!(ticket_a
        .stop_flag
        .load(std::sync::atomic::Ordering::Relaxed));
    assert!(!tracker.is_active(&ticket_a));
    assert!(tracker.is_active(&ticket_b));

    // Stale ticket A attempting to finish does not clear active ticket B
    assert!(!tracker.finish_if_active(&ticket_a));
    assert!(tracker.is_active(&ticket_b));

    // Active ticket B finishes normally
    assert!(tracker.finish_if_active(&ticket_b));
    assert!(!tracker.is_active(&ticket_b));
}

#[test]
fn tts_status_projection_does_not_retain_a_finished_or_unwound_workers_playback() {
    let policy = std::sync::Arc::new(crate::audio_policy::AudioPolicy::default());
    let mut tracker = super::TtsPlaybackTracker::default();
    let ticket = tracker.begin(policy.begin_playback().unwrap()).unwrap();
    let flag = ticket.stop_flag.clone();
    assert_eq!(policy.snapshot().active_session_id, Some(ticket.request_id));
    drop(ticket);
    assert_eq!(policy.snapshot().active_session_id, None);
    assert!(flag.load(std::sync::atomic::Ordering::Acquire));
    assert!(tracker.active.is_some()); // status is a projection, not a lease
}

#[test]
fn abandoned_render_response_cleans_completed_files_and_public_handoff_retains_them() {
    let root = tempfile::tempdir().unwrap();
    let first = root.path().join("first.wav");
    let second = root.path().join("second.wav");
    std::fs::write(&first, b"rendered").unwrap();
    std::fs::write(&second, b"rendered").unwrap();
    let (send, receive) = tokio::sync::oneshot::channel();
    drop(receive);
    let files = super::RenderedAudioFiles::from(vec![first.clone(), second.clone()]);
    let _ = send.send(Ok::<_, String>(files));
    assert!(!first.exists() && !second.exists());
    std::fs::write(&first, b"public output").unwrap();
    let retained = super::RenderedAudioFiles::from(vec![first.clone()]).into_paths();
    drop(retained);
    assert_eq!(std::fs::read(first).unwrap(), b"public output");
}

#[test]
fn stop_speaking_prevents_late_playback() {
    let policy = std::sync::Arc::new(crate::audio_policy::AudioPolicy::default());
    let mut tracker = super::TtsPlaybackTracker::default();
    let ticket = tracker.begin(policy.begin_playback().unwrap()).unwrap();
    assert!(tracker.is_active(&ticket));
    assert!(!ticket.stop_flag.load(std::sync::atomic::Ordering::Relaxed));

    // User triggers "Stop Speaking"
    assert!(tracker.take_cancelled().is_none());
    policy.stop();
    let stopped = tracker.take_cancelled();
    assert!(stopped.is_some());
    let stopped_ticket = stopped.unwrap();
    assert_eq!(stopped_ticket.request_id, ticket.request_id);

    // Stop flag is immediately set
    assert!(ticket.stop_flag.load(std::sync::atomic::Ordering::Relaxed));
    // Tracker no longer considers ticket active
    assert!(!tracker.is_active(&ticket));

    // Late completion from background thread cannot finish active state
    assert!(!tracker.finish_if_active(&ticket));
}

#[test]
fn tts_settings_are_snapshotted_at_invocation() {
    let mut settings = crate::settings::get_default_settings();
    settings.tts_voice_mut().unwrap().provider_id = "system".to_string();
    settings.tts_voice_mut().unwrap().tuning.tempo_rate = 1.0;

    let preset = crate::settings::TtsVoicePreset {
        id: "preset-voice-1".to_string(),
        label: "Preset 1".to_string(),
        provider_id: "qwen3_native".to_string(),
        model_id: "qwen3-0.6b-base".to_string(),
        voice_profile_id: Some("profile-1".to_string()),
        voice_id: Some("voice-a".to_string()),
        voice_label_snapshot: Some("Voice A".to_string()),
        locale_snapshot: Some("en".to_string()),
        tuning: TtsVoiceTuningSettings {
            tempo_rate: 1.5,
            expressiveness: 0.8,
            exaggeration: 0.5,
            randomness: 0.7,
            guidance: 0.5,
            stability: 0.5,
            repetition_penalty: 1.2,
            style_instructions: None,
            advanced_overrides: std::collections::HashMap::new(),
        },
    };

    // Snapshot effective settings at invocation
    let snapshotted = super::effective_tts_settings_for_preset(&settings, preset.clone());
    assert_eq!(snapshotted.tts_provider_id(), "qwen3_native");
    assert_eq!(snapshotted.tts_model_id(), Some("qwen3-0.6b-base"));
    assert_eq!(snapshotted.tts_profile_id(), Some("profile-1"));
    assert_eq!(snapshotted.tts_voice_id(), Some("voice-a"));
    assert_eq!(snapshotted.tts_voice().unwrap().tuning.tempo_rate, 1.5);

    // Mutating app settings or switching afterwards does not alter the snapshotted settings
    settings.tts_voice_mut().unwrap().provider_id = "sidecar".to_string();
    settings.tts_voice_mut().unwrap().tuning.tempo_rate = 0.8;
    assert_eq!(snapshotted.tts_provider_id(), "qwen3_native");
    assert_eq!(snapshotted.tts_voice().unwrap().tuning.tempo_rate, 1.5);
}

#[test]
fn subtle_race_stale_ticket_refuses_playback_after_acquiring_gate() {
    let policy = std::sync::Arc::new(crate::audio_policy::AudioPolicy::default());
    let mut tracker = super::TtsPlaybackTracker::default();
    let playback_gate = std::sync::Mutex::new(());

    // Request A begins
    let ticket_a = tracker.begin(policy.begin_playback().unwrap()).unwrap();
    assert_eq!(ticket_a.request_id, 1);

    // Request B arrives while Request A is synthesizing
    let ticket_b = tracker.begin(policy.begin_playback().unwrap()).unwrap();
    assert_eq!(ticket_b.request_id, 2);

    // Request B acquires playback gate and plays
    {
        let _guard = playback_gate.lock().unwrap();
        let b_cancelled = ticket_b
            .stop_flag
            .load(std::sync::atomic::Ordering::Relaxed)
            || !tracker.is_active(&ticket_b);
        assert!(!b_cancelled, "Active request B must be allowed to play");
    }

    // Now Request A completes synthesis late and acquires the playback gate
    {
        let _guard = playback_gate.lock().unwrap();
        // Crucial check: re-verifying ownership AFTER acquiring the gate
        let a_cancelled = ticket_a
            .stop_flag
            .load(std::sync::atomic::Ordering::Relaxed)
            || !tracker.is_active(&ticket_a);
        assert!(
            a_cancelled,
            "Superseded request A MUST refuse playback after acquiring gate"
        );
    }

    // Equivalent Stop race:
    // Request C begins
    let ticket_c = tracker.begin(policy.begin_playback().unwrap()).unwrap();
    assert_eq!(ticket_c.request_id, 3);

    // User presses Stop while C is waiting for the playback gate
    policy.stop();
    let stopped = tracker
        .take_cancelled()
        .expect("Request C should be stopped");
    assert_eq!(stopped.request_id, ticket_c.request_id);

    // C acquires playback gate
    {
        let _guard = playback_gate.lock().unwrap();
        let c_cancelled = ticket_c
            .stop_flag
            .load(std::sync::atomic::Ordering::Relaxed)
            || !tracker.is_active(&ticket_c);
        assert!(
            c_cancelled,
            "Stopped request C MUST refuse playback after acquiring gate"
        );
    }
}
