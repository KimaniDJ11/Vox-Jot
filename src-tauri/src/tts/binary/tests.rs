use super::*;
use crate::artifact_install::{DirectoryInstall, VerifiedSource};
use std::sync::atomic::AtomicUsize;

fn selector(store: &Path) -> Selector {
    Selector {
        store: store.into(),
        routing_revision: 0,
    }
}
fn source() -> Vec<VerifiedSource> {
    vec![VerifiedSource::new(
        "https://example.com/native-speech".into(),
        "a".repeat(64),
        1,
    )
    .unwrap()]
}
fn write(root: &Path, path: &str, bytes: &[u8]) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}
fn sherpa() -> &'static PackDefinition {
    &PACK_DEFINITIONS[0]
}
fn complete(root: &Path, validation: &install::Validation, marker: &str) {
    match validation {
        install::Validation::SherpaPack(model) => {
            for path in [
                Some(model.model_file),
                Some(model.tokens_file),
                model.lexicon_file,
            ]
            .into_iter()
            .flatten()
            .chain(model.rule_fsts.iter().copied())
            {
                write(root, path, marker.as_bytes());
            }
            if let Some(path) = model.data_dir {
                fs::create_dir_all(root.join(path)).unwrap();
            }
        }
        install::Validation::QwenPack => {
            write(root, "config.json", b"{}");
            write(root, "model.safetensors", marker.as_bytes());
            write(root, "speech_tokenizer/config.json", b"{}");
            write(
                root,
                "speech_tokenizer/model.safetensors",
                marker.as_bytes(),
            );
        }
        _ => panic!("model fixture only"),
    }
}
fn transaction(
    target: &Path,
    artifact: &str,
    validation: &install::Validation,
    marker: &str,
) -> DirectoryInstall {
    let tx = DirectoryInstall::begin(target, artifact, None).unwrap();
    complete(tx.stage(), validation, marker);
    tx
}
fn discover(
    assets: &Assets,
    artifact: &str,
    selector: &Selector,
    target: &Path,
    validation: &install::Validation,
) -> Lease {
    assets
        .discover(artifact, selector, &[target.into()], validation)
        .unwrap()
        .unwrap()
}
#[test]
fn actual_model_readers_exclude_replacement_removal_and_clone_ownership() {
    for definition in [
        InstallDefinition::Sherpa(sherpa()),
        InstallDefinition::Qwen3(&QWEN3_PACK_DEFINITIONS[0]),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("pack");
        let key = definition.artifact_id();
        let validation = model_validation(definition).unwrap();
        let first = transaction(&target, &key, &validation, "first")
            .activate(source(), |p| validation.check(p))
            .unwrap();
        let assets = Assets::default();
        let selected = selector(temp.path());
        let reader = discover(&assets, &key, &selected, &target, &validation);
        let retained = reader.clone();
        drop(reader);
        assert!(transaction(&target, &key, &validation, "second")
            .activate_guarded(
                source(),
                |p| validation.check(p),
                || assets.begin_mutation(&target)
            )
            .is_err());
        assert!(DirectoryInstall::begin(&target, &key, None)
            .unwrap()
            .remove_active(|| assets.begin_mutation(&target))
            .is_err());
        assert_eq!(
            crate::artifact_install::read_receipt(&target)
                .unwrap()
                .generation,
            first.generation
        );
        drop(retained);
        let second = transaction(&target, &key, &validation, "second")
            .activate_guarded(
                source(),
                |p| validation.check(p),
                || assets.begin_mutation(&target),
            )
            .unwrap();
        assert_ne!(first.generation, second.generation);
        assert!(assets.get(&key, &selected).unwrap().is_none());
        let current = discover(&assets, &key, &selected, &target, &validation);
        assert_eq!(current.path(), target.canonicalize().unwrap());
        drop(current);
        DirectoryInstall::begin(&target, &key, None)
            .unwrap()
            .remove_active(|| assets.begin_mutation(&target))
            .unwrap();
        assert!(!target.exists());
        assert!(assets.get(&key, &selected).unwrap().is_none());
    }
}
#[test]
fn invalid_cancelled_or_aborted_activation_preserves_previous_generation_and_admission() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("model");
    let definition = InstallDefinition::Qwen3(&QWEN3_PACK_DEFINITIONS[0]);
    let key = definition.artifact_id();
    let validation = model_validation(definition).unwrap();
    let first = transaction(&target, &key, &validation, "original")
        .activate(source(), |p| validation.check(p))
        .unwrap();
    let assets = Assets::default();
    let selected = selector(temp.path());
    drop(discover(&assets, &key, &selected, &target, &validation));
    let invalid = transaction(&target, &key, &validation, "new");
    fs::remove_file(invalid.stage().join("config.json")).unwrap();
    assert!(invalid
        .activate_guarded(
            source(),
            |p| validation.check(p),
            || assets.begin_mutation(&target)
        )
        .is_err());
    let cancelled = Arc::new(AtomicBool::new(false));
    let tx = DirectoryInstall::begin(&target, &key, Some(cancelled.clone())).unwrap();
    complete(tx.stage(), &validation, "new");
    assert!(tx
        .activate_guarded(
            source(),
            |p| validation.check(p),
            || {
                let guard = assets.begin_mutation(&target)?;
                cancelled.store(true, Ordering::Release);
                Ok(guard)
            }
        )
        .is_err());
    {
        let writer = assets.begin_mutation(&target).unwrap();
        assert!(assets.get(&key, &selected).is_err());
        drop(writer);
    }
    let reader = assets.get(&key, &selected).unwrap().unwrap();
    assert_eq!(
        fs::read_to_string(reader.path().join("model.safetensors")).unwrap(),
        "original"
    );
    assert_eq!(
        crate::artifact_install::read_receipt(&target)
            .unwrap()
            .generation,
        first.generation
    );
}
#[test]
fn invalid_preferred_files_remain_blocked_and_removable_without_alias_fallback() {
    let temp = tempfile::tempdir().unwrap();
    let partial = temp.path().join("canonical");
    let alias = temp.path().join("legacy");
    let definition = InstallDefinition::Qwen3(&QWEN3_PACK_DEFINITIONS[0]);
    let key = definition.artifact_id();
    let validation = model_validation(definition).unwrap();
    write(&partial, "README.md", b"incomplete");
    complete(&alias, &validation, "legacy");
    let assets = Assets::default();
    assert!(assets
        .discover(
            &key,
            &selector(temp.path()),
            &[partial.clone(), alias],
            &validation
        )
        .is_err());
    DirectoryInstall::begin(&partial, &key, None)
        .unwrap()
        .remove_active(|| assets.begin_mutation(&partial))
        .unwrap();
    assert!(!partial.exists());
}
#[test]
fn separate_stores_and_routing_revisions_do_not_erase_old_destination_readers() {
    let temp = tempfile::tempdir().unwrap();
    let a = temp.path().join("local");
    let b = temp.path().join("external");
    let definition = InstallDefinition::Qwen3(&QWEN3_PACK_DEFINITIONS[0]);
    let key = definition.artifact_id();
    let validation = model_validation(definition).unwrap();
    complete(&a, &validation, "local");
    complete(&b, &validation, "external");
    let assets = Assets::default();
    let local = selector(&a);
    let mut external = selector(&b);
    let held = discover(&assets, &key, &local, &a, &validation);
    drop(discover(&assets, &key, &external, &b, &validation));
    assert!(assets.get(&key, &local).unwrap().is_none());
    external.routing_revision += 1;
    assert!(assets.get(&key, &external).unwrap().is_none());
    assert!(assets.begin_mutation(&a).is_err());
    drop(assets.begin_mutation(&b).unwrap());
    drop(held);
    drop(assets.begin_mutation(&a).unwrap());
}
#[test]
fn failed_removal_is_retryable_and_cached_admission_is_memory_only() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("model");
    let validation = install::Validation::QwenPack;
    complete(&target, &validation, "weights");
    let assets = Assets::default();
    let selected = selector(temp.path());
    let key = "qwen3_native:qwen3-0.6b-base";
    let reader = discover(&assets, key, &selected, &target, &validation);
    assert!(DirectoryInstall::begin(&target, key, None)
        .unwrap()
        .remove_active(|| assets.begin_mutation(&target))
        .is_err());
    drop(reader);
    // External/manual changes cannot trigger disk work during cached admission.
    // The next cold inventory, rather than a request/chunk, observes the change.
    let moved = temp.path().join("moved");
    fs::rename(&target, &moved).unwrap();
    drop(assets.get(key, &selected).unwrap().unwrap());
    fs::rename(moved, &target).unwrap();
    DirectoryInstall::begin(&target, key, None)
        .unwrap()
        .remove_active(|| assets.begin_mutation(&target))
        .unwrap();
    assert!(assets.get(key, &selected).unwrap().is_none());
}
#[test]
fn wrong_or_oversized_receipt_fails_before_any_binary_is_spawned() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("model");
    let validation = install::Validation::QwenPack;
    transaction(&target, "other-provider:model", &validation, "weights")
        .activate(source(), |p| validation.check(p))
        .unwrap();
    let assets = Assets::default();
    let selected = selector(temp.path());
    assert!(assets
        .discover(
            "qwen3_native:qwen3-0.6b-base",
            &selected,
            std::slice::from_ref(&target),
            &validation
        )
        .is_err());
    fs::write(
        target.join(crate::artifact_install::RECEIPT_FILE),
        vec![b'x'; 1024 * 1024 + 1],
    )
    .unwrap();
    assert!(assets
        .discover(
            "qwen3_native:qwen3-0.6b-base",
            &selected,
            &[target],
            &validation
        )
        .is_err());
}
#[test]
fn writer_and_reader_race_has_exactly_one_winner_without_waiting() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("model");
    let validation = install::Validation::QwenPack;
    complete(&target, &validation, "weights");
    let assets = Arc::new(Assets::default());
    let selected = selector(temp.path());
    let key = "qwen3_native:qwen3-0.6b-base";
    drop(discover(&assets, key, &selected, &target, &validation));
    for _ in 0..500 {
        let start = Arc::new(std::sync::Barrier::new(3));
        let finish = Arc::new(std::sync::Barrier::new(3));
        let winners = Arc::new(AtomicUsize::new(0));
        std::thread::scope(|scope| {
            scope.spawn(|| {
                start.wait();
                let reader = assets.get(key, &selected).ok().flatten();
                if reader.is_some() {
                    winners.fetch_add(1, Ordering::AcqRel);
                }
                finish.wait();
                drop(reader);
            });
            scope.spawn(|| {
                start.wait();
                let writer = assets.begin_mutation(&target).ok();
                if writer.is_some() {
                    winners.fetch_add(1, Ordering::AcqRel);
                }
                finish.wait();
                drop(writer);
            });
            start.wait();
            finish.wait();
        });
        assert_eq!(winners.load(Ordering::Acquire), 1);
    }
}

