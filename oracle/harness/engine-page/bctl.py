"""Run bctl's installed browser command and host policy together on isolated loopback."""
import argparse
import os
from pathlib import Path
import subprocess
import sys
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

        def shutdown() -> None:
            cdp.send('Browser.close', timeout=3)
            if process.wait(timeout=10):
                raise RuntimeError('the guest failed to close the browser')

        try:
            check_guest(entry, running=True)
            environment = dict(os.environ, BCTL_ORDER_PORT=str(port), BCTL_ORDER_RESTART=str(restart).lower())
            result = subprocess.run(
                [client, '--ignored', '--exact', 'browser_reaches_only_the_authorized_host_route', '--nocapture'],
                env=environment, timeout=50, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
            )
            print(result.stdout, end='', flush=True)
            result.check_returncode()
            marker = f'verified host relay, origin, receipt and denial on restart={str(restart).lower()}'
            if result.stdout.splitlines().count(marker) != 1:
                raise ValueError(f'bctl client did not verify this launch: {result.stdout}')
            prefix = f'bctl-nanos-vm: egress to Name("localhost", {port}) refused: '
            reasons = [line.removeprefix(prefix) for line in result.stdout.splitlines() if line.startswith(prefix)]
            if reasons not in (['127.0.0.1 is not a public address'], ['::1 is not a public address']):
                raise ValueError(f'expected one host resolution and loopback refusal, got {reasons!r}')
            # Only the integration client owns the relay listener. It has exited.
            try:
                with journey.capture.visit(cdp, f'http://127.0.0.1:{port}/relay-stopped'):
                    raise ValueError('guest reached the origin with the host relay stopped')
            except journey.capture.NavigationError as error:
                if error.reason != 'net::ERR_PROXY_CONNECTION_FAILED' or error.cleanup_failed:
                    raise
            print('stopped host relay refused navigation', flush=True)
        except BaseException:
            try:
                shutdown()
            except Exception as error:
                print(f'guest shutdown also failed: {error}', file=sys.stderr)
            raise
        else:
            shutdown()
        finally:
            cdp.close()


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__,
        epilog='Ctrl-C requests cleanup. A second signal forces exit. '
               'Exit codes are 0 for success, 1 for failure, 2 for usage errors and '
               '128 plus the signal number on interruption (130 for Ctrl-C, 143 for SIGTERM). '
               'On Threadripper export BCTL_GUEST and MANGANESE, then run '
               'cpu-slot run --cpus 2 -- agent-admit --memory-max 384M --pids-max 128 -- '
               'unshare -Urn python3 -B %(prog)s "$BCTL/tests/runtime-nanos/manganese-entry.sh" "$CLIENT"',
    )
    parser.add_argument('entry', type=Path, help='bctl guest adapter')
    parser.add_argument('client', type=Path, help='bctl manganese integration test binary')
    parser.add_argument('--window', type=Path, help='Tinyland tools directory')
    if not sys.argv[1:]:
        parser.print_help()
        return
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
    try:
        journey.capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'bctl.py: {error}')
