use super::*;

#[tokio::test]
async fn queued_runtime_preparation_cancel_exits_without_waiting_for_the_current_install() {
    let owner = MANAGED_RUNTIME_INSTALL_LOCK.lock().await;
    let flag = Arc::new(AtomicBool::new(false));
    let task_flag = flag.clone();
    let task = tokio::spawn(async move {
        serialized_managed_runtime_install(Some(&task_flag), async {
            Err::<(), String>("cancelled waiter entered preparation".into())
        })
        .await
    });
    tokio::task::yield_now().await;
    let started = std::time::Instant::now();
    flag.store(true, Ordering::Release);
    let result = tokio::time::timeout(Duration::from_millis(300), task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        result.unwrap_err(),
        crate::artifact_download::DOWNLOAD_CANCELLED_MESSAGE
    );
    assert!(started.elapsed() < Duration::from_millis(300));
    drop(owner);
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[tokio::test]
#[ignore = "downloads the published 540 MB OCR runtime into a disposable fixture and runs its real managed interpreter; no app/model-store mutation"]
async fn published_ocr_runtime_validates_before_activation_and_runs_its_managed_python() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("ocr");
    fs::create_dir(&target).unwrap();
    fs::write(target.join("prior"), "working").unwrap();
    let started = std::time::Instant::now();
    let definition = managed_ocr_runtime_definition().unwrap();
    // Source-only contention diagnostic: actual capture admission while the
    // published runtime is verified/extracted/synced. No microphone is opened.
    fn sample(policy: &Arc<crate::audio_policy::AudioPolicy>, count: usize) -> Vec<u64> {
        let mut times = Vec::with_capacity(count);
        for _ in 0..count {
            let started = std::time::Instant::now();
            drop(policy.begin_recording(true).unwrap());
            times.push(started.elapsed().as_nanos() as u64);
        }
        times.sort_unstable();
        times
    }
    let policy = Arc::new(crate::audio_policy::AudioPolicy::default());
    let baseline = sample(&policy, 10_000);
    let sampler = Arc::new(Mutex::new(None::<std::thread::JoinHandle<Vec<u64>>>));
    let event_sampler = sampler.clone();
    let event_policy = policy.clone();
    let progress = Arc::new(move |p: crate::artifact_download::ArtifactProgress| {
        if p.phase == "installing" {
            let mut sampler = event_sampler.lock().unwrap();
            if sampler.is_none() {
                let policy = event_policy.clone();
                *sampler = Some(std::thread::spawn(move || sample(&policy, 200_000)));
            }
        }
    });
    install_managed_runtime_archive(
        &target,
        &root.path().join("downloads"),
        definition.clone(),
        Arc::new(AtomicBool::new(false)),
        Some(progress),
    )
    .await
    .unwrap();
    let busy = sampler.lock().unwrap().take().unwrap().join().unwrap();
    eprintln!("ocr_install_capture_policy_us idle_p50={:.3} idle_p95={:.3} idle_samples={} busy_p50={:.3} busy_p95={:.3} busy_samples={}", baseline[baseline.len()/2] as f64/1000.0, baseline[baseline.len()*95/100] as f64/1000.0, baseline.len(), busy[busy.len()/2] as f64/1000.0, busy[busy.len()*95/100] as f64/1000.0, busy.len());
    let runtime = resolve_extracted_root(&target).unwrap();
    require_managed_runtime_compatible(&runtime, &definition).unwrap();
    let output = Command::new(runtime.join(".python/bin/python3"))
        .current_dir(&runtime).env("PYTHONNOUSERSITE", "1").env("HF_HUB_OFFLINE", "1").env("TRANSFORMERS_OFFLINE", "1")
        .arg("-c").arg("import json, sys, torch, transformers, ocr_runtime; print(json.dumps({'python': sys.version.split()[0], 'torch': torch.__version__, 'transformers': transformers.__version__}))")
        .output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!target.join("prior").exists());
    let receipt = crate::artifact_install::read_receipt(&target).unwrap();
    eprintln!(
        "ocr_runtime_install_and_import_ms={:.3} files={} logical_bytes={} modules={}",
        started.elapsed().as_secs_f64() * 1000.0,
        receipt.files,
        receipt.bytes,
        String::from_utf8_lossy(&output.stdout).trim()
    );
}
