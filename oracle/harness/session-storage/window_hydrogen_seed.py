"""Create a clean, pinned Hydrogen profile for the ordinary-launch handoff test."""

from pathlib import Path
import signal
import sys

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
sys.path.insert(0, str(ROOT / 'oracle/harness/session-storage'))
from restore import start


def main() -> None:
    browser, profile = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
    process, client = start(browser, profile, False)
    try:
        client.send('Browser.close')
        if process.wait(timeout=20) != 0:
            raise RuntimeError('Hydrogen did not close the seeded profile cleanly')
    finally:
        client.close()
        if process.poll() is None:
            import os
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()


if __name__ == '__main__':
    main()