#[cfg(unix)]
fn script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}
#[cfg(unix)]
fn quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}
#[cfg(unix)]
fn pcm_fixture(path: &Path) {
    let mut wav = hound::WavWriter::create(
        path,
        hound::WavSpec {
            channels: 1,
            sample_rate: 16000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for i in 0..1600 {
        wav.write_sample(((i as f32 * 0.17).sin() * 12000.0) as i16)
            .unwrap();
    }
    wav.finalize().unwrap();
}
#[cfg(unix)]
enum FixtureContext {
    Sherpa(SherpaContext),
    Qwen(Qwen3Context),
}
#[cfg(unix)]
impl FixtureContext {
    fn synthesize(&self, cancel: &AtomicBool) -> Result<PathBuf, String> {
        match self {
            Self::Sherpa(context) => {
                synthesize_sherpa_chunk("Native ownership fixture.", context, 1.0, cancel)
            }
            Self::Qwen(context) => synthesize_qwen3_chunk(
                "Native ownership fixture.",
                context,
                &crate::settings::default_tts_preset(
                    &crate::settings::get_default_settings(),
                    None,
                )
                .tuning,
                cancel,
            ),
        }
    }
}
#[cfg(unix)]
fn context(
    assets: &Assets,
    root: &Path,
    qwen: bool,
    body: &str,
) -> (FixtureContext, PathBuf, PathBuf) {
    let model_root = root.join("model");
    let runtime_root = root.join("runtime");
    let definition = if qwen {
        InstallDefinition::Qwen3(&QWEN3_PACK_DEFINITIONS[0])
    } else {
        InstallDefinition::Sherpa(sherpa())
    };
    let validation = model_validation(definition).unwrap();
    complete(&model_root, &validation, "structural fixture weights");
    let binary = if qwen {
        runtime::qwen3_runtime_binary_path(&runtime_root)
    } else {
        runtime::sherpa_runtime_binary_path(&runtime_root)
    };
    script(&binary, body);
    write(
        &runtime_root,
        "version.txt",
        b"controlled executable fixture",
    );
    if qwen {
        script(&runtime::qwen3_voice_clone_binary_path(&runtime_root), body);
    }
    let runtime_validation = if qwen {
        install::Validation::QwenRuntime
    } else {
        install::Validation::SherpaRuntime
    };
    let runtime = discover(
        assets,
        "fixture:runtime",
        &selector(root),
        &runtime_root,
        &runtime_validation,
    );
    let model = discover(
        assets,
        &definition.artifact_id(),
        &selector(root),
        &model_root,
        &validation,
    );
    let context = if qwen {
        FixtureContext::Qwen(Qwen3Context {
            runtime,
            model,
            clone_profile: None,
            language: "english".into(),
            supports_instruction_prompt: false,
        })
    } else {
        let d = sherpa();
        FixtureContext::Sherpa(SherpaContext {
            runtime,
            model,
            manifest: SherpaPackManifest {
                id: d.id.into(),
                label: d.label.into(),
                locale: d.locale.into(),
                source_url: d.source_url.into(),
                source_name: d.source_name.into(),
                model_family: d.model_family,
                model_file: d.model_file.into(),
                tokens_file: d.tokens_file.into(),
                data_dir: d.data_dir.map(str::to_owned),
                lexicon_file: d.lexicon_file.map(str::to_owned),
                rule_fsts: d.rule_fsts.iter().map(|s| s.to_string()).collect(),
            },
        })
    };
    (context, model_root, runtime_root)
}
#[cfg(unix)]
#[test]
fn both_binary_chunk_paths_return_decodable_pcm_and_retain_both_destinations() {
    for qwen in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let wav = temp.path().join("source.wav");
        pcm_fixture(&wav);
        let body = if qwen {
            format!("cp {} output.wav", quote(&wav))
        } else {
            format!("for arg do case \"$arg\" in --output-filename=*) cp {} \"${{arg#--output-filename=}}\" ;; esac; done", quote(&wav))
        };
        let assets = Assets::default();
        let (context, model, runtime) = context(&assets, temp.path(), qwen, &body);
        for _ in 0..2 {
            let output = context.synthesize(&AtomicBool::new(false)).unwrap();
            let mut audio = hound::WavReader::open(&output).unwrap();
            assert_eq!(audio.spec().sample_rate, 16000);
            assert_eq!(audio.duration(), 1600);
            assert!(audio
                .samples::<i16>()
                .any(|sample| sample.unwrap().abs() > 1000));
            fs::remove_file(output).unwrap();
            assert!(assets.begin_mutation(&model).is_err());
            assert!(assets.begin_mutation(&runtime).is_err());
        }
        drop(context);
        drop(assets.begin_mutation(&model).unwrap());
        drop(assets.begin_mutation(&runtime).unwrap());
    }
}
#[cfg(unix)]
#[test]
fn binary_cancellation_reaps_the_process_before_releasing_actual_model_and_runtime() {
    for qwen in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let pid_file = temp.path().join("pid");
        let assets = Assets::default();
        let body = format!("echo $$ > {}\nexec /bin/sleep 30", quote(&pid_file));
        let (context, model, runtime) = context(&assets, temp.path(), qwen, &body);
        let cancel = Arc::new(AtomicBool::new(false));
        let child_cancel = cancel.clone();
        let (result_tx, result_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let result = context.synthesize(&child_cancel);
            result_tx.send(result).unwrap();
            release_rx.recv().unwrap();
            drop(context);
        });
        let limit = std::time::Instant::now() + Duration::from_secs(5);
        while !pid_file.exists() {
            assert!(std::time::Instant::now() < limit);
            std::thread::yield_now();
        }
        let pid: i32 = loop {
            if let Ok(pid) = fs::read_to_string(&pid_file).unwrap().trim().parse() {
                break pid;
            }
            assert!(std::time::Instant::now() < limit);
            std::thread::yield_now();
        };
        assert!(assets.begin_mutation(&model).is_err());
        assert!(assets.begin_mutation(&runtime).is_err());
        cancel.store(true, Ordering::Release);
        assert!(result_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap_err()
            .contains("cancel"));
        assert_eq!(
            unsafe { libc::kill(pid, 0) },
            -1,
            "the exact child must have been reaped"
        );
        // Delivery/handoff still owns the context even after process drain.
        assert!(assets.begin_mutation(&model).is_err());
        assert!(assets.begin_mutation(&runtime).is_err());
        release_tx.send(()).unwrap();
        worker.join().unwrap();
        drop(assets.begin_mutation(&model).unwrap());
        drop(assets.begin_mutation(&runtime).unwrap());
    }
}

