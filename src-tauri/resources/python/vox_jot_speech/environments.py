"""Cold, atomic provider environments with stable paths and process-held leases.

Virtual environments are never relocated. A small atomic pointer activates a
validated generation. Setup and engine children inherit its file claim, so a
dead HTTP waiter or coordinator cannot make a still-running environment garbage.
"""
from contextlib import contextmanager
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
from uuid import UUID, uuid4


def python_path(root: Path) -> Path:
    return root / ("Scripts/python.exe" if os.name == "nt" else "bin/python")


def _directory(path: Path) -> None:
    path.mkdir(parents=True, exist_ok=True)
    info = path.lstat()
    if not stat.S_ISDIR(info.st_mode) or getattr(info, "st_file_attributes", 0) & 0x400:
        raise RuntimeError("A Speech environment directory is not a regular directory.")


def _read(path: Path):
    try:
        info = path.lstat()
    except FileNotFoundError:
        return None
    if not stat.S_ISREG(info.st_mode) or info.st_size > 65536 or getattr(info, "st_file_attributes", 0) & 0x400:
        raise RuntimeError("Invalid Speech environment receipt.")
    return json.loads(path.read_text())


def _atomic(path: Path, value: dict) -> None:
    temporary = path.with_name(f".{path.name}-{uuid4()}.pending")
    try:
        with temporary.open("x", encoding="utf-8") as stream:
            json.dump(value, stream, sort_keys=True, separators=(",", ":"))
            stream.flush()
            os.fsync(stream.fileno())
        os.replace(temporary, path)
        if os.name != "nt":
            directory = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
            try:
                os.fsync(directory)
            finally:
                os.close(directory)
    finally:
        temporary.unlink(missing_ok=True)


