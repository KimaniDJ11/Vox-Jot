"""Observe exit without reaping a POSIX group leader or probing per chunk."""
import os
from pathlib import Path
import select
from subprocess import Popen as ChildProcess
import sys
import threading


class Liveness:
    def __init__(self, process):
        self.exited = threading.Event()
        self.error = None
        self.events = None
        if sys.platform == 'darwin':
            self.events = select.kqueue()
            try:
                event=select.kevent(process.pid,filter=select.KQ_FILTER_PROC,flags=select.KQ_EV_ADD|select.KQ_EV_ONESHOT,fflags=select.KQ_NOTE_EXIT)
                self.events.control([event],0,0)
            except BaseException:
                self.events.close()
                raise
        self.thread = threading.Thread(target=self._observe,args=(process,),name='speech-worker-exit',daemon=True)
        try:
            self.thread.start()
        except BaseException:
            if self.events is not None:
                self.events.close()
            raise

    def _observe(self, process):
        try:
            if self.events is not None:
                try:
                    self.events.control([],1,None)
                finally:
                    self.events.close()
            elif os.name == 'nt':
                # Windows Popen waits by its retained process handle. There is
                # no PID/group kill based on this observation.
                process.wait()
            else:
                # procfs is kernel metadata, background only. Do not waitpid:
                # the unreaped leader prevents group identity reuse at kill.
                status=Path(f'/proc/{process.pid}/stat')
                while True:
                    raw=status.read_text()
                    if raw[raw.rfind(')')+2:][:1] in ('Z','X'):
                        break
                    self.exited.wait(0.05)
        except ProcessLookupError:
            pass
        except FileNotFoundError:
            pass
        except BaseException as error:
            self.error=error
        finally:
            self.exited.set()

    def running(self):
        return not self.exited.is_set()

    def finish(self):
        self.thread.join(timeout=2)
        if self.thread.is_alive():
            raise RuntimeError('The Speech worker exit observer did not drain.')
