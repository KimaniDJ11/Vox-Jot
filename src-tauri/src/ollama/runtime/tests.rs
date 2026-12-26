use super::*;

#[test]
fn every_supported_platform_has_an_immutable_digest_and_architecture_specific_payload() {
    for (os, arch) in [
        ("macos", "aarch64"),
        ("macos", "x86_64"),
        ("windows", "aarch64"),
        ("windows", "x86_64"),
        ("linux", "aarch64"),
        ("linux", "x86_64"),
    ] {
        let bundle = manifest::bundle(os, arch).unwrap();
        assert!(bundle.url.contains(&format!("/v{VERSION}/")));
        assert!(!bundle.url.contains("latest"));
        assert!(source(&bundle).is_ok());
        assert!(bundle.bytes > 100_000_000);
        assert!(!bundle.executable.contains(".."));
    }
    assert!(manifest::bundle("linux", "x86").is_none());
}
#[test]
fn global_or_unreceipted_binaries_are_not_installation_authority() {
    let folder = tempfile::tempdir().unwrap();
    let paths = Paths::under(folder.path().to_path_buf());
    let bundle = current_bundle().unwrap();
    std::fs::create_dir_all(&paths.root).unwrap();
    std::fs::write(paths.root.join(bundle.executable), b"unverified binary").unwrap();
    assert!(!installed(&paths));
}
#[test]
fn private_output_marker_handles_fragmentation_and_caps_retained_lines() {
    let found = AtomicBool::new(false);
    let bytes = format!(
        "{}\nListening on 127.0.0.1:11434 (version {VERSION})\n",
        "x".repeat(32 * 1024)
    );
    scan_marker(
        bytes.as_bytes(),
        &format!("Listening on 127.0.0.1:11434 (version {VERSION})"),
        None,
        &found,
    );
    assert!(found.load(Ordering::Acquire));
    found.store(false, Ordering::Release);
    scan_marker(
        b"foreign version\n".as_slice(),
        "expected version",
        None,
        &found,
    );
    assert!(!found.load(Ordering::Acquire));
    assert!(!marker_matches(
        format!("Warning: client version is {VERSION}0").as_bytes(),
        &format!("Warning: client version is {VERSION}")
    ));
}
#[test]
fn serving_requires_the_exact_child_version_and_discovery_completion() {
    let expected = format!("Listening on 127.0.0.1:11434 (version {VERSION})");
    let found = AtomicBool::new(false);
    scan_marker(
        format!("time=x level=INFO msg=\"{expected}\"\n").as_bytes(),
        &expected,
        Some("vram-based default context"),
        &found,
    );
    assert!(!found.load(Ordering::Acquire));
    scan_marker(
        b"time=x level=INFO msg=\"vram-based default context\" total_vram=0\n".as_slice(),
        &expected,
        Some("vram-based default context"),
        &found,
    );
    assert!(!found.load(Ordering::Acquire));
    scan_marker(format!("time=x level=INFO msg=\"{expected}\"\ntime=x level=INFO msg=\"vram-based default context\" total_vram=0\n").as_bytes(), &expected, Some("vram-based default context"), &found);
    assert!(found.load(Ordering::Acquire));
}

#[cfg(unix)]
fn shell(script: &str) -> Command {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script);
    command
}
#[cfg(unix)]
#[test]
fn wrong_version_and_cancelled_or_abandoned_startup_reap_the_exact_child_group() {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut child = ManagedChild::spawn(
        shell("echo wrong-version"),
        "expected-version".into(),
        PathBuf::new(),
        None,
    )
    .unwrap();
    assert!(child.wait_marker(&cancel, Duration::from_secs(1)).is_err());
    child.stop().unwrap();
    let child = ManagedChild::spawn(
        shell("echo expected-version; sleep 30"),
        "expected-version".into(),
        PathBuf::new(),
        None,
    )
    .unwrap();
    child.wait_marker(&cancel, Duration::from_secs(1)).unwrap();
    let id = child.child.as_ref().unwrap().id();
    drop(child);
    assert_eq!(unsafe { libc::kill(id as i32, 0) }, -1);
    let child = ManagedChild::spawn(
        shell("sleep 30"),
        "expected-version".into(),
        PathBuf::new(),
        None,
    )
    .unwrap();
    cancel.store(true, Ordering::Release);
    assert!(artifact_download::is_cancelled_error(
        &child
            .wait_marker(&cancel, Duration::from_secs(1))
            .unwrap_err()
    ));
}
#[cfg(unix)]
#[tokio::test]
async fn abandoned_startup_retains_resource_admission_until_its_child_is_reaped() {
    let control = Arc::new(tokio::sync::Mutex::new(()));
    let guard = control.clone().lock_owned().await;
    let child = ManagedChild::spawn(
        shell("echo expected; sleep 30"),
        "expected".into(),
        PathBuf::new(),
        None,
    )
    .unwrap();
    child
        .wait_marker(&Arc::new(AtomicBool::new(false)), Duration::from_secs(1))
        .unwrap();
    let pid = child.child.as_ref().unwrap().id();
    let prepared = StartPreparation {
        child: Some(child),
        _control: guard,
    };
    assert!(control.try_lock().is_err());
    drop(prepared);
    assert!(control.try_lock().is_ok());
    assert_eq!(unsafe { libc::kill(pid as i32, 0) }, -1);
}

