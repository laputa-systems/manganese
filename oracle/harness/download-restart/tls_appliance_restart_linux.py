"""Capture verified TLS download recovery across an appliance browser crash."""

import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import shutil
import sys
from time import monotonic, sleep

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
sys.path.insert(0, str(ROOT / 'oracle/harness/https'))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import fixture
import launch
from records import download_records
from witness import download_files, history
from witness_signals import run_interruptible


def netlog_headers(path: Path) -> list[dict]:
    log = json.loads(path.read_text())
    names = {value: key for key, value in log['constants']['logEventTypes'].items()}
    return [{'type': names[event['type']], 'params': event.get('params', {})}
            for event in log['events'] if names[event['type']] in (
                'HTTP2_SESSION_SEND_HEADERS', 'HTTP_TRANSACTION_SEND_REQUEST_HEADERS')]


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Example: python3 -B oracle/harness/download-restart/tls_appliance_restart_linux.py /path/to/verified/browser --protocol h2 --capture. Ctrl-C stops the session and exits by SIGINT; a second Ctrl-C forces exit.')
    parser.add_argument('browser_root', type=Path, help='verified extracted Hydrogen browser root')
    parser.add_argument('--protocol', choices=('h2', 'http/1.1'), required=True, help='TLS application protocol')
    parser.add_argument('--capture', action='store_true', help='copy the crashed profile, share and fixture trust material')
    args = parser.parse_args()
    browser_root = args.browser_root.resolve(strict=True)
    if browser_root.parent.name != '0103d7fded225b8c03883cb82fd15887939facafaba33d75d7831dcb2fa926e7' or not (browser_root.parent / 'verified').is_file():
        raise ValueError('browser root is not the pinned verified Hydrogen extraction')
    cases, policy, _trust, _moment = fixture.sample()
    case = cases[0]
    run_dir = launch.new_run_dir('download-tls-restart', 'headless')
    files = run_dir / 'fixture'
    files.mkdir()
    (files / 'protocol').write_text(args.protocol)
    (files / 'chain.pem').write_text(''.join(fixture.pem(cert.der) for cert in case['chain']))
    (files / 'key.pem').write_bytes(case['key'].path.read_bytes())
    (files / 'root.der').write_bytes(base64.b64decode(policy['CACertificates'][0]))
    (files / 'policy.json').write_text(json.dumps(policy))
    expected_chain = [base64.b64encode(cert.der).decode('ascii') for cert in case['chain']] + [policy['CACertificates'][0]]
    launch.ensure_probe_image()
    name = f'manganese-download-tls-{run_dir.name}'
    session = None
    browser = None
    try:
        session = launch.Session(run_dir, browser_root, name)
        info = json.loads(launch.checked(['docker', 'inspect', name], timeout=15))[0]
        if info['HostConfig']['NetworkMode'] != 'none':
            raise ValueError('container network is not isolated')
        mounts_info = {item['Destination']: item for item in info['Mounts']}
        for target, source, writable in (('/profile', session.profile, True), ('/home/browser/Downloads', session.downloads, True),
                                         ('/opt/browser', browser_root, False)):
            mount = mounts_info[target]
            if (Path(mount['Source']).resolve(), mount['RW']) != (source.resolve(), writable):
                raise ValueError(f'unexpected mount: {mount}')
        encoded = base64.b64encode(json.dumps(policy).encode()).decode('ascii')
        session.root(f'mkdir -p {fixture.POLICY_DIR} && echo {encoded} | base64 -d > {fixture.POLICY_DIR}/{fixture.POLICY_FILE} && chmod 644 {fixture.POLICY_DIR}/{fixture.POLICY_FILE}')
        mounts = {ROOT / 'oracle/harness/download-restart': '/witness:ro', files: '/fixture', session.downloads: '/downloads',
                  session.profile: '/profile-check:ro', browser_root: '/browser:ro'}
        session.sidecar(['python3', '-B', '/witness/tls_download_peer.py', 'serve'], mounts, detach=True, timeout=15)
        deadline = monotonic() + 15
        while not (files / 'ready').exists():
            if monotonic() >= deadline:
                raise TimeoutError('TLS origin did not start')
            sleep(0.05)
        _, browser = session.start_browser('headless')
        started = json.loads(session.sidecar(['python3', '-B', '/witness/tls_download_peer.py', 'start'], mounts, timeout=60))
        identity = json.loads(session.sidecar(['python3', '-B', '/witness/appliance_probe_linux.py', 'kill'], mounts, timeout=15))
        if identity['network_namespace'] == os.readlink('/proc/self/ns/net'):
            raise ValueError('browser shares the host network namespace')
        for key, source in (('profile', session.profile), ('downloads', session.downloads), ('browser', browser_root)):
            stat = source.stat()
            if identity['mounts'][key] != {'device': stat.st_dev, 'inode': stat.st_ino}:
                raise ValueError(f'browser {key} mount identity differs')
        if browser.wait(timeout=15) == 0:
            raise ValueError('SIGKILL unexpectedly exited successfully')
        browser = None
        body = bytes(range(251)) * 4096
        records = download_records(session.profile / 'Default/shared_proto_db/000003.log', started['begin']['guid'])
        if not records:
            raise ValueError('missing retained download record')
        record = records[-1]
        before = {'files': download_files(session.downloads), 'history': history(session.profile), 'records': records}
        partial = {'name': 'restart.bin.crdownload', 'size': 131072, 'sha256': hashlib.sha256(body[:131072]).hexdigest()}
        if before['files'] != [partial] or before['history']['downloads'] or (record['received_bytes'], record['etag'], record['urls']) != (
            131072, '"download-restart"', ['https://verified.https.test/attachment']
        ):
            raise ValueError(f'unexpected truncated state: {before}')
        responses = started['responses']
        if len(responses) != 1 or (responses[0].get('securityState'), responses[0].get('protocol'),
                responses[0].get('securityDetails', {}).get('subjectName'), responses[0].get('securityDetails', {}).get('issuer'),
                responses[0].get('securityDetails', {}).get('protocol')) != (
                'secure', args.protocol, 'verified.https.test', 'HTTPS Fixture Intermediate', 'TLS 1.3'
        ):
            raise ValueError(f'unexpected verified TLS response: {responses}')
        capture = None
        if args.capture:
            capture = run_dir / 'capture'
            capture.mkdir()
            shutil.copytree(session.profile, capture / 'profile', symlinks=True)
            shutil.copytree(session.downloads, capture / 'downloads', symlinks=True)
            tls = capture / 'tls'
            tls.mkdir()
            for name in ('root.der', 'chain.pem', 'key.pem', 'policy.json', 'protocol'):
                shutil.copyfile(files / name, tls / name)
            (capture / 'identity.json').write_text(json.dumps({'guid': started['begin']['guid'], 'record': record,
                'origin': 'https://verified.https.test', 'protocol': args.protocol,
                'certificate_sha256': [hashlib.sha256(base64.b64decode(cert)).hexdigest() for cert in expected_chain]}, indent=2))
            print(json.dumps({'capture': str(capture), 'guid': started['begin']['guid']}), file=sys.stderr, flush=True)
        _, browser = session.start_browser('headless', extra=('--log-net-log=/profile/resume-netlog.json', '--net-log-capture-mode=IncludeSensitive'))
        restarted = json.loads(session.sidecar(['python3', '-B', '/witness/tls_download_peer.py', 'resume'], mounts, timeout=45))
        if browser.wait(timeout=15) != 0:
            raise RuntimeError('restarted browser did not exit cleanly')
        browser = None
        after = {'files': download_files(session.downloads), 'history': history(session.profile)}
        requests = [json.loads(line) for line in (files / 'requests.jsonl').read_text().splitlines()]
        connections = [json.loads(line) for line in (files / 'connections.jsonl').read_text().splitlines()]
        served = [json.loads(line) for line in (files / 'served.jsonl').read_text().splitlines()]
        headers = netlog_headers(session.profile / 'resume-netlog.json')
        ui = restarted['ui']
        if (ui.get('label'), ui.get('resume'), restarted['requests_before_retry'], restarted['retry_clicked']) != ('Failed - Crash', True, 1, True):
            raise ValueError(f'unexpected restored item: {restarted}')
        if len(requests) != 2 or [item['alpn'] for item in connections] != [args.protocol, args.protocol]:
            raise ValueError(f'unexpected TLS exchange: {connections}, {requests}')
        expected_served = [{'protocol': args.protocol, 'partial': False, 'length': 131072,
                            'sha256': hashlib.sha256(body[:131072]).hexdigest()},
                           {'protocol': args.protocol, 'partial': True, 'length': len(body) - 131072,
                            'sha256': hashlib.sha256(body[131072:]).hexdigest()}]
        if served != expected_served:
            raise ValueError(f'unexpected origin bytes: {served}')
        target = next((item for item in headers if 'bytes=131072-' in json.dumps(item).lower()), None)
        if target is None:
            raise ValueError(f'missing range in resume NetLog: {headers}')
        header_lines = target['params']['headers']
        normalized = [line.lower() for line in header_lines]
        if any(field not in normalized for field in ('range: bytes=131072-', 'if-range: "download-restart"', 'accept-encoding: identity')):
            raise ValueError(f'missing validator or identity encoding: {headers}')
        row = after['history']['downloads']
        if after['files'] != [{'name': 'restart.bin', 'size': len(body), 'sha256': hashlib.sha256(body).hexdigest()}] or len(row) != 1:
            raise ValueError(f'unexpected completed file or history: {after}')
        if (row[0]['guid'], row[0]['current_path'], row[0]['target_path'], row[0]['received_bytes'], row[0]['state'], row[0]['interrupt_reason']) != (
            started['begin']['guid'], '/home/browser/Downloads/restart.bin', '/home/browser/Downloads/restart.bin', len(body), 1, 50
        ):
            raise ValueError(f'unexpected completed download: {row}')
        result = {'run_dir': str(run_dir), 'capture': str(capture) if capture else None, 'protocol': args.protocol,
                  'identity': identity, 'started': started, 'before': before, 'restarted': restarted,
                  'after': after, 'connections': connections, 'requests': requests, 'served': served, 'netlog_headers': headers}
        (files / 'result.json').write_text(json.dumps(result, indent=2))
        print(json.dumps(result, indent=2))
    finally:
        (files / 'release').touch()
        if browser is not None and browser.poll() is None:
            browser.kill()
            browser.wait()
        if session is not None:
            session.close()
        else:
            launch.run(['docker', 'rm', '-f', name], timeout=15)


if __name__ == '__main__':
    run_interruptible(main)
