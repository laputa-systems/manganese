"""Capture encoded partial-response cache behavior across browser restarts."""

import argparse
import base64
import gzip
import hashlib
import json
from pathlib import Path
import struct
import sys
from time import monotonic, sleep

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
sys.path.insert(0, str(ROOT / 'oracle/harness/https'))
import fixture
import launch
from witness_signals import run_interruptible

PLAIN = b''.join(hashlib.sha256(str(index).encode()).hexdigest().encode() for index in range(4096))


def inspect(cache: Path, encoded: bytes) -> list[dict]:
    files = []
    for path in sorted(cache.rglob('*')):
        if path.is_file():
            data = path.read_bytes()
            item = {'path': str(path.relative_to(cache)), 'size': len(data),
                    'encoded_prefix_offset': data.find(encoded[:65536]), 'encoded_offset': data.find(encoded),
                    'sha256': hashlib.sha256(data).hexdigest()}
            for status in (b'HTTP/1.1 200', b'HTTP/1.1 206'):
                if status in data:
                    position = data.index(status) - 40
                    size, flags, extra = struct.unpack_from('<III', data, position)
                    item.update({'metadata_size': size, 'flags': flags, 'extra_flags': extra})
            files.append(item)
    return files


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Example: python3 -B oracle/harness/http-cache-encoded-partial/witness.py /path/to/verified/browser --mode truncated. Ctrl-C stops the session and exits by SIGINT; a second Ctrl-C forces exit.')
    parser.add_argument('browser_root', type=Path, help='verified extracted Hydrogen browser root')
    parser.add_argument('--mode', choices=('member', 'prefix', 'truncated'), required=True, help='encoded response scenario')
    parser.add_argument('--candidate', type=Path, help='document-service executable for candidate sessions')
    parser.add_argument('--actors', choices=('native', 'candidate', 'candidate-first', 'candidate-reader', 'candidate-final'), default='native', help='select candidate and Hydrogen sessions')
    args = parser.parse_args()
    if args.actors != 'native' and args.candidate is None:
        parser.error('--actors requires --candidate')
    browser_root = args.browser_root.resolve(strict=True)
    if browser_root.parent.name != '0103d7fded225b8c03883cb82fd15887939facafaba33d75d7831dcb2fa926e7' or not (browser_root.parent / 'verified').is_file():
        raise ValueError('browser root is not the pinned verified Hydrogen extraction')
    run_dir = launch.new_run_dir('http-cache-encoded-partial', 'headless')
    files = run_dir / 'fixture'
    files.mkdir()
    (files / 'mode').write_text(args.mode)
    if args.candidate:
        _cases, policy, _trust, _moment = fixture.sample()
        (files / 'root.der').write_bytes(base64.b64decode(policy['CACertificates'][0]))
    launch.ensure_probe_image()
    name = f'manganese-cache-encoded-{run_dir.name}'
    session = None
    browser = None
    try:
        session = launch.Session(run_dir, browser_root, name)
        mounts = {ROOT / 'oracle/harness/http-cache-encoded-partial': '/witness:ro', files: '/fixture'}
        if args.candidate:
            cache = session.profile / 'cache'
            cache.mkdir()
            mounts.update({args.candidate.resolve(strict=True): '/document-service:ro', session.profile: '/profile', cache: '/tmp/cache'})
        session.sidecar(['python3', '-B', '/witness/peer.py', 'serve'], mounts, detach=True)
        deadline = monotonic() + 15
        while not (files / 'ready').exists():
            if monotonic() >= deadline:
                raise TimeoutError('peer did not become ready')
            sleep(0.05)
        encoded = (files / 'encoded').read_bytes()
        if gzip.decompress(encoded) != (PLAIN[:65536] if args.mode == 'member' else PLAIN):
            raise ValueError('fixture gzip member differs')
        observations = []
        snapshots = []
        actors = {'native': (False, False, False), 'candidate': (True, True, True),
                  'candidate-first': (True, False, False), 'candidate-reader': (False, True, False),
                  'candidate-final': (False, False, True)}[args.actors]
        for index, use_candidate in enumerate(actors):
            if not use_candidate:
                _, browser = session.start_browser('headless', extra=('--disk-cache-dir=/profile/cache',))
            output = session.sidecar(['python3', '-B', '/witness/peer.py', 'candidate' if use_candidate else 'observe'], mounts, timeout=90)
            observation = json.loads(output)
            if browser is not None and browser.wait(timeout=15) != 0:
                raise RuntimeError('browser did not exit cleanly')
            browser = None
            body = observation.pop('body')
            if body is not None:
                actual = base64.b64decode(body['body']) if body['base64Encoded'] else body['body'].encode('utf-8')
                observation['body_length'] = len(actual)
                observation['body_sha256'] = hashlib.sha256(actual).hexdigest()
                observation['matches_full'] = actual == (PLAIN[:65536] if args.mode == 'member' else PLAIN)
                observation['matches_plain_prefix'] = PLAIN.startswith(actual)
            observations.append(observation)
            snapshots.append(inspect(session.profile / 'cache', encoded))
        requests = [json.loads(line) for line in (files / 'requests.jsonl').read_text().splitlines()]
        served = [json.loads(line) for line in (files / 'served.jsonl').read_text().splitlines()]
        fields = []
        for request in requests:
            headers = dict(line.split(':', 1) for line in request.split('\r\n')[1:] if ':' in line)
            headers = {key.lower(): value.strip() for key, value in headers.items()}
            fields.append((headers.get('range'), headers.get('if-range'), headers.get('if-none-match'),
                           headers.get('accept-encoding')))
        streams = [[item for item in snapshot if item['path'].endswith(('_0', '_s'))] for snapshot in snapshots]
        if args.mode == 'truncated':
            if [(item['status'], item['bytes'], item['declared']) for item in served] != [('200 OK', 65536, len(encoded)), ('200 OK', len(encoded), len(encoded))]:
                raise ValueError(f'unexpected truncated response bytes: {served}')
            if fields != [(None, None, None, 'gzip, deflate')] * 2:
                raise ValueError(f'unexpected truncated requests: {fields}')
            if [item['ended']['method'] for item in observations] != ['Network.loadingFailed', 'Network.loadingFinished', 'Network.loadingFinished']:
                raise ValueError('unexpected truncated loading sequence')
            if observations[0]['ended']['params']['errorText'] != 'net::ERR_CONTENT_LENGTH_MISMATCH':
                raise ValueError('unexpected truncated failure')
            if streams[0] or any(len(stream) != 1 or not stream[0]['path'].endswith('_0') for stream in streams[1:]):
                raise ValueError(f'unexpected truncated cache files: {streams}')
            expected_metadata = (0x80000003, 4) if actors[1] else (0x80040003, 6)
            if any(stream[0]['encoded_offset'] < 0 or (stream[0]['flags'], stream[0]['extra_flags']) != expected_metadata for stream in streams[1:]):
                raise ValueError(f'complete encoded cache entry differs: {streams}')
            if [item['response']['fromDiskCache'] for item in observations] != [False, False, True] or not all(item['matches_full'] for item in observations[1:]):
                raise ValueError('recovered gzip response differs')
        else:
            end = len(encoded) - 1 if args.mode == 'member' else 65535
            if [(item['status'], item['bytes'], item['declared']) for item in served] != [('206 Partial Content', end + 1, end + 1)] * 3:
                raise ValueError(f'unexpected range response bytes: {served}')
            if fields != [(f'bytes=0-{end}', None, None, 'identity')] * 3:
                raise ValueError(f'unexpected range requests: {fields}')
            if any(item['response'] is not None or item['ended']['method'] != 'Network.loadingFailed' or
                   item['ended']['params']['errorText'] != 'net::ERR_CONTENT_DECODING_FAILED' or
                   item['ended']['params']['canceled'] is not False for item in observations) or any(streams):
                raise ValueError('unexpected encoded range result')
        result = {'run_dir': str(run_dir), 'mode': args.mode, 'actors': args.actors, 'plain_length': len(PLAIN),
                  'encoded_length': len(encoded), 'encoded_sha256': hashlib.sha256(encoded).hexdigest(),
                  'requests': requests, 'served': served, 'observations': observations, 'snapshots': snapshots}
        (files / 'result.json').write_text(json.dumps(result, indent=2))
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
