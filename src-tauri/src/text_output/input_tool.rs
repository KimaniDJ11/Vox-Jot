//! Event-driven ownership for optional platform input tools. No UI sleeps,
//! shell command construction, intermediate files, or polling on success.
use crate::cancellation::Cancellation;
use futures_util::FutureExt;
use std::{
    panic::AssertUnwindSafe,
    process::{Command, Stdio},
    time::Duration,
};
use tokio::io::AsyncWriteExt;

/// dotool reads newline-delimited commands, not a literal text stream. Bound
/// each type command below its scanner limit and encode line breaks as keys.
pub(crate) fn dotool_text(text: &str) -> String {
    fn flush(commands: &mut String, chunk: &mut String) {
        if !chunk.is_empty() {
            commands.push_str("type ");
            commands.push_str(chunk);
            commands.push('\n');
            chunk.clear();
        }
    }
    let mut commands = String::with_capacity(text.len());
    let mut chunk = String::with_capacity(text.len().min(16_000));
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '\n' | '\r' | '\t' => {
                flush(&mut commands, &mut chunk);
                commands.push_str(if character == '\t' {
                    "key tab\n"
                } else {
                    "key enter\n"
                });
                if character == '\r' && characters.peek() == Some(&'\n') {
                    characters.next();
                }
            }
            character => {
                if chunk.len() + character.len_utf8() > 16_000 {
                    flush(&mut commands, &mut chunk);
                }
                chunk.push(character);
            }
        }
    }
    flush(&mut commands, &mut chunk);
    commands
}

pub(crate) fn run(
    mut command: Command,
    input: Option<&str>,
    cancellation: &Cancellation,
    retain_clipboard_owner: bool,
) -> Result<(), String> {
    if cancellation.is_cancelled() {
        return Err("Text output cancelled.".into());
    }
    let label = command.get_program().to_string_lossy().into_owned();
    // Allow long intentional direct typing while bounding a hung tool. This
    // deadline adds no success-path wait; cancellation remains immediate.
    let input_bytes = input
        .map(str::len)
        .unwrap_or_else(|| command.get_args().last().map_or(0, |arg| arg.len()));
    let budget = Duration::from_secs(5)
        .saturating_add(Duration::from_millis(
            (input_bytes as u64).saturating_mul(100),
        ))
        .min(Duration::from_secs(7200));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    tauri::async_runtime::block_on(async {
        let mut child = tokio::process::Command::from(command)
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| format!("Could not start {label}: {error}"))?;
        #[cfg(unix)]
        let pid = child.id();
        let stdin = child.stdin.take();
        // Catch a failed IO future before releasing its child or the output
        // lease; cleanup below always stops/drains unsuccessful execution.
        let result = AssertUnwindSafe(async {
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => Err("Text output cancelled.".to_string()),
                _ = tokio::time::sleep(budget) => Err(format!("{label} timed out.")),
                result = async {
                    let writer = async {
                        if let (Some(mut stdin), Some(input)) = (stdin, input) {
                            stdin.write_all(input.as_bytes()).await.map_err(|e| e.to_string())?;
                        }
                        Ok::<_, String>(())
                    };
                    let (write, status) = tokio::join!(writer, child.wait());
                    write?;
                    let status = status.map_err(|e| e.to_string())?;
                    if status.success() { Ok(()) } else { Err(format!("{label} exited with {status}.")) }
                } => result,
            }
        }).catch_unwind().await.unwrap_or_else(|_| Err(format!("{label} IO worker stopped.")));
        // wl-copy's successful daemon is the platform clipboard owner. It must
        // retain the selection until the next OS clipboard write. Input tools
        // and failed clipboard setup never leave descendants behind.
        if result.is_err() || !retain_clipboard_owner {
            #[cfg(unix)]
            if let Some(pid) = pid {
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGKILL);
                }
            }
            let _ = child.start_kill();
        }
        child
            .wait()
            .await
            .map_err(|error| format!("Could not drain {label}: {error}"))?;
        result
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn dotool_literal_text_cannot_inject_commands_at_line_boundaries() {
        assert_eq!(dotool_text("draft\nkey ctrl+a\r\nclick left\t😀"),
            "type draft\nkey enter\ntype key ctrl+a\nkey enter\ntype click left\nkey tab\ntype 😀\n");
        assert_eq!(dotool_text("\n\n"), "key enter\nkey enter\n");
    }
    #[test]
    fn dotool_long_unicode_text_stays_within_the_protocol_scanner_limit() {
        let text = "😀 résumé ".repeat(10_000);
        let commands = dotool_text(&text);
        let mut restored = String::new();
        for line in commands.lines() {
            assert!(line.len() <= 16_005);
            restored.push_str(line.strip_prefix("type ").unwrap());
        }
        assert_eq!(restored, text);
    }
    #[test]
    fn handles_stdin_and_rejects_nonzero_exit_without_shell_interpolation() {
        let mut ok = Command::new("/bin/sh");
        ok.args(["-c", "test \"$(cat)\" = 'literal $value'"]);
        run(ok, Some("literal $value"), &Cancellation::default(), false).unwrap();
        let mut fail = Command::new("/bin/sh");
        fail.args(["-c", "exit 7"]);
        assert!(run(fail, None, &Cancellation::default(), false)
            .unwrap_err()
            .contains('7'));
    }
    #[test]
    fn queued_cancel_does_not_start_a_tool() {
        let cancelled = Cancellation::default();
        cancelled.cancel();
        assert!(
            run(Command::new("/definitely/missing"), None, &cancelled, false)
                .unwrap_err()
                .contains("cancelled")
        );
    }
    #[test]
    fn active_cancellation_drains_the_child_and_its_late_writer() {
        let temp = tempfile::tempdir().unwrap();
        let late = temp.path().join("late");
        let ready = temp.path().join("ready");
        let mut command = Command::new("/bin/sh");
        // Paths are separate argv values, never interpolated into shell code.
        command
            .args([
                "-c",
                "(sleep 0.25; echo late > \"$1\") & touch \"$2\"; wait",
                "input-tool-test",
            ])
            .arg(&late)
            .arg(&ready);
        let token = std::sync::Arc::new(Cancellation::default());
        let child = {
            let token = token.clone();
            std::thread::spawn(move || run(command, None, &token, false))
        };
        let start = std::time::Instant::now();
        while !ready.exists() {
            assert!(start.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(1));
        }
        token.cancel();
        assert!(child.join().unwrap().is_err());
        std::thread::sleep(Duration::from_millis(300));
        assert!(!late.exists());
    }
}
