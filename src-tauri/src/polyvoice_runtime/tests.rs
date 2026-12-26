use super::*;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc;

#[test]
fn decoded_float_pcm_preserves_clipping_and_borrows_normal_samples() {
    let token = Cancellation::default();
    let gate = InferenceAdmission::default();
    let check = Check {
        cancellation: &token,
        gate: &gate,
    };
    let normal = [-1.0, -0.1234567, 0.0, 0.1234567, 1.0];
    assert!(matches!(
        normalized_pcm(&normal, &check).unwrap(),
        Cow::Borrowed(_)
    ));
    assert_eq!(
        &*normalized_pcm(&[-2.0, -0.25, 2.0], &check).unwrap(),
        &[-1.0, -0.25, 1.0]
    );
    token.cancel();
    assert!(normalized_pcm(&normal, &check).is_err());
}

#[test]
fn owned_pipeline_preserves_pinned_segmentation_clustering_and_merging() {
    let token = Cancellation::default();
    let gate = InferenceAdmission::default();
    let check = Check {
        cancellation: &token,
        gate: &gate,
    };
    for length in [0, 511, 512, 16_000, 64_000, 160_000] {
        let samples: Vec<_> = (0..length)
            .map(|i| if (i / 16_000) % 2 == 0 { 0.25 } else { 0.0 })
            .collect();
        let config = DiarizationConfig {
            threshold: 0.5,
            max_speakers: 20,
            ..Default::default()
        };
        let old = polyvoice::Pipeline::new(config, VadConfig::default())
            .run(
                &samples,
                &polyvoice::DummyExtractor::new(256),
                &mut polyvoice::EnergyVad::new(-40.0, 16_000, 512),
            )
            .unwrap();
        let new = pipeline::run(
            &samples,
            &polyvoice::DummyExtractor::new(256),
            &mut polyvoice::EnergyVad::new(-40.0, 16_000, 512),
            &config,
            VadConfig::default(),
            &check,
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(old).unwrap(),
            serde_json::to_value(new).unwrap()
        );
    }
    for count in [0, 1, 2, 20, 80] {
        let embeddings: Vec<_> = (0..count)
            .map(|i| {
                (0..32)
                    .map(|j| ((i * 13 + j * 7) % 17) as f32 / 17.0)
                    .collect()
            })
            .collect();
        for threshold in [0.2, 0.5, 0.95] {
            assert_eq!(
                polyvoice::ahc::agglomerative_cluster(&embeddings, threshold),
                pipeline::cluster(&embeddings, threshold, &check).unwrap()
            );
        }
    }
}

#[test]
fn cancellation_interrupts_large_clustering_before_convergence() {
    let token = Arc::new(Cancellation::default());
    let worker_token = token.clone();
    let (entered_tx, entered) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let gate = InferenceAdmission::default();
        let check = Check {
            cancellation: &worker_token,
            gate: &gate,
        };
        let embeddings = vec![vec![0.125; 256]; 2000];
        entered_tx.send(()).unwrap();
        pipeline::cluster(&embeddings, 0.5, &check)
    });
    entered.recv_timeout(Duration::from_secs(2)).unwrap();
    std::thread::sleep(Duration::from_millis(1));
    let started = Instant::now();
    token.cancel();
    assert!(worker.join().unwrap().is_err());
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "clustering must cancel inside its scan"
    );
}

struct Model(Arc<AtomicUsize>);
impl Drop for Model {
    fn drop(&mut self) {
        self.0.fetch_add(1, SeqCst);
    }
}

#[test]
fn cancellation_during_preparation_drops_partial_state_and_never_infers() {
    let owner = WarmOwner::new(Duration::from_secs(30));
    let drops = Arc::new(AtomicUsize::new(0));
    let token = Cancellation::default();
    let result = owner.with_model(
        Path::new("a"),
        &token,
        |_, _| {
            token.cancel();
            Ok(Model(drops.clone()))
        },
        |_, _| -> Result<(), String> { panic!("cancelled load must not infer") },
    );
    assert!(result.is_err());
    assert_eq!(drops.load(SeqCst), 1);
    owner
        .with_model(
            Path::new("a"),
            &Cancellation::default(),
            |_, _| Ok(Model(drops.clone())),
            |_, _| Ok(()),
        )
        .unwrap();
    owner.stop();
    assert_eq!(drops.load(SeqCst), 2);
}

#[test]
fn warm_reuse_idle_eviction_and_failed_load_have_one_authority() {
    let owner = WarmOwner::new(Duration::from_millis(25));
    let loads = AtomicUsize::new(0);
    let drops = Arc::new(AtomicUsize::new(0));
    let token = Cancellation::default();
    let run = |source: &str| {
        owner.with_model(
            Path::new(source),
            &token,
            |_, _| {
                loads.fetch_add(1, SeqCst);
                Ok(Model(drops.clone()))
            },
            |_, _| Ok(()),
        )
    };
    run("a").unwrap();
    run("a").unwrap();
    assert_eq!(loads.load(SeqCst), 1);
    run("b").unwrap();
    assert_eq!(loads.load(SeqCst), 2);
    assert_eq!(drops.load(SeqCst), 1);
    let until = Instant::now() + Duration::from_secs(2);
    while drops.load(SeqCst) < 2 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(drops.load(SeqCst), 2);
    assert!(owner
        .with_model(
            Path::new("bad"),
            &token,
            |_, _| Err("bad weights".into()),
            |_, _| Ok(())
        )
        .is_err());
    run("a").unwrap();
    assert_eq!(loads.load(SeqCst), 3);
    owner.stop();
    assert_eq!(drops.load(SeqCst), 3);
    assert!(run("a").is_err());
}

