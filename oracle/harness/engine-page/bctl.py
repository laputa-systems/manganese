"""Run bctl's installed browser command and host policy together on isolated loopback."""
import argparse
import os
from pathlib import Path
import subprocess
import tempfile
from urllib.parse import urlsplit

import journey
import renderer_pool


def check_guest(entry: journey.Native, *, running: bool) -> None:
    command = entry.binary if isinstance(entry, journey.Window) else entry
    report = subprocess.run([command, 'check'], text=True, stdout=subprocess.PIPE, timeout=10)
    # This fixture launches the browser without the guest's seat and compositor services.
    state = 'ok' if running else 'missing'
    expected = ['seat missing', 'compositor missing', f'browser {state}', f'sandbox {state}']
    if report.returncode != 1 or report.stdout.splitlines()[:4] != expected:
        raise ValueError(f'unexpected guest check ({report.returncode}): {report.stdout!r}')


def run(entry: journey.Native, client: Path, profile: Path, port: int, restart: bool) -> None:
    options = ['--appliance', '--remote-debugging-port=9221', f'--user-data-dir={profile}']
    with journey.native_process(entry, *options) as (process, log):
        cdp = journey.capture.Cdp(journey.native_endpoint(entry, process, log))
        try:
            check_guest(entry, running=True)
            environment = dict(os.environ, BCTL_ORDER_PORT=str(port), BCTL_ORDER_RESTART=str(restart).lower())
            result = subprocess.run(
                [client, '--ignored', '--exact', 'browser_reaches_only_the_authorized_host_route', '--nocapture'],
                check=True, env=environment, timeout=50, stdout=subprocess.PIPE, text=True,
            )
            marker = f'verified host relay, origin, receipt and denial on restart={str(restart).lower()}'
            if result.stdout.splitlines().count(marker) != 1:
                raise ValueError(f'bctl client did not verify this launch: {result.stdout}')
            print(marker, flush=True)
            cdp.send('Browser.close')
            if process.wait(timeout=10):
                raise RuntimeError('the guest failed to close the browser')
        finally:
            cdp.close()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('entry', type=Path, help='bctl guest adapter')
    parser.add_argument('client', type=Path, help='bctl manganese integration test binary')
    parser.add_argument('--window', type=Path, help='Tinyland tools directory')
    args = parser.parse_args()
    entry = journey.Window(args.entry, args.window) if args.window else args.entry
    journey.prepare_loopback()
    with renderer_pool.delegated() as pool, tempfile.TemporaryDirectory() as directory:
        profile = Path(directory) / 'profile'
        with journey.application('') as (url, requests, _, _):
            port = urlsplit(url).port
            if not port:
                raise ValueError('expected a local HTTP server')
            check_guest(entry, running=False)
            for restart in [False, True]:
                run(entry, args.client, profile, port, restart)
                renderer_pool.wait_empty(pool)
                if list(pool.glob('page-*')):
                    raise RuntimeError('the browser left renderer groups')
                journey.expect_paths(requests, '/basket')
                check_guest(entry, running=False)
        if not requests.empty() or sorted(item.name for item in profile.iterdir()) != ['manganese']:
            raise ValueError('unexpected request or profile layout')
        print('bctl guest launch, host relay policy, Shadowdriver and profile restart passed')


if __name__ == '__main__':
    main()
