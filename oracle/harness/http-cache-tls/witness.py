"""Capture trusted HTTPS disk-cache metadata across frozen browser restarts."""

import argparse
import base64
import json
from pathlib import Path
import struct
import sys
from time import monotonic, sleep
import zlib

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
sys.path.insert(0, str(ROOT / 'oracle/harness/https'))
import fixture
import launch
from witness_signals import run_interruptible


def inspect_sparse(cache: Path, entity: str, chain: list[str], end: int, expected_flags: tuple[int, int]) -> dict:
    paths = [path for path in cache.rglob('*_0') if b'HTTP/1.1 206' in path.read_bytes()]
    if len(paths) != 1:
        raise ValueError(f'expected one sparse metadata stream, got {paths}')
    raw = paths[0].read_bytes()
    position = raw.index(b'HTTP/1.1 206') - 40
    _, flags, extra = struct.unpack_from('<III', raw, position)
    if (flags, extra) != expected_flags:
        raise ValueError(f'unexpected sparse TLS metadata flags: {flags:#x}, {extra:#x}')
    header_length = struct.unpack_from('<I', raw, position + 36)[0]
    position += 40 + ((header_length + 3) & ~3)
    count = struct.unpack_from('<I', raw, position)[0]
    position += 4
    certificates = []
    for _ in range(count):
        length = struct.unpack_from('<I', raw, position)[0]
        position += 4
        certificates.append(base64.b64encode(raw[position:position + length]).decode('ascii'))
        position += (length + 3) & ~3
    cert_status, connection_status = struct.unpack_from('<II', raw, position)
    if certificates != chain or (cert_status, connection_status) != (0, 0x00601302):
        raise ValueError('sparse TLS metadata certificate chain or status differs')
    sparse = paths[0].with_name(paths[0].name[:-2] + '_s').read_bytes()
    magic, version, key_length = struct.unpack_from('<QII', sparse)
    if (magic, version) != (0xfcfb6d1ba7725c30, 9):
        raise ValueError('invalid sparse stream header')
    position = 24 + key_length
    covered = bytearray(end)
    blocks = []
    encoded = entity.encode('ascii')
    while position < len(sparse):
        magic, start, length, crc, reserved = struct.unpack_from('<QqQII', sparse, position)
        position += 32
        data = sparse[position:position + length]
        if (magic, reserved, len(data), zlib.crc32(data), data) != (
            0xeb97bf016553676b, 0, length, crc, encoded[start:start + length]
        ) or start < 0 or start + length > end:
            raise ValueError(f'invalid sparse block at {start}, length {length}')
        covered[start:start + length] = b'\x01' * length
        blocks.append({'offset': start, 'length': length, 'crc32': crc})
        position += length
    if position != len(sparse) or any(value != 1 for value in covered):
        raise ValueError('sparse stream does not cover the expected bytes')
    return {'flags': flags, 'extra_flags': extra, 'cert_status': cert_status,
            'connection_status': connection_status, 'blocks': blocks}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Ctrl-C removes the disposable session and exits by SIGINT.')
    parser.add_argument('browser_root', type=Path, help='verified extracted Hydrogen browser root')
    parser.add_argument('--candidate', type=Path, help='document-service executable for one session')
    parser.add_argument('--candidate-first', action='store_true', help='use the candidate as the writer')
    parser.add_argument('--http2', action='store_true', help='use an HTTP/2 origin')
    parser.add_argument('--sparse', action='store_true', help='observe HTTPS partial document caching')
    args = parser.parse_args()
    if args.http2 and args.sparse:
        parser.error('--sparse requires HTTP/1.1')
    if args.candidate_first and args.candidate is None:
        parser.error('--candidate-first requires --candidate')
    browser_root = args.browser_root.resolve(strict=True)
    if browser_root.parent.name != '0103d7fded225b8c03883cb82fd15887939facafaba33d75d7831dcb2fa926e7' or not (browser_root.parent / 'verified').is_file():
        raise ValueError('browser root is not the pinned verified Hydrogen extraction')
    cases, policy, _trust, _moment = fixture.sample()
    run_dir = launch.new_run_dir('http-cache-tls', 'headless')
    files = run_dir / 'fixture'
    files.mkdir()
    case = cases[0]
    (files / 'chain.pem').write_text(''.join(fixture.pem(cert.der) for cert in case['chain']))
    (files / 'key.pem').write_bytes(case['key'].path.read_bytes())
    (files / 'root.der').write_bytes(base64.b64decode(policy['CACertificates'][0]))
    launch.ensure_probe_image()
    name = f'manganese-cache-tls-{run_dir.name}'
    session = None
    browser = None
    try:
        session = launch.Session(run_dir, browser_root, name)
        encoded = base64.b64encode(json.dumps(policy).encode()).decode('ascii')
        session.root(f'mkdir -p {fixture.POLICY_DIR} && echo {encoded} | base64 -d > {fixture.POLICY_DIR}/{fixture.POLICY_FILE} && chmod 644 {fixture.POLICY_DIR}/{fixture.POLICY_FILE}')
        mounts = {ROOT / 'oracle/harness/http-cache-tls': '/witness:ro', files: '/fixture'}
        if args.candidate:
            cache = session.profile / 'cache'
            cache.mkdir()
            mounts.update({args.candidate.resolve(strict=True): '/document-service:ro', session.profile: '/profile', cache: '/tmp/cache'})
        peer = 'serve-sparse' if args.sparse else 'serve-h2' if args.http2 else 'serve'
        session.sidecar(['python3', '-B', '/witness/peer.py', peer], mounts, detach=True)
        deadline = monotonic() + 15
        while not (files / 'ready').exists():
            if monotonic() >= deadline:
                raise TimeoutError('TLS peer did not become ready')
            sleep(0.05)
        observations = []
        network_cts = []
        first_connections = None
        expected_chain = [base64.b64encode(cert.der).decode('ascii') for cert in case['chain']]
        expected_chain.append(policy['CACertificates'][0])
        ranges = ['bytes=0-65535', 'bytes=0-65535', 'bytes=131072-196607', 'bytes=32768-163839'] if args.sparse else [None, None]
        entity = ''.join(chr(33 + ((index * 37 + index // 251) % 90)) for index in range(262144))
        for index, requested in enumerate(ranges):
            use_candidate = args.candidate is not None and (index == 0) == args.candidate_first
            if not use_candidate:
                _, browser = session.start_browser('headless', extra=('--disk-cache-dir=/profile/cache',))
            command = ['python3', '-B', '/witness/peer.py', 'candidate' if use_candidate else 'observe']
            if requested is not None:
                command.append(requested)
            output = session.sidecar(command, mounts, timeout=90)
            observation = json.loads(output)
            observations.append(observation)
            (files / f'observation-{index}.json').write_text(json.dumps(observation, indent=2, sort_keys=True))
            if browser is not None and browser.wait(timeout=15) != 0:
                raise RuntimeError('browser did not exit cleanly')
            browser = None
            if args.sparse and index in (0, 3):
                expected_flags = (0x82474503, 6)
                if use_candidate:
                    expected_flags = (0x80050503, 4)
                elif args.candidate_first:
                    expected_flags = (0x82450503, 4)
                layout = inspect_sparse(session.profile / 'cache', entity, expected_chain, 65536 if index == 0 else 196608,
                                        expected_flags)
                (files / f'sparse-layout-{index}.json').write_text(json.dumps(layout, indent=2))
            connections = (files / 'connections.jsonl').read_text().splitlines()
            requests = (files / 'requests.jsonl').read_text().splitlines()
            response = observation['response']
            if args.sparse:
                start, end = (int(value) for value in requested.removeprefix('bytes=').split('-'))
                expected_body = entity[start:end + 1]
                expected_status, expected_text, expected_cached, expected_protocol = 206, 'Partial Content', index in (1, 3), 'http/1.1'
                headers = {key.lower(): value for key, value in response['headers'].items()}
                if (headers.get('content-range'), headers.get('etag'), headers.get('content-length')) != (
                    f'bytes {start}-{end}/{len(entity)}', '"https-sparse-entity"', str(len(expected_body))
                ):
                    raise ValueError(f'unexpected sparse response headers: {headers}')
            else:
                expected_body = 'cached TLS document'
                expected_status, expected_text, expected_cached, expected_protocol = 200, '' if args.http2 else 'Fine', bool(index), 'h2' if args.http2 else 'http/1.1'
            if (response['status'], response['statusText'], response['fromDiskCache'], response['protocol'], observation['body']) != (
                expected_status, expected_text, expected_cached, expected_protocol, {'body': expected_body, 'base64Encoded': False}
            ):
                raise ValueError(f'unexpected response: {observation}')
            if index == 0:
                first_connections = connections
                if not connections or len(requests) != 1:
                    raise ValueError(f'expected one origin GET, got {requests}')
                if not response.get('securityDetails') or not observation['certificates']['tableNames']:
                    raise ValueError(f'missing verified TLS details: {observation}')
            elif index == 1 and (connections != first_connections or len(requests) != 1):
                raise ValueError(f'cache hit reached origin: connections={connections}, requests={requests}')
            if args.sparse:
                actual_ranges = []
                for raw in requests:
                    lines = json.loads(raw).split('\r\n')
                    fields = dict(line.split(':', 1) for line in lines[1:] if ':' in line)
                    fields = {key.lower(): value.strip() for key, value in fields.items()}
                    actual_ranges.append((fields.get('range'), fields.get('if-range')))
                expected_ranges = [('bytes=0-65535', None), ('bytes=131072-196607', '"https-sparse-entity"'),
                                   ('bytes=65536-131071', '"https-sparse-entity"')]
                if actual_ranges != expected_ranges[:max(1, index)]:
                    raise ValueError(f'unexpected sparse requests: {actual_ranges}')
            if observation['certificates']['tableNames'] != expected_chain:
                raise ValueError('verified certificate chain differs')
            details = response.get('securityDetails', {})
            actual_tls = (response.get('securityState'), details.get('protocol'), details.get('cipher'),
                          details.get('keyExchange'))
            if actual_tls != ('secure', 'TLS 1.3', 'AES_256_GCM', ''):
                raise ValueError(f'unexpected TLS metadata: {actual_tls}')
            ct = details.get('certificateTransparencyCompliance')
            if expected_cached:
                if ct != 'unknown' or response.get('encodedDataLength') != 0:
                    raise ValueError(f'unexpected cached TLS metadata: ct={ct}, encodedDataLength={response.get("encodedDataLength")}')
            else:
                network_cts.append((use_candidate, ct))
        hydrogen_cts = [ct for use_candidate, ct in network_cts if not use_candidate]
        if not hydrogen_cts:
            _, browser = session.start_browser('headless', extra=('--disk-cache-dir=/profile/ct-probe-cache',))
            probe = json.loads(session.sidecar(['python3', '-B', '/witness/peer.py', 'observe'], mounts, timeout=90))
            if browser.wait(timeout=15) != 0:
                raise RuntimeError('browser did not exit cleanly')
            browser = None
            if probe['response'].get('fromDiskCache'):
                raise ValueError('expected a live network observation for Hydrogen CT baseline')
            hydrogen_cts.append(probe['response'].get('securityDetails', {}).get('certificateTransparencyCompliance'))
        expected_network_ct = hydrogen_cts[0]
        if expected_network_ct not in ('not-compliant', 'unknown') or any(ct != expected_network_ct for _, ct in network_cts):
            raise ValueError(f'unexpected network CT compliance: expected {expected_network_ct!r}, observed {network_cts!r}')
        result = {'run_dir': str(run_dir), 'network': observations[0], 'cached': observations[1]}
        if args.sparse:
            result['disjoint'], result['overlap'] = observations[2:]
        print(json.dumps(result, indent=2))
    finally:
        if browser is not None and browser.poll() is None:
            browser.kill()
            browser.wait()
        if session is not None:
            session.close()
        else:
            launch.run(['docker', 'rm', '-f', name])


if __name__ == '__main__':
    run_interruptible(main)