#[test]
fn cancelled_native_call_keeps_its_lease_until_drain_and_cancels_queued_work() {
    let owner = Arc::new(WarmOwner::new(Duration::from_secs(30)));
    let drops = Arc::new(AtomicUsize::new(0));
    let active_token = Arc::new(Cancellation::default());
    let (entered_tx, entered) = mpsc::channel();
    let (drain, drained) = mpsc::channel();
    let active = {
        let owner = owner.clone();
        let drops = drops.clone();
        let token = active_token.clone();
        std::thread::spawn(move || {
            owner.with_model(
                Path::new("a"),
                &token,
                |_, _| Ok(Model(drops)),
                |_, _| {
                    entered_tx.send(()).unwrap();
                    drained.recv().unwrap();
                    Ok("must be suppressed")
                },
            )
        })
    };
    entered.recv_timeout(Duration::from_secs(2)).unwrap();
    active_token.cancel();
    assert!(owner.shared.gate.try_background().is_none());
    let queued_token = Arc::new(Cancellation::default());
    let queued = {
        let owner = owner.clone();
        let token = queued_token.clone();
        std::thread::spawn(move || {
            owner.with_model(
                Path::new("a"),
                &token,
                |_, _| panic!("queued cancellation must not load"),
                |_, _| Ok(()),
            )
        })
    };
    queued_token.cancel();
    assert!(queued.join().unwrap().is_err());
    assert_eq!(drops.load(SeqCst), 0);
    // Independent native resources remain admissible during this drain.
    let unrelated = Arc::new(InferenceAdmission::default());
    assert!(unrelated.try_background().is_some());
    drain.send(()).unwrap();
    assert!(active.join().unwrap().is_err());
    assert_eq!(drops.load(SeqCst), 1);
    assert!(owner.shared.gate.try_background().is_some());
}

#[test]
fn quit_waits_for_native_drain_and_destruction_before_returning() {
    let owner = Arc::new(WarmOwner::new(Duration::from_secs(30)));
    let drops = Arc::new(AtomicUsize::new(0));
    let (entered_tx, entered) = mpsc::channel();
    let (drain, drained) = mpsc::channel();
    let active = {
        let owner = owner.clone();
        let drops = drops.clone();
        std::thread::spawn(move || {
            owner.with_model(
                Path::new("a"),
                &Cancellation::default(),
                |_, _| Ok(Model(drops)),
                |_, _| {
                    entered_tx.send(()).unwrap();
                    drained.recv().unwrap();
                    Ok(())
                },
            )
        })
    };
    entered.recv_timeout(Duration::from_secs(2)).unwrap();
    let (stopped_tx, stopped) = mpsc::channel();
    let stop = {
        let owner = owner.clone();
        std::thread::spawn(move || {
            owner.stop();
            stopped_tx.send(()).unwrap();
        })
    };
    let until = Instant::now() + Duration::from_secs(2);
    while !owner.shared.gate.is_closed() && Instant::now() < until {
        std::thread::yield_now();
    }
    assert!(owner.shared.gate.is_closed());
    assert!(stopped.try_recv().is_err());
    assert_eq!(drops.load(SeqCst), 0);
    drain.send(()).unwrap();
    assert!(active.join().unwrap().is_err());
    stopped.recv_timeout(Duration::from_secs(2)).unwrap();
    stop.join().unwrap();
    assert_eq!(drops.load(SeqCst), 1);
}

#[test]
fn failure_or_panic_discards_partial_model_and_retry_reloads() {
    let owner = WarmOwner::new(Duration::from_secs(30));
    let drops = Arc::new(AtomicUsize::new(0));
    let token = Cancellation::default();
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        owner.with_model(
            Path::new("a"),
            &token,
            |_, _| Ok(Model(drops.clone())),
            |_, _| -> Result<(), String> { panic!("inference panic") },
        )
    }));
    assert!(panic.is_err());
    assert_eq!(drops.load(SeqCst), 1);
    assert!(owner
        .with_model(
            Path::new("a"),
            &token,
            |_, _| Ok(Model(drops.clone())),
            |_, _| -> Result<(), String> { Err("inference failed".into()) }
        )
        .is_err());
    assert_eq!(drops.load(SeqCst), 2);
    owner
        .with_model(
            Path::new("a"),
            &token,
            |_, _| Ok(Model(drops.clone())),
            |_, _| Ok(()),
        )
        .unwrap();
    owner.stop();
    assert_eq!(drops.load(SeqCst), 3);
}

