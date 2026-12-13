"""Compare Hydrogen launch configuration and exercise the isolated Manganese launcher."""

import argparse
from contextlib import ExitStack
from errno import ENXIO
import json
import os
from pathlib import Path
import shlex
import shutil
import signal
import socket
import subprocess
import tempfile
from threading import Thread
from time import monotonic, sleep, time_ns
from typing import override
import urllib.request

from document_cache_restart import Cdp, appliance, fixture
from document_referrer import stop
from witness_signals import run_interruptible

DEFAULT_HOST = 'process-config.example.com'
ALLOWED_HOST = 'configured.example.org'
IGNORED_SWITCHES = (
    '--variations-server-url=https://variations.example.com', '--force-fieldtrials=Remote/Enabled/',
    '--enable-features=OptimizationHints', '--disable-sync',
)


class Origin(fixture.HTTP):
    @override
    def do_GET(self) -> None:
        if self.path != '/config':
            self.send_error(404)
            return
        body = json.dumps([self.headers.get('User-Agent'), self.headers.get('Accept-Language')]).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def port() -> int:
    with socket.socket() as listener:
        listener.bind(('127.0.0.1', 0))
        return listener.getsockname()[1]


def supply_anchor(image: Path, pipe: Path, anchor: bytes, process: subprocess.Popen[bytes]) -> None:
    deadline = monotonic() + 15
    while True:
        try:
            descriptor = os.open(pipe, os.O_WRONLY | os.O_NONBLOCK)
            break
        except OSError as error:
            if error.errno != ENXIO or monotonic() >= deadline or process.poll() is not None:
                raise
            sleep(0.02)
    with os.fdopen(descriptor, 'wb') as stream:
        image.unlink()
        stream.write(anchor)


def seed_http_allowance(profile: Path) -> None:
    now = 11_644_473_600_000_000 + time_ns() // 1_000
    rule = {'last_modified': str(now), 'setting': {'decision_expiration_time': str(now + 86_400_000_000)}}
    settings = {'exceptions': {'http_allowed': {f'https://{ALLOWED_HOST}:443,*': rule}}}
    default = profile / 'Default'
    default.mkdir(parents=True)
    (default / 'Preferences').write_text(json.dumps({'profile': {'content_settings': settings}}))


def observe(command: list[str], cwd: Path, debugger: int, environment: dict[str, str], *,
            anchor: bytes | None = None) -> tuple[str, list[str]]:
    candidate = anchor is not None
    before = len(fixture.LOG.read_text().splitlines())
    worker = None
    with subprocess.Popen(command, cwd=cwd, env=environment, start_new_session=True) as process:
        try:
            if anchor is not None:
                supply_anchor(Path(command[0]), Path(command[1]), anchor, process)
            endpoint = f'http://127.0.0.1:{debugger}'
            client = Cdp.connect_when_ready(endpoint, deadline_seconds=45)
            try:
                if candidate:
                    owner = Path(f'/proc/{process.pid}')
                    children = (owner / f'task/{process.pid}/children').read_text().split()
                    if len(children) != 1:
                        raise ValueError(f'expected one network child, found {children}')
                    worker = Path(f'/proc/{children[0]}')
                    if not os.path.samefile(owner / 'exe', worker / 'exe') or (worker / 'environ').read_bytes():
                        raise ValueError('network role used a different executable or inherited environment')
                    with urllib.request.urlopen(f'{endpoint}/json/protocol', timeout=3) as response:
                        if not json.load(response).get('domains'):
                            raise ValueError('embedded DevTools protocol is missing')
                page = client.page()
                client.send('Network.enable', session=page, timeout=5)
                navigation = client.send('Page.navigate', {'url': 'http://localhost/config'}, session=page, timeout=10)
                client.wait_event('Network.loadingFinished', session=page, timeout=10)
                reply = client.send('Network.getResponseBody', {'requestId': navigation['loaderId']}, session=page, timeout=5)
                body = reply.get('body')
                if not isinstance(body, str):
                    raise TypeError(f'origin headers missing from response body: {reply!r}')
                headers = json.loads(body)
                identity = client.send('Browser.getVersion', timeout=5)
                agent = identity.get('userAgent')
                if not isinstance(agent, str) or not isinstance(headers, list) or len(headers) != 2 or not all(
                    isinstance(value, str) for value in headers
                ):
                    raise ValueError(f'could not observe startup header defaults: {identity!r} {headers!r}')
                for host in (DEFAULT_HOST, ALLOWED_HOST):
                    client.send('Page.navigate', {'url': f'http://{host}/'}, session=page, timeout=10)
                destinations = [json.loads(record) for record in fixture.LOG.read_text().splitlines()[before:]]
                for host, expected_port in (('localhost', 80), (DEFAULT_HOST, 443), (ALLOWED_HOST, 80)):
                    attempts = [record['port'] for record in destinations if record['host'] == host]
                    if not attempts or attempts[0] != expected_port:
                        raise ValueError(f'{host} should try port {expected_port} first: {attempts}')
                client.send('Browser.close', timeout=5)
                if process.wait(timeout=15):
                    raise ValueError('browser shutdown failed')
                if worker is not None and worker.exists():
                    raise ValueError('network child survived browser shutdown')
                if candidate:
                    destinations = {json.loads(record)['host'] for record in fixture.LOG.read_text().splitlines()[before:]}
                    if unexpected := destinations - {'localhost', DEFAULT_HOST, ALLOWED_HOST}:
                        raise ValueError(f'unsolicited connections through the browser relay: {sorted(unexpected)}')
                return (agent, headers)
            finally:
                client.close()
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)


