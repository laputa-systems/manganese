"""Observe resumption of a truncated document across a frozen browser restart."""

import argparse
from contextlib import ExitStack
import hashlib
import json
from pathlib import Path
import re
import shutil
import struct
import sys
from threading import Thread
import zlib

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'devtools-endpoint'))
from document_cache_restart import Cdp, browser_session, fixture, run_interruptible

ENTITY = ''.join(chr(33 + ((index * 37 + index // 251) % 90)) for index in range(262144)).encode('ascii')
PREFIX = 65536
ETAG = '"truncated-entity"'
NEW_ETAG = '"new-entity"'


def main():
    parser = argparse.ArgumentParser(description=__doc__, epilog='Ctrl-C closes the browser and exits by SIGINT.')
    parser.add_argument('root', type=Path, help='fresh scratch directory for the profile and cache')
    parser.add_argument('--frozen-browser', type=Path, help='extracted Hydrogen chrome executable')
    parser.add_argument('--mixed', action='store_true', help='use both the candidate and Hydrogen')
    parser.add_argument('--candidate-first', action='store_true', help='in a mixed run, let the candidate write the prefix')
    parser.add_argument('--changed-etag', action='store_true', help='replace the entity before the restart')
    args = parser.parse_args()
    if (args.mixed and args.frozen_browser is None) or (args.candidate_first and not args.mixed):
        parser.error('--mixed requires --frozen-browser, and --candidate-first requires --mixed')
    writer = None if args.candidate_first else args.frozen_browser
    resumer = None if args.mixed and not args.candidate_first else args.frozen_browser
    root = args.root.resolve(strict=True)
    profile, disk = root / 'profile', root / 'disk'
    fixture.LOG = root / 'relays.jsonl'
    requests = []
    replacement = bytes(byte ^ 1 for byte in ENTITY)

    class Origin(fixture.HTTP):
        protocol_version = 'HTTP/1.1'

        def do_GET(self):
            if self.path != '/entity':
                self.send_error(404)
                return
            value = self.headers.get('Range')
            validator = self.headers.get('If-Range')
            requests.append({'path': self.path, 'range': value, 'if_range': validator,
                             'if_none_match': self.headers.get('If-None-Match')})
            first = len(requests) == 1
            changed = args.changed_etag and not first
            entity = replacement if changed else ENTITY
            etag = NEW_ETAG if changed else ETAG
            match = re.fullmatch(r'bytes=(\d+)-(\d*)', value) if value else None
            if value and not match:
                raise ValueError(f'unexpected range {value!r}')
            if match and (validator is None or validator == etag):
                start = int(match.group(1))
                end = int(match.group(2)) if match.group(2) else len(entity) - 1
                if not 0 <= start <= end < len(entity):
                    raise ValueError(f'invalid range {value!r}')
                body = entity[start:end + 1]
                self.send_response(206, 'Partial Content')
                self.send_header('Content-Range', f'bytes {start}-{end}/{len(entity)}')
            else:
                body = entity
                self.send_response(200, 'OK')
            self.send_header('Content-Type', 'text/plain')
            self.send_header('Cache-Control', 'max-age=3600')
            self.send_header('ETag', etag)
            self.send_header('Accept-Ranges', 'bytes')
            self.send_header('Content-Length', str(len(body)))
            self.send_header('Connection', 'close')
            self.end_headers()
            self.wfile.write(body[:PREFIX] if first else body)
            self.wfile.flush()
            self.close_connection = True

    def stop_server(server, worker):
        server.shutdown()
        worker.join()

    def navigate(client: Cdp, phase: str):
        failed = phase == 'failed'
        page = client.page()
        client.send('Network.enable', session=page)
        navigation = client.send('Page.navigate', {'url': 'http://forms.test/entity'}, session=page)
        response = client.wait_event('Network.responseReceived', session=page)
        ended = client.wait_event('Network.loadingFailed' if failed else 'Network.loadingFinished', session=page)
        loader = navigation['loaderId']
        if response['requestId'] != loader or ended['requestId'] != loader:
            raise ValueError('navigation and response identifiers differ')
        body = None if failed else client.send('Network.getResponseBody', {'requestId': loader}, session=page)
        result = {'response': response['response'], 'ended': ended, 'body': body, 'requests': list(requests)}
        (root / f'{phase}.json').write_text(json.dumps(result, indent=2))
        print(json.dumps({key: value for key, value in result.items() if key != 'body'}), file=sys.stderr, flush=True)
        first = {'path': '/entity', 'range': None, 'if_range': None, 'if_none_match': None}
        probe = {'path': '/entity', 'range': f'bytes={PREFIX}-{PREFIX}', 'if_range': ETAG, 'if_none_match': None}
        remaining = {'path': '/entity', 'range': f'bytes={PREFIX}-{len(ENTITY) - 1}', 'if_range': ETAG, 'if_none_match': None}
        expected_requests = [first] if failed else [first, probe] + ([] if args.changed_etag else [remaining])
        headers = response['response']
        normalized = {key.lower(): value for key, value in headers['headers'].items()}
        if (headers['status'], headers['statusText'], headers['fromDiskCache'], normalized.get('content-length'),
            normalized.get('etag'), requests) != (
            200, 'OK', phase == 'reopened', str(len(ENTITY)), NEW_ETAG if args.changed_etag and not failed else ETAG,
            expected_requests
        ):
            raise ValueError(f'unexpected {phase} response or requests: {result}')
        if failed:
            if ended.get('errorText') != 'net::ERR_CONTENT_LENGTH_MISMATCH' or ended.get('canceled') is not False:
                raise ValueError(f'unexpected loading failure: {ended}')
        else:
            expected_body = replacement if args.changed_etag else ENTITY
            if body != {'body': expected_body.decode('ascii'), 'base64Encoded': False}:
                raise ValueError(f'{phase}: reconstructed body differs')

    def inspect_truncated():
        cache = root / 'truncated-disk' / 'Default/Cache/Cache_Data'
        paths = [path for path in cache.glob('*_0') if b'http://forms.test/entity' in path.read_bytes()]
        if len(paths) != 1 or list(cache.glob('*_s')):
            raise ValueError(f'unexpected truncated cache streams: {paths}')
        data = paths[0].read_bytes()
        magic, version, key_length = struct.unpack_from('<QII', data)
        if (magic, version) != (0xfcfb6d1ba7725c30, 5):
            raise ValueError('unexpected Simple Cache header')
        key = data[24:24 + key_length]
        body_start = 24 + key_length
        body_end = body_start + PREFIX
        if data[body_start:body_end] != ENTITY[:PREFIX]:
            raise ValueError('persisted prefix differs')
        body_magic, body_flags, body_crc, body_size, body_reserved = struct.unpack_from('<QIIII', data, body_end)
        end_magic, end_flags, meta_crc, meta_size, end_reserved = struct.unpack_from('<QIIII', data, len(data) - 24)
        meta_end = len(data) - 24 - (32 if end_flags & 2 else 0)
        meta_start = body_end + 24
        metadata = data[meta_start:meta_end]
        if (body_magic, body_flags, body_crc, body_size, body_reserved) != (
            0xf4fa6f45970d41d8, 1, zlib.crc32(ENTITY[:PREFIX]), 0, 0
        ) or (end_magic, end_flags, meta_crc, meta_size, end_reserved) != (
            0xf4fa6f45970d41d8, 3, zlib.crc32(metadata), len(metadata), 0
        ) or data[meta_end:len(data) - 24] != hashlib.sha256(key).digest():
            raise ValueError('invalid truncated cache stream footer')
        size, flags, extra = struct.unpack_from('<III', metadata)
        expected_flags = (0x80041003, 6) if writer is not None else (0x80001003, 4)
        if (size, flags, extra) != (len(metadata) - 4, *expected_flags):
            raise ValueError(f'unexpected truncated metadata: size={size}, flags={flags:#x}, extra={extra:#x}')
        if b'HTTP/1.1 200 OK\0' not in metadata or f'Content-Length: {len(ENTITY)}'.encode() not in metadata:
            raise ValueError('truncated metadata lost the original response')
        (root / 'truncated-layout.json').write_text(json.dumps({'key_length': key_length, 'body_length': PREFIX,
            'metadata_length': len(metadata), 'flags': flags, 'extra_flags': extra}, indent=2))

    with ExitStack() as cleanup:
        origin = cleanup.enter_context(fixture.Server(('127.0.0.1', 0), Origin))
        socks = cleanup.enter_context(fixture.Server(('127.0.0.1', 0), fixture.Socks))
        fixture.Socks.http_address = origin.server_address
        for server in (origin, socks):
            worker = Thread(target=server.serve_forever)
            worker.start()
            cleanup.callback(stop_server, server, worker)
        relay = f'127.0.0.1:{socks.server_address[1]}'
        print(relay, flush=True)
        with browser_session(writer, profile, disk, relay) as client:
            navigate(client, 'failed')
        shutil.copytree(disk, root / 'truncated-disk')
        inspect_truncated()
        with browser_session(resumer, profile, disk, relay) as client:
            navigate(client, 'resumed')
        with browser_session(args.frozen_browser, profile, disk, relay) as client:
            navigate(client, 'reopened')


if __name__ == '__main__':
    run_interruptible(main)