#[test]
fn empty_partial_or_invalid_model_and_pcm_fail_without_a_fallback() {
    let source = tempfile::tempdir().unwrap();
    assert!(!model_files_present(source.path()));
    for asset in crate::polyvoice_models::ASSETS {
        std::fs::write(source.path().join(asset.name), b"").unwrap();
    }
    assert!(!model_files_present(source.path()));
    let runtime = PolyvoiceRuntime::default();
    for audio in [&[][..], &[f32::NAN][..], &[f32::INFINITY][..]] {
        assert!(runtime
            .diarize(audio, &Cancellation::default(), || panic!(
                "invalid PCM cannot resolve/load weights"
            ))
            .is_err());
    }
    let token = Cancellation::default();
    token.cancel();
    assert!(runtime
        .diarize(&[0.0; 512], &token, || panic!(
            "cancelled request cannot prepare"
        ))
        .is_err());
    assert!(runtime
        .diarize(&[0.0; 512], &Cancellation::default(), || Ok(source
            .path()
            .into()))
        .is_err());
    assert!(runtime.owner.shared.gate.try_background().is_some());
}

#[test]
fn vad_and_embedding_boundary_checks_do_not_run_cancelled_native_work() {
    let token = Cancellation::default();
    let gate = InferenceAdmission::default();
    let check = Check {
        cancellation: &token,
        gate: &gate,
    };
    let mut inner = polyvoice::EnergyVad::new(-40.0, 16_000, 512);
    let mut vad = CheckedVad {
        inner: &mut inner,
        check: &check,
    };
    assert_eq!(vad.sample_rate(), 16_000);
    vad.reset();
    assert_eq!(vad.process(&[0.0; 512]).unwrap(), vec![0.0]);
    let inner = polyvoice::DummyExtractor::new(256);
    let extractor = CheckedExtractor {
        inner: &inner,
        check: &check,
    };
    assert_eq!(extractor.embedding_dim(), 256);
    token.cancel();
    assert!(vad.process(&[0.0; 512]).is_err());
    assert!(extractor
        .extract(&[0.0; 512], &DiarizationConfig::default())
        .is_err());
}

#[test]
#[ignore = "uses bundled real ONNX models and the speaker PCM fixture"]
fn native_polyvoice_warm_cancel_idle_restart_and_shutdown() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    let source = repo.join("resources/models/polyvoice");
    let fixture = repo.join("../output/speaker-isolation-eval/librispeech-4speaker-turns.wav");
    let mut wav = hound::WavReader::open(fixture).expect("required speaker fixture");
    let audio: Vec<_> = wav
        .samples::<i16>()
        .map(|s| s.unwrap() as f32 / 32768.0)
        .collect();
    let owner = Arc::new(PolyvoiceRuntime {
        owner: WarmOwner::new(Duration::from_millis(150)),
        source: OnceLock::new(),
    });
    let started = Instant::now();
    let first = owner
        .diarize(&audio, &Cancellation::default(), || Ok(source.clone()))
        .unwrap();
    println!(
        "Polyvoice native cold {:.3} ms, {} turns",
        started.elapsed().as_secs_f64() * 1000.0,
        first.len()
    );
    assert!(!first.is_empty());
    for _ in 0..3 {
        let started = Instant::now();
        let next = owner
            .diarize(&audio, &Cancellation::default(), || {
                panic!("warm source must be cached")
            })
            .unwrap();
        println!(
            "Polyvoice native warm {:.3} ms",
            started.elapsed().as_secs_f64() * 1000.0
        );
        assert_eq!(first, next);
        assert!(next
            .iter()
            .all(|turn| turn.source_model_id == POLYVOICE_DIARIZATION_ID));
    }
    let cancelled = Arc::new(Cancellation::default());
    let active = {
        let owner = owner.clone();
        let token = cancelled.clone();
        let audio = audio.repeat(20);
        std::thread::spawn(move || owner.diarize(&audio, &token, || panic!("cached source")))
    };
    let until = Instant::now() + Duration::from_secs(5);
    while !owner.owner.shared.state.lock().unwrap().active && Instant::now() < until {
        std::thread::yield_now();
    }
    assert!(owner.owner.shared.state.lock().unwrap().active);
    let started = Instant::now();
    cancelled.cancel();
    assert!(active.join().unwrap().is_err());
    println!(
        "Polyvoice native cancel/drain {:.3} ms",
        started.elapsed().as_secs_f64() * 1000.0
    );
    assert!(owner.owner.shared.state.lock().unwrap().cached.is_none());
    assert_eq!(
        first,
        owner
            .diarize(&audio, &Cancellation::default(), || panic!("cached source"))
            .unwrap()
    );
    std::thread::sleep(Duration::from_millis(250));
    assert!(owner.owner.shared.state.lock().unwrap().cached.is_none());
    assert_eq!(
        first,
        owner
            .diarize(&audio, &Cancellation::default(), || panic!("cached source"))
            .unwrap()
    );
    owner.stop();
    assert!(owner.owner.shared.state.lock().unwrap().cached.is_none());
    assert!(owner
        .diarize(&audio, &Cancellation::default(), || panic!("closed source"))
        .is_err());
}
