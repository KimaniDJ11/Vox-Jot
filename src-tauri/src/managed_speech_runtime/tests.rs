use super::*;

#[test]
fn command_requires_the_app_bundled_protocol_and_canonical_manifest() {
    let core = tempfile::tempdir().unwrap();
    std::fs::write(
        core.path().join("protocol.json"),
        serde_json::to_vec(owned_speech_runtime::speech_protocol()).unwrap(),
    )
    .unwrap();
    let python = core.path().join(if cfg!(windows) {
        ".python/python.exe"
    } else {
        ".python/bin/python3"
    });
    std::fs::create_dir_all(python.parent().unwrap()).unwrap();
    std::fs::write(&python, "interpreter fixture").unwrap();
    let resource = tempfile::tempdir().unwrap();
    let adapter = resource.path().join("vox_jot_speech");
    std::fs::create_dir(&adapter).unwrap();
    std::fs::write(adapter.join("app.py"), "bundled adapter fixture").unwrap();
    std::fs::write(
        adapter.join("protocol.json"),
        serde_json::to_vec(protocol()).unwrap(),
    )
    .unwrap();
    std::fs::write(
        adapter.join("models.generated.json"),
        serde_json::to_vec(&crate::tts::managed_contract()).unwrap(),
    )
    .unwrap();
    let model = resource.path().join("chosen model store");
    let cmd = command(
        core.path(),
        &adapter,
        &model,
        resource.path(),
        resource.path(),
    )
    .unwrap();
    assert_eq!(cmd.get_program(), python.as_os_str());
    assert_eq!(
        cmd.get_args().collect::<Vec<_>>(),
        ["-m", "vox_jot_speech.app"]
    );
    assert_eq!(cmd.get_current_dir(), Some(resource.path()));
    assert!(cmd
        .get_envs()
        .any(|(key, value)| key == "SPEECH_MODEL_STORE" && value == Some(model.as_os_str())));
    assert!(cmd
        .get_envs()
        .any(|(key, value)| key == "PYTHONDONTWRITEBYTECODE"
            && value == Some(std::ffi::OsStr::new("1"))));
    assert!(!core.path().join("runtime/app.py").exists());
    std::fs::write(adapter.join("models.generated.json"), "{}").unwrap();
    assert!(command(
        core.path(),
        &adapter,
        &model,
        resource.path(),
        resource.path()
    )
    .is_err());
}

#[test]
#[ignore = "extracts the verified packaged Python core and starts the relocated bundled adapter, no model inference"]
fn packaged_core_executes_bundled_adapter_with_owned_handshake_and_honest_catalog() {
    use crate::owned_speech_runtime::{OwnedSpeechRuntime, SpeechOperation};
    use std::sync::{atomic::AtomicBool, Arc};
    use std::time::{Duration, Instant};
    let fixture = tempfile::tempdir().unwrap();
    let index: serde_json::Value = serde_json::from_str(include_str!(
        "../../resources/tts-runtime/speech-runtime-index.json"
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
    let core = fixture.path().join("python-core");
    crate::tts::install_bundled_speech_archive(&archive, &core, Arc::new(AtomicBool::new(false)))
        .unwrap();
    let adapter = fixture.path().join("app resources/python/vox_jot_speech");
    std::fs::create_dir_all(&adapter).unwrap();
    for entry in std::fs::read_dir(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/python/vox_jot_speech"),
    )
    .unwrap()
    {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            std::fs::copy(entry.path(), adapter.join(entry.file_name())).unwrap();
        }
    }
    let models = fixture.path().join("models");
    let payload = models.join("Kokoro");
    for name in ["config.json", "kokoro-v1_0.pth", "voices/af_heart.pt"] {
        let file = payload.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "structural fixture only, never infer").unwrap();
    }
    let owner = OwnedSpeechRuntime::default();
    assert!(owner.running_session().is_none());
    let cold = Instant::now();
    let session = owner
        .ensure_started_with_protocol(protocol(), || {
            command(
                &core,
                &adapter,
                &models,
                &fixture.path().join("state"),
                &fixture.path().join("profiles"),
            )
        })
        .unwrap();
    println!(
        "bundled_adapter_owned_start_ms={}",
        cold.elapsed().as_millis()
    );
    assert!(Arc::ptr_eq(&session, &owner.running_session().unwrap()));
    let catalog = || {
        crate::owned_speech_runtime::speech_block_on(async {
            session
                .request(SpeechOperation::Catalog, Duration::from_secs(5))
                .unwrap()
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<serde_json::Value>()
                .await
                .unwrap()
        })
        .unwrap()
    };
    let response = catalog();
    let entries = response["models"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["id"], "kokoro-82m-v1.0");
    assert_eq!(entries[0]["readiness"]["status"], "installed");
    assert_eq!(entries[0]["readiness"]["active"], false);
    assert_eq!(entries[0]["local_path"], payload.to_str().unwrap());
    let mut timings = Vec::new();
    for _ in 0..40 {
        let start = Instant::now();
        assert_eq!(catalog()["models"][0]["readiness"]["status"], "installed");
        timings.push(start.elapsed().as_micros());
    }
    timings.sort_unstable();
    println!(
        "bundled_adapter_catalog_p50_us={} p95_us={} samples=40",
        timings[20], timings[38]
    );
    let concurrent = std::thread::scope(|scope| {
        let tasks: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    let mut samples = Vec::new();
                    for _ in 0..25 {
                        let start = Instant::now();
                        assert_eq!(catalog()["models"][0]["readiness"]["status"], "installed");
                        samples.push(start.elapsed().as_micros());
                    }
                    samples
                })
            })
            .collect();
        tasks
            .into_iter()
            .flat_map(|task| task.join().unwrap())
            .collect::<Vec<_>>()
    });
    let mut concurrent = concurrent;
    concurrent.sort_unstable();
    println!(
        "bundled_adapter_catalog_4_clients_p50_us={} p95_us={} samples=100",
        concurrent[50], concurrent[95]
    );
    assert!(
        !fixture.path().join("state/envs").exists(),
        "catalog must not install or import a provider"
    );
    owner.stop();
    assert!(owner.running_session().is_none());
    assert!(session
        .request(SpeechOperation::Catalog, Duration::from_secs(1))
        .is_err());
}
