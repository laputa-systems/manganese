"""Replay bctl's pinned agent-browser checks against both Reactor guests.

Set BCTL_INTEROP to the prepared bctl checkout as for browser_use.py.
"""
from pathlib import Path
import subprocess
import sys

from browser_use import run
import journey


def main() -> None:
    run(Path(__file__), __doc__, 'agent-browser')


if __name__ == '__main__':
    try:
        journey.capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'agent_browser.py: {error}')
