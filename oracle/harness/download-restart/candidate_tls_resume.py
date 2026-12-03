"""Resume a native HTTPS download using its original trust fixture and profile."""

from contextlib import ExitStack
import json
import os
from pathlib import Path
import shutil
import socketserver
import ssl
import subprocess
import sys
from threading import Thread

import candidate_checkpoint as checkpoint
import peer
import tls_download_peer as tls
from witness import history
from witness_signals import run_interruptible


class TlsServer(socketserver.ThreadingTCPServer):
    context: ssl.SSLContext


def requests(binary: str, fixture: Path) -> list[dict]:
    log = fixture / 'requests.jsonl'
    entries = [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []
    decoded = []
    for item in entries:
        if item['protocol'] == 'h2':
            frame = tls.frame(1, item['flags'], item['stream'], bytes.fromhex(item['hpack']))
            reply = subprocess.run([binary, '--inspect-h2-request', frame.hex()], check=True, stdout=subprocess.PIPE, timeout=10, text=True)
            decoded.append(json.loads(reply.stdout))
        else:
            first, *lines = item['request'].split('\r\n')
            method, path, _ = first.split(' ')
            fields = dict(line.split(':', 1) for line in lines if ':' in line)
            decoded.append({'method': method, 'path': path, 'headers': {name.lower(): value.strip() for name, value in fields.items()}})
    return decoded


def run(binary: str, mode: str, source: Path, root: Path, *, trusted: bool) -> None:
    identity = json.loads((source / 'identity.json').read_text())
    guid, protocol = identity['guid'], identity['protocol']
    profile, downloads, fixture = (root / name for name in ('profile', 'downloads', 'fixture'))
    root.mkdir(parents=True)
    shutil.copytree(source / 'profile', profile, symlinks=True)
    shutil.copytree(source / 'downloads', downloads, symlinks=True)
    fixture.mkdir()
    partial, = downloads.glob('*.crdownload')
    tls.FILES, peer.HOLD_PREFIX = fixture, False
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(source / 'tls/chain.pem', source / 'tls/key.pem')
    context.set_alpn_protocols([protocol])
    with ExitStack() as cleanup:
        server = cleanup.enter_context(TlsServer(('127.0.0.1', 0), tls.TLSDownloadPeer))
        server.context = context
        server.daemon_threads = True
        worker = Thread(target=server.serve_forever)
        worker.start()
        cleanup.callback(worker.join)
        cleanup.callback(server.shutdown)
        relay = f'127.0.0.1:{server.server_address[1]}'
        command = [binary, f'--download-profile-{mode}', relay, profile, downloads, '--manual-resume']
        if trusted:
            command.extend(['--trust-root', source / 'tls/root.der'])
        environment = os.environ.copy()
        if mode == 'process' and trusted:
            environment['MANGANESE_RESUME_TRACE'] = str(root / 'resume-trace.json')
        with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              start_new_session=True, text=True, env=environment) as process:
            try:
                client = peer.Cdp.connect_when_ready(checkpoint.witness_line(process))
                try:
                    client.send('Browser.setDownloadBehavior', {'behavior': 'allow', 'downloadPath': peer.DOWNLOAD_PATH, 'eventsEnabled': True})
                    if (fixture / 'connections.jsonl').exists():
                        raise ValueError('browser restart opened TLS before explicit Resume')
                    process.stdin.write(guid + '\n')
                    process.stdin.flush()
                    result = checkpoint.witness_line(process)
                    if trusted and result != 'resumed':
                        raise ValueError(f'trusted TLS Resume failed: {result}')
                    if not trusted and (not result.startswith('resume rejected:')
                                        or ('-202' not in result and 'ERR_CERT_AUTHORITY_INVALID' not in result)):
                        raise ValueError(f'TLS Resume did not reject the untrusted root: {result}')
                    client.send('Browser.getVersion')
                    if any(str(event.get('method', '')).startswith('Browser.download') for event in client.events):
                        raise ValueError('Resume issued unexpected DevTools download events')
                    client.send('Browser.close', timeout=10)
                    if process.wait(timeout=15) != 0:
                        raise ValueError('the browser failed to stop after TLS Resume')
                finally:
                    client.close()
            finally:
                if process.poll() is None:
                    checkpoint.kill(process)
    observed = requests(binary, fixture)
    if mode == 'process' and trusted:
        trace = json.loads((root / 'resume-trace.json').read_text())
        submitted = [event['request'] for event in trace['events'] if event['name'] == 'browser.request_submitted']
        started = [event['request'] for event in trace['events'] if event['name'] == 'network.factory_started']
        if trace['dropped'] or len(submitted) != 1 or started != submitted:
            raise ValueError(f'unexpected Resume trace: {trace}')
        print(json.dumps({'resume_requests': submitted, 'native_factory_requests': started}), flush=True)
    rows = history(profile)['downloads']
    if not trusted:
        if observed or rows or list(downloads.iterdir()) != [partial] or partial.read_bytes() != peer.BODY[:peer.PREFIX]:
            raise ValueError('rejecting TLS changed the partial or sent an HTTP request')
        return
    connections = [json.loads(line) for line in (fixture / 'connections.jsonl').read_text().splitlines()]
    if connections != [{'host': tls.HOST, 'port': 443, 'alpn': protocol}]:
        raise ValueError(f'expected one negotiated {protocol} connection: {connections}')
    headers = {'range': f'bytes={peer.PREFIX}-', 'if-range': '"download-restart"', 'accept-encoding': 'identity',
               'sec-fetch-site': 'none', 'sec-fetch-mode': 'navigate', 'sec-fetch-dest': 'empty'}
    if len(observed) != 1 or observed[0]['method'] != 'GET' or observed[0]['path'] != '/attachment' or any(
        observed[0]['headers'].get(name) != value for name, value in headers.items()
    ):
        raise ValueError(f'resumed TLS request differs: {observed}')
    final = downloads / 'restart.bin'
    if list(downloads.iterdir()) != [final] or final.read_bytes() != peer.BODY:
        raise ValueError('trusted TLS Resume did not publish the exact file')
    if len(rows) != 1 or (rows[0]['guid'], rows[0]['state'], rows[0]['interrupt_reason'], rows[0]['total_bytes']) != (
        guid, 1, 50, len(peer.BODY)
    ):
        raise ValueError(f'trusted TLS Resume History differs: {rows}')
    receipt = checkpoint.latest(source / 'profile', guid, include_receipt=True)['receipt']
    if not receipt['start_time'] or {key: rows[0][key] for key in receipt} != receipt:
        raise ValueError(f'trusted TLS Resume did not preserve the checkpoint receipt: {receipt}, {rows[0]}')


def main() -> None:
    binary, mode, capture, directory = sys.argv[1:]
    root = Path(directory)
    run(binary, mode, Path(capture), root / 'verified', trusted=True)
    run(binary, mode, Path(capture), root / 'untrusted', trusted=False)


if __name__ == '__main__':
    run_interruptible(main)