class Claim:
    """Nonblocking OS claim, inherited only by the exact owned child."""
    def __init__(self, handle, windows=False):
        self.handle, self.windows = handle, windows

    @classmethod
    def try_open(cls, path: Path, *, exclusive=False):
        if os.name == "nt":
            import ctypes
            from ctypes import wintypes as w
            kernel = ctypes.WinDLL("kernel32", use_last_error=True)
            kernel.CreateFileW.argtypes = [w.LPCWSTR, w.DWORD, w.DWORD, ctypes.c_void_p, w.DWORD, w.DWORD, w.HANDLE]
            kernel.CreateFileW.restype = w.HANDLE
            # Sharing stays in effect in an inherited handle's process too.
            handle = kernel.CreateFileW(str(path), 0xC0000000, 0 if exclusive else 3, None, 4, 0x00200000, None)
            if handle == w.HANDLE(-1).value:
                error = ctypes.get_last_error()
                if error in (32, 33):
                    return None
                raise ctypes.WinError(error)
            claim = cls(handle, True)
            try:
                info = path.lstat()
                if not stat.S_ISREG(info.st_mode) or getattr(info, "st_file_attributes", 0) & 0x400:
                    raise RuntimeError("Invalid Speech environment claim.")
            except BaseException:
                claim.close()
                raise
            return claim
        import fcntl
        fd = os.open(path, os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
        try:
            if not stat.S_ISREG(os.fstat(fd).st_mode):
                raise RuntimeError("Invalid Speech environment claim.")
            try:
                fcntl.flock(fd, (fcntl.LOCK_EX if exclusive else fcntl.LOCK_SH) | fcntl.LOCK_NB)
            except BlockingIOError:
                os.close(fd)
                return None
            return cls(fd)
        except BaseException:
            os.close(fd)
            raise

    def close(self):
        if self.handle is None:
            return
        handle, self.handle = self.handle, None
        if self.windows:
            import ctypes
            from ctypes import wintypes as w
            kernel = ctypes.WinDLL("kernel32", use_last_error=True)
            kernel.CloseHandle.argtypes = [w.HANDLE]
            kernel.CloseHandle.restype = w.BOOL
            if not kernel.CloseHandle(handle):
                raise ctypes.WinError(ctypes.get_last_error())
        else:
            os.close(handle)

    def spawn(self, command, **kwargs):
        if self.handle is None:
            raise RuntimeError("The Speech environment lease is closed.")
        if not self.windows:
            return subprocess.Popen(command, pass_fds=(self.handle,), **kwargs)
        import ctypes
        from ctypes import wintypes as w
        kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel.GetCurrentProcess.restype = w.HANDLE
        kernel.DuplicateHandle.argtypes = [w.HANDLE, w.HANDLE, w.HANDLE, ctypes.POINTER(w.HANDLE), w.DWORD, w.BOOL, w.DWORD]
        kernel.DuplicateHandle.restype = w.BOOL
        kernel.CloseHandle.argtypes = [w.HANDLE]
        parent, child_handle = kernel.GetCurrentProcess(), w.HANDLE()
        if not kernel.DuplicateHandle(parent, self.handle, parent, ctypes.byref(child_handle), 0, True, 2):
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            startup = subprocess.STARTUPINFO()
            startup.lpAttributeList = {"handle_list": [child_handle.value]}
            return subprocess.Popen(command, close_fds=True, startupinfo=startup, **kwargs)
        finally:
            kernel.CloseHandle(child_handle)


@dataclass
class EnvironmentLease:
    python: Path
    root: Path
    fingerprint: str
    claim: Claim

    def close(self):
        self.claim.close()

    def spawn(self, command, **kwargs):
        return self.claim.spawn(command, **kwargs)


class Environments:
    def __init__(self, root: Path):
        self.root = root
        self._invalid = set()
        self._undrained = []

    def invalidate(self, lease: EnvironmentLease):
        # Error handling records only memory. Rebuild/persistence is cold retry,
        # never an extra lock, file write or wait on a synthesis response.
        self._invalid.add(lease.root)

    def retain_undrained(self, lease: EnvironmentLease):
        self._undrained.append(lease)

    @staticmethod
    def _identity(entry):
        if not isinstance(entry, dict) or set(entry) != {"generation", "fingerprint"}:
            raise ValueError("Invalid Speech environment pointer.")
        if str(UUID(entry["generation"])) != entry["generation"] or UUID(entry["generation"]).version != 4 or not isinstance(entry["fingerprint"], str) or len(entry["fingerprint"]) != 64 or any(c not in "0123456789abcdef" for c in entry["fingerprint"]):
            raise ValueError("Invalid Speech environment identity.")
        return entry

    def _entries(self, slot, generations):
        try:
            pointer = _read(slot / "active.json")
            if pointer is None:
                raise ValueError("No activation pointer")
            if not isinstance(pointer, dict) or set(pointer) != {"schema_version", "current", "previous"} or pointer["schema_version"] != 1:
                raise ValueError("Invalid activation pointer")
            entries = [self._identity(pointer["current"])] + ([self._identity(pointer["previous"])] if pointer["previous"] is not None else [])
            return entries, pointer["current"]
        except (ValueError, TypeError, KeyError):
            # An interrupted atomic write leaves the old pointer intact. If
            # metadata was independently damaged, recover only self-consistent
            # completed receipts; never adopt a half-installed directory.
            return self._completed(generations)[:2], None

    def _completed(self, generations):
        candidates = []
        for root in generations.iterdir():
            try:
                if str(UUID(root.name)) != root.name or UUID(root.name).version != 4:
                    continue
                _directory(root)
                receipt = _read(root / "receipt.json")
                entry = self._identity({k: receipt[k] for k in ("generation", "fingerprint")})
                digest = hashlib.sha256(json.dumps(receipt["descriptor"], sort_keys=True, separators=(",", ":")).encode()).hexdigest()
                if root.name == entry["generation"] and receipt["schema_version"] == 1 and digest == entry["fingerprint"]:
                    candidates.append((root.stat().st_mtime_ns, entry))
            except (OSError, RuntimeError, ValueError, TypeError, KeyError):
                continue
        candidates.sort(key=lambda item: item[0], reverse=True)
        return [entry for _, entry in candidates]

    def _prior(self, entries, generations, exclude):
        for entry in entries:
            root = generations / entry["generation"]
            if entry["generation"] == exclude or root in self._invalid:
                continue
            try:
                _directory(root)
                receipt = _read(root / "receipt.json")
                digest = hashlib.sha256(json.dumps(receipt["descriptor"], sort_keys=True, separators=(",", ":")).encode()).hexdigest()
                if receipt["schema_version"] == 1 and receipt["generation"] == entry["generation"] and digest == entry["fingerprint"] == receipt["fingerprint"] and python_path(root).is_file():
                    return entry
            except (OSError, RuntimeError, ValueError, TypeError, KeyError):
                continue
        return None

    @contextmanager
    def _locked(self, path, operation):
        claim = None
        while claim is None:
            operation.check()
            claim = Claim.try_open(path, exclusive=True)
            if claim is None:
                operation.cancelled.wait(0.05)
        try:
            operation.check()
            yield
        finally:
            claim.close()

    def prepare(self, plan, operation, build):
        operation.check()
        self.root = self.root.resolve()
        descriptor = json.loads(json.dumps(plan.descriptor, sort_keys=True, separators=(",", ":")))
        for name in (plan.provider_id, plan.model_id):
            if not name or any(c in name for c in "/\\:") or name in (".", ".."):
                raise ValueError("Invalid canonical Speech environment identity.")
        slot = self.root / plan.provider_id / plan.model_id
        for path in (self.root, slot.parent, slot, slot / "generations"):
            _directory(path)
        generations = slot / "generations"
        fingerprint = hashlib.sha256(json.dumps(descriptor, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
        with self._locked(slot / "slot.lock", operation):
            entries, active = self._entries(slot, generations)
            # A validated generation whose activation failed is reusable. Do
            # not reinstall large packages just to retry an atomic pointer.
            def candidates():
                yield from entries
                for candidate in self._completed(generations):
                    if candidate not in entries and candidate["fingerprint"] == fingerprint:
                        entries.append(candidate)
                        yield candidate
            for entry in candidates():
                root = generations / entry["generation"]
                if entry["fingerprint"] != fingerprint or root in self._invalid:
                    continue
                _directory(root)
                try:
                    receipt = _read(root / "receipt.json")
                except ValueError:
                    receipt = None
                if receipt != {"schema_version": 1, "generation": entry["generation"], "fingerprint": fingerprint, "descriptor": descriptor} or not python_path(root).is_file():
                    continue
                claim = Claim.try_open(root / "lease.lock")
                if claim is None:
                    raise RuntimeError("The prepared Speech environment is being retired. Retry preparation.")
                lease = EnvironmentLease(python_path(root), root, fingerprint, claim)
                try:
                    operation.check()
                    if active != entry:
                        previous = self._prior(entries, generations, entry["generation"])
                        _atomic(slot / "active.json", {"schema_version": 1, "current": entry, "previous": previous})
                        keep = {entry["generation"]} | ({previous["generation"]} if previous else set())
                    else:
                        keep = {e["generation"] for e in entries[:2]}
                    self._collect(generations, keep)
                    operation.check()
                    return lease
                except BaseException:
                    lease.close()
                    raise
            generation = str(uuid4())
            root = generations / generation
            root.mkdir()
            claim = Claim.try_open(root / "lease.lock")
            assert claim is not None
            lease = EnvironmentLease(python_path(root), root, fingerprint, claim)
            published = False
            try:
                # The exact preparation owns this claim until every setup child
                # drains; the inherited child handle survives coordinator death.
                operation.environment = lease
                build(lease.python)
                operation.check()
                if not lease.python.is_file():
                    raise RuntimeError("Speech environment setup did not create its interpreter.")
                entry = {"generation": generation, "fingerprint": fingerprint}
                _directory(root)
                _atomic(root / "receipt.json", {"schema_version": 1, **entry, "descriptor": descriptor})
                operation.check()
                # A rename may succeed even if its following durability flush
                # fails. Once activation starts, retain this validated receipt
                # and let cold retry resolve the pointer; never delete beneath it.
                published = True
                previous = self._prior(entries, generations, generation)
                _atomic(slot / "active.json", {"schema_version": 1, "current": entry, "previous": previous})
                self._collect(generations, {generation} | ({previous["generation"]} if previous else set()))
                operation.check()
                return lease
            except BaseException:
                if operation.has_children() or operation.poisoned:
                    self._undrained.append(lease)
                else:
                    lease.close()
                    if not published:
                        # Failed/cancelled setup may remove only its own fresh
                        # generation, never a usable predecessor or pointer.
                        self._collect(generations, {p.name for p in generations.iterdir() if p != root})
                raise
            finally:
                operation.environment = None

    def _collect(self, generations, keep):
        # Only cold preparation holds this slot lock. Retain the current and
        # one rollback generation plus every actually leased process generation.
        for root in generations.iterdir():
            if root.name in keep:
                continue
            try:
                if str(UUID(root.name)) != root.name or UUID(root.name).version != 4:
                    continue
            except ValueError:
                continue
            info = root.lstat()
            if not stat.S_ISDIR(info.st_mode) or getattr(info, "st_file_attributes", 0) & 0x400:
                continue
            claim = Claim.try_open(root / "lease.lock", exclusive=True)
            if claim is None:
                continue
            try:
                for child in root.iterdir():
                    if child.name == "lease.lock":
                        continue
                    if child.is_dir() and not child.is_symlink():
                        shutil.rmtree(child)
                    else:
                        child.unlink()
            finally:
                claim.close()
            (root / "lease.lock").unlink()
            root.rmdir()
            self._invalid.discard(root)