#[test]
#[ignore = "component-only cached native lease timing with concurrent inventory; not an installed-app or inference benchmark"]
fn cached_binary_assets_latency_under_inventory_contention() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("model");
    let validation = install::Validation::QwenPack;
    complete(&target, &validation, "weights");
    let assets = Arc::new(Assets::default());
    let key = "qwen3_native:qwen3-0.6b-base";
    let selected = selector(temp.path());
    drop(discover(&assets, key, &selected, &target, &validation));
    let measure = || {
        let mut samples = Vec::with_capacity(10000);
        for _ in 0..10000 {
            let start = std::time::Instant::now();
            drop(assets.get(key, &selected).unwrap().unwrap());
            samples.push(start.elapsed().as_nanos());
        }
        samples.sort_unstable();
        (samples[5000], samples[9500])
    };
    let idle = measure();
    let stop = AtomicBool::new(false);
    let busy = std::thread::scope(|scope| {
        scope.spawn(|| {
            while !stop.load(Ordering::Acquire) {
                drop(discover(&assets, key, &selected, &target, &validation));
            }
        });
        let loaded = measure();
        stop.store(true, Ordering::Release);
        loaded
    });
    eprintln!("native_binary_cached_lease_ns idle_p50={} idle_p95={} inventory_p50={} inventory_p95={} n=10000_each debug={}", idle.0, idle.1, busy.0, busy.1, cfg!(debug_assertions));
}