#[cfg(unix)]
fn archive(root: &Path, script: &str) -> (PathBuf, Bundle) {
    use sha2::{Digest, Sha256};
    let path = root.join("fixture.tgz");
    let zip = flate2::write::GzEncoder::new(
        std::fs::File::create(&path).unwrap(),
        flate2::Compression::default(),
    );
    let mut tar = tar::Builder::new(zip);
    let mut header = tar::Header::new_gnu();
    header.set_size(script.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    tar.append_data(&mut header, "ollama", script.as_bytes())
        .unwrap();
    tar.into_inner().unwrap().finish().unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let digest = Box::leak(hex::encode(Sha256::digest(&bytes)).into_boxed_str());
    (
        path,
        Bundle {
            platform: "fixture",
            url: "https://publisher.invalid/fixture.tgz",
            sha256: digest,
            bytes: bytes.len() as u64,
            executable: "ollama",
        },
    )
}
#[cfg(unix)]
#[tokio::test]
async fn staged_runtime_validation_receipt_and_failed_replacement_retain_the_prior_install() {
    let folder = tempfile::tempdir().unwrap();
    let paths = Paths::under(folder.path().join("managed"));
    let (file, bundle) = archive(
        folder.path(),
        &format!("#!/bin/sh\necho 'Warning: client version is {VERSION}'\n"),
    );
    let flag = Arc::new(AtomicBool::new(false));
    install_bundle(&paths, bundle.clone(), flag.clone(), None, Some(file))
        .await
        .unwrap();
    let receipt = artifact_install::read_receipt(&paths.root).unwrap();
    assert_eq!(receipt.sources, vec![source(&bundle).unwrap()]);
    let old = std::fs::read(paths.root.join("ollama")).unwrap();
    let (file, bundle) = archive(folder.path(), "#!/bin/sh\necho wrong-version\n");
    assert!(install_bundle(&paths, bundle, flag, None, Some(file))
        .await
        .is_err());
    assert_eq!(std::fs::read(paths.root.join("ollama")).unwrap(), old);
    assert_eq!(
        artifact_install::read_receipt(&paths.root)
            .unwrap()
            .generation,
        receipt.generation
    );
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "opt-in real publisher runtime download/install/start/restart/stop in the standard app support store; no models or installed app"]
async fn real_pinned_runtime_uses_the_shared_app_managed_transaction_and_child_owner() {
    assert!(
        std::env::var_os("VOX_JOT_VERIFY_OLLAMA_RUNTIME").is_some(),
        "explicit source-runtime verification flag required"
    );
    let reservation = std::net::TcpListener::bind("127.0.0.1:11434")
        .expect("default configured port must be free; never stop a foreign listener");
    drop(reservation);
    let root = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap()
        .join("Library/Application Support/com.iriedinamik.voxjot/models/llm");
    let paths = Paths::under(root);
    let cancel = Arc::new(AtomicBool::new(false));
    struct StopOnExit;
    impl Drop for StopOnExit {
        fn drop(&mut self) {
            let _ = shutdown();
        }
    }
    let cleanup = StopOnExit;
    let began = Instant::now();
    ensure_installed(&paths, cancel.clone(), None)
        .await
        .unwrap();
    let install_ms = began.elapsed().as_millis();
    assert!(installed(&paths));
    assert!(paths.root.join(".vox-jot-ollama-license.txt").is_file());
    let began = Instant::now();
    start(&paths, cancel.clone()).await.unwrap();
    let start_ms = began.elapsed().as_millis();
    let pid = PROCESS
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .child
        .as_ref()
        .unwrap()
        .id();
    start(&paths, cancel.clone()).await.unwrap();
    assert_eq!(
        PROCESS
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .child
            .as_ref()
            .unwrap()
            .id(),
        pid
    );
    let version = crate::http_transport::Endpoint::parse(
        "http://127.0.0.1:11434/api/version",
        crate::http_transport::Access::LocalOnly,
    )
    .unwrap()
    .get()
    .unwrap()
    .timeout(Duration::from_secs(3))
    .send()
    .await
    .unwrap()
    .json::<serde_json::Value>()
    .await
    .unwrap();
    assert_eq!(version["version"], VERSION);
    unsafe {
        libc::kill(pid as i32, libc::SIGKILL);
    }
    let began = Instant::now();
    while PROCESS
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .is_running()
        .unwrap()
    {
        assert!(began.elapsed() < Duration::from_secs(3));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    start(&paths, cancel.clone()).await.unwrap();
    let restarted = PROCESS
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .child
        .as_ref()
        .unwrap()
        .id();
    assert_ne!(restarted, pid);
    let receipt = artifact_install::read_receipt(&paths.root).unwrap();
    println!(
        "{}",
        serde_json::json!({"version":VERSION,"root":paths.root,"source":receipt.sources,"files":receipt.files,"bytes":receipt.bytes,"install_ms":install_ms,"cold_start_ms":start_ms,"first_pid":pid,"restart_pid":restarted,"same_child_reused":true,"native_app_ui_tested":false,"model_inference_tested":false})
    );
    drop(cancel);
    let began = Instant::now();
    shutdown().expect("owned runtime setup and child must actually drain");
    drop(cleanup);
    println!("shutdown_ms={}", began.elapsed().as_millis());
    assert!(std::net::TcpListener::bind("127.0.0.1:11434").is_ok());
}
