use super::*;
#[cfg(unix)]
fn shell(script: &str) -> Command {
    let mut c = Command::new("/bin/sh");
    c.args(["-c", script]);
    c
}
#[test]
#[cfg(unix)]
fn normal_exit_and_nonzero_status_are_preserved_with_bounded_concurrent_pipe_drain() {
    for (script, code) in [("printf actual", 0), ("printf failure >&2; exit 7", 7)] {
        let out = run_command_with_stop_flag(
            shell(script),
            &AtomicBool::new(false),
            Duration::from_secs(3),
        )
        .unwrap();
        assert_eq!(out.status.code(), Some(code));
        assert!(out.stdout == b"actual" || out.stderr == b"failure");
    }
    let mut command = Command::new(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join(".venv/bin/python"),
    );
    command.args(["-c","import sys;sys.stdout.write('o'*300000+'OUT');sys.stdout.flush();sys.stderr.write('e'*300000+'ERR');sys.stderr.flush()"]);
    let out = run_command_with_stop_flag(command, &AtomicBool::new(false), Duration::from_secs(3))
        .unwrap();
    assert!(out.status.success());
    assert_eq!(out.stdout.len(), 65536);
    assert_eq!(out.stderr.len(), 65536);
    assert!(out.stdout.ends_with(b"OUT"));
    assert!(out.stderr.ends_with(b"ERR"));
}
#[cfg(unix)]
use std::path::Path;
#[test]
#[cfg(unix)]
fn cancellation_before_spawn_does_not_run_command() {
    let tmp = tempfile::tempdir().unwrap();
    let marker = tmp.path().join("ran");
    let mut command = Command::new("/usr/bin/touch");
    command.arg(&marker);
    assert!(
        run_command_with_stop_flag(command, &AtomicBool::new(true), Duration::from_secs(1))
            .is_err()
    );
    assert!(!marker.exists());
}
#[test]
#[cfg(unix)]
fn timeout_and_cancellation_terminate_the_exact_descendant_group() {
    use std::sync::Arc;
    for cancelled in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let marker = tmp.path().join("child");
        let script = format!("sleep 60 & echo $! > '{}'; wait", marker.display());
        let flag = Arc::new(AtomicBool::new(false));
        let worker = flag.clone();
        let thread = std::thread::spawn(move || {
            run_command_with_stop_flag(shell(&script), &worker, Duration::from_millis(150))
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let pid = loop {
            if let Some(pid) = std::fs::read_to_string(&marker)
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok())
            {
                break pid;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        };
        if cancelled {
            flag.store(true, Ordering::Release)
        }
        assert!(thread.join().unwrap().is_err());
        let status = Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        let state = String::from_utf8_lossy(&status.stdout);
        assert!(
            state.trim().is_empty() || state.trim().starts_with('Z'),
            "descendant still running: {state}"
        );
    }
}
#[test]
#[cfg(unix)]
fn normal_root_exit_also_terminates_a_descendant_holding_output_open() {
    let out = run_command_with_stop_flag(
        shell("sleep 60 & printf finished; exit 0"),
        &AtomicBool::new(false),
        Duration::from_secs(2),
    )
    .unwrap();
    assert!(out.status.success());
    assert_eq!(out.stdout, b"finished");
}
#[test]
#[ignore = "component timing diagnostic: actual short-lived commands, no model/GUI"]
#[cfg(unix)]
fn native_cli_completion_has_no_added_polling_delay() {
    fn samples(owned: bool) -> (u128, u128) {
        let mut ns = Vec::new();
        for _ in 0..60 {
            let start = std::time::Instant::now();
            if owned {
                assert!(run_command_with_stop_flag(
                    Command::new("/usr/bin/true"),
                    &AtomicBool::new(false),
                    Duration::from_secs(2)
                )
                .unwrap()
                .status
                .success())
            } else {
                assert!(Command::new("/usr/bin/true")
                    .output()
                    .unwrap()
                    .status
                    .success())
            }
            ns.push(start.elapsed().as_nanos());
        }
        ns.sort_unstable();
        (ns[29], ns[56])
    }
    let baseline = samples(false);
    let owned = samples(true);
    let flag = std::sync::Arc::new(AtomicBool::new(false));
    let worker = flag.clone();
    let sibling = std::thread::spawn(move || {
        run_command_with_stop_flag(shell("sleep 60"), &worker, Duration::from_secs(30))
    });
    let concurrent = samples(true);
    flag.store(true, Ordering::Release);
    assert!(sibling.join().unwrap().is_err());
    println!("native_cli_exit_ns n=60_each previous_lfm_std_output_p50={} p95={} owned_tree_p50={} p95={} concurrent_independent_child_p50={} p95={}; debug component only, no tensor/GUI/hardware load",baseline.0,baseline.1,owned.0,owned.1,concurrent.0,concurrent.1);
}

#[test]
#[cfg(unix)]
fn capped_output_stops_a_continuous_writer_without_waiting_for_its_deadline() {
    let start = std::time::Instant::now();
    let error = run(
        shell("while :; do printf 0123456789; done"),
        &AtomicBool::new(false),
        Some(Duration::from_secs(10)),
        Stdout::Capped(64),
    )
    .unwrap_err();
    assert!(matches!(error, Failure::OutputLimit(64)));
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
#[cfg(unix)]
fn pipe_eof_is_not_completion_and_alignment_without_a_deadline_still_cancels() {
    let root = tempfile::tempdir().unwrap();
    let marker = root.path().join("started");
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let worker = stop.clone();
    let script = format!("echo $$ > '{}'; exec 1>&- 2>&-; sleep 60", marker.display());
    let thread = std::thread::spawn(move || run(shell(&script), &worker, None, Stdout::Tail));
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while !marker.exists() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    stop.store(true, Ordering::Release);
    assert!(matches!(thread.join().unwrap(), Err(Failure::Cancelled)));
}

#[test]
#[cfg(unix)]
fn capped_policy_retains_stderr_tail_and_nonzero_exit_for_the_reader_adapter() {
    let out = run(
        shell("printf payload; printf diagnostic >&2; exit 9"),
        &AtomicBool::new(false),
        Some(Duration::from_secs(3)),
        Stdout::Capped(1024),
    )
    .unwrap();
    assert_eq!(out.status.code(), Some(9));
    assert_eq!(out.stdout, b"payload");
    assert_eq!(out.stderr, b"diagnostic");
}
