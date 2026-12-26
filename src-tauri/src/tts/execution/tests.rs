use super::*;
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[test]
fn default_speech_borrows_its_single_snapshot_and_only_explicit_overrides_copy_settings() {
    let mut settings = crate::settings::get_default_settings();
    settings.tts_voice_mut().unwrap().tuning.tempo_rate = 1.6;
    let snapshot = SpeechSettings::from_settings(settings.clone(), None);
    assert!(snapshot.effective_override.is_none());
    assert!(std::ptr::eq(snapshot.effective(), &snapshot.settings));
    settings.tts_voice_mut().unwrap().tuning.tempo_rate = 0.7;
    assert_eq!(
        snapshot.effective().tts_voice().unwrap().tuning.tempo_rate,
        1.6
    );
    let mut preview = crate::settings::default_tts_preset(&settings, None);
    preview.provider_id = "mlx_chatterbox".into();
    preview.model_id = "chatterbox".into();
    let override_snapshot = SpeechSettings::from_settings(settings, Some(preview));
    assert!(override_snapshot.effective_override.is_some());
    assert_eq!(
        override_snapshot.effective().tts_provider_id(),
        "mlx_chatterbox"
    );
    assert_ne!(
        override_snapshot.settings.tts_provider_id(),
        "mlx_chatterbox"
    );
}

fn jobs() -> Arc<SpeechJobs> {
    Arc::new(SpeechJobs::with_capacity(
        Arc::new(crate::audio_policy::AudioPolicy::default()),
        1,
    ))
}
fn flag() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

