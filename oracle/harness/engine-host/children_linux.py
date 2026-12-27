"""Collect processes left behind by the private driver namespace."""

import ctypes
import os
from pathlib import Path
import signal
import time


def adopt_descendants() -> None:
    # Bubblewrap can exit before its PID namespace's init. Keep that
    # child here until reaped, even when the caller is itself PID 1.
    pr_set_child_subreaper = 36
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.prctl(pr_set_child_subreaper, 1, 0, 0, 0) != 0:
        code = ctypes.get_errno()
        raise OSError(code, os.strerror(code))


def reap() -> None:
    deadline = time.monotonic() + 3
    forced = False
    while True:
        try:
            pid, _ = os.waitpid(-1, os.WNOHANG)
        except ChildProcessError:
            if forced:
                raise TimeoutError('driver descendants required SIGKILL') from None
            return
        if pid:
            continue
        now = time.monotonic()
        if now >= deadline:
            if forced:
                raise TimeoutError('driver descendants did not exit after SIGKILL')
            forced = True
            deadline = now + 3
        if forced:
            for child in Path('/proc/thread-self/children').read_text().split():
                try:
                    os.kill(int(child), signal.SIGKILL)
                except ProcessLookupError:
                    pass
        time.sleep(0.01)
