use super::*;
use crate::artifact_install::PublisherDigest;
use std::io::Write;
fn weights(root: &Path) {
    fs::create_dir_all(root).unwrap();
    for name in MODEL_FILES {
        let mut h = vec![0u8; 24];
        h[..4].copy_from_slice(b"GGUF");
        h[4..8].copy_from_slice(&3u32.to_le_bytes());
        fs::write(root.join(name), h).unwrap();
    }
}
fn archive(root: &Path, name: &str, script: &str) {
    let file = fs::File::create(root.join(RUNNER_ARCHIVE)).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    zip.start_file(
        name,
        zip::write::SimpleFileOptions::default().unix_permissions(0o755),
    )
    .unwrap();
    zip.write_all(script.as_bytes()).unwrap();
    zip.finish().unwrap();
}
fn source() -> Vec<VerifiedSource> {
    vec![VerifiedSource::new("https://example.com/fixture".into(), "a".repeat(64), 1).unwrap()]
}
fn selector(root: &Path) -> assets::Selector {
    assets::Selector {
        store: root.into(),
        routing_revision: 0,
    }
}
fn lease(assets: &assets::Assets, root: &Path) -> assets::Lease {
    assets
        .discover(
            &catalog::InstallDefinition::LfmAudio.artifact_id(),
            &selector(root.parent().unwrap()),
            &[root.into()],
            &install::Validation::LfmPrepared,
        )
        .unwrap()
        .unwrap()
}
#[test]
fn source_readiness_requires_real_headers_and_preparation_requires_actual_runner() {
    let tmp = tempfile::tempdir().unwrap();
    weights(tmp.path());
    assert!(validate_source(tmp.path()).is_err());
    archive(tmp.path(), CLI_BINARY, "#!/bin/sh\nexit 0\n");
    validate_source(tmp.path()).unwrap();
    assert!(validate_prepared(tmp.path()).is_err());
    materialize(tmp.path(), None).unwrap();
    validate_prepared(tmp.path()).unwrap();
    let receipt = crate::artifact_install::read_receipt(&tmp.path().join("runner")).unwrap();
    assert!(receipt.sources.is_empty());
    assert!(receipt.local_import.is_some());
    let origin: serde_json::Value = serde_json::from_slice(
        &fs::read(tmp.path().join("runner/vox-jot-lfm-runner.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        origin["archive"],
        tmp.path()
            .join(RUNNER_ARCHIVE)
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .as_ref()
    );
    assert_eq!(
        origin["local_sha256"],
        hash(&tmp.path().join(RUNNER_ARCHIVE), None).unwrap().0
    );
    fs::write(tmp.path().join(MODEL_FILES[0]), "empty").unwrap();
    assert!(validate_source(tmp.path()).is_err());
}
#[test]
fn failed_or_cancelled_runner_preparation_does_not_publish_partial_files() {
    for name in ["../escape", "wrapper/wrong-binary"] {
        let tmp = tempfile::tempdir().unwrap();
        weights(tmp.path());
        archive(tmp.path(), name, "not executable");
        assert!(materialize(tmp.path(), None).is_err());
        assert!(!tmp.path().join("runner").exists());
        assert!(!tmp.path().parent().unwrap().join("escape").exists());
    }
    let tmp = tempfile::tempdir().unwrap();
    weights(tmp.path());
    archive(tmp.path(), CLI_BINARY, "#!/bin/sh\nexit 0\n");
    assert!(materialize(tmp.path(), Some(Arc::new(AtomicBool::new(true)))).is_err());
    assert!(!tmp.path().join("runner").exists());
}
#[test]
fn held_context_and_activity_exclude_mutation_and_independent_store_keeps_its_lease() {
    let tmp = tempfile::tempdir().unwrap();
    let assets = assets::Assets::default();
    let mut generations = Vec::new();
    let artifact = catalog::InstallDefinition::LfmAudio.artifact_id();
    for name in ["a", "b"] {
        let root = tmp.path().join(name);
        let tx = DirectoryInstall::begin(&root, &artifact, None).unwrap();
        weights(tx.stage());
        archive(tx.stage(), CLI_BINARY, "#!/bin/sh\nexit 0\n");
        materialize_stage(tx.stage(), None).unwrap();
        generations.push(tx.activate(source(), validate_prepared).unwrap().generation);
    }
    let a = tmp.path().join("a");
    let b = tmp.path().join("b");
    let held = lease(&assets, &a);
    let active = held.executing();
    assert!(held.is_executing());
    assert!(assets.begin_mutation(&a).is_err());
    let other = lease(&assets, &b);
    assert!(!other.is_executing());
    drop(held);
    assert!(assets.begin_mutation(&a).is_err());
    drop(active);
    assert!(assets.begin_mutation(&a).is_ok());
    assert!(assets.begin_mutation(&b).is_err());
    assert_eq!(other.binding().model_generation, generations[1]);
    assert_eq!(other.binding().model_root, b.canonicalize().unwrap());
}
#[test]
#[cfg(unix)]
fn controlled_lfm_normal_chunk_is_decodable_and_never_reextracts_model_runner() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("model");
    weights(&root);
    let wav = tmp.path().join("fixture.wav");
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 24000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(&wav, spec).unwrap();
    for i in 0..240 {
        writer
            .write_sample(if i % 2 == 0 { 1000i16 } else { -1000i16 })
            .unwrap()
    }
    writer.finalize().unwrap();
    archive(&root,CLI_BINARY,&format!("#!/bin/sh\nwhile [ \"$#\" -gt 0 ]; do if [ \"$1\" = -o ]; then cp '{}' \"$2\"; exit 0; fi; shift; done\nexit 9\n",wav.display()));
    materialize(&root, None).unwrap();
    let assets = assets::Assets::default();
    let context = LfmAudioGgufContext::from_files(lease(&assets, &root));
    fs::remove_file(root.join(RUNNER_ARCHIVE)).unwrap();
    let output = super::super::runtime::synthesize_lfm_audio_gguf_chunk(
        "Actual owned LFM call",
        &context,
        Some("UK male"),
        &AtomicBool::new(false),
    )
    .unwrap();
    let reader = hound::WavReader::open(&output).unwrap();
    assert_eq!(reader.duration(), 240);
    assert_eq!(reader.spec().sample_rate, 24000);
    fs::remove_file(output).unwrap();
    assert!(assets.begin_mutation(&root).is_err());
    drop(context);
    assert!(assets.begin_mutation(&root).is_ok());
}
#[test]
fn full_model_activation_keeps_old_generation_until_prepared_replacement_validates() {
    let tmp = tempfile::tempdir().unwrap();
    let target = tmp.path().join("model");
    let artifact = catalog::InstallDefinition::LfmAudio.artifact_id();
    let assets = assets::Assets::default();
    let tx = DirectoryInstall::begin(&target, &artifact, None).unwrap();
    weights(tx.stage());
    archive(tx.stage(), CLI_BINARY, "#!/bin/sh\nexit 0\n");
    materialize_stage(tx.stage(), None).unwrap();
    let first = tx.activate(source(), validate_prepared).unwrap();
    let old = lease(&assets, &target);
    let failed = DirectoryInstall::begin(&target, &artifact, None).unwrap();
    weights(failed.stage());
    archive(failed.stage(), CLI_BINARY, "#!/bin/sh\nexit 0\n");
    assert!(failed
        .activate_guarded(source(), validate_prepared, || assets
            .begin_mutation(&target))
        .is_err());
    assert_eq!(
        crate::artifact_install::read_receipt(&target)
            .unwrap()
            .generation,
        first.generation
    );
    drop(old);
    let next = DirectoryInstall::begin(&target, &artifact, None).unwrap();
    weights(next.stage());
    archive(next.stage(), CLI_BINARY, "#!/bin/sh\nexit 0\n");
    materialize_stage(next.stage(), None).unwrap();
    let receipt = next
        .activate_guarded(source(), validate_prepared, || {
            assets.begin_mutation(&target)
        })
        .unwrap();
    assert_ne!(first.generation, receipt.generation);
    let current = lease(&assets, &target);
    assert_eq!(current.binding().model_generation, receipt.generation);
    assert!(matches!(
        receipt.sources[0].digest,
        PublisherDigest::Sha256(_)
    ));
}

#[test]
fn catalog_is_generation_and_destination_owned_and_never_invents_execution_from_selection() {
    let tmp = tempfile::tempdir().unwrap();
    let target = tmp.path().join("model");
    let assets = assets::Assets::default();
    let selector = selector(tmp.path());
    let candidates = vec![target.clone()];
    assert_eq!(
        project_readiness(&assets, &selector, &candidates, true).1,
        ModelReadinessState::Missing
    );
    weights(&target);
    archive(&target, CLI_BINARY, "#!/bin/sh\nexit 0\n");
    assert_eq!(
        project_readiness(&assets, &selector, &candidates, true).1,
        ModelReadinessState::Installed
    );
    let mutation = assets.begin_mutation(&target).unwrap();
    assert_eq!(
        project_readiness(&assets, &selector, &candidates, true).1,
        ModelReadinessState::Preparing
    );
    drop(mutation);
    materialize(&target, None).unwrap();
    let status = project_readiness(&assets, &selector, &candidates, true);
    assert_eq!(status.1, ModelReadinessState::Ready);
    assert!(!status.3);
    let held = lease(&assets, &target);
    let active = held.executing();
    assert!(project_readiness(&assets, &selector, &candidates, true).3);
    drop(active);
    assert!(!project_readiness(&assets, &selector, &candidates, true).3);
    drop(held);
    assert_eq!(
        project_readiness(&assets, &selector, &candidates, false).1,
        ModelReadinessState::Blocked
    );
    fs::write(
        target.join(crate::artifact_install::RECEIPT_FILE),
        "invalid receipt",
    )
    .unwrap();
    assert_eq!(
        project_readiness(&assets, &selector, &candidates, true).1,
        ModelReadinessState::Blocked
    );
}

#[test]
fn incomplete_legacy_runner_is_preparable_and_manifest_tracks_every_derived_dependency() {
    let tmp = tempfile::tempdir().unwrap();
    weights(tmp.path());
    let out = tmp.path().join("runner");
    fs::create_dir(&out).unwrap();
    fs::write(out.join(CLI_BINARY), "partial executable").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(out.join(CLI_BINARY), fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert!(validate_runner(&out).is_err());
    archive(tmp.path(), CLI_BINARY, "#!/bin/sh\nexit 0\n");
    materialize(tmp.path(), None).unwrap();
    validate_runner(&out).unwrap();
    let manifest: RunnerManifest =
        serde_json::from_slice(&fs::read(out.join(RUNNER_MANIFEST)).unwrap()).unwrap();
    assert!(manifest.files.iter().any(|f| f.path == CLI_BINARY));
    fs::write(out.join(CLI_BINARY), "changed executable length").unwrap();
    assert!(validate_runner(&out).is_err());
}
#[test]
#[cfg(unix)]
fn individual_model_file_and_runner_links_cannot_escape_the_leased_destination() {
    let tmp = tempfile::tempdir().unwrap();
    weights(tmp.path());
    archive(tmp.path(), CLI_BINARY, "#!/bin/sh\nexit 0\n");
    let external = tempfile::tempdir().unwrap();
    let file = tmp.path().join(MODEL_FILES[0]);
    fs::rename(&file, external.path().join("weight")).unwrap();
    std::os::unix::fs::symlink(external.path().join("weight"), &file).unwrap();
    assert!(validate_source(tmp.path()).is_err());
}
#[test]
#[cfg(unix)]
fn controlled_lfm_chunk_cancellation_drains_before_context_files_can_be_changed() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("model");
    let marker = tmp.path().join("started");
    weights(&root);
    archive(
        &root,
        CLI_BINARY,
        &format!(
            "#!/bin/sh\nprintf started > '{}'\nsleep 60\n",
            marker.display()
        ),
    );
    materialize(&root, None).unwrap();
    let assets = assets::Assets::default();
    let context = LfmAudioGgufContext::from_files(lease(&assets, &root));
    let flag = Arc::new(AtomicBool::new(false));
    let worker = flag.clone();
    let t = std::thread::spawn(move || {
        super::super::runtime::synthesize_lfm_audio_gguf_chunk(
            "cancel this native request",
            &context,
            None,
            &worker,
        )
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !marker.exists() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(assets.begin_mutation(&root).is_err());
    flag.store(true, Ordering::Release);
    assert!(t.join().unwrap().is_err());
    assert!(assets.begin_mutation(&root).is_ok());
}

#[test]
fn every_derived_library_is_required_and_can_be_repaired_from_the_same_local_archive() {
    let tmp = tempfile::tempdir().unwrap();
    weights(tmp.path());
    archive(tmp.path(), CLI_BINARY, "#!/bin/sh\nexit 0\n");
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(tmp.path().join(RUNNER_ARCHIVE))
        .unwrap();
    let mut zip = zip::ZipWriter::new_append(file).unwrap();
    zip.start_file("libggml.dylib", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"controlled library fixture").unwrap();
    zip.finish().unwrap();
    materialize(tmp.path(), None).unwrap();
    fs::remove_file(tmp.path().join("runner/libggml.dylib")).unwrap();
    assert!(validate_prepared(tmp.path()).is_err());
    materialize(tmp.path(), None).unwrap();
    validate_prepared(tmp.path()).unwrap();
}

#[test]
fn installed_runner_preparation_reserves_the_whole_model_without_staging_or_recovering_it() {
    let tmp = tempfile::tempdir().unwrap();
    let target = tmp.path().join("model");
    weights(&target);
    archive(&target, CLI_BINARY, "#!/bin/sh\nexit 0\n");
    let assets = assets::Assets::default();
    let artifact = catalog::InstallDefinition::LfmAudio.artifact_id();
    let foreign = DirectoryInstall::begin(&target, &artifact, None).unwrap();
    assert!(prepare_installed(&assets, &target, Arc::new(AtomicBool::new(false))).is_err());
    assert!(!target.join("runner").exists());
    assert!(target.join(MODEL_FILES[0]).exists());
    drop(foreign);
    prepare_installed(&assets, &target, Arc::new(AtomicBool::new(false))).unwrap();
    let held = lease(&assets, &target);
    assert!(prepare_installed(&assets, &target, Arc::new(AtomicBool::new(false))).is_err());
    assert!(held.path().join("runner").exists());
}

#[test]
fn explicit_model_ids_are_validated_before_files_and_voice_state_is_not_a_model_alias() {
    let mut settings = crate::settings::get_default_settings();
    settings.tts_voice_mut().unwrap().provider_id = TTS_PROVIDER_LFM_AUDIO_GGUF_ID.into();
    settings.tts_voice_mut().unwrap().model_id = TTS_MODEL_LFM_AUDIO_GGUF_DEFAULT_ID.into();
    settings.tts_voice_mut().unwrap().voice_id = Some("lfm-uk-male".into());
    validate_selection(&settings).unwrap();
    assert_eq!(
        selected_model_id(&settings),
        TTS_MODEL_LFM_AUDIO_GGUF_DEFAULT_ID
    );
    settings.tts_voice_mut().unwrap().model_id = TTS_MODEL_LFM_AUDIO_GGUF_DEFAULT_ID.into();
    validate_selection(&settings).unwrap();
    assert_eq!(
        selected_model_id(&settings),
        TTS_MODEL_LFM_AUDIO_GGUF_DEFAULT_ID
    );
    for id in [
        "unknown-model",
        "lfm-uk-male",
        "LiquidAI/LFM2.5-Audio-1.5B",
        "",
    ] {
        settings.tts_voice_mut().unwrap().model_id = id.into();
        assert!(validate_selection(&settings).is_err(), "{id}");
    }
}
