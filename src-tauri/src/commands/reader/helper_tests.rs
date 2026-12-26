use super::*;
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(unix)]
use tempfile::tempdir;

#[cfg(unix)]
fn shell(script: &str) -> Command {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", script]);
    command
}
#[cfg(unix)]
fn wait_pid(path: &Path) -> u32 {
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(pid) = fs::read_to_string(path)
            .ok()
            .and_then(|s| s.trim().parse().ok())
        {
            return pid;
        }
        assert!(std::time::Instant::now() < deadline, "helper did not start");
        std::thread::sleep(Duration::from_millis(1));
    }
}
#[cfg(unix)]
fn assert_stopped(pid: u32) {
    let status = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let state = String::from_utf8_lossy(&status.stdout);
    assert!(
        state.trim().is_empty() || state.trim().starts_with('Z'),
        "owned helper still executing: {state}"
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_opening_reaps_setup_tree_and_keeps_import_use_until_actual_drain() {
    let root = tempdir().unwrap();
    let repository = Arc::new(Repository::new(root.path().join("library")));
    let owner = ReaderVisits::default();
    let visit = owner.reserve("main").unwrap();
    let opening = owner.admit_open("main", &visit).unwrap();
    let ticket = repository
        .admit_read_with_flag("abc", opening.cancelled.clone())
        .await
        .unwrap();
    let parent = root.path().join("parent");
    let child = root.path().join("child");
    let command = shell(&format!(
        "sleep 60 & echo $! > '{}'; echo $$ > '{}'; wait",
        child.display(),
        parent.display()
    ));
    let (reaped, reaped_rx) = tokio::sync::oneshot::channel();
    let (release, release_rx) = std::sync::mpsc::channel();
    let worker = tokio::task::spawn_blocking(move || {
        let result = run_reader_setup_command(command, ticket.cancellation(), "Fixture setup");
        reaped.send(()).unwrap();
        release_rx.recv().unwrap();
        assert!(ticket.check().is_err());
        result
    });
    let parent_pid = wait_pid(&parent);
    let child_pid = wait_pid(&child);
    owner.close_visit("main", &visit);
    tokio::time::timeout(Duration::from_secs(3), reaped_rx)
        .await
        .unwrap()
        .unwrap();
    assert_stopped(parent_pid);
    assert_stopped(child_pid);
    assert!(opening.publish("late".into()).is_err());
    let removal = repository.admit_removal("abc").await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(20), removal.wait_drained())
            .await
            .is_err()
    );
    release.send(()).unwrap();
    assert!(worker
        .await
        .unwrap()
        .unwrap_err()
        .to_lowercase()
        .contains("cancelled"));
    tokio::time::timeout(Duration::from_secs(3), removal.wait_drained())
        .await
        .unwrap();
    drop(removal);
    drop(opening);
    let repository = repository.clone();
    tokio::task::spawn_blocking(move || assert!(repository.list().unwrap().is_empty()))
        .await
        .unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disconnected_request_cancels_extraction_without_fallback_or_cancelling_other_reads() {
    let root = tempdir().unwrap();
    let source = root.path().join("book.txt");
    fs::write(&source, "Fallback must not be persisted.").unwrap();
    let script = root.path().join("extract.sh");
    let marker = root.path().join("started");
    fs::write(
        &script,
        format!("echo $$ > '{}'; sleep 60 & wait", marker.display()),
    )
    .unwrap();
    let repository = Arc::new(Repository::new(root.path().join("library")));
    let independent = repository.admit_read("abc").await.unwrap();
    let cancellation = ReadCancellation(Arc::new(AtomicBool::new(false)));
    let ticket = repository
        .admit_read_with_flag(&reader_document_id(&source), cancellation.0.clone())
        .await
        .unwrap();
    let worker_repository = repository.clone();
    let (finished, finish_rx) = tokio::sync::oneshot::channel();
    let work = tokio::task::spawn_blocking(move || {
        let result = read_reader_document_blocking(
            source.to_str().unwrap(),
            Some(&script),
            Some(Python::Fixture(Path::new("/bin/sh"))),
            Some((&worker_repository, &ticket)),
        );
        finished.send(result).unwrap();
    });
    let waiter = tokio::spawn(async move {
        let _cancellation = cancellation;
        work.await.unwrap();
    });
    let pid = wait_pid(&marker);
    waiter.abort();
    assert!(waiter.await.unwrap_err().is_cancelled());
    let result = tokio::time::timeout(Duration::from_secs(3), finish_rx)
        .await
        .unwrap()
        .unwrap();
    assert!(result.unwrap_err().contains("cancelled"));
    assert_stopped(pid);
    independent.check().unwrap();
    let repository = repository.clone();
    tokio::task::spawn_blocking(move || assert!(repository.list().unwrap().is_empty()))
        .await
        .unwrap();
}

#[test]
#[cfg(unix)]
#[ignore = "controlled opening/setup cancellation and actual process reap; no pip/provider/installed app"]
fn reader_open_setup_cancellation_timing() {
    let root = tempdir().unwrap();
    let owner = ReaderVisits::default();
    let mut samples = Vec::new();
    for n in 0..8 {
        let visit = owner.reserve("main").unwrap();
        let opening = owner.admit_open("main", &visit).unwrap();
        let flag = opening.cancelled.clone();
        let marker = root.path().join(format!("started-{n}"));
        let command = shell(&format!(
            "echo $$ > '{}'; sleep 60 & wait",
            marker.display()
        ));
        let worker =
            std::thread::spawn(move || run_reader_setup_command(command, &flag, "Fixture setup"));
        let pid = wait_pid(&marker);
        let start = std::time::Instant::now();
        owner.close_visit("main", &visit);
        assert!(worker
            .join()
            .unwrap()
            .unwrap_err()
            .to_lowercase()
            .contains("cancelled"));
        samples.push(start.elapsed().as_nanos());
        assert_stopped(pid);
        assert!(opening.publish("late".into()).is_err());
    }
    samples.sort_unstable();
    eprintln!("reader_open_setup_cancel_ns n=8 p50={} p95={} max={}; window-owned close through actual supervised process reap only; no install/network/provider/device/installed application",samples[3],samples[7],samples[7]);
}

#[test]
#[cfg(unix)]
fn structured_reader_output_is_complete_at_its_cap_and_never_a_tail() {
    let root = tempdir().unwrap();
    let payload = root.path().join("payload");
    let bytes = format!("BEGIN{}END", "x".repeat(100_000)).into_bytes();
    fs::write(&payload, &bytes).unwrap();
    let command = || {
        let mut c = Command::new("/bin/cat");
        c.arg(&payload);
        c
    };
    assert_eq!(
        run_reader_subprocess_capped(
            command(),
            Duration::from_secs(3),
            bytes.len(),
            &AtomicBool::new(false)
        )
        .unwrap(),
        bytes
    );
    let error = run_reader_subprocess_capped(
        command(),
        Duration::from_secs(3),
        bytes.len() - 1,
        &AtomicBool::new(false),
    )
    .unwrap_err();
    assert!(error.is_resource_limit() && error.prevents_fallback());
}

#[test]
#[cfg(unix)]
fn superseding_an_active_extraction_stops_its_descendants_and_never_runs_fallback() {
    let root = tempdir().unwrap();
    let source = root.path().join("book.txt");
    fs::write(&source, "Fallback must never be used after cancellation.").unwrap();
    let script = root.path().join("extract.sh");
    let parent = root.path().join("parent");
    let child = root.path().join("child");
    fs::write(
        &script,
        format!(
            "sleep 60 &\necho $! > '{}'\necho $$ > '{}'\nwait\n",
            child.display(),
            parent.display()
        ),
    )
    .unwrap();
    let repository = Arc::new(Repository::new(root.path().join("library")));
    let id = reader_document_id(&source);
    let ticket = repository.begin(&id).unwrap();
    let worker_repository = repository.clone();
    let worker = std::thread::spawn(move || {
        read_reader_document_blocking(
            source.to_str().unwrap(),
            Some(&script),
            Some(Python::Fixture(Path::new("/bin/sh"))),
            Some((&worker_repository, &ticket)),
        )
    });
    let parent_pid = wait_pid(&parent);
    let child_pid = wait_pid(&child);
    let _newer = repository.begin(&id).unwrap();
    let error = worker.join().unwrap().unwrap_err();
    assert!(error.contains("cancelled"));
    assert!(
        repository.list().unwrap().is_empty(),
        "cancelled helper fell through into fallback/save"
    );
    assert_stopped(parent_pid);
    assert_stopped(child_pid);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[cfg(unix)]
async fn document_removal_waits_for_the_cancelled_helper_tree_and_survives_an_abandoned_waiter() {
    for abandoned in [false, true] {
        let root = tempdir().unwrap();
        let repository = Arc::new(Repository::new(root.path().join("library")));
        let source = root.path().join("book.txt");
        fs::write(&source, "Actual saved document.").unwrap();
        let (book, handle) = {
            let repository = repository.clone();
            tokio::task::spawn_blocking(move || {
                let ticket = repository.begin(&reader_document_id(&source)).unwrap();
                let book = read_reader_document_blocking(
                    source.to_str().unwrap(),
                    None,
                    None,
                    Some((&repository, &ticket)),
                )
                .unwrap();
                (book, ticket.handle().unwrap())
            })
            .await
            .unwrap()
        };
        let claim = repository
            .use_audio(&handle, Arc::new(AtomicBool::new(false)))
            .unwrap();
        let cache = claim.cache_dir().unwrap().to_path_buf();
        let parent = root.path().join("parent");
        let child = root.path().join("child");
        let command = shell(&format!(
            "sleep 60 & echo $! > '{}'; echo $$ > '{}'; wait",
            child.display(),
            parent.display()
        ));
        let worker = tokio::task::spawn_blocking(move || {
            run_reader_subprocess_capped(command, Duration::from_secs(10), 1024, &claim.cancelled)
        });
        let parent_pid = wait_pid(&parent);
        let child_pid = wait_pid(&child);
        let removal = repository.admit_removal(&book.id).await.unwrap();
        let deletion = tokio::spawn(async move { removal.complete(Duration::from_secs(3)).await });
        let waiter = tokio::spawn(async move { deletion.await.unwrap() });
        if abandoned {
            waiter.abort();
        }
        assert!(worker.await.unwrap().unwrap_err().prevents_fallback());
        if !abandoned {
            waiter.await.unwrap().unwrap();
        }
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let repository = repository.clone();
                if tokio::task::spawn_blocking(move || repository.list().unwrap())
                    .await
                    .unwrap()
                    .is_empty()
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(!cache.exists());
        assert_stopped(parent_pid);
        assert_stopped(child_pid);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[cfg(unix)]
async fn shutdown_cancels_the_helper_drains_removal_and_keeps_the_book_for_restart() {
    let root = tempdir().unwrap();
    let repository = Arc::new(Repository::new(root.path().join("library")));
    let source = root.path().join("book.txt");
    fs::write(&source, "Saved for restart.").unwrap();
    let (book, handle) = {
        let repository = repository.clone();
        tokio::task::spawn_blocking(move || {
            let ticket = repository.begin(&reader_document_id(&source)).unwrap();
            let book = read_reader_document_blocking(
                source.to_str().unwrap(),
                None,
                None,
                Some((&repository, &ticket)),
            )
            .unwrap();
            (book, ticket.handle().unwrap())
        })
        .await
        .unwrap()
    };
    let claim = repository
        .use_audio(&handle, Arc::new(AtomicBool::new(false)))
        .unwrap();
    let marker = root.path().join("helper");
    let command = shell(&format!(
        "echo $$ > '{}'; exec 1>&- 2>&-; sleep 60",
        marker.display()
    ));
    let worker = tokio::task::spawn_blocking(move || {
        run_reader_subprocess_capped(command, Duration::from_secs(10), 1024, &claim.cancelled)
    });
    let pid = wait_pid(&marker);
    let removal = repository.admit_removal(&book.id).await.unwrap();
    let close_repository = repository.clone();
    let mut closing = tokio::task::spawn_blocking(move || {
        close_repository.shutdown_and_drain(Duration::from_secs(3))
    });
    assert!(worker.await.unwrap().unwrap_err().prevents_fallback());
    assert!(repository.admit_read(&book.id).await.is_err());
    assert!(repository.admit_removal(&book.id).await.is_err());
    tokio::select! { result=&mut closing => panic!("shutdown discarded admitted removal: {result:?}"), _=tokio::time::sleep(Duration::from_millis(20))=>{} }
    // The not-yet-submitted removal is abandoned. Its late restoration must not
    // make the closed generation usable or consume another shutdown attempt.
    drop(removal);
    closing.await.unwrap().unwrap();
    assert_stopped(pid);
    assert!(repository
        .use_audio(&handle, Arc::new(AtomicBool::new(false)))
        .is_err());
    let restarted = Repository::new(root.path().join("library"));
    tokio::task::spawn_blocking(move || {
        let ticket = restarted.begin(&book.id).unwrap();
        assert_eq!(
            restarted.cached(&ticket).unwrap().unwrap().document.text,
            book.text
        );
        assert_eq!(ticket.handle().unwrap(), handle);
    })
    .await
    .unwrap();
}

#[test]
#[ignore = "explicit Reader helper component timing; no document/model/installed app"]
#[cfg(unix)]
fn reader_helper_exit_timing() {
    fn measure(owned: bool) -> (u128, u128) {
        let mut samples = Vec::new();
        for _ in 0..60 {
            let start = std::time::Instant::now();
            if owned {
                assert!(run_reader_subprocess_capped(
                    Command::new("/usr/bin/true"),
                    Duration::from_secs(3),
                    1024,
                    &AtomicBool::new(false)
                )
                .unwrap()
                .is_empty());
            } else {
                assert!(Command::new("/usr/bin/true")
                    .output()
                    .unwrap()
                    .status
                    .success());
            }
            samples.push(start.elapsed().as_nanos());
        }
        samples.sort_unstable();
        (samples[29], samples[56])
    }
    let direct = measure(false);
    let owned = measure(true);
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let worker = std::thread::spawn(move || {
        run_reader_subprocess_capped(shell("sleep 60"), Duration::from_secs(10), 1024, &flag)
    });
    let concurrent = measure(true);
    stop.store(true, Ordering::Release);
    assert!(worker.join().unwrap().unwrap_err().prevents_fallback());
    eprintln!("reader_helper_exit_ns n=60_each raw_command_output_p50={} p95={} owned_capped_p50={} p95={} concurrent_independent_helper_p50={} p95={}; short native fixture only; old Reader40ms polling removed in source, not an installed baseline/model/hardware measure",direct.0,direct.1,owned.0,owned.1,concurrent.0,concurrent.1);
}

#[test]
fn shutdown_timeout_retains_actual_work_and_allows_shutdown_retry_after_drain() {
    let root = tempdir().unwrap();
    let source = root.path().join("book.txt");
    fs::write(&source, "Persisted book.").unwrap();
    let repository = Repository::new(root.path().join("library"));
    let ticket = repository.begin(&reader_document_id(&source)).unwrap();
    let book = read_reader_document_blocking(
        source.to_str().unwrap(),
        None,
        None,
        Some((&repository, &ticket)),
    )
    .unwrap();
    let handle = ticket.handle().unwrap();
    drop(ticket);
    let claim = repository
        .use_audio(&handle, Arc::new(AtomicBool::new(false)))
        .unwrap();
    let cache = claim.cache_dir().unwrap().to_path_buf();
    assert!(repository
        .shutdown_and_drain(Duration::from_millis(20))
        .unwrap_err()
        .contains("still draining"));
    assert!(claim.check().is_err());
    assert!(cache.is_dir());
    assert_eq!(repository.list().unwrap()[0].id, book.id);
    assert!(repository.begin(&book.id).is_err());
    assert!(repository
        .use_audio(&handle, Arc::new(AtomicBool::new(false)))
        .is_err());
    drop(claim);
    repository
        .shutdown_and_drain(Duration::from_secs(2))
        .unwrap();
    assert!(cache.is_dir());
}
