#!/usr/bin/env python3
"""Run the real clipboard protocol against a private Xvfb, never the desktop.

Requires Xvfb and xclip (test tools only). On macOS XQuartz supplies Xvfb;
--xclip may point to an independently built, unmodified upstream xclip binary.
No installed Vox Jot application is launched or rebuilt.
"""
import argparse
import gzip
import json
import os
from pathlib import Path
import select
import secrets
import struct
import tempfile
import shutil
import signal
import subprocess


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--xvfb", default=shutil.which("Xvfb") or "/opt/X11/bin/Xvfb")
    parser.add_argument("--xclip", default=shutil.which("xclip"))
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--timeout", type=int, default=120)
    args = parser.parse_args()
    if not args.xclip or not Path(args.xclip).is_file() or not Path(args.xvfb).is_file():
        parser.error("Xvfb and xclip are required; provide --xvfb and --xclip paths.")
    root = Path(__file__).resolve().parent.parent
    args.output.mkdir(parents=True, exist_ok=True)
    temporary = tempfile.TemporaryDirectory(prefix="vox-jot-x11-test-")
    cookie = secrets.token_bytes(16)
    def authority(path, display):
        def field(value): return struct.pack(">H", len(value)) + value
        # FamilyWild is safe here because each private server has a fresh cookie.
        data = struct.pack(">H", 65535) + field(b"") + field(display.encode()) + field(b"MIT-MAGIC-COOKIE-1") + field(cookie)
        descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(descriptor, "wb") as output:
            output.write(data)
    server_auth = Path(temporary.name) / "server.auth"
    client_auth = Path(temporary.name) / "client.auth"
    authority(server_auth, "0")
    read_fd, write_fd = os.pipe()
    server = runner = None
    try:
        with (args.output / "xvfb.log").open("wb") as log:
            server = subprocess.Popen(
                [args.xvfb, "-displayfd", str(write_fd), "-screen", "0", "1024x768x24",
                 "-nolisten", "local", "-nolisten", "unix", "-listen", "tcp",
                 "-auth", str(server_auth), "-noreset"],
                pass_fds=(write_fd,), stdout=log, stderr=log,
            )
            os.close(write_fd)
            write_fd = None
            if not select.select([read_fd], [], [], 15)[0]:
                raise RuntimeError("Xvfb readiness timeout; inspect xvfb.log")
            number = os.read(read_fd, 64).decode().strip()
            if not number.isdigit():
                raise RuntimeError("Xvfb did not report a display; inspect xvfb.log")
            # Authenticated loopback avoids XQuartz's root-only global Unix
            # socket directory. Never start or reuse the user's XQuartz desktop.
            display = "127.0.0.1:" + number
            authority(client_auth, number)
            env = dict(os.environ, DISPLAY=display, XAUTHORITY=str(client_auth), VOX_JOT_X11_TEST_DISPLAY=display,
                       VOX_JOT_XCLIP=str(Path(args.xclip).resolve()))
            command = ["cargo", "test", "--manifest-path", "src-tauri/Cargo.toml", "--lib",
                       "--no-default-features", "--features", "ci-mock-transcription",
                       "native_x11_", "--", "--ignored", "--test-threads=1", "--nocapture"]
            (args.output / "isolated-display.json").write_text(json.dumps({
                "display": display, "xvfb_pid": server.pid, "xclip": env["VOX_JOT_XCLIP"],
                "command": command, "user_clipboard_touched": False,
            }, indent=2) + "\n")
            with (args.output / "x11-native-tests.log").open("wb") as tests:
                runner = subprocess.Popen(command, env=env, cwd=root, stdout=tests,
                                          stderr=subprocess.STDOUT, start_new_session=True)
                try:
                    result = runner.wait(timeout=args.timeout)
                except subprocess.TimeoutExpired:
                    os.killpg(runner.pid, signal.SIGKILL)
                    runner.wait()
                    raise RuntimeError("X11 behavioral tests timed out; required tests remain incomplete")
            print(f"Isolated X11 behavioral tests exited {result}: {args.output / 'x11-native-tests.log'}")
            return result
    finally:
        if runner and runner.poll() is None:
            os.killpg(runner.pid, signal.SIGTERM)
            try:
                runner.wait(timeout=2)
            except subprocess.TimeoutExpired:
                os.killpg(runner.pid, signal.SIGKILL)
                runner.wait()
        if server:
            server.terminate()
            try:
                server.wait(timeout=5)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait()
        os.close(read_fd)
        if write_fd is not None:
            os.close(write_fd)
        temporary.cleanup()
        # Preserve diagnostics without leaving multi-megabyte repeated XQuartz
        # socket errors in routine output when a server cannot start.
        log_path = args.output / "xvfb.log"
        if log_path.exists() and log_path.stat().st_size > 1024 * 1024:
            with log_path.open("rb") as source, gzip.open(str(log_path) + ".gz", "wb") as dest:
                shutil.copyfileobj(source, dest)
            log_path.write_text("Large Xvfb diagnostics preserved in xvfb.log.gz\n")


if __name__ == "__main__":
    raise SystemExit(main())
