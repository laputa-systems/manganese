"""Observe partial document caching across frozen browser restarts."""

import argparse
from contextlib import ExitStack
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
ETAG = '"sparse-entity"'


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Ctrl-C closes the browser and exits by SIGINT.')
    parser.add_argument('root', type=Path, help='fresh scratch directory for the profile and cache')
    parser.add_argument('--frozen-browser', type=Path, help='extracted Hydrogen chrome executable')
    parser.add_argument('--mixed', action='store_true', help='substitute the candidate for the middle browser')
    args = parser.parse_args()
    if args.mixed and args.frozen_browser is None:
        parser.error('--mixed requires --frozen-browser')
    root = args.root.resolve(strict=True)
    profile, disk = root / 'profile', root / 'disk'
    fixture.LOG = root / 'relays.jsonl'
    requests = []
    probes = []
    observations = []

    class Origin(fixture.HTTP):
        protocol_version = 'HTTP/1.1'

        def do_GET(self):
            if self.path not in ('/entity', '/probe'):
                self.send_error(404)
                return
            value = self.headers.get('Range')
            entry = {'path': self.path, 'range': value, 'if_range': self.headers.get('If-Range'),
                     'if_none_match': self.headers.get('If-None-Match')}
            (probes if self.path == '/probe' else requests).append(entry)
            if self.headers.get('If-None-Match') == ETAG:
                self.send_response(304, 'Not Modified')
                self.send_header('Cache-Control', 'max-age=3600')
                self.send_header('ETag', ETAG)
                self.send_header('Connection', 'close')
                self.end_headers()
                return
            match = re.fullmatch(r'bytes=(\d+)-(\d*)', value) if value else None
            if value and not match:
                raise ValueError(f'unexpected range {value!r}')
            if match:
                start = int(match.group(1))
                end = int(match.group(2)) if match.group(2) else len(ENTITY) - 1
                if not 0 <= start <= end < len(ENTITY):
                    raise ValueError(f'invalid range {value!r}')
                body = ENTITY[start:end + 1]
                self.send_response(206, 'Partial Content')
                self.send_header('Content-Range', f'bytes {start}-{end}/{len(ENTITY)}')
            else:
                body = ENTITY
                self.send_response(200, 'OK')
            self.send_header('Content-Type', 'text/plain')
            self.send_header('Cache-Control', 'no-store' if self.path == '/probe' else 'max-age=3600')
            self.send_header('ETag', ETAG)
            self.send_header('Accept-Ranges', 'bytes')
            self.send_header('Content-Length', str(len(body)))
            self.send_header('Connection', 'close')
            self.end_headers()
            self.wfile.write(body)

    def stop_server(server, worker):
        server.shutdown()
        worker.join()

    def navigate(client: Cdp, requested: str | None, expected_body: bytes, expected_cached: bool, expected_requests: list):
        page = client.page()
        client.send('Network.enable', session=page)
        client.send('Network.setExtraHTTPHeaders', {'headers': {'Range': requested} if requested else {}}, session=page)
        navigation = client.send('Page.navigate', {'url': 'http://forms.test/entity'}, session=page)
        response = client.wait_event('Network.responseReceived', session=page)
        finished = client.wait_event('Network.loadingFinished', session=page)
        loader = navigation['loaderId']
        if response['requestId'] != loader or finished['requestId'] != loader:
            raise ValueError('navigation and response identifiers differ')
        body = client.send('Network.getResponseBody', {'requestId': loader}, session=page)
        headers = response['response']
        result = {'range': requested, 'status': headers['status'], 'fromDiskCache': headers['fromDiskCache'],
                  'headers': headers['headers'], 'body': body, 'requests': list(requests)}
        observations.append(result)
        (root / 'observations.json').write_text(json.dumps(observations, indent=2))
        print(json.dumps({key: value for key, value in result.items() if key != 'body'}), file=sys.stderr, flush=True)
        expected_status = 206 if requested else 200
        if (headers['status'], headers['fromDiskCache'], body, requests) != (
            expected_status, expected_cached, {'body': expected_body.decode('ascii'), 'base64Encoded': False}, expected_requests
        ):
            raise ValueError(f'unexpected navigation result: {result}')
        normalized = {key.lower(): value for key, value in headers['headers'].items()}
        expected_range = requested.replace('=', ' ') + f'/{len(ENTITY)}' if requested else None
        if (normalized.get('content-range'), normalized.get('etag'), normalized.get('content-length')) != (
            expected_range, ETAG, str(len(expected_body))
        ):
            raise ValueError(f'unexpected response headers: {normalized}')

    def inspect_sparse(snapshot: Path, end: int, *, hydrogen: bool) -> None:
        paths = list(snapshot.rglob('*_s'))
        if len(paths) != 1:
            raise ValueError(f'expected one sparse stream, got {paths}')
        data = paths[0].read_bytes()
        magic, version, key_length = struct.unpack_from('<QII', data)
        if (magic, version) != (0xfcfb6d1ba7725c30, 9):
            raise ValueError('unexpected sparse stream header')
        offset = 24 + key_length
        coverage = bytearray(end)
        blocks = []
        while offset < len(data):
            magic, start, length, crc, reserved = struct.unpack_from('<QqQII', data, offset)
            offset += 32
            body = data[offset:offset + length]
            if (magic, reserved, len(body), zlib.crc32(body), body) != (
                0xeb97bf016553676b, 0, length, crc, ENTITY[start:start + length]
            ) or start < 0 or start + length > end:
                raise ValueError(f'invalid sparse block at {start}, length {length}')
            coverage[start:start + length] = b'\x01' * length
            blocks.append({'offset': start, 'length': length, 'crc32': crc})
            offset += length
        if offset != len(data) or any(value != 1 for value in coverage):
            raise ValueError('sparse stream does not cover the expected bytes')
        metadata = paths[0].with_name(paths[0].name[:-2] + '_0').read_bytes()
        position = metadata.index(b'HTTP/1.1 206 Partial Content') - 40
        flags, extra = struct.unpack_from('<II', metadata, position + 4)
        expected_flags = (0x80040003, 6) if hydrogen else (0x80000003, 4)
        if (flags, extra) != expected_flags:
            raise ValueError(f'unexpected response flags {flags:#x}, {extra:#x}')
        (snapshot / 'sparse-layout.json').write_text(json.dumps({'flags': flags, 'extra': extra, 'blocks': blocks}, indent=2))

    def probe(client: Cdp, before_enable: bool):
        page = client.page()
        if not before_enable:
            client.send('Network.enable', session=page)
        client.send('Network.setExtraHTTPHeaders', {'headers': {'Range': 'bytes=0-9'}}, session=page)
        if not before_enable:
            client.send('Network.disable', session=page)
        client.send('Network.enable', session=page)
        navigation = client.send('Page.navigate', {'url': 'http://forms.test/probe'}, session=page)
        response = client.wait_event('Network.responseReceived', session=page)
        client.wait_event('Network.loadingFinished', session=page)
        if response['requestId'] != navigation['loaderId']:
            raise ValueError('probe response identifier differs')
        print(f'header probe before_enable={before_enable}: {probes[-1]}', file=sys.stderr, flush=True)
        expected = {'path': '/probe', 'range': 'bytes=0-9' if before_enable else None,
                    'if_range': None, 'if_none_match': None}
        if probes[-1] != expected or response['response']['status'] != (206 if before_enable else 200):
            raise ValueError(f'unexpected header probe: {probes[-1]}, {response}')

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
        def entry(value, if_range=None, if_none_match=None):
            return {'path': '/entity', 'range': value, 'if_range': if_range, 'if_none_match': if_none_match}

        first = [entry('bytes=0-65535')]
        disjoint = first + [entry('bytes=131072-196607', ETAG)]
        overlap = disjoint + [entry('bytes=65536-131071', ETAG)]
        complete = overlap + [entry('bytes=0-196607', if_none_match=ETAG), entry('bytes=196608-262143', ETAG)]
        with browser_session(args.frozen_browser, profile, disk, relay) as client:
            navigate(client, 'bytes=0-65535', ENTITY[:65536], False, first)
        shutil.copytree(disk, root / 'first-disk')
        inspect_sparse(root / 'first-disk', 65536, hydrogen=args.frozen_browser is not None)
        middle = None if args.mixed else args.frozen_browser
        with browser_session(middle, profile, disk, relay) as client:
            navigate(client, 'bytes=0-65535', ENTITY[:65536], True, first)
            navigate(client, 'bytes=131072-196607', ENTITY[131072:196608], False, disjoint)
            navigate(client, 'bytes=32768-163839', ENTITY[32768:163840], True, overlap)
        shutil.copytree(disk, root / 'overlap-disk')
        inspect_sparse(root / 'overlap-disk', 196608, hydrogen=middle is not None)
        with browser_session(args.frozen_browser, profile, disk, relay) as client:
            navigate(client, None, ENTITY, False, complete)
            probe(client, True)
            probe(client, False)
        with browser_session(middle, profile, disk, relay) as client:
            navigate(client, None, ENTITY, True, complete)


if __name__ == '__main__':
    run_interruptible(main)
