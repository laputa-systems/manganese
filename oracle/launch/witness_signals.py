"""Let a synchronous witness release its peers before re-raising an interrupt."""

from collections.abc import Callable
import os
import signal
import sys
from types import FrameType

_INTERRUPT_SIGNALS = (signal.SIGINT, signal.SIGTERM, signal.SIGHUP, signal.SIGQUIT)


class Interrupted(BaseException):
    def __init__(self, signum: int) -> None:
        self.signum = signum


def run_interruptible(run: Callable[[], None], *, force_on_second: bool = False) -> None:
    def interrupt(signum: int, _frame: FrameType | None) -> None:
        for sig in _INTERRUPT_SIGNALS:
            signal.signal(sig, signal.SIG_DFL if force_on_second else signal.SIG_IGN)
        raise Interrupted(signum)

    for sig in _INTERRUPT_SIGNALS:
        signal.signal(sig, interrupt)
    try:
        run()
    except Interrupted as error:
        print('Interrupted. Run again to start a fresh witness.', file=sys.stderr)
        signal.signal(error.signum, signal.SIG_DFL)
        os.kill(os.getpid(), error.signum)
