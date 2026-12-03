"""Read a restored tab's session storage in the pinned browser."""

import json
import os
from pathlib import Path
import signal
import sys
import time

from restore import start


def main() -> None:
    browser, profile, url, key = sys.argv[1:]
    process, client = start(Path(browser).resolve(), Path(profile).resolve(), True)
    try:
        deadline = time.monotonic() + 15
        while True:
            pages = [item for item in client.send('Target.getTargets')['targetInfos'] if item['type'] == 'page' and item['url'] == url]
            if pages:
                break
            if time.monotonic() >= deadline:
                raise RuntimeError('the tab was not restored')
            time.sleep(.05)
        page = client.send('Target.attachToTarget', {'targetId': pages[0]['targetId'], 'flatten': True})['sessionId']
        value = client.evaluate(page, 'sessionStorage.getItem(' + json.dumps(key) + ')')
        client.send('Browser.close')
        exit_code = process.wait(timeout=15)
        if exit_code != 0:
            raise RuntimeError(f'browser exited with {exit_code}')
        print(json.dumps(value), flush=True)
    finally:
        client.close()
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()


if __name__ == '__main__':
    main()