async fn wait_for_outstanding(jobs: &SpeechJobs, kind: TtsEngineKind, count: usize) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while jobs.outstanding[resource_index(kind)].load(Ordering::Acquire) != count {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

async fn busy(
    jobs: &Arc<SpeechJobs>,
    kind: TtsEngineKind,
) -> (
    mpsc::Sender<()>,
    tokio::task::JoinHandle<Result<(), String>>,
) {
    let (release, hold) = mpsc::channel();
    let (started, began) = tokio::sync::oneshot::channel();
    let jobs = jobs.clone();
    let task = tokio::spawn(async move {
        jobs.run(kind, flag(), None, move |_, _lease| {
            started.send(()).unwrap();
            hold.recv_timeout(Duration::from_secs(5)).unwrap();
            Ok(())
        })
        .await
    });
    began.await.unwrap();
    (release, task)
}

#[tokio::test]
async fn a_queued_cancelled_reader_exits_without_starting_a_worker_or_waiting_for_drain() {
    let jobs = jobs();
    let (release, active) = busy(&jobs, TtsEngineKind::System).await;
    let cancelled = flag();
    let ran = Arc::new(AtomicBool::new(false));
    let task = {
        let jobs = jobs.clone();
        let cancelled = cancelled.clone();
        let ran = ran.clone();
        tokio::spawn(async move {
            jobs.run(TtsEngineKind::System, cancelled, None, move |_, _lease| {
                ran.store(true, Ordering::Release);
                Ok(())
            })
            .await
        })
    };
    wait_for_outstanding(&jobs, TtsEngineKind::System, 2).await;
    cancelled.store(true, Ordering::Release);
    // Production publishes from AudioPolicy's observer, never capture's stack.
    jobs.policy.publish_cancellations();
    let result = tokio::time::timeout(Duration::from_millis(200), task)
        .await
        .unwrap()
        .unwrap();
    assert!(result.unwrap_err().contains("cancelled"));
    assert!(!ran.load(Ordering::Acquire));
    assert!(!active.is_finished());
    assert_eq!(jobs.slots[0].available_permits(), 0);
    release.send(()).unwrap();
    active.await.unwrap().unwrap();
}

#[tokio::test]
async fn cancelled_waiting_client_cannot_release_its_running_workers_slot_or_model_guard() {
    let jobs = jobs();
    let (release, hold) = mpsc::channel();
    let (started, began) = tokio::sync::oneshot::channel();
    let retained = Arc::new(());
    let model = retained.clone();
    let task = {
        let jobs = jobs.clone();
        tokio::spawn(async move {
            jobs.run(TtsEngineKind::System, flag(), None, move |_, _lease| {
                let _model_guard = model;
                started.send(()).unwrap();
                hold.recv_timeout(Duration::from_secs(5)).unwrap();
                Ok(())
            })
            .await
        })
    };
    began.await.unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(jobs.slots[0].available_permits(), 0);
    assert_eq!(Arc::strong_count(&retained), 2);
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if jobs.slots[0].available_permits() == 1 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(Arc::strong_count(&retained), 1);
}

#[tokio::test]
async fn occupied_runtime_does_not_serialize_unrelated_inference_or_catalog_control() {
    let jobs = jobs();
    let (release, active) = busy(&jobs, TtsEngineKind::MlxNative).await;
    let output = jobs
        .run(TtsEngineKind::System, flag(), None, |_, _lease| Ok(42))
        .await
        .unwrap();
    assert_eq!(output, 42);
    assert_eq!(
        crate::background::run_background("catalog-fixture", || async { Ok(24) })
            .await
            .unwrap(),
        24
    );
    assert!(!active.is_finished());
    release.send(()).unwrap();
    active.await.unwrap().unwrap();
}

#[tokio::test]
async fn shutdown_closes_queues_and_signals_running_work_while_retaining_drain_ownership() {
    let jobs = jobs();
    let cancelled = flag();
    let (release, hold) = mpsc::channel();
    let (started, began) = tokio::sync::oneshot::channel();
    let active = {
        let jobs = jobs.clone();
        let cancelled = cancelled.clone();
        tokio::spawn(async move {
            jobs.run(TtsEngineKind::System, cancelled, None, move |_, _lease| {
                started.send(()).unwrap();
                hold.recv_timeout(Duration::from_secs(5)).unwrap();
                Ok(())
            })
            .await
        })
    };
    began.await.unwrap();
    let queued = {
        let jobs = jobs.clone();
        tokio::spawn(async move {
            jobs.run::<(), _>(TtsEngineKind::System, flag(), None, |_, _lease| {
                panic!("closed job ran")
            })
            .await
        })
    };
    wait_for_outstanding(&jobs, TtsEngineKind::System, 2).await;
    jobs.close();
    assert!(cancelled.load(Ordering::Acquire));
    assert!(queued.await.unwrap().unwrap_err().contains("shutting down"));
    assert!(!active.is_finished());
    assert_eq!(jobs.slots[0].available_permits(), 0);
    release.send(()).unwrap();
    active.await.unwrap().unwrap();
    assert!(jobs
        .run(TtsEngineKind::System, flag(), None, |_, _lease| Ok(()))
        .await
        .unwrap_err()
        .contains("shutting down"));
}

#[tokio::test]
async fn worker_error_and_panic_release_only_their_own_resource_and_allow_retry() {
    let jobs = jobs();
    assert_eq!(
        jobs.run(
            TtsEngineKind::System,
            flag(),
            None,
            |_, _lease| Err::<(), _>("fixture error".into())
        )
        .await
        .unwrap_err(),
        "fixture error"
    );
    assert!(jobs
        .run::<(), _>(TtsEngineKind::System, flag(), None, |_, _lease| panic!(
            "fixture panic"
        ))
        .await
        .is_err());
    assert_eq!(jobs.slots[0].available_permits(), 1);
    assert_eq!(
        jobs.run(TtsEngineKind::System, flag(), None, |_, _lease| Ok(7))
            .await
            .unwrap(),
        7
    );
}

#[tokio::test]
async fn overload_has_a_finite_backlog_and_cancelling_waiters_restores_capacity() {
    let jobs = jobs();
    let mut guards = Vec::new();
    for _ in 0..OUTSTANDING_PER_RUNTIME {
        guards.push(jobs.register(TtsEngineKind::System, flag()).unwrap());
    }
    assert!(jobs
        .run(TtsEngineKind::System, flag(), None, |_, _lease| Ok(()))
        .await
        .unwrap_err()
        .contains("busy"));
    // A different runtime has its independent budget.
    jobs.run(TtsEngineKind::SherpaOnnx, flag(), None, |_, _lease| Ok(()))
        .await
        .unwrap();
    drop(guards);
    jobs.run(TtsEngineKind::System, flag(), None, |_, _lease| Ok(()))
        .await
        .unwrap();
}

#[tokio::test]
async fn cancelled_request_never_enters_preparation_and_stale_native_client_cannot_stop_a_replacement(
) {
    let jobs = jobs();
    let cancelled = flag();
    cancelled.store(true, Ordering::Release);
    assert!(jobs
        .run::<(), _>(TtsEngineKind::System, cancelled, None, |_, _lease| panic!(
            "cancelled job ran"
        ))
        .await
        .unwrap_err()
        .contains("cancelled"));
    let old = jobs.policy.begin_playback().unwrap();
    let next = jobs.policy.begin_playback().unwrap();
    old.cancel();
    assert_eq!(jobs.policy.snapshot().active_session_id, Some(next.id()));
}

#[tokio::test]
#[ignore = "opt-in scheduler timing, excludes model/device/IPC and installed-app latency"]
async fn speech_execution_timing() {
    let jobs = jobs();
    let mut samples = Vec::new();
    for _ in 0..100 {
        jobs.run(TtsEngineKind::System, flag(), None, |_, _lease| Ok(()))
            .await
            .unwrap();
    }
    for _ in 0..1000 {
        let begin = Instant::now();
        jobs.run(TtsEngineKind::System, flag(), None, |_, _lease| Ok(()))
            .await
            .unwrap();
        samples.push(begin.elapsed().as_nanos());
    }
    samples.sort_unstable();
    println!(
        "speech_execution warm_worker_roundtrip n={} p50={}ns p95={}ns max={}ns",
        samples.len(),
        samples[500],
        samples[950],
        samples.last().unwrap()
    );
}

#[tokio::test]
async fn synchronous_inference_can_use_owned_http_after_async_preparation_without_nested_runtime_failure(
) {
    let jobs = jobs();
    let value = jobs
        .run(TtsEngineKind::Sidecar, flag(), None, |handle, _lease| {
            let prepared = handle.block_on(async {
                tokio::task::yield_now().await;
                40
            });
            crate::owned_speech_runtime::speech_block_on(async move { prepared + 2 })
        })
        .await
        .unwrap();
    assert_eq!(value, 42);
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "opt-in real builtin speech adapter; writes/decodes fixture WAVs, no audio device or installed app"]
async fn real_system_provider_uses_standard_workers_and_returns_decodable_owned_audio() {
    let root = tempfile::tempdir().unwrap();
    let available = crate::background::run_background("system-voices-fixture", || async {
        super::super::voices::macos_system_voices()
    })
    .await
    .unwrap();
    let voice = available
        .into_iter()
        .find(|v| v.installed && v.available && v.locale.as_deref() == Some("en-US"))
        .expect("installed English system voice");
    let cancelled = flag();
    let selection = crate::tts::TtsCatalogVoiceSelection {
        provider_id: crate::settings::TTS_PROVIDER_SYSTEM_BUILTIN_ID.into(),
        model_id: crate::settings::TTS_MODEL_SYSTEM_DEFAULT_ID.into(),
        voice_id: Some(voice.id.clone()),
        model_label_snapshot: Some("System Voices".into()),
        voice_label_snapshot: Some(voice.label.clone()),
        locale_snapshot: voice.locale.clone(),
    };
    let mut library = crate::settings::get_default_settings();
    let preset = crate::tts::PreparedCatalogVoice::new(selection.clone())
        .unwrap()
        .commit(&mut library);
    let reused = crate::tts::PreparedCatalogVoice::new(selection)
        .unwrap()
        .commit(&mut library);
    assert_eq!(preset.id, reused.id);
    assert_eq!(preset.voice_id.as_deref(), Some(voice.id.as_str()));
    assert!(library.active_tts_preset().is_none());
    assert_eq!(library.tts_voice_presets.len(), 1);
    println!("real_builtin_speech catalog_materialization=true reused=true explicit_default_preserved=true");
    library
        .select_tts_voice(crate::settings::TtsVoiceSelection::Preset {
            preset_id: preset.id.clone(),
        })
        .unwrap();
    assert_eq!(
        library.tts_voice().unwrap().voice_id.as_deref(),
        Some(voice.id.as_str())
    );
    library
        .select_tts_voice(crate::settings::TtsVoiceSelection::configured(preset))
        .unwrap();
    assert!(library.active_tts_preset().is_none());
    assert_eq!(
        library.tts_provider_id(),
        crate::settings::TTS_PROVIDER_SYSTEM_BUILTIN_ID
    );
    assert_eq!(
        library.tts_model_id(),
        Some(crate::settings::TTS_MODEL_SYSTEM_DEFAULT_ID)
    );
    println!("real_builtin_speech canonical_selection=saved_then_configured=true");
    let tuning = library.tts_voice().unwrap().tuning.clone();
    let make_plan = |chunks, cancelled: Arc<AtomicBool>| PreparedSynthesis {
        engine: PreparedEngine::System(runtime::SystemSpeechContext {
            directory: root.path().to_path_buf(),
        }),
        chunks,
        locale: Some("en-US".into()),
        voice: Some(voice.clone()),
        preferred_voice: None,
        provider: crate::settings::TTS_PROVIDER_SYSTEM_BUILTIN_ID.into(),
        model: Some(crate::settings::TTS_MODEL_SYSTEM_DEFAULT_ID.into()),
        profile: None,
        tuning: tuning.clone(),
        cancelled,
        _model_use: Arc::new(TtsModelUseGuard {
            active_model_uses: Arc::new(Mutex::new(HashMap::new())),
            identity: None,
        }),
    };
    let plan = make_plan(
        vec![
            "Vox Jot source verification.".into(),
            "Cancelled tasks cannot replay.".into(),
        ],
        cancelled.clone(),
    );
    let jobs = jobs();
    let started = Instant::now();
    let files = jobs
        .run(TtsEngineKind::System, cancelled, None, |_, _lease| {
            plan.execute(Delivery::Files)
        })
        .await
        .unwrap();
    assert_eq!(files.as_ref().len(), 2);
    for path in files.as_ref() {
        let mut wav = hound::WavReader::open(path).unwrap();
        let spec = wav.spec();
        let samples: Vec<i16> = wav.samples::<i16>().map(Result::unwrap).collect();
        assert_eq!(spec.sample_rate, 22050);
        assert!(!samples.is_empty() && samples.iter().any(|value| *value != 0));
        println!(
            "real_builtin_speech provider={} model={} frames={} rate={}",
            crate::settings::TTS_PROVIDER_SYSTEM_BUILTIN_ID,
            crate::settings::TTS_MODEL_SYSTEM_DEFAULT_ID,
            samples.len(),
            spec.sample_rate
        );
    }
    assert_eq!(
        std::fs::read_dir(root.path()).unwrap().count(),
        2,
        "intermediate AIFF files must be gone"
    );
    println!(
        "real_builtin_speech two_chunks_elapsed_ms={}",
        started.elapsed().as_millis()
    );
    drop(files);
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);

    let failed = flag();
    let mut plan = make_plan(vec!["An output error is reported.".into()], failed.clone());
    let blocked_directory = root.path().join("blocked-cache");
    std::fs::write(&blocked_directory, b"this is a file").unwrap();
    plan.engine = PreparedEngine::System(runtime::SystemSpeechContext {
        directory: blocked_directory.clone(),
    });
    assert!(jobs
        .run(TtsEngineKind::System, failed, None, |_, _lease| plan
            .execute(Delivery::Files))
        .await
        .is_err());
    std::fs::remove_file(blocked_directory).unwrap();
    assert_eq!(
        std::fs::read_dir(root.path()).unwrap().count(),
        0,
        "output error must clean partial files"
    );

    let cancelled = flag();
    let plan = make_plan(
        vec![
            "The first file is owned.".into(),
            "Cancel this long sentence. ".repeat(1000),
        ],
        cancelled.clone(),
    );
    let pending = {
        let jobs = jobs.clone();
        let cancelled = cancelled.clone();
        tokio::spawn(async move {
            jobs.run(TtsEngineKind::System, cancelled, None, |_, _lease| {
                plan.execute(Delivery::Files)
            })
            .await
        })
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while !std::fs::read_dir(root.path())
            .unwrap()
            .filter_map(Result::ok)
            .any(|file| {
                file.path()
                    .extension()
                    .is_some_and(|extension| extension == "wav")
            })
        {
            assert!(
                !pending.is_finished(),
                "render ended before the first owned file"
            );
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap();
    cancelled.store(true, Ordering::Release);
    jobs.policy.publish_cancellations();
    let error = tokio::time::timeout(Duration::from_secs(5), pending)
        .await
        .unwrap()
        .unwrap()
        .err()
        .expect("cancelled render");
    assert!(error.contains("cancelled"));
    assert_eq!(
        std::fs::read_dir(root.path()).unwrap().count(),
        0,
        "cancellation must clean prior chunks and in-flight output"
    );
    assert_eq!(jobs.slots[0].available_permits(), 1);
    println!("real_builtin_speech output_error_cleanup=true partial_render_cancel_cleanup=true worker_drained=true");
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real managed MLX core/Kitten fixture; requires VOX_JOT_TEST_MLX_CORE and VOX_JOT_TEST_MLX_TTS_MODELS, no installed app or audio device"]
async fn real_owned_mlx_provider_runs_prepared_chunks_on_standard_workers() {
    let core =
        PathBuf::from(std::env::var("VOX_JOT_TEST_MLX_CORE").expect("packaged managed core"));
    let models = PathBuf::from(
        std::env::var("VOX_JOT_TEST_MLX_TTS_MODELS").expect("canonical local TTS models"),
    );
    let root = tempfile::tempdir().unwrap();
    let environment = root.path().join("environment");
    let core_setup = core.clone();
    let python =
        crate::background::run_background("mlx-managed-setup-fixture", move || async move {
            crate::mlx_tts_runtime::prepare_environment(&environment, &core_setup, &|| false)
        })
        .await
        .unwrap();
    let test_python = python.clone();
    let behavior =
        crate::background::run_background("mlx-managed-behavior-fixture", move || async move {
            std::process::Command::new(test_python)
                .args([
                    "-m",
                    "unittest",
                    "discover",
                    "-s",
                    "resources/python/vox_jot_mlx_tts/tests",
                    "-v",
                ])
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .env("PYTHONDONTWRITEBYTECODE", "1")
                .output()
                .map_err(|error| error.to_string())
        })
        .await
        .unwrap();
    assert!(
        behavior.status.success(),
        "{}",
        String::from_utf8_lossy(&behavior.stderr)
    );
    println!(
        "managed_tts_python_behavior:\n{}",
        String::from_utf8_lossy(&behavior.stderr)
    );
    let owner = Arc::new(crate::owned_speech_runtime::OwnedSpeechRuntime::default());
    let gate = Arc::new(crate::inference_admission::InferenceAdmission::default());
    let adapter =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/python/vox_jot_mlx_tts");
    let definition =
        super::super::catalog::mlx_audio_tts_model_definition("kitten-tts-micro-0.8").unwrap();
    let jobs = jobs();
    let mut pid = None;
    for _ in 0..2 {
        let owner_job = owner.clone();
        let gate_job = gate.clone();
        let core = core.clone();
        let python = python.clone();
        let adapter = adapter.clone();
        let models = models.clone();
        let cancelled = flag();
        let worker_cancel = cancelled.clone();
        let files = jobs
            .run(
                TtsEngineKind::MlxNative,
                cancelled,
                None,
                move |_, _lease| {
                    let session = owner_job
                        .ensure_started_with_protocol(crate::mlx_tts_runtime::protocol(), || {
                            crate::mlx_tts_runtime::command(&python, &adapter, &core)
                        })?;
                    let model = crate::mlx_tts_runtime::MlxTtsLease::prepare(
                        owner_job,
                        session,
                        super::super::tests::mlx_model_files(
                            definition,
                            &models.join(definition.local_dir_names[0]),
                        ),
                        models.to_string_lossy().into_owned(),
                        gate_job,
                        &worker_cancel,
                        crate::mlx_tts_runtime::TtsPreparation::new(
                            Arc::new(crate::model_readiness::EngineReadiness::default()),
                            definition.model_id,
                            super::super::tests::mlx_model_files(
                                definition,
                                &models.join(definition.local_dir_names[0]),
                            )
                            .binding(),
                        ),
                    )?;
                    let voices = model.voices(&worker_cancel)?;
                    assert_eq!(voices.len(), 8);
                    let plan = PreparedSynthesis {
                        engine: PreparedEngine::Mlx(MlxAudioContext {
                            supports_exaggeration: definition
                                .control_profile
                                .supports_exaggeration(),
                            provider_id: definition.provider_id.into(),
                            model_id: definition.model_id.into(),
                            model_label: definition.label.into(),
                            model,
                            clone_profile: None,
                            language: "en".into(),
                            supports_instruction_prompt: definition.supports_instruction_prompt,
                        }),
                        chunks: vec![
                            "Vox Jot uses the prepared speech worker.".into(),
                            "The next chunk keeps its owned model.".into(),
                        ],
                        locale: Some("en-US".into()),
                        voice: None,
                        preferred_voice: Some(voices[0].clone()),
                        provider: definition.provider_id.into(),
                        model: Some(definition.model_id.into()),
                        profile: None,
                        tuning: crate::settings::default_tts_preset(
                            &crate::settings::get_default_settings(),
                            None,
                        )
                        .tuning,
                        cancelled: worker_cancel,
                        _model_use: Arc::new(TtsModelUseGuard {
                            active_model_uses: Arc::new(Mutex::new(HashMap::new())),
                            identity: None,
                        }),
                    };
                    plan.execute(Delivery::Files)
                },
            )
            .await
            .unwrap();
        let current_pid = owner.process_id().unwrap();
        assert_eq!(
            *pid.get_or_insert(current_pid),
            current_pid,
            "warm process must be reused"
        );
        assert_eq!(files.as_ref().len(), 2);
        for path in files.as_ref() {
            let mut wav = hound::WavReader::open(path).unwrap();
            assert!(wav.duration() > 2400);
            assert!(wav
                .samples::<i16>()
                .any(|sample| i32::from(sample.unwrap()).abs() > 100));
        }
        let paths = files.as_ref().to_vec();
        drop(files);
        assert!(paths.iter().all(|path| !path.exists()));
    }
    owner.stop();
    assert!(owner.process_id().is_none());
    assert!(gate.try_background().is_some());
    println!("real_mlx_speech canonical_model=kitten-tts-micro-0.8 requests=2 valid_chunks=4 warm_process_reused=true owned_files_cleaned=true drained=true");
}

#[tokio::test]
async fn managed_vibevoice_keeps_its_independent_job_lane_while_reusing_speech_transport() {
    let jobs = jobs();
    let (release, active) = busy(&jobs, TtsEngineKind::VibeVoice).await;
    let other = tokio::time::timeout(
        Duration::from_secs(1),
        jobs.run(TtsEngineKind::Sidecar, flag(), None, |_, _lease| {
            Ok("independent")
        }),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(other, "independent");
    release.send(()).unwrap();
    active.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retained_execution_lease_keeps_its_slot_through_background_drain() {
    struct Retained(Arc<AtomicBool>);
    impl Drop for Retained {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }
    let released = Arc::new(AtomicBool::new(false));
    let jobs = Arc::new(SpeechJobs::with_capacity(
        Arc::new(crate::audio_policy::AudioPolicy::default()),
        1,
    ));
    let retained = jobs
        .run(
            TtsEngineKind::Sidecar,
            flag(),
            Some(Arc::new(Retained(released.clone()))),
            |_, lease| Ok(lease),
        )
        .await
        .unwrap();
    let other = jobs.clone();
    let mut queued = tokio::spawn(async move {
        other
            .run(TtsEngineKind::Sidecar, flag(), None, |_, _| Ok(7))
            .await
    });
    tokio::select! {
        result = &mut queued => panic!("slot released before server drain: {result:?}"),
        _ = tokio::time::sleep(Duration::from_millis(20)) => {},
    }
    assert_eq!(
        jobs.run(TtsEngineKind::System, flag(), None, |_, _| Ok(9))
            .await
            .unwrap(),
        9
    );
    assert!(!released.load(Ordering::Acquire));
    drop(retained);
    assert!(released.load(Ordering::Acquire));
    assert_eq!(queued.await.unwrap().unwrap(), 7);
}
