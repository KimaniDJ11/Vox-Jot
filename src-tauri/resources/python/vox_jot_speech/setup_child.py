"""Private setup watchdog. Parent EOF, failure and success close the whole tree.

The command is received on the private parent pipe; stdout is a bounded result,
and package-manager output goes to stderr. This watchdog owns a POSIX session or
a Windows kill-on-close job *before* starting any dependency process.
"""
from __future__ import annotations

import json
import os
import runpy
import sys
import threading
import traceback



def main():
    from .process_tree import own_tree
    close_tree = own_tree()
    control = os.fdopen(os.dup(sys.stdout.fileno()), "w", encoding="utf-8")
    parent_input = os.fdopen(os.dup(sys.stdin.fileno()), "rb")
    # Non-inherited and independent of provider code redirecting its logging.
    # Its EOF is part of the native parent's process-tree teardown fence.
    _stderr_lease = os.fdopen(os.dup(sys.stderr.fileno()), "wb")
    # Provider code sees ordinary noninteractive stdin and logging stdout.
    # Only the watchdog retains the non-inherited private control descriptors.
    with open(os.devnull, "rb") as empty:
        os.dup2(empty.fileno(), sys.stdin.fileno())
    os.dup2(sys.stderr.fileno(), sys.stdout.fileno())
    try:
        line = parent_input.readline(65537)
        if not line.endswith(b"\n") or len(line) > 65536:
            raise ValueError("Invalid setup command envelope.")
        envelope = json.loads(line)
        if not isinstance(envelope, dict) or set(envelope) != {"command", "quiet"} or type(envelope["quiet"]) is not bool:
            raise ValueError("Invalid setup command envelope.")
        command = envelope["command"]
        if not isinstance(command, list) or len(command) < 3 or command[1] not in ("-m", "-c") or any(not isinstance(arg, str) or "\0" in arg for arg in command):
            raise ValueError("Invalid setup command arguments.")
        if envelope["quiet"]:
            with open(os.devnull, "wb") as quiet:
                os.dup2(quiet.fileno(), sys.stderr.fileno())
                os.dup2(quiet.fileno(), sys.stdout.fileno())

        def parent_ended():
            # No further payload is accepted. EOF also covers a killed adapter,
            # independently of its event loop or shutdown callbacks.
            parent_input.read(1)
            close_tree()

        threading.Thread(target=parent_ended, daemon=True).start()
        # Run inside the selected environment's one interpreter, retaining the
        # old process count for pip/module/import probes. Descendants inherit
        # this already-owned session/job; no unsupervised setup process exists.
        result = 0
        try:
            if command[1] == "-m":
                sys.argv = command[2:]
                runpy.run_module(command[2], run_name="__main__", alter_sys=True)
            else:
                sys.argv = ["-c", *command[3:]]
                exec(compile(command[2], "<vox-jot-setup>", "exec"), {"__name__": "__main__"})
        except SystemExit as error:
            result = error.code if isinstance(error.code, int) else 0 if error.code is None else 1
        except BaseException:
            traceback.print_exc()
            result = 1
        control.write(json.dumps({"exit_code": result}) + "\n")
        control.flush()
    except BaseException as error:
        control.write(json.dumps({"error": str(error)[:1500]}) + "\n")
        control.flush()
    finally:
        close_tree()


if __name__ == "__main__":
    main()
