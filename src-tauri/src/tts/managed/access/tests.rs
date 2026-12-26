use super::*;
use crate::artifact_install::{DirectoryInstall, VerifiedSource};
use crate::tts::managed::definition;
use std::sync::atomic::AtomicBool;

pub(in crate::tts::managed) fn complete(root: &Path, model: &ManagedRuntimeModelDefinition) {
    let checkpoint = root.join(model.layout.checkpoint_dirs[0]);
    for file in model.layout.required_files {
        let path = checkpoint.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "structural generation fixture").unwrap();
    }
    for directory in model.layout.required_dirs {
        let path = checkpoint.join(directory);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("voice.pth"), "structural voice fixture").unwrap();
    }
}
fn source() -> Vec<VerifiedSource> {
    vec![VerifiedSource::new("https://example.com/model".into(), "a".repeat(64), 1).unwrap()]
}
fn transaction(target: &Path, model: &ManagedRuntimeModelDefinition) -> DirectoryInstall {
    let tx = DirectoryInstall::begin(
        target,
        &format!("{}:{}", model.provider_id, model.model_id),
        None,
    )
    .unwrap();
    complete(tx.stage(), model);
    tx
}
#[test]
fn held_readers_exclude_activation_and_removal_and_retry_publishes_new_receipt_generation() {
    let temp = tempfile::tempdir().unwrap();
    let store = temp.path();
    let model = definition("kokoro", "kokoro-82m-v1.0").unwrap();
    let target = store.join(model.install_subdir);
    let first = transaction(&target, model)
        .activate(source(), |_| Ok(()))
        .unwrap();
    let cache = RootCache::default();
    let reader = cache.discover(model, store, &target).unwrap().unwrap();
    assert_eq!(reader.binding().model_generation, first.generation);
    let second = transaction(&target, model);
    assert!(second
        .activate_guarded(
            source(),
            |_| Ok(()),
            || cache.begin_mutation(model, &target, None)
        )
        .is_err());
    assert_eq!(
        crate::artifact_install::read_receipt(&target)
            .unwrap()
            .generation,
        first.generation
    );
    assert!(DirectoryInstall::begin(&target, "test", None)
        .unwrap()
        .remove_active(|| cache.begin_mutation(model, &target, None))
        .is_err());
    let retained = reader.clone();
    drop(reader);
    assert!(cache.begin_mutation(model, &target, None).is_err());
    drop(retained);
    let second = transaction(&target, model)
        .activate_guarded(
            source(),
            |_| Ok(()),
            || cache.begin_mutation(model, &target, None),
        )
        .unwrap();
    assert_ne!(first.generation, second.generation);
    assert!(cache.get(model, store).unwrap().is_none());
    let current = cache.discover(model, store, &target).unwrap().unwrap();
    assert_eq!(current.binding().model_generation, second.generation);
    drop(current);
    DirectoryInstall::begin(&target, "test", None)
        .unwrap()
        .remove_active(|| cache.begin_mutation(model, &target, None))
        .unwrap();
    assert!(!target.exists());
    assert!(cache.get(model, store).unwrap().is_none());
}
#[test]
fn failed_or_cancelled_activation_retains_the_prior_generation_and_admission() {
    let temp = tempfile::tempdir().unwrap();
    let store = temp.path();
    let model = definition("kokoro", "kokoro-82m-v1.0").unwrap();
    let target = store.join(model.install_subdir);
    let receipt = transaction(&target, model)
        .activate(source(), |_| Ok(()))
        .unwrap();
    let cache = RootCache::default();
    drop(cache.discover(model, store, &target).unwrap());
    assert!(transaction(&target, model)
        .activate_guarded(
            source(),
            |_| Err("invalid payload".into()),
            || cache.begin_mutation(model, &target, None)
        )
        .is_err());
    let flag = Arc::new(AtomicBool::new(false));
    let tx =
        DirectoryInstall::begin(&target, "kokoro:kokoro-82m-v1.0", Some(flag.clone())).unwrap();
    complete(tx.stage(), model);
    assert!(tx
        .activate_guarded(
            source(),
            |_| Ok(()),
            || {
                let guard = cache.begin_mutation(model, &target, None)?;
                flag.store(true, Ordering::Release);
                Ok(guard)
            }
        )
        .is_err());
    let current = cache.get(model, store).unwrap().unwrap();
    assert_eq!(current.binding().model_generation, receipt.generation);
    assert_eq!(
        crate::artifact_install::read_receipt(&target)
            .unwrap()
            .generation,
        receipt.generation
    );
}
#[test]
fn readers_and_writer_cannot_pass_the_same_atomic_admission() {
    let temp = tempfile::tempdir().unwrap();
    let store = temp.path();
    let model = definition("kokoro", "kokoro-82m-v1.0").unwrap();
    let target = store.join(model.install_subdir);
    complete(&target, model);
    let cache = Arc::new(RootCache::default());
    drop(cache.discover(model, store, &target).unwrap());
    let barrier = Arc::new(std::sync::Barrier::new(2));
    std::thread::scope(|scope| {
        let reader = scope.spawn(|| {
            for _ in 0..1000 {
                barrier.wait();
                let claim = cache.get(model, store);
                barrier.wait();
                drop(claim);
                barrier.wait();
            }
        });
        for _ in 0..1000 {
            barrier.wait();
            let writer = cache.begin_mutation(model, &target, None);
            barrier.wait();
            if writer.is_ok() {
                assert_eq!(
                    cache
                        .roots
                        .load()
                        .get(&(model.provider_id, model.model_id))
                        .unwrap()
                        .slot
                        .access
                        .load(Ordering::Acquire),
                    MUTATING
                );
                assert!(cache.get(model, store).is_err());
            }
            drop(writer);
            barrier.wait();
        }
        reader.join().unwrap();
    });
}
#[test]
fn store_rebinding_and_other_pairs_do_not_serialize_unrelated_destinations() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let a = definition("chatterbox", "chatterbox").unwrap();
    let b = definition("chatterbox", "chatterbox-turbo").unwrap();
    let cache = RootCache::default();
    for (store, model) in [(first.path(), a), (first.path(), b), (second.path(), a)] {
        complete(&store.join(model.install_subdir), model);
    }
    let old = cache
        .discover(a, first.path(), &first.path().join(a.install_subdir))
        .unwrap()
        .unwrap();
    let new = cache
        .discover(a, second.path(), &second.path().join(a.install_subdir))
        .unwrap()
        .unwrap();
    assert!(cache.get(a, first.path()).unwrap().is_none());
    assert_ne!(old.binding(), new.binding());
    assert!(cache
        .begin_mutation(a, &first.path().join(a.install_subdir), None)
        .is_err());
    assert!(cache
        .begin_mutation(b, &first.path().join(b.install_subdir), None)
        .is_ok());
    drop(new);
    assert!(cache
        .begin_mutation(a, &second.path().join(a.install_subdir), None)
        .is_ok());
    // A disconnected/replaced store converges during explicit inventory.
    std::fs::remove_dir_all(second.path().join(a.install_subdir)).unwrap();
    assert!(cache
        .discover(a, second.path(), &second.path().join(a.install_subdir))
        .unwrap()
        .is_none());
}
#[test]
fn unreceipted_assets_keep_one_observed_identity_but_never_claim_publisher_verification() {
    let temp = tempfile::tempdir().unwrap();
    let store = temp.path();
    let model = definition("kokoro", "kokoro-82m-v1.0").unwrap();
    let target = store.join(model.install_subdir);
    complete(&target, model);
    let cache = RootCache::default();
    let first = cache.discover(model, store, &target).unwrap().unwrap();
    let generation = first.binding().model_generation.clone();
    assert!(generation.starts_with("observed:"));
    assert!(crate::artifact_install::read_receipt(&target).is_none());
    drop(first);
    assert_eq!(
        cache
            .discover(model, store, &target)
            .unwrap()
            .unwrap()
            .binding()
            .model_generation,
        generation
    );
    let guard = cache.begin_mutation(model, &target, None).unwrap();
    assert!(cache.get(model, store).is_err());
    drop(guard);
    assert_eq!(
        cache
            .get(model, store)
            .unwrap()
            .unwrap()
            .binding()
            .model_generation,
        generation
    );
}

