use super::*;

#[tokio::test]
#[ignore = "installs the real bundled Speech archive through the shared transfer/validation owner and executes its interpreter in a disposable fixture"]
async fn packaged_speech_archive_uses_shared_installation_and_validation() {
    let definition = managed_speech_runtime_definition().unwrap();
    let archive = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("resources/tts-runtime")
        .join(&definition.archive_name);
    let fixture = tempfile::tempdir().unwrap();
    let target = fixture.path().join("runtime");
    let source = speech_bundle_source(format!(
        "https://huggingface.co/IrieDinamik/vox-jot-models/resolve/main/tts/releases/{}",
        definition.archive_name
    ))
    .unwrap();
    let started = std::time::Instant::now();
    let receipt = crate::artifact_download::archive::install(
        crate::artifact_download::archive::ArchiveInstall {
            domain: "tts".into(),
            id: format!("speech-runtime:{}", definition.platform_id),
            target: target.clone(),
            downloads: fixture.path().join("downloads"),
            source,
            checksum: None,
            local_archive: Some(archive),
            token: None,
            cancel: None,
            progress: None,
            contents: crate::artifact_download::archive::Contents::RelocatableRuntime,
        },
        |stage| Validation::SpeechRuntime.check(stage),
    )
    .await
    .unwrap();
    let root = resolve_extracted_root(&target).unwrap();
    let python = crate::owned_speech_runtime::managed_python_path(&root).unwrap();
    let output = std::process::Command::new(python)
        .arg("--version")
        .output()
        .unwrap();
    assert!(output.status.success());
    eprintln!(
        "shared_speech_install_ms={:.3} files={} logical_bytes={} python={}",
        started.elapsed().as_secs_f64() * 1000.0,
        receipt.files,
        receipt.bytes,
        String::from_utf8_lossy(&output.stdout).trim()
    );
}

#[test]
fn model_validation_requires_actual_weights_config_and_selected_family_files() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("README.md"), "not weights").unwrap();
    assert!(Validation::MlxModel.check(root.path()).is_err());
    std::fs::write(root.path().join("config.json"), "{}").unwrap();
    assert!(Validation::MlxModel.check(root.path()).is_err());
    std::fs::write(root.path().join("model.safetensors"), "fixture weights").unwrap();
    Validation::MlxModel.check(root.path()).unwrap();
    std::fs::write(root.path().join("config.json"), "not json").unwrap();
    assert!(Validation::MlxModel.check(root.path()).is_err());
    assert!(Validation::ManagedModel(
        super::super::managed::definition("chatterbox", "chatterbox")
            .unwrap()
            .clone()
    )
    .check(root.path())
    .is_err());
    for name in ["t3_cfg.safetensors", "s3gen.safetensors", "conds.pt"] {
        std::fs::write(root.path().join(name), "fixture").unwrap();
    }
    Validation::ManagedModel(
        super::super::managed::definition("chatterbox", "chatterbox")
            .unwrap()
            .clone(),
    )
    .check(root.path())
    .unwrap();
    assert!(Validation::ManagedModel(
        super::super::managed::definition("chatterbox", "chatterbox-multilingual")
            .unwrap()
            .clone()
    )
    .check(root.path())
    .is_err());
}

#[test]
fn published_bundle_index_matches_adapter_without_inventing_digests() {
    let definition = managed_speech_runtime_definition().unwrap();
    let source = speech_bundle_source(format!(
        "https://huggingface.co/IrieDinamik/vox-jot-models/resolve/main/tts/releases/{}",
        definition.archive_name
    ))
    .unwrap();
    assert_eq!(source.sha256().unwrap().len(), 64);
    assert!(source.bytes > 20_000_000);
}

#[test]
fn sherpa_validation_requires_tokens_model_and_phonemizer_data() {
    let definition = super::super::catalog::PACK_DEFINITIONS[0].clone();
    let validation = Validation::SherpaPack(definition.clone());
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join(definition.model_file), "fixture model").unwrap();
    assert!(validation.check(root.path()).is_err());
    std::fs::write(root.path().join(definition.tokens_file), "fixture tokens").unwrap();
    assert!(validation.check(root.path()).is_err());
    std::fs::create_dir(root.path().join(definition.data_dir.unwrap())).unwrap();
    validation.check(root.path()).unwrap();
}

