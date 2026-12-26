"""Private app-owned process trees, established before provider code runs."""
import os
import signal
import json
import sys

def _windows_tree():
    import ctypes
    from ctypes import wintypes as w

    size_t = ctypes.c_size_t

    class BasicLimits(ctypes.Structure):
        _fields_ = [("process_time", ctypes.c_int64), ("job_time", ctypes.c_int64),
                    ("flags", w.DWORD), ("min_working_set", size_t), ("max_working_set", size_t),
                    ("active_limit", w.DWORD), ("affinity", size_t), ("priority", w.DWORD), ("scheduling", w.DWORD)]

    class IoCounters(ctypes.Structure):
        _fields_ = [(name, ctypes.c_uint64) for name in ("read_ops", "write_ops", "other_ops", "read_bytes", "write_bytes", "other_bytes")]

    class ExtendedLimits(ctypes.Structure):
        _fields_ = [("basic", BasicLimits), ("io", IoCounters), ("process_memory", size_t),
                    ("job_memory", size_t), ("peak_process_memory", size_t), ("peak_job_memory", size_t)]

    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.CreateJobObjectW.argtypes = [ctypes.c_void_p, w.LPCWSTR]
    kernel.CreateJobObjectW.restype = w.HANDLE
    kernel.SetInformationJobObject.argtypes = [w.HANDLE, ctypes.c_int, ctypes.c_void_p, w.DWORD]
    kernel.SetInformationJobObject.restype = w.BOOL
    kernel.AssignProcessToJobObject.argtypes = [w.HANDLE, w.HANDLE]
    kernel.AssignProcessToJobObject.restype = w.BOOL
    kernel.GetCurrentProcess.restype = w.HANDLE
    kernel.CloseHandle.argtypes = [w.HANDLE]
    kernel.CloseHandle.restype = w.BOOL
    job = kernel.CreateJobObjectW(None, None)
    if not job:
        raise ctypes.WinError(ctypes.get_last_error())
    limits = ExtendedLimits()
    limits.basic.flags = 0x2000  # JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE; no breakaway.
    if not kernel.SetInformationJobObject(job, 9, ctypes.byref(limits), ctypes.sizeof(limits)):
        error = ctypes.WinError(ctypes.get_last_error())
        kernel.CloseHandle(job)
        raise error
    if not kernel.AssignProcessToJobObject(job, kernel.GetCurrentProcess()):
        error = ctypes.WinError(ctypes.get_last_error())
        kernel.CloseHandle(job)
        raise error

    def close():
        # This process is a member too. Closing the only, non-inherited handle
        # terminates the watchdog and all its descendants together.
        if not kernel.CloseHandle(job):
            raise ctypes.WinError(ctypes.get_last_error())

    return close



def announce_tree(stream, event, pid):
    stream.write("\nvox-jot-owned-tree:" + json.dumps({"event": event, "pid": pid}) + "\n")
    stream.flush()


def tree_drained(pid):
    # The coordinator calls this only after group absence/reap, never on health.
    announce_tree(sys.stderr, "drained", pid)


def own_tree():
    announce_tree(sys.stderr, "started", os.getpid())
    if os.name == "nt":
        return _windows_tree()
    if os.getpgrp() != os.getpid():
        raise RuntimeError("An owned Speech child requires its own process session.")
    return lambda: os.killpg(os.getpgrp(), signal.SIGKILL)
