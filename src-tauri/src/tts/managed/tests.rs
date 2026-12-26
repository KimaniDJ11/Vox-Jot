use super::*;

#[test]
fn generated_managed_manifest_is_the_production_native_contract() {
    let generated: serde_json::Value = serde_json::from_str(include_str!(
        "../../../resources/python/vox_jot_speech/models.generated.json"
    ))
    .unwrap();
    assert_eq!(
        generated,
        contract(),
        "Regenerate bundled model metadata with bindings:generate"
    );
    assert_eq!(generated["models"].as_array().unwrap().len(), 8);
    assert_ne!(
        generated["protocol"]["adapter_version"],
        generated["core_version"]
    );
}

#[test]
fn every_managed_layout_rejects_empty_partial_or_mixed_checkpoint_directories() {
    for model in super::super::catalog::MANAGED_RUNTIME_MODEL_DEFINITIONS.iter() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        std::fs::write(root.join("README.md"), "not a model").unwrap();
        assert!(
            model.layout.payload_root(root).is_none(),
            "{}",
            model.model_id
        );
        let checkpoint = root.join(model.layout.checkpoint_dirs[0]);
        for file in model.layout.required_files {
            let path = checkpoint.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        assert!(model.layout.payload_root(root).is_none());
        for file in model.layout.required_files {
            std::fs::write(checkpoint.join(file), "structural test fixture").unwrap();
        }
        for directory in model.layout.required_dirs {
            let path = checkpoint.join(directory);
            std::fs::create_dir_all(&path).unwrap();
            assert!(model.layout.payload_root(root).is_none());
            std::fs::write(path.join("voice.pth"), "voice fixture").unwrap();
        }
        assert!(
            model.layout.payload_root(root).is_some(),
            "{}",
            model.model_id
        );
        std::fs::remove_file(checkpoint.join(model.layout.required_files[0])).unwrap();
        assert!(
            model.layout.payload_root(root).is_none(),
            "{}",
            model.model_id
        );
    }
}

#[test]
fn installation_selection_and_other_worker_observations_cannot_invent_readiness() {
    let ready = RuntimeListenReadiness {
        status: "ready".into(),
        runtime_label: "owned worker".into(),
        issues: Vec::new(),
        active: true,
    };
    assert_eq!(
        readiness(true, None, None).0,
        ModelReadinessState::Installed
    );
    assert_eq!(
        readiness(false, None, Some(&ready)).0,
        ModelReadinessState::Missing
    );
    assert!(!readiness(true, Some("blocked"), Some(&ready)).1);
    assert_eq!(
        readiness(true, None, Some(&ready)),
        (ModelReadinessState::Ready, true, true, vec![])
    );
    for state in [
        "installed",
        "downloaded",
        "preparing",
        "failed",
        "blocked",
        "unknown",
    ] {
        let observation = RuntimeListenReadiness {
            status: state.into(),
            ..ready.clone()
        };
        let (_, runnable, active, _) = readiness(true, None, Some(&observation));
        assert!(!runnable && !active, "{state}");
    }
    assert!(definition("mlx_chatterbox", "chatterbox").is_none());
    assert!(definition("chatterbox", "chatterbox").is_some());
}

#[test]
#[ignore = "component timing diagnostic, excluding app IPC, file discovery and inference"]
fn cached_root_latency_under_inventory_contention() {
    use std::time::Instant;
    let cache = std::sync::Arc::new(RootCache::default());
    let model = definition("chatterbox", "chatterbox").unwrap();
    let temp = tempfile::tempdir().unwrap();
    let store = temp.path();
    let payload = store.join(model.install_subdir);
    access::tests::complete(&payload, model);
    drop(cache.discover(model, store, &payload).unwrap());
    let other = definition("kokoro", "kokoro-82m-v1.0").unwrap();
    let other_payload = store.join(other.install_subdir);
    access::tests::complete(&other_payload, other);
    for contention in [false, true] {
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let writer = contention.then(|| {
            let cache = cache.clone();
            let done = done.clone();
            let other_payload = other_payload.clone();
            let store = store.to_path_buf();
            std::thread::spawn(move || {
                let other = definition("kokoro", "kokoro-82m-v1.0").unwrap();
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    drop(cache.discover(other, &store, &other_payload).unwrap());
                    std::thread::yield_now();
                }
            })
        });
        let mut samples = Vec::with_capacity(10000);
        for _ in 0..10000 {
            let start = Instant::now();
            let _ = std::hint::black_box(cache.get(model, store));
            samples.push(start.elapsed().as_nanos());
        }
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(writer) = writer {
            writer.join().unwrap();
        }
        samples.sort_unstable();
        println!(
            "cached_root_contention={contention} p50_ns={} p95_ns={}",
            samples[5000], samples[9500]
        );
    }
}

#[test]
fn runtime_observations_require_the_exact_canonical_pair_and_payload_binding() {
    let model = definition("chatterbox", "chatterbox").unwrap();
    let payload = Path::new("/configured/chatterbox");
    let binding = ModelBinding {
        provider_id: model.provider_id.into(),
        model_id: model.model_id.into(),
        model_path: payload.into(),
        model_root: payload.into(),
        model_generation: "receipt-generation".into(),
    };
    let mut entry: super::super::catalog::RuntimeListenModelCatalogEntry = serde_json::from_value(serde_json::json!({
        "id": "chatterbox", "provider_id": "chatterbox", "local_path": payload, "model_generation": "receipt-generation",
        "label": "runtime label cannot override native", "description": "", "source_label": "",
        "capabilities": {"supports_basic_tts":true,"supports_voice_cloning":true,"supports_instruction_prompt":false,"supports_streaming":false},
        "readiness": {"status":"ready","runtime_label":"worker","issues":[],"active":true},
        "supported_languages": []
    })).unwrap();
    assert!(observation(model, Some(&binding), &[entry.clone()]).is_some());
    entry.model_generation = Some("prior-generation-at-same-path".into());
    assert!(observation(model, Some(&binding), &[entry.clone()]).is_none());
    entry.model_generation = Some(binding.model_generation.clone());
    assert!(observation(model, None, &[entry.clone()]).is_none());
    entry.local_path = Some("/prior/store/chatterbox".into());
    assert!(observation(model, Some(&binding), &[entry.clone()]).is_none());
    entry.local_path = Some(payload.to_string_lossy().into());
    entry.provider_id = "mlx_chatterbox".into();
    assert!(observation(model, Some(&binding), &[entry.clone()]).is_none());
    entry.provider_id = "chatterbox".into();
    entry.id = "chatterbox-turbo".into();
    assert!(observation(model, Some(&binding), &[entry]).is_none());
}
