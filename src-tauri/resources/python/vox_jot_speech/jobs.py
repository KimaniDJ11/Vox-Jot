"""Owned prepared jobs. API-loop admission; actual executor futures prove drain."""
from concurrent.futures import ThreadPoolExecutor, TimeoutError as FutureTimeout
from contextvars import copy_context
from dataclasses import dataclass, field
import asyncio
import time

from .binding import ModelBinding
from .preparation import Preparation, PreparationCancelled


@dataclass
class Job:
    binding: ModelBinding
    operation: Preparation = field(default_factory=Preparation)
    future: object = None
    closing: bool = False
    running: bool = False
    worker: object = None
    failed: bool = False
    uncertain: bool = False


class Jobs:
    def __init__(self):
        self._jobs = {}
        self._retired = []
        self._closed = False
        # Threads do blocking provider I/O, not tensor execution. Admission is
        # bounded before submission and independent of catalog/setup executors.
        self._executor = ThreadPoolExecutor(max_workers=32, thread_name_prefix="speech-job")

    @staticmethod
    def _revision(revision):
        if type(revision) is not int or not 1 <= revision <= 2**53 - 1:
            raise ValueError("Invalid Speech job revision.")

    def _is_retired(self, revision):
        return any(first <= revision <= last for first, last in self._retired)

    def _retire(self, revision):
        self._revision(revision)
        merged = []
        for first, last in sorted([*self._retired, (revision, revision)]):
            if merged and first <= merged[-1][1] + 1:
                merged[-1] = (merged[-1][0], max(last, merged[-1][1]))
            else:
                merged.append((first, last))
        if len(merged) > 128:
            raise RuntimeError("Speech job retirement is full. Restart Speech before retrying.")
        self._retired = merged

    def provider_blocked(self, provider):
        return any(job.binding.provider_id == provider and job.operation.poisoned for job in tuple(self._jobs.values()))

    def claimed(self, binding):
        return any(job.binding == binding and (not job.closing or job.running or job.operation.poisoned or job.uncertain) for job in tuple(self._jobs.values()))

    def root_claimed(self, provider, model, root):
        return any(job.binding.provider_id == provider and job.binding.model_id == model and job.binding.model_root == root and (not job.closing or job.running or job.operation.poisoned or job.uncertain) for job in tuple(self._jobs.values()))

    def worker_uncertain(self, worker):
        for job in tuple(self._jobs.values()):
            if job.worker is worker:
                job.uncertain = True

    def worker_drained(self, worker):
        # Called by the process owner only after exact reap and pipe closure.
        for job in tuple(self._jobs.values()):
            if job.worker is worker:
                job.uncertain = False

    def execute(self, revision, binding, work):
        """Called only on the API event loop; one existing executor hop/chunk."""
        self._revision(revision)
        if self._closed or self._is_retired(revision):
            raise RuntimeError("The Speech job is closed or cancelled.")
        job = self._jobs.get(revision)
        if job is None:
            if len(self._jobs) >= 64:
                raise RuntimeError("Speech is busy. Retry after an active job drains.")
            job = self._jobs[revision] = Job(binding)
        if job.binding != binding or job.closing or job.failed or job.operation.poisoned:
            raise RuntimeError("A Speech job cannot change its model generation or reopen.")
        if job.running:
            raise RuntimeError("A Speech job already has an active request.")
        job.operation.check()
        context = copy_context()
        def run():
            try:
                job.operation.check()
                return work(job)
            except BaseException:
                job.failed = True
                raise
            finally:
                try:
                    if job.operation.has_children():
                        job.operation.finish()  # fail closed; no warm-path lock/event.
                finally:
                    job.running = False
        # Keep the concurrent Future, not just its cancellable asyncio wrapper.
        # Cancelling a waiter cannot report a running provider as drained.
        job.running = True
        try:
            job.future = self._executor.submit(context.run, run)
        except BaseException:
            job.running = False
            job.closing = True
            job.operation.cancelled.set()
            raise
        future = job.future
        def completed(done):
            # Keep only graph/drain metadata between chunks, never WAV bytes.
            # The asyncio completion already proves the concurrent result.
            # An abandoned waiter retains that actual Future through cleanup.
            if not done.cancelled() and job.future is future:
                job.future = None
        wrapped = asyncio.wrap_future(future)
        wrapped.add_done_callback(completed)
        return wrapped

    def close_now(self, revision):
        self._retire(revision)  # A close preceding a late request still wins.
        job = self._jobs.get(revision)
        if job is not None:
            job.closing = True
            job.operation.cancelled.set()
            future = job.future
            if future is not None:
                if future.cancel():  # succeeds only if execution never began.
                    job.running = False
        return job

    def drained(self, revision, job, completed=False):
        if job is None:
            return True
        future = job.future
        if job.running or future is not None and not future.done():
            return False
        if job.worker is not None and not job.worker.retired and not job.worker.running():
            job.uncertain = True
        if job.uncertain:
            raise RuntimeError("The Speech worker did not prove job drain. Its ownership is retained.")
        if completed:
            if job.operation.has_children():
                job.operation.finish()  # fail closed; no lock/event on success.
        else:
            job.operation.finish()  # unreaped child => no acknowledgment.
        if self._jobs.get(revision) is job:
            self._jobs.pop(revision)
        return True

    def complete(self, revision):
        # Piggyback proof on the final existing audio response. No extra
        # awaited phase, executor hop, control RPC or hot-path lock.
        job = self._jobs.get(revision)
        if job is None:
            raise PreparationCancelled()
        self._retire(revision)
        job.closing = True
        if not self.drained(revision, job, completed=True):
            raise RuntimeError("The final Speech job request has not drained.")
        return {"x-vox-jot-job-drained": str(revision)}

    def stop(self):
        self._closed = True
        for job in tuple(self._jobs.values()):
            job.closing = True
            job.operation.cancelled.set()
            future = job.future
            if future is not None and future.cancel():
                job.running = False
        self._executor.shutdown(wait=False, cancel_futures=True)

    def drain(self, timeout=12):
        deadline = time.monotonic() + timeout
        for revision, job in tuple(self._jobs.items()):
            future = job.future
            if future is not None:
                try:
                    future.result(timeout=max(0, deadline - time.monotonic()))
                except FutureTimeout:
                    raise RuntimeError("Speech job execution has not drained. Its ownership is retained.")
                except Exception:
                    pass  # failed/cancelled work is drained only once Future.done.
            if not self.drained(revision, job):
                raise RuntimeError("Speech job execution has not drained. Its ownership is retained.")