#[test]
fn readiness_distinguishes_installed_model_from_preparing_failed_and_ready_runtime() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("model");
    let validation = install::Validation::QwenPack;
    complete(&target, &validation, "structural weights");
    let assets = Assets::default();
    let selected = selector(temp.path());
    let model = || {
        Some(discover(
            &assets,
            "qwen3_native:qwen3-0.6b-base",
            &selected,
            &target,
            &validation,
        ))
    };
    assert_eq!(
        binary_readiness(true, Ok(model()), || Ok(None)).1,
        ModelReadinessState::Installed
    );
    assert_eq!(
        binary_readiness(true, Ok(model()), || Err(assets::AccessError::Busy)).1,
        ModelReadinessState::Preparing
    );
    let failed = binary_readiness(true, Ok(model()), || {
        Err(assets::AccessError::Invalid(
            "Executable is incomplete.".into(),
        ))
    });
    assert_eq!(failed.1, ModelReadinessState::Failed);
    assert!(failed.2[0].contains("Retry preparation"));
    assert_eq!(
        binary_readiness(false, Ok(None), || panic!(
            "missing model must not start a runtime"
        ))
        .1,
        ModelReadinessState::Missing
    );
    assert_eq!(
        binary_readiness(true, Err("partial model".into()), || panic!(
            "invalid model must not start a runtime"
        ))
        .1,
        ModelReadinessState::Blocked
    );
    // A structural model cannot be advertised ready just because another
    // provider has an executable. Validate this runtime's actual requirements.
    let runtime_root = temp.path().join("runtime");
    write(&runtime_root, "version.txt", b"incomplete runtime");
    let runtime = || {
        assets.discover(
            "qwen3-runtime:fixture",
            &selected,
            std::slice::from_ref(&runtime_root),
            &install::Validation::QwenRuntime,
        )
    };
    assert_eq!(
        binary_readiness(true, Ok(model()), runtime).1,
        ModelReadinessState::Failed
    );
    #[cfg(unix)]
    {
        script(&runtime::qwen3_runtime_binary_path(&runtime_root), "exit 0");
        assert_eq!(
            binary_readiness(true, Ok(model()), runtime).1,
            ModelReadinessState::Failed,
            "voice cloning is part of this runtime contract"
        );
        script(
            &runtime::qwen3_voice_clone_binary_path(&runtime_root),
            "exit 0",
        );
        assert_eq!(
            binary_readiness(true, Ok(model()), runtime).1,
            ModelReadinessState::Ready
        );
    }
}

