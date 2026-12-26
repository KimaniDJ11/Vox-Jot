"""Owned cold preparation and dependency children; never entered per warm chunk."""
from __future__ import annotations

from contextlib import contextmanager
import json
import os
from pathlib import Path
import queue
import signal
import subprocess
import threading
import time

from .process_tree import tree_drained


class PreparationCancelled(RuntimeError):
    def __init__(self):
        super().__init__("Speech model preparation was cancelled.")


class Preparation:
    def __init__(self):
        self.cancelled = threading.Event()
        self.done = threading.Event()
        self._children = set()
        self._lock = threading.Lock()
        self.poisoned = False
        self.environment = None

    def check(self):
        if self.cancelled.is_set():
            raise PreparationCancelled()

    def acquire(self, lock):
        # Cold, already-blocked setup only. No watcher or polling on a cached
        # model/root, recording, inference, paste or overlay path.
        while True:
            self.check()
            if lock.acquire(timeout=0.05):
                try:
                    self.check()
                except BaseException:
                    lock.release()
                    raise
                return

    @contextmanager
    def locked(self, lock):
        self.acquire(lock)
        try:
            yield
        finally:
            lock.release()

    def has_children(self):
        # Only the executing owner mutates this set. Cancellation signals an
        # event; checking a warm job adds no lock or completion notification.
        return bool(self._children)

    def retain_child(self, child):
        with self._lock:
            self._children.add(child)

    def child_drained(self, child):
        with self._lock:
            self._children.remove(child)

    def run(self, command, *, env, quiet=False, timeout=600, check=True):
        self.check()
        envelope = json.dumps({"command": [str(arg) for arg in command], "quiet": quiet}).encode() + b"\n"
        if len(command) < 3 or command[1] not in ("-m", "-c") or len(envelope) > 65536:
            raise ValueError("Invalid or oversized Speech setup command.")
        spawn = self.environment.spawn if self.environment is not None else subprocess.Popen
        child = spawn(
            [str(command[0]), "-m", "vox_jot_speech.setup_child"],
            cwd=Path(__file__).resolve().parent.parent,
            env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=None,
            start_new_session=os.name != "nt",
            creationflags=subprocess.CREATE_NEW_PROCESS_GROUP if os.name == "nt" else 0,
        )
        self.retain_child(child)
        responses, write_errors = queue.Queue(maxsize=1), queue.Queue(maxsize=1)

        def read_result():
            try:
                responses.put(child.stdout.readline(4097))
            except BaseException as error:
                responses.put(error)

        def send_command():
            try:
                child.stdin.write(envelope)
                child.stdin.flush()
            except BaseException as error:
                write_errors.put(error)

        reader = threading.Thread(target=read_result, daemon=True)
        writer = threading.Thread(target=send_command, daemon=True)
        deadline = time.monotonic() + timeout
        try:
            # Pipe I/O cannot strand the cancelling owner, even if a child
            # fails before reading its command or announcing its result.
            reader.start()
            writer.start()
            while True:
                self.check()
                if not write_errors.empty():
                    raise RuntimeError("Speech setup command pipe failed.") from write_errors.get_nowait()
                if time.monotonic() >= deadline:
                    raise TimeoutError("Speech dependency setup timed out. Retry preparation.")
                try:
                    response = responses.get(timeout=min(0.05, max(0.001, deadline - time.monotonic())))
                    break
                except queue.Empty:
                    continue
            if isinstance(response, BaseException):
                raise RuntimeError("Speech setup result pipe failed.") from response
            if not response.endswith(b"\n") or len(response) > 4096:
                raise RuntimeError("Speech setup ended without a bounded result.")
            result = json.loads(response)
            if not isinstance(result, dict) or set(result) != {"exit_code"} or type(result["exit_code"]) is not int:
                raise RuntimeError("Invalid Speech setup result.")
            self.check()
            if check and result["exit_code"] != 0:
                raise subprocess.CalledProcessError(result["exit_code"], command)
            return result["exit_code"]
        finally:
            try:
                # Kill the owned tree before touching potentially blocked pipe
                # writers. The group leader remains unreaped, preventing PID reuse.
                if os.name == "nt":
                    child.kill()  # closes the watchdog's kill-on-close job.
                else:
                    try:
                        os.killpg(child.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                    except PermissionError:
                        # Darwin may report EPERM for a dying leader. Its exact
                        # child handle and group must still prove drain below.
                        child.wait(timeout=5)
                child.wait(timeout=5)
                for thread in (writer, reader):
                    if thread.ident is not None:
                        thread.join(timeout=1)
                    if thread.is_alive():
                        raise RuntimeError("A Speech setup pipe did not drain. Preparation remains reserved.")
                try:
                    child.stdin.close()
                except BrokenPipeError:
                    # The exact child is already reaped and both I/O owners have
                    # joined. A buffered close cannot turn a drained peer into an
                    # unreaped-child reservation.
                    pass
                child.stdout.close()
                if os.name != "nt":
                    deadline = time.monotonic() + 5
                    while True:
                        try:
                            os.killpg(child.pid, 0)
                        except ProcessLookupError:
                            break
                        if time.monotonic() >= deadline:
                            raise RuntimeError("The dependency process group has not drained. Its ownership is retained.")
                        time.sleep(0.005)
                tree_drained(child.pid)
                self.child_drained(child)
            except BaseException:
                self.poisoned = True
                raise

    def finish(self):
        with self._lock:
            if self._children:
                self.poisoned = True
                raise RuntimeError("Speech setup children have not drained. Preparation remains reserved.")
        self.done.set()


class Preparations:
    """One bounded owner with per-model cancellation watermarks for late RPCs."""
    def __init__(self):
        self._lock = threading.Lock()
        self._closed = False
        self._latest = {}
        self._active = {}

    @contextmanager
    def begin(self, key, revision=None):
        operation = Preparation()
        with self._lock:
            if self._closed:
                raise RuntimeError("The Speech worker host has stopped.")
            if len(self._active) >= 64:
                raise RuntimeError("Speech preparation is busy. Retry after current setup drains.")
            if any(operation.poisoned and identity[0].split(":")[0] == key.split(":")[0] for operation, identity in self._active.items()):
                raise RuntimeError("A prior dependency process has not drained. Restart Speech before retrying this provider.")
            if revision is not None:
                if type(revision) is not int or not 1 <= revision <= 2**53 - 1 or revision <= self._latest.get(key, 0):
                    raise RuntimeError("This Speech preparation is stale or already cancelled.")
                self._latest[key] = revision
            self._active[operation] = (key, revision)
        try:
            yield operation
        finally:
            operation.finish()
            with self._lock:
                self._active.pop(operation)

    def provider_blocked(self, provider):
        with self._lock:
            return any(op.poisoned and identity[0].split(":")[0] == provider for op, identity in self._active.items())

    def cancel_now(self, key, revision):
        if type(revision) is not int or not 1 <= revision <= 2**53 - 1:
            raise ValueError("Invalid preparation revision.")
        with self._lock:
            self._latest[key] = max(revision, self._latest.get(key, 0))
            active = [operation for operation, identity in self._active.items() if identity == (key, revision)]
            for operation in active:
                operation.cancelled.set()
        return active

    def cancel(self, key, revision, timeout=12):
        active = self.cancel_now(key, revision)
        deadline = time.monotonic() + timeout
        for operation in active:
            if not operation.done.wait(max(0, deadline - time.monotonic())):
                raise RuntimeError("The cancelled Speech preparation has not drained. Its ownership is retained.")

    def stop(self):
        with self._lock:
            self._closed = True
            active = list(self._active)
            for operation in active:
                operation.cancelled.set()
        # Setup threads observe this without taking the host/model lock. The
        # actual owner, not this shutdown caller, publishes each drained result.

    def drain(self, timeout=12):
        with self._lock:
            active = list(self._active)
        deadline = time.monotonic() + timeout
        for operation in active:
            if not operation.done.wait(max(0, deadline - time.monotonic())):
                raise RuntimeError("Speech setup did not drain during shutdown. Its ownership is retained.")

