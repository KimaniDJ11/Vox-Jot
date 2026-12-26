"""Own an engine tree without changing its streaming stdin/stdout protocol."""
import os
from pathlib import Path
import runpy
import select
import sys
import threading

from .process_tree import own_tree


def parent_ended(parent_fd):
    if sys.platform == "darwin":
        # Darwin poll can miss HUP when another reader drains a pipe that was
        # readable at registration. kqueue reports EOF independently. LOWAT
        # suppresses ordinary request wakeups; it is not a payload/frame limit.
        events = select.kqueue()
        try:
            event = select.kevent(parent_fd, filter=select.KQ_FILTER_READ,
                                  flags=select.KQ_EV_ADD | select.KQ_EV_CLEAR,
                                  fflags=select.KQ_NOTE_LOWAT, data=2**30)
            events.control([event], 0, 0)
            while True:
                if any(event.flags & select.KQ_EV_EOF for event in events.control([], 1, None)):
                    return
        finally:
            events.close()
    if os.name != "nt":
        events = select.poll()
        # Watch only closure/error. Do not read, buffer or forward requests;
        # a successful chunk uses the original direct stdin path.
        events.register(parent_fd, select.POLLHUP | select.POLLERR | select.POLLNVAL)
        events.poll()
        return
    import ctypes
    import msvcrt
    from ctypes import wintypes as w
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.PeekNamedPipe.argtypes = [w.HANDLE, ctypes.c_void_p, w.DWORD, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p]
    kernel.PeekNamedPipe.restype = w.BOOL
    handle = w.HANDLE(msvcrt.get_osfhandle(parent_fd))
    wait = threading.Event()
    while kernel.PeekNamedPipe(handle, None, 0, None, None, None):
        wait.wait(0.05)


def supervise(run, log_path):
    close_tree = own_tree()
    # Private, non-inherited descriptors survive provider log/stdin redirects.
    keepalive = os.fdopen(os.dup(sys.stderr.fileno()), "wb")
    parent_fd = os.dup(sys.stdin.fileno())
    with Path(log_path).open("a", encoding="utf-8") as log:
        os.dup2(log.fileno(), sys.stderr.fileno())
    def watch_parent():
        try:
            parent_ended(parent_fd)
        finally:
            close_tree()
    try:
        threading.Thread(target=watch_parent, name="speech-worker-parent", daemon=True).start()
        run()
    finally:
        close_tree()
        os.close(parent_fd)
        keepalive.close()


def main():
    log_path, *arguments = sys.argv[1:]
    sys.argv = ["vox_jot_speech.engine_worker", *arguments]
    supervise(lambda: runpy.run_module("vox_jot_speech.engine_worker", run_name="__main__"), log_path)


if __name__ == "__main__":
    main()