#[test]
#[ignore = "extracts and verifies the real platform Speech bundle into a disposable fixture"]
fn packaged_speech_installs_through_real_transaction_and_runs_its_owned_interpreter() {
    use std::time::Instant;
    let definition = managed_speech_runtime_definition().unwrap();
    let archive = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("resources/tts-runtime")
        .join(&definition.archive_name);
    let fixture = tempfile::tempdir().unwrap();
    let target = fixture.path().join("speech");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("prior"), "working prior").unwrap();
    let started = Instant::now();
    install_bundled_speech_archive(
        &archive,
        &target,
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    )
    .unwrap();
    // Source-only latency diagnostic: exercise real capture admission while
    // the same packaged runtime is verified/extracted/synced/atomically replaced.
    // This does not open an audio device or measure installed-app latency.
    let policy = std::sync::Arc::new(crate::audio_policy::AudioPolicy::default());
    let sample = |n: usize| {
        let mut timings = Vec::with_capacity(n);
        for _ in 0..n {
            let now = Instant::now();
            let lease = policy.begin_recording(true).unwrap();
            drop(lease);
            timings.push(now.elapsed().as_nanos() as u64);
        }
        timings.sort_unstable();
        timings
    };
    let baseline = sample(10_000);
    let busy = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let worker_busy = busy.clone();
    let worker_target = target.clone();
    let worker_archive = archive.clone();
    let (ready_tx, ready) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        ready_tx.send(()).unwrap();
        let result = install_bundled_speech_archive(
            &worker_archive,
            &worker_target,
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        );
        worker_busy.store(false, std::sync::atomic::Ordering::Release);
        result
    });
    ready
        .recv_timeout(std::time::Duration::from_secs(3))
        .unwrap();
    let mut loaded = Vec::new();
    while busy.load(std::sync::atomic::Ordering::Acquire) && loaded.len() < 200_000 {
        let now = Instant::now();
        let lease = policy.begin_recording(true).unwrap();
        drop(lease);
        loaded.push(now.elapsed().as_nanos() as u64);
    }
    worker.join().unwrap().unwrap();
    loaded.sort_unstable();
    assert!(!loaded.is_empty());
    eprintln!("capture_policy_fixture baseline_samples={} p50_us={:.3} p95_us={:.3} concurrent_install_samples={} p50_us={:.3} p95_us={:.3}", baseline.len(), baseline[baseline.len()/2] as f64/1000.0, baseline[baseline.len()*95/100] as f64/1000.0, loaded.len(), loaded[loaded.len()/2] as f64/1000.0, loaded[loaded.len()*95/100] as f64/1000.0);
    let root = resolve_extracted_root(&target).unwrap();
    Validation::SpeechRuntime.check(&target).unwrap();
    let python = crate::owned_speech_runtime::managed_python_path(&root).unwrap();
    let output = std::process::Command::new(python)
        .arg("--version")
        .output()
        .unwrap();
    assert!(output.status.success());
    let receipt = crate::artifact_install::read_receipt(&target).unwrap();
    assert!(receipt.files > 2_000);
    assert!(!target.join("prior").exists());
    eprintln!(
        "verified_bundle={} files={} logical_bytes={} install_and_python_ms={:.3} python={}",
        definition.archive_name,
        receipt.files,
        receipt.bytes,
        started.elapsed().as_secs_f64() * 1000.0,
        String::from_utf8_lossy(&output.stdout).trim()
    );
}

#[tokio::test]
#[ignore = "downloads the canonical Kitten snapshot through the native installer into an automatically removed fixture; no app store or ranked metric changes"]
async fn canonical_kitten_snapshot_uses_pinned_publisher_digests_and_real_model_validation() {
    let definition =
        super::super::catalog::mlx_audio_tts_model_definition("kitten-tts-nano-0.8").unwrap();
    let source = crate::artifact_download::hf::HfSource::managed(None).unwrap();
    let files = source
        .files(definition.hf_model_id, None, |_| true)
        .await
        .unwrap();
    let fixture = tempfile::tempdir().unwrap();
    let started = std::time::Instant::now();
    let report = source
        .install(
            &fixture.path().join("model"),
            "tts",
            definition.model_id,
            files,
            None,
            None,
            |stage| Validation::MlxModel.check(stage),
        )
        .await
        .unwrap();
    let receipt = crate::artifact_install::read_receipt(&fixture.path().join("model")).unwrap();
    assert!(receipt
        .sources
        .iter()
        .all(|s| s.url.contains("/resolve/") && !s.url.contains("/resolve/main/")));
    assert!(receipt.sources.iter().any(|s| s.sha256().is_some()));
    eprintln!(
        "canonical_model={} files={} bytes={} install_ms={:.3}",
        definition.model_id,
        report.files,
        report.bytes,
        started.elapsed().as_secs_f64() * 1000.0
    );
}