#[cfg(unix)]
#[test]
fn physical_aliases_share_one_gate_and_link_receipts_are_not_adopted() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("actual");
    let alias = temp.path().join("alias");
    let validation = install::Validation::QwenPack;
    complete(&target, &validation, "weights");
    std::os::unix::fs::symlink(&target, &alias).unwrap();
    let assets = Assets::default();
    let selected = selector(temp.path());
    let held = discover(
        &assets,
        "qwen3_native:qwen3-0.6b-base",
        &selected,
        &alias,
        &validation,
    );
    assert!(assets.begin_mutation(&target).is_err());
    assert!(assets.begin_mutation(&alias).is_err());
    drop(held);
    // A user-controlled receipt link is not publisher verification.
    let receipt = temp.path().join("foreign-receipt");
    fs::write(&receipt, b"{}").unwrap();
    std::os::unix::fs::symlink(receipt, target.join(crate::artifact_install::RECEIPT_FILE))
        .unwrap();
    assert!(assets
        .discover(
            "qwen3_native:qwen3-0.6b-base",
            &selected,
            &[target],
            &validation
        )
        .is_err());
}

#[cfg(unix)]
#[test]
fn provider_failure_and_missing_output_never_release_context_ownership_early() {
    for (qwen, body) in [
        (false, "echo provider-failed >&2; exit 7"),
        (true, "exit 0"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let assets = Assets::default();
        let (context, model, runtime) = context(&assets, temp.path(), qwen, body);
        let error = context.synthesize(&AtomicBool::new(false)).unwrap_err();
        assert!(error.contains(if qwen {
            "no output wav"
        } else {
            "provider-failed"
        }));
        assert!(assets.begin_mutation(&model).is_err());
        assert!(assets.begin_mutation(&runtime).is_err());
        drop(context);
        drop(assets.begin_mutation(&model).unwrap());
        drop(assets.begin_mutation(&runtime).unwrap());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepared_lease_transfers_through_the_canonical_job_until_selection_commits() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("model");
    let definition = InstallDefinition::Sherpa(
        PACK_DEFINITIONS
            .iter()
            .find(|m| m.locale == "de-DE")
            .unwrap(),
    );
    let validation = model_validation(definition).unwrap();
    complete(&target, &validation, "weights");
    let assets = Assets::default();
    let lease = discover(
        &assets,
        &definition.artifact_id(),
        &selector(temp.path()),
        &target,
        &validation,
    );
    let events = Arc::new(Mutex::new(Vec::new()));
    let observed = events.clone();
    let prepared = Installation::begin(definition.provider_id(), definition.id())
        .unwrap()
        .execute(
            move |_, _| async move { Ok(lease) },
            move |id, phase, _| {
                observed
                    .lock()
                    .unwrap()
                    .push((id.to_string(), phase.to_string()))
            },
        )
        .await
        .unwrap();
    assert!(assets.begin_mutation(&target).is_err());
    assert_eq!(
        *events.lock().unwrap(),
        vec![
            (definition.artifact_id(), "preparing".into()),
            (definition.artifact_id(), "complete".into())
        ]
    );
    drop(prepared);
    drop(assets.begin_mutation(&target).unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_runtime_preparation_drains_before_releasing_job_and_returned_model_lease() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("model");
    let definition = InstallDefinition::Sherpa(
        PACK_DEFINITIONS
            .iter()
            .find(|m| m.locale == "fr-FR")
            .unwrap(),
    );
    let validation = model_validation(definition).unwrap();
    complete(&target, &validation, "weights");
    let assets = Assets::default();
    let lease = discover(
        &assets,
        &definition.artifact_id(),
        &selector(temp.path()),
        &target,
        &validation,
    );
    let installation = Installation::begin(definition.provider_id(), definition.id()).unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    let observed = events.clone();
    let (start_tx, start_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    let worker = tokio::spawn(installation.execute(
        move |_, flag| async move {
            start_tx.send(()).unwrap();
            release_rx.await.unwrap();
            assert!(flag.load(Ordering::Acquire));
            Ok(lease)
        },
        move |_, phase, _| observed.lock().unwrap().push(phase.to_string()),
    ));
    start_rx.await.unwrap();
    assert!(crate::artifact_download::cancel_download_job(
        "tts",
        &definition.artifact_id()
    ));
    assert!(Installation::begin(definition.provider_id(), definition.id()).is_err());
    assert!(assets.begin_mutation(&target).is_err());
    assert_eq!(*events.lock().unwrap(), vec!["preparing"]);
    release_tx.send(()).unwrap();
    assert!(worker.await.unwrap().unwrap_err().contains("cancel"));
    assert_eq!(*events.lock().unwrap(), vec!["preparing", "cancelled"]);
    drop(assets.begin_mutation(&target).unwrap());
    assert!(Installation::begin(definition.provider_id(), definition.id()).is_ok());
}
use std::time::Duration;
