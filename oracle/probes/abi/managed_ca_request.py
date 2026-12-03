"""Trace an ordinary managed-CA HTTPS document against the frozen network ABI census."""

import argparse
import base64
import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import signal
import ssl
import subprocess
import sys
import tempfile
import threading

ROOT = Path(__file__).resolve().parents[3]
sys.path[:0] = [str(ROOT / 'oracle/launch'), str(ROOT / 'oracle/harness/https')]
import fixture
from witness_signals import run_interruptible


def run_owned(command: list[str], timeout: float) -> int:
    with subprocess.Popen(command, start_new_session=True) as child:
        try:
            return child.wait(timeout=timeout)
        finally:
            if child.poll() is None:
                os.killpg(child.pid, signal.SIGTERM)
                try:
                    child.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    os.killpg(child.pid, signal.SIGKILL)
                    child.wait()


def inner() -> None:
    sys.path.insert(0, str(ROOT / 'oracle/harness/http-cache-tls'))
    import peer
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain('/fixture/chain.pem', '/fixture/key.pem')
    context.set_alpn_protocols(['http/1.1'])
    server = peer.Server(('127.0.0.1', 1080), peer.Peer)
    server.context, server.sparse, server.truncated = context, False, False
    thread = threading.Thread(target=server.serve_forever)
    thread.start()
    try:
        env = dict(os.environ, MANGANESE_NETWORK_TRACE='1')
        with subprocess.Popen(['/document-service', '/fixture/positional.der'], stdout=subprocess.PIPE, env=env) as browser:
            try:
                output = io.StringIO()
                with contextlib.redirect_stdout(output):
                    peer.observe(block_favicon=False)
                observed = json.loads(output.getvalue())
                if observed['response']['status'] != 200 or observed['body'] != {'body': peer.BODY, 'base64Encoded': False}:
                    raise ValueError(f'unexpected HTTPS response: {observed}')
                if browser.wait(timeout=15) != 0:
                    raise RuntimeError('ordinary launcher did not shut down cleanly')
                events = json.load(browser.stdout)
                requests = {}
                for event in events:
                    requests.setdefault(event['args']['request'], set()).add(event['name'])
                required = {'browser.request_submitted', 'network.factory_started', 'browser.native_response_head',
                            'browser.native_body_read'}
                if not any(required <= names for names in requests.values()):
                    raise ValueError('ordinary request did not traverse the native factory and response pipe')
            finally:
                if browser.poll() is None:
                    browser.kill()
                    browser.wait()
    finally:
        server.shutdown()
        thread.join(timeout=5)
        server.server_close()
        if thread.is_alive():
            raise RuntimeError('HTTPS peer did not stop')
    requests = (Path('/fixture') / 'requests.jsonl').read_text().splitlines()
    if len(requests) != 1 or not json.loads(requests[0]).startswith('GET /document HTTP/1.1\r\n'):
        raise ValueError(f'unexpected HTTPS origin requests: {requests}')
    print('managed anchor verified ordinary HTTPS response and clean shutdown', flush=True)


def trace(launcher: Path, scratch: Path) -> None:
    subprocess.run(['/sbin/ip', 'link', 'set', 'lo', 'up'], check=True, timeout=10)
    bubblewrap = shutil.which('bwrap')
    if bubblewrap is None:
        raise RuntimeError('bwrap is required')
    run = scratch / 'trace' / 'managed-ca'
    run.mkdir(parents=True)
    bwrap = [bubblewrap, '--die-with-parent', '--ro-bind', '/usr', '/usr', '--ro-bind', '/lib', '/lib',
             '--ro-bind', '/bin', '/bin', '--proc', '/proc', '--dev', '/dev', '--tmpfs', '/tmp',
             '--dir', '/etc/chromium/policies/managed', '--bind', str(scratch / 'profile'), '/profile',
             '--bind', str(scratch / 'fixture'), '/fixture', '--ro-bind', str(scratch / 'policy'), '/etc/chromium/policies/managed',
             '--ro-bind', str(ROOT / 'oracle/launch'), '/launch', '--ro-bind', str(ROOT), str(ROOT),
             '--ro-bind', str(launcher), '/document-service', '/usr/bin/python3', '-B', str(Path(__file__).resolve()), '--inner']
    command = ['strace', '-f', '-ff', '-qq', '-y', '--decode-pids=pidns', '-s', '256', '-o', str(run / 'trace'), *bwrap]
    result = run_owned(command, 90)
    (run / 'status').write_text(f'{result}\n')
    if result:
        raise RuntimeError(f'traced request exited {result}')
    subprocess.run([sys.executable, '-B', str(ROOT / 'oracle/probes/abi/check.py'), str(scratch / 'trace'),
                    '--executable', '/document-service', '--harness', bubblewrap, '--role', 'network'], check=True, timeout=30)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Example: managed_ca_request.py --launcher /path/to/document_service. Uses an isolated user/network namespace; retains the trace under TMPDIR. Ctrl-C stops the witness and exits by SIGINT (130 in a shell); later interrupts are ignored during cleanup.')
    parser.add_argument('--launcher', type=Path)
    parser.add_argument('--trace', nargs=2, metavar=('LAUNCHER', 'SCRATCH'), help=argparse.SUPPRESS)
    parser.add_argument('--inner', action='store_true', help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.inner:
        inner()
        return
    if args.trace:
        trace(*(Path(value) for value in args.trace))
        return
    if args.launcher is None:
        parser.error('--launcher is required')
    launcher = args.launcher.resolve(strict=True)
    with launcher.open('rb') as binary:
        print(f'launcher sha256 {hashlib.file_digest(binary, "sha256").hexdigest()}', flush=True)
    cases, policy, _, _ = fixture.sample()
    scratch = Path(tempfile.mkdtemp(prefix='managed-ca-abi-', dir=os.environ['TMPDIR']))
    print(f'evidence {scratch}', flush=True)
    files, managed = scratch / 'fixture', scratch / 'policy'
    files.mkdir()
    managed.mkdir()
    (scratch / 'profile').mkdir()
    (files / 'chain.pem').write_text(''.join(fixture.pem(cert.der) for cert in cases[0]['chain']))
    (files / 'key.pem').write_bytes(cases[0]['key'].path.read_bytes())
    positional = ROOT / 'crates/asm-headless-fetch/data/rsa-root.der'
    (files / 'positional.der').write_bytes(positional.read_bytes())
    if fixture.spki(positional.read_bytes()) == fixture.spki(base64.b64decode(policy['CACertificates'][0])):
        raise ValueError('positional anchor must differ from managed anchor')
    (managed / 'policy.json').write_text(json.dumps(policy))
    command = ['unshare', '-Urn', sys.executable, '-B', str(Path(__file__).resolve()), '--trace', str(launcher), str(scratch)]
    if run_owned(command, 150):
        raise RuntimeError('managed CA ABI witness failed')


if __name__ == '__main__':
    run_interruptible(main)