def verify(frozen: Path, launcher: Path, root: Path) -> None:
    fixture.LOG = root / 'socks.jsonl'
    fixture.LOG.touch()
    fixture.READY = root / 'readiness'
    blank = root / 'empty-cwd'
    blank.mkdir()
    installed = root / 'browser'
    shutil.copyfile(launcher, installed)
    installed.chmod(0o700)
    anchor = Path(__file__).resolve().parents[3] / 'crates/asm-headless-fetch/data/root.der'
    for prefix, argument, diagnostic in [
        ([str(anchor)], '--proxy-bypass-list=*', 'expected <-loopback>'),
        ([str(anchor)], '--ozone-platform=wayland', 'cannot open a window'),
        ([str(anchor)], 'data:text/plain,start', 'cannot open a data start URL'),
        ([str(anchor), '--restore-last-session'], 'http://start.invalid/', 'cannot restore the last session and open a start URL'),
        ([str(anchor)], '--remote-debugging-port=0', 'expected a nonzero DevTools port'),
        ([str(anchor)], '--proxy-server=socks5://proxy.invalid:1080', 'expected a numeric SOCKS5 relay address'),
        (['--network-role'], '--user-data-dir=/profile', 'unexpected network role argument'),
    ]:
        result = subprocess.run([str(installed), *prefix, argument], cwd=blank, env={}, capture_output=True, timeout=5, check=False)
        if result.returncode != 1 or diagnostic.encode() not in result.stderr:
            raise ValueError(f'launch did not refuse {argument}: {result}')
    result = subprocess.run([str(installed), str(anchor)], cwd=blank, env={'MANGANESE_NETWORK_TRACE': 'yes'},
                            capture_output=True, timeout=5, check=False)
    if result.returncode != 1 or b'MANGANESE_NETWORK_TRACE must be 0 or 1' not in result.stderr:
        raise ValueError(f'launch accepted a malformed trace setting: {result}')
    print('Browser and network roles refused settings they cannot honour', flush=True)

    with ExitStack() as cleanup:
        origin = cleanup.enter_context(fixture.Server(('127.0.0.1', 0), Origin))
        relay = cleanup.enter_context(fixture.Server(('127.0.0.1', 0), fixture.Socks))
        fixture.Socks.http_address = ('127.0.0.1', origin.server_address[1])
        for server in (origin, relay):
            thread = Thread(target=server.serve_forever)
            thread.start()
            cleanup.callback(stop, server, thread)
        proxy = f'--proxy-server=socks5://127.0.0.1:{relay.server_address[1]}'
        bypass = '--proxy-bypass-list=<-loopback>'
        frozen_port = port()
        netlog = root / 'frozen-netlog.json'
        frozen_profile = root / 'frozen-profile'
        frozen_cache = root / 'frozen-cache'
        seed_http_allowance(frozen_profile)
        arguments = [
            str(frozen), *[switch for switch in appliance.HEADLESS_SWITCHES if not switch.startswith('--disk-cache-dir=')],
            '--no-sandbox', '--no-first-run', '--no-default-browser-check', proxy, bypass,
            f'--remote-debugging-port={frozen_port}', f'--user-data-dir={frozen_profile}', f'--disk-cache-dir={frozen_cache}',
            f'--log-net-log={netlog}', 'about:blank',
        ]
        expected = observe(arguments, blank, frozen_port, {**os.environ, 'LD_LIBRARY_PATH': str(frozen.parent / 'lib')})
        constants = json.loads(netlog.read_text())['constants']
        effective = shlex.split(constants['clientInfo']['command_line'])
        for switch in (proxy, bypass, '--disable-background-networking', f'--disk-cache-dir={frozen_cache}'):
            if switch not in effective:
                raise ValueError(f'frozen NetLog omitted effective switch {switch}')
        candidate_port = port()
        profile = root / 'profile'
        cache = root / 'cache'
        seed_http_allowance(profile)
        pipe = root / 'trust-anchor'
        os.mkfifo(pipe, 0o600)
        actual = observe([
            str(installed), str(pipe), proxy, bypass, f'--remote-debugging-port={candidate_port}',
            f'--user-data-dir={profile}', f'--disk-cache-dir={cache}', *IGNORED_SWITCHES,
        ], blank, candidate_port, {
            'PATH': str(blank), 'LD_LIBRARY_PATH': str(blank), 'MANGANESE_PROTOCOL_JSON': str(blank / 'unpacked.json'),
        }, anchor=anchor.read_bytes())
        if expected != actual:
            raise ValueError(f'frozen and candidate HTTP defaults differ: {expected!r} != {actual!r}')
        if not (profile / 'Default' / 'Cookies').is_file() or not any(cache.rglob('Cache_Data')):
            raise ValueError('browser did not use the configured profile and disk cache')
        print(f'Frozen NetLog switch anchor and HTTP defaults matched: {actual!r}', flush=True)
        print('Both browsers tried HTTPS by default and HTTP first for the host allowed by profile preferences', flush=True)
        print('Manganese ignored the variation switches, started its network role after unlinking the browser image '
              'and made only requested connections', flush=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('launcher', type=Path)
    args = parser.parse_args()
    launcher = args.launcher.resolve(strict=True)
    frozen = Path(os.environ['MANGANESE_FROZEN_BROWSER']).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix='process-config-') as scratch:
        verify(frozen, launcher, Path(scratch))


if __name__ == '__main__':
    run_interruptible(main)