#[test]
fn filesystem_activation_error_restores_previous_files_and_reopens_read_admission() {
    let temp = tempfile::tempdir().unwrap();
    let store = temp.path();
    let model = definition("kokoro", "kokoro-82m-v1.0").unwrap();
    let target = store.join(model.install_subdir);
    let first = transaction(&target, model)
        .activate(source(), |_| Ok(()))
        .unwrap();
    let cache = RootCache::default();
    drop(cache.discover(model, store, &target).unwrap());
    let next = transaction(&target, model);
    let stage = next.stage().to_path_buf();
    let failure = next.activate_guarded(
        source(),
        |_| Ok(()),
        || {
            let guard = cache.begin_mutation(model, &target, None)?;
            // Deterministic filesystem failure after semantic validation/admission.
            std::fs::remove_dir_all(stage).unwrap();
            Ok(guard)
        },
    );
    assert!(failure.is_err());
    assert_eq!(
        crate::artifact_install::read_receipt(&target)
            .unwrap()
            .generation,
        first.generation
    );
    assert_eq!(
        cache
            .get(model, store)
            .unwrap()
            .unwrap()
            .binding()
            .model_generation,
        first.generation
    );
}

#[test]
#[ignore = "uses verified app-managed Python core and real bundled HTTP adapter, structural model only"]
fn managed_generation_transaction_retires_and_closes_the_actual_adapter() {
    use crate::owned_speech_runtime::{OwnedSpeechRuntime, SpeechOperation};
    let fixture = tempfile::tempdir().unwrap();
    let store = fixture.path().join("models");
    let model = definition("kokoro", "kokoro-82m-v1.0").unwrap();
    let target = store.join(model.install_subdir);
    let first = transaction(&target, model)
        .activate(source(), |_| Ok(()))
        .unwrap();
    let index: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../resources/tts-runtime/speech-runtime-index.json"
    ))
    .unwrap();
    let platform = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "macos-aarch64"
    } else if cfg!(target_os = "macos") {
        "macos-x64"
    } else if cfg!(target_os = "windows") {
        "windows-x64"
    } else {
        "linux-x64"
    };
    let archive = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("resources/tts-runtime")
        .join(index[platform]["archive_name"].as_str().unwrap());
    let core = fixture.path().join("core");
    crate::tts::install_bundled_speech_archive(&archive, &core, Arc::new(AtomicBool::new(false)))
        .unwrap();
    let state = fixture.path().join("state");
    let owner = OwnedSpeechRuntime::default();
    let session = owner
        .ensure_started_with_protocol(crate::managed_speech_runtime::protocol(), || {
            crate::managed_speech_runtime::command(
                &core,
                &Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/python/vox_jot_speech"),
                &store,
                &state,
                &fixture.path().join("profiles"),
            )
        })
        .unwrap();
    let cache = RootCache::default();
    let old = cache.discover(model, &store, &target).unwrap().unwrap();
    let binding = old.binding().clone();
    drop(old);
    let request = |binding: &ModelBinding| {
        crate::owned_speech_runtime::speech_block_on(async {
            let response = session
                .request(SpeechOperation::Prepare, Duration::from_secs(5))
                .unwrap()
                .json(&{
                    let mut body = serde_json::to_value(binding).unwrap();
                    body["preparation_revision"] = session.next_preparation_revision().into();
                    body
                })
                .send()
                .await
                .unwrap();
            (response.status().as_u16(), response.text().await.unwrap())
        })
        .unwrap()
    };
    // Even if inventory discarded the cache, retirement addresses the exact
    // destination, preventing a late cancelled native waiter from starting IO.
    cache.forget(model);
    let guard = cache
        .begin_mutation(model, &target, Some(session.clone()))
        .unwrap();
    let (status, body) = request(&binding);
    assert_eq!(status, 500);
    assert!(body.contains("retired"));
    drop(guard);
    let second = transaction(&target, model)
        .activate_guarded(
            source(),
            |_| Ok(()),
            || cache.begin_mutation(model, &target, Some(session.clone())),
        )
        .unwrap();
    assert_ne!(first.generation, second.generation);
    let (status, body) = request(&binding);
    assert_eq!(status, 500);
    assert!(body.contains("generation changed"));
    let current = cache.discover(model, &store, &target).unwrap().unwrap();
    assert_eq!(current.binding().model_generation, second.generation);
    drop(current);
    let catalog = crate::owned_speech_runtime::speech_block_on(async {
        session
            .request(SpeechOperation::Catalog, Duration::from_secs(5))
            .unwrap()
            .send()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap()
    })
    .unwrap();
    assert_eq!(catalog["models"][0]["model_generation"], second.generation);
    assert_eq!(catalog["models"][0]["readiness"]["status"], "installed");
    assert!(
        !state.join("envs").exists(),
        "retired/stale generations must fail before dependency preparation"
    );
    DirectoryInstall::begin(&target, "kokoro:kokoro-82m-v1.0", None)
        .unwrap()
        .remove_active(|| cache.begin_mutation(model, &target, Some(session.clone())))
        .unwrap();
    assert!(!target.exists());
    owner.stop();
    complete(&target, model);
    assert!(cache.begin_mutation(model, &target, Some(session)).is_err());
    assert!(
        target.exists(),
        "an inactive session cannot authorize mutation before reaping"
    );
    assert!(owner.model_mutation_session().is_none());
    assert!(cache.begin_mutation(model, &target, None).is_ok());
}

#[test]
fn partial_removal_keeps_a_retryable_destination_without_admitting_invalid_model_readers() {
    let temp = tempfile::tempdir().unwrap();
    let store = temp.path();
    let model = definition("kokoro", "kokoro-82m-v1.0").unwrap();
    let target = store.join(model.install_subdir);
    transaction(&target, model)
        .activate(source(), |_| Ok(()))
        .unwrap();
    let cache = RootCache::default();
    drop(cache.discover(model, store, &target).unwrap());
    let mut mutation = cache.begin_mutation(model, &target, None).unwrap();
    mutation.committed();
    std::fs::remove_file(
        target
            .join(model.layout.checkpoint_dirs[0])
            .join(model.layout.required_files[0]),
    )
    .unwrap();
    drop(mutation);
    assert!(cache.get(model, store).unwrap().is_none());
    assert!(cache.discover(model, store, &target).unwrap().is_none());
    assert_eq!(
        cache.removal_target(model, store).unwrap(),
        target.canonicalize().unwrap()
    );
    DirectoryInstall::begin(&target, "kokoro:kokoro-82m-v1.0", None)
        .unwrap()
        .remove_active(|| cache.begin_mutation(model, &target, None))
        .unwrap();
    assert!(!target.exists());
}
