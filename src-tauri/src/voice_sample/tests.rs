use super::*;
use std::rc::Rc;
use std::sync::atomic::AtomicUsize;
use tokio::time::timeout;

// Deliberately !Send: the native device, its callbacks and destruction must
// remain on the worker that opened it. Real PCM is encoded by production code.
struct Capture {
    _thread_bound: Rc<()>,
    samples: Vec<f32>,
    rate: u32,
    drops: Arc<AtomicUsize>,
    finish: Option<std::sync::mpsc::Receiver<()>>,
    entered: Option<oneshot::Sender<()>>,
    failed: bool,
}
impl Drop for Capture {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
    }
}
impl InputCapture for Capture {
    fn finish(mut self) -> Result<(Vec<f32>, u32), String> {
        if let Some(entered) = self.entered.take() {
            let _ = entered.send(());
        }
        if let Some(finish) = self.finish.take() {
            let _ = finish.recv_timeout(Duration::from_secs(5));
        }
        if self.failed {
            return Err("device disconnected".into());
        }
        Ok((std::mem::take(&mut self.samples), self.rate))
    }
}
fn capture(drops: Arc<AtomicUsize>) -> Capture {
    Capture {
        _thread_bound: Rc::new(()),
        samples: (0..4800)
            .map(|n| ((n as f32 / 48000.0) * 440.0 * std::f32::consts::TAU).sin() * 0.25)
            .collect(),
        rate: 48000,
        drops,
        finish: None,
        entered: None,
        failed: false,
    }
}
fn id() -> String {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    format!("1:{}", NEXT.fetch_add(1, Ordering::SeqCst))
}
async fn drained(recorder: &VoiceSampleRecorder) {
    timeout(Duration::from_secs(1), async {
        loop {
            if recorder.owner.state.lock().unwrap().active.is_none() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
fn valid(bytes: &[u8]) -> usize {
    let mut wav = hound::WavReader::new(Cursor::new(bytes)).unwrap();
    assert_eq!(wav.spec().channels, 1);
    assert_eq!(wav.spec().sample_rate, 16000);
    assert_eq!(wav.spec().bits_per_sample, 16);
    let samples: Vec<_> = wav.samples::<i16>().collect::<Result<_, _>>().unwrap();
    assert!(samples.iter().any(|s| s.unsigned_abs() > 1000));
    samples.len()
}

#[tokio::test]
async fn native_worker_returns_decodable_resampled_audio_and_releases_before_retry() {
    let recorder = VoiceSampleRecorder::default();
    let drops = Arc::new(AtomicUsize::new(0));
    let first = id();
    let factory_drops = drops.clone();
    recorder
        .start_with("main".into(), first.clone(), move || {
            Ok(capture(factory_drops))
        })
        .await
        .unwrap();
    assert!(recorder
        .start_with("main".into(), id(), || Ok(capture(Arc::new(
            AtomicUsize::new(0)
        ))))
        .await
        .unwrap_err()
        .contains("Another"));
    assert_eq!(valid(&recorder.stop("main", &first).await.unwrap()), 1600);
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    let second = id();
    recorder
        .start_with("main".into(), second.clone(), || {
            Ok(capture(Arc::new(AtomicUsize::new(0))))
        })
        .await
        .unwrap();
    // A delayed stop/cancel from the former view must not touch the new device.
    recorder.cancel("main", &first);
    assert!(recorder.stop("main", &first).await.is_err());
    assert_eq!(valid(&recorder.stop("main", &second).await.unwrap()), 1600);
}

#[tokio::test]
async fn cancelling_pending_start_retains_occupancy_until_device_initialization_drains() {
    let recorder = Arc::new(VoiceSampleRecorder::default());
    let first = id();
    let (opened, opening) = oneshot::channel();
    let (finish, released) = std::sync::mpsc::channel();
    let drops = Arc::new(AtomicUsize::new(0));
    let request = {
        let recorder = recorder.clone();
        let first = first.clone();
        let drops = drops.clone();
        tokio::spawn(async move {
            recorder
                .start_with("main".into(), first, move || {
                    let _ = opened.send(());
                    let _ = released.recv_timeout(Duration::from_secs(5));
                    Ok(capture(drops))
                })
                .await
        })
    };
    opening.await.unwrap();
    recorder.cancel("main", &first);
    assert!(recorder
        .start_with("main".into(), id(), || Ok(capture(Arc::new(
            AtomicUsize::new(0)
        ))))
        .await
        .is_err());
    finish.send(()).unwrap();
    assert!(request.await.unwrap().is_err());
    drained(&recorder).await;
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    assert!(recorder
        .start_with("main".into(), first, || Ok(capture(Arc::new(
            AtomicUsize::new(0)
        ))))
        .await
        .is_err());
    let next = id();
    recorder
        .start_with("main".into(), next.clone(), || {
            Ok(capture(Arc::new(AtomicUsize::new(0))))
        })
        .await
        .unwrap();
    recorder.cancel("main", &next);
    drained(&recorder).await;
}

#[tokio::test]
async fn cancel_before_start_and_aborted_start_waiter_never_leave_an_orphan_microphone() {
    let recorder = Arc::new(VoiceSampleRecorder::default());
    let first = id();
    recorder.cancel("main", &first);
    assert!(recorder
        .start_with::<Capture, _>("main".into(), first, || panic!(
            "cancelled request must not open a device"
        ))
        .await
        .is_err());
    let next = id();
    let (opened, opening) = oneshot::channel();
    let (finish, released) = std::sync::mpsc::channel();
    let drops = Arc::new(AtomicUsize::new(0));
    let request = {
        let recorder = recorder.clone();
        let drops = drops.clone();
        tokio::spawn(async move {
            recorder
                .start_with("main".into(), next, move || {
                    let _ = opened.send(());
                    let _ = released.recv_timeout(Duration::from_secs(5));
                    Ok(capture(drops))
                })
                .await
        })
    };
    opening.await.unwrap();
    request.abort();
    assert!(request.await.unwrap_err().is_cancelled());
    finish.send(()).unwrap();
    drained(&recorder).await;
    assert_eq!(drops.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn failed_or_panicked_start_and_failed_or_empty_finish_are_retryable() {
    let recorder = VoiceSampleRecorder::default();
    assert!(recorder
        .start_with::<Capture, _>("main".into(), id(), || Err("permission denied".into()))
        .await
        .unwrap_err()
        .contains("permission"));
    assert!(recorder
        .start_with::<Capture, _>("main".into(), id(), || panic!("fixture native panic"))
        .await
        .is_err());
    drained(&recorder).await;
    for empty in [false, true] {
        let next = id();
        recorder
            .start_with("main".into(), next.clone(), move || {
                let mut c = capture(Arc::new(AtomicUsize::new(0)));
                if empty {
                    c.samples.clear();
                } else {
                    c.failed = true;
                }
                Ok(c)
            })
            .await
            .unwrap();
        assert!(recorder.stop("main", &next).await.is_err());
        assert!(recorder.owner.state.lock().unwrap().active.is_none());
    }
    let next = id();
    recorder
        .start_with("main".into(), next.clone(), || {
            Ok(capture(Arc::new(AtomicUsize::new(0))))
        })
        .await
        .unwrap();
    assert!(valid(&recorder.stop("main", &next).await.unwrap()) > 0);
}

#[tokio::test]
async fn duplicate_stop_cannot_cancel_a_finisher_and_cancel_or_timeout_keeps_the_native_lease() {
    for cancel in [false, true] {
        let recorder = Arc::new(VoiceSampleRecorder::default());
        let next = id();
        let drops = Arc::new(AtomicUsize::new(0));
        let (entered, finishing) = oneshot::channel();
        let (finish, released) = std::sync::mpsc::channel();
        let factory_drops = drops.clone();
        recorder
            .start_with("main".into(), next.clone(), move || {
                let mut c = capture(factory_drops);
                c.finish = Some(released);
                c.entered = Some(entered);
                Ok(c)
            })
            .await
            .unwrap();
        let request = {
            let recorder = recorder.clone();
            let next = next.clone();
            tokio::spawn(async move {
                recorder
                    .stop_with_timeout("main", &next, Duration::from_millis(60))
                    .await
            })
        };
        finishing.await.unwrap();
        assert!(recorder
            .stop("main", &next)
            .await
            .unwrap_err()
            .contains("already finishing"));
        assert!(!recorder
            .owner
            .state
            .lock()
            .unwrap()
            .active
            .as_ref()
            .unwrap()
            .cancelled
            .load(Ordering::Acquire));
        if cancel {
            recorder.cancel("main", &next);
        } else {
            assert!(timeout(Duration::from_secs(1), request)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err()
                .contains("still finishing"));
        }
        assert!(recorder
            .start_with("main".into(), id(), || Ok(capture(Arc::new(
                AtomicUsize::new(0)
            ))))
            .await
            .is_err());
        finish.send(()).unwrap();
        drained(&recorder).await;
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn aborting_stop_and_dropping_service_cancel_the_exact_native_worker() {
    let recorder = Arc::new(VoiceSampleRecorder::default());
    let next = id();
    let (entered, finishing) = oneshot::channel();
    let (finish, released) = std::sync::mpsc::channel();
    recorder
        .start_with("main".into(), next.clone(), move || {
            let mut c = capture(Arc::new(AtomicUsize::new(0)));
            c.finish = Some(released);
            c.entered = Some(entered);
            Ok(c)
        })
        .await
        .unwrap();
    let request = {
        let recorder = recorder.clone();
        let next = next.clone();
        tokio::spawn(async move { recorder.stop("main", &next).await })
    };
    finishing.await.unwrap();
    request.abort();
    let _ = request.await;
    assert!(recorder
        .owner
        .state
        .lock()
        .unwrap()
        .active
        .as_ref()
        .unwrap()
        .cancelled
        .load(Ordering::Acquire));
    finish.send(()).unwrap();
    drained(&recorder).await;
    let owner = recorder.owner.clone();
    let next = id();
    recorder
        .start_with("main".into(), next, || {
            Ok(capture(Arc::new(AtomicUsize::new(0))))
        })
        .await
        .unwrap();
    drop(recorder);
    timeout(Duration::from_secs(1), async {
        while owner.state.lock().unwrap().active.is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn shutdown_failure_retains_closed_admission_until_the_worker_actually_drains() {
    let recorder = Arc::new(VoiceSampleRecorder::default());
    let next = id();
    let (opened, opening) = oneshot::channel();
    let (finish, released) = std::sync::mpsc::channel();
    let request = {
        let recorder = recorder.clone();
        tokio::spawn(async move {
            recorder
                .start_with("main".into(), next, move || {
                    let _ = opened.send(());
                    let _ = released.recv_timeout(Duration::from_secs(5));
                    Ok(capture(Arc::new(AtomicUsize::new(0))))
                })
                .await
        })
    };
    opening.await.unwrap();
    let started = Instant::now();
    assert!(recorder
        .shutdown_and_drain(Duration::from_millis(5))
        .is_err());
    assert!(started.elapsed() < Duration::from_millis(100));
    assert!(recorder
        .start_with::<Capture, _>("main".into(), id(), || panic!(
            "closed admission opened microphone"
        ))
        .await
        .is_err());
    finish.send(()).unwrap();
    assert!(request.await.unwrap().is_err());
    recorder.shutdown_and_drain(Duration::from_secs(1)).unwrap();
}

#[test]
fn cancellation_watermark_is_bounded_and_downmix_matches_native_pcm_rules() {
    let recorder = VoiceSampleRecorder::default();
    for _ in 0..1000 {
        recorder.cancel("main", &id());
    }
    assert_eq!(recorder.owner.state.lock().unwrap().windows.len(), 1);
    let buffer = Arc::new(Mutex::new(Vec::new()));
    push_mono_samples(&[32767_i16, 0, -32767, 0], 2, &buffer, |value| {
        value as f32 / i16::MAX as f32
    });
    assert_eq!(*buffer.lock().unwrap(), vec![0.5, -0.5]);
}

#[tokio::test]
#[ignore = "opt-in source coordination timing; no microphone/device latency claim"]
async fn measure_worker_start_stop_under_runtime_load() {
    let recorder = VoiceSampleRecorder::default();
    let mut starts = Vec::new();
    let mut stops = Vec::new();
    let load = tokio::spawn(async {
        for _ in 0..500 {
            tokio::task::yield_now().await;
        }
    });
    for _ in 0..25 {
        let next = id();
        let begin = Instant::now();
        recorder
            .start_with("main".into(), next.clone(), || {
                Ok(capture(Arc::new(AtomicUsize::new(0))))
            })
            .await
            .unwrap();
        starts.push(begin.elapsed().as_micros());
        let begin = Instant::now();
        assert_eq!(valid(&recorder.stop("main", &next).await.unwrap()), 1600);
        stops.push(begin.elapsed().as_micros());
    }
    load.await.unwrap();
    starts.sort();
    stops.sort();
    println!("source !Send worker + PCM fixture start p50={}us p95={}us; stop/resample/encode/decode p50={}us p95={}us (25 requests)", starts[12], starts[23], stops[12], stops[23]);
}

#[tokio::test]
async fn old_starts_never_resurrect_after_thousands_of_cancellations_or_document_close() {
    let recorder = VoiceSampleRecorder::default();
    recorder.cancel("main", "100:1");
    for n in 2..10000 {
        recorder.cancel("main", &format!("100:{n}"));
    }
    assert_eq!(recorder.owner.state.lock().unwrap().windows.len(), 1);
    assert!(recorder
        .start_with::<Capture, _>("main".into(), "100:1".into(), || panic!(
            "old start resurrected"
        ))
        .await
        .is_err());
    recorder.end_window("main");
    recorder.cancel("main", "100:10001");
    assert!(recorder
        .start_with::<Capture, _>("main".into(), "100:10002".into(), || panic!(
            "closed document reopened"
        ))
        .await
        .is_err());
    recorder
        .start_with("main".into(), "101:1".into(), || {
            Ok(capture(Arc::new(AtomicUsize::new(0))))
        })
        .await
        .unwrap();
    recorder.cancel("main", "100:10003");
    assert_eq!(valid(&recorder.stop("main", "101:1").await.unwrap()), 1600);
}

#[tokio::test]
async fn native_window_lifecycle_is_scoped_and_does_not_accept_cross_window_stop_or_cancel() {
    let recorder = VoiceSampleRecorder::default();
    recorder
        .start_with("main".into(), "100:1".into(), || {
            Ok(capture(Arc::new(AtomicUsize::new(0))))
        })
        .await
        .unwrap();
    recorder.cancel("detail-view", "100:1");
    recorder.end_window("detail-view");
    assert!(recorder.stop("detail-view", "100:1").await.is_err());
    assert!(!recorder
        .owner
        .state
        .lock()
        .unwrap()
        .active
        .as_ref()
        .unwrap()
        .cancelled
        .load(Ordering::Acquire));
    recorder.end_window("main");
    drained(&recorder).await;
    for malformed in [
        "uuid",
        "NaN:1",
        "inf:2",
        "-1:2",
        "1:0",
        "1:9007199254740992",
    ] {
        assert!(recorder
            .start_with::<Capture, _>("main".into(), malformed.into(), || panic!(
                "bad identity opened device"
            ))
            .await
            .is_err());
    }
}
