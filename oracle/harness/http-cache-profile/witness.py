"""Compare documents and fetched resources across Simple Cache profile handoffs."""

from argparse import ArgumentParser
from contextlib import ExitStack
import gzip
import hashlib
import json
import os
from pathlib import Path
import sys
from threading import Thread
from time import monotonic, time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'devtools-endpoint'))
from document_cache_restart import Cdp, browser_session, fixture, run_interruptible


ORIGIN = 'http://forms.test'
ETAG = '"resource-revalidation"'
DOCUMENTS = ('first', 'second')
CACHE_BYTES = 32 * 1024 * 1024
SMALL_ENTRIES = 300
HIGH_WATERMARK = CACHE_BYTES - CACHE_BYTES // 20
PRESSURE_BODY = b'<!-- eviction -->' * (3 * 1024 * 1024 // len(b'<!-- eviction -->'))


def open_page(client: Cdp, frozen: Path | None) -> str:
    page = client.page()
    if frozen is not None:
        client.send('Runtime.enable', session=page, timeout=5)
        client.wait_event('Runtime.executionContextCreated', session=page, timeout=5)
        assert client.evaluate(page, 'location.href', timeout=5) == 'about:blank'
    client.send('Network.enable', session=page, timeout=5)
    return page


def navigate(client: Cdp, page: str, path: str, hit: bool) -> dict[str, object]:
    result = client.send('Page.navigate', {'url': f'{ORIGIN}/{path}'}, session=page, timeout=5)
    loader = result['loaderId']
    response = document_event(client, page, 'Network.responseReceived', loader)['response']
    document_event(client, page, 'Network.loadingFinished', loader)
    assert response['fromDiskCache'] is hit, (path, hit, response)
    assert response['status'] == 200, (path, response)
    body = client.send('Network.getResponseBody', {'requestId': loader}, session=page, timeout=5)
    assert body == {'body': f'<p>{path}</p>', 'base64Encoded': False}, body
    return result


def document_event(client: Cdp, page: str, method: str, loader: object) -> dict[str, object]:
    deadline = monotonic() + 5
    while (remaining := deadline - monotonic()) > 0:
        event = client.wait_event(method, session=page, timeout=remaining)
        if event.get('requestId') == loader:
            return event
    raise TimeoutError(f'{method} for document {loader}')


def fetch(client: Cdp, page: str, navigation: dict[str, object], frozen: Path | None,
          path: str, language: str, body: str | int) -> None:
    length_only = isinstance(body, int)
    if frozen:
        observe = '(await response.arrayBuffer()).byteLength' if length_only else 'await response.text()'
        expression = f'''fetch({json.dumps('/' + path)}, {{
            headers: {{'Accept-Language': {json.dumps(language)}}}
        }}).then(async response => [response.status, {observe}])'''
        actual = client.evaluate(page, expression, timeout=5)
    else:
        command = 'resource-length' if length_only else 'resource'
        print(command, navigation['frameId'], navigation['loaderId'], path, language, flush=True)
        actual = json.loads(input())
    assert actual == [200, body], (path, language, actual, body)


def stop(server: fixture.Server, worker: Thread) -> None:
    server.shutdown()
    worker.join()


def entry_path(cache: Path, path: str) -> Path:
    key = f'1/0/_dk_{ORIGIN} {ORIGIN} {ORIGIN}/{path}'.encode()
    digest = hashlib.sha1(key).digest()
    return cache / f'{int.from_bytes(digest[:8], "little"):016x}_0'


def evict(root: Path, writer: Path | None, reader: Path | None, relay: str,
          requests: list[tuple[str, str | None, str | None]]) -> None:
    profile, disk = root / 'profile', root / 'disk'
    (profile / 'Default').mkdir(parents=True)
    print('case', root, relay, flush=True)
    cache = disk / 'Default/Cache/Cache_Data'
    victim, younger = 'pressure-victim', 'pressure-younger'
    tiny = 'pressure-tiny'
    with browser_session(writer, profile, disk, relay, disk_size=CACHE_BYTES) as client:
        page = open_page(client, writer)
        document = navigate(client, page, 'second', False)
        for path, size in ((victim, len(PRESSURE_BODY)), (younger, len(PRESSURE_BODY)), (tiny, 1)):
            fetch(client, page, document, writer, path, 'en', size)
    for path, atime in ((tiny, 1), (victim, 2), (younger, int(time()) - 3600)):
        entry = entry_path(cache, path)
        os.utime(entry, (atime, entry.stat().st_mtime))
    (cache / 'index-dir/the-real-index').unlink(missing_ok=True)

    fillers = [f'pressure-{i}' for i in range(8)]
    trigger = 'pressure-trigger'
    with browser_session(writer, profile, disk, relay, disk_size=CACHE_BYTES) as client:
        page = open_page(client, writer)
        document = navigate(client, page, 'second', True)
        for path in fillers:
            fetch(client, page, document, writer, path, 'en', len(PRESSURE_BODY))
        fetch(client, page, document, writer, trigger, 'en', 1024 * 1024)
    fetched = ('second', victim, younger, tiny, *fillers, trigger)
    evicted = [path for path in fetched if not entry_path(cache, path).is_file()]
    assert evicted == [victim], evicted

    with browser_session(reader, profile, disk, relay, disk_size=CACHE_BYTES) as client:
        page = open_page(client, reader)
        document = navigate(client, page, 'second', True)
        fetch(client, page, document, reader, tiny, 'en', 1)
        fetch(client, page, document, reader, younger, 'en', len(PRESSURE_BODY))
        fetch(client, page, document, reader, victim, 'en', len(PRESSURE_BODY))
    assert requests == [(path, None, None) for path in ('second', victim, younger, tiny, *fillers, trigger, victim)], requests
    name = 'Hydrogen' if writer else 'Manganese'
    print(f'{name} eviction at 32 MiB: older large entry removed, oldest small and younger large entries survive',
          file=sys.stderr, flush=True)


def populate(root: Path, writer: Path | None, reader: Path | None, relay: str,
             requests: list[tuple[str, str | None, str | None]]) -> None:
    profile, disk = root / 'profile', root / 'disk'
    (profile / 'Default').mkdir(parents=True)
    print('case', root, relay, flush=True)
    cache = disk / 'Default/Cache/Cache_Data'
    smalls = [f'pressure-small-{i}' for i in range(SMALL_ENTRIES)]
    extra = 'pressure-small-extra'
    with browser_session(writer, profile, disk, relay, disk_size=CACHE_BYTES) as client:
        page = open_page(client, writer)
        document = navigate(client, page, 'second', False)
        for path in smalls:
            fetch(client, page, document, writer, path, 'en', 1)
    with browser_session(reader, profile, disk, relay, disk_size=CACHE_BYTES) as client:
        page = open_page(client, reader)
        document = navigate(client, page, 'second', True)
        fetch(client, page, document, reader, extra, 'en', 1)
    evicted = [path for path in ('second', *smalls, extra) if not entry_path(cache, path).is_file()]
    assert not evicted, f'{len(evicted)} of {SMALL_ENTRIES} small entries evicted under the byte limit'
    with browser_session(writer, profile, disk, relay, disk_size=CACHE_BYTES) as client:
        page = open_page(client, writer)
        document = navigate(client, page, 'second', True)
        for path in (smalls[0], smalls[-1], extra):
            fetch(client, page, document, writer, path, 'en', 1)
    assert requests == [(path, None, None) for path in ('second', *smalls, extra)], requests[-5:]
    name = 'Hydrogen' if reader else 'Manganese'
    print(f'{name} write beside {SMALL_ENTRIES} small entries under 32 MiB: every entry survives',
          file=sys.stderr, flush=True)

    fillers = [f'pressure-{i}' for i in range(10)]
    with browser_session(writer, profile, disk, relay, disk_size=CACHE_BYTES) as client:
        page = open_page(client, writer)
        document = navigate(client, page, 'second', True)
        for path in fillers:
            fetch(client, page, document, writer, path, 'en', len(PRESSURE_BODY))
    (cache / 'index-dir/the-real-index').unlink(missing_ok=True)
    last_used = int(time()) - 3600
    for entry in cache.glob('*_0'):
        os.utime(entry, (last_used, entry.stat().st_mtime))
    sizes = [entry.stat().st_size for entry in cache.glob('*_0')]
    raw, rounded = sum(sizes), sum((size + 255) // 256 * 256 for size in sizes)
    overhead = entry_path(cache, smalls[0]).stat().st_size - 1
    boundary = HIGH_WATERMARK - raw - (rounded - raw) // 2
    trigger = f'pressure-fill-{boundary - overhead}'
    assert rounded < HIGH_WATERMARK and rounded - raw > 8192 and boundary < CACHE_BYTES // 8, (raw, rounded, boundary)
    with browser_session(reader, profile, disk, relay, disk_size=CACHE_BYTES) as client:
        page = open_page(client, reader)
        document = navigate(client, page, 'second', True)
        fetch(client, page, document, reader, trigger, 'en', boundary - overhead)
    stored = raw + entry_path(cache, trigger).stat().st_size
    evicted = [path for path in ('second', *smalls, extra, *fillers, trigger) if not entry_path(cache, path).is_file()]
    assert len(evicted) == 1 and evicted[0] in fillers, (evicted, raw, rounded, stored)
    print(f'{name} rounds entry sizes at the watermark: one large entry evicted',
          file=sys.stderr, flush=True)


def clear(root: Path, clearer: Path | None, peer: Path | None, relay: str,
          requests: list[tuple[str, str | None, str | None]]) -> None:
    profile, disk = root / 'profile', root / 'disk'
    (profile / 'Default').mkdir(parents=True)
    print('case', root, relay, flush=True)
    cache = disk / 'Default/Cache/Cache_Data'
    with browser_session(peer, profile, disk, relay) as client:
        page = open_page(client, peer)
        document = navigate(client, page, 'first', False)
        fetch(client, page, document, peer, 'vary', 'en', 'language=en;cookie=cache=fixture')
    assert all(entry_path(cache, path).is_file() for path in ('first', 'vary'))

    with browser_session(clearer, profile, disk, relay) as client:
        page = open_page(client, clearer)
        document = navigate(client, page, 'first', True)
        fetch(client, page, document, clearer, 'vary', 'en', 'language=en;cookie=cache=fixture')
        other_page = open_page(client, clearer)
        client.send('Network.clearBrowserCache', session=other_page, timeout=5)
        navigate(client, page, 'second', False)
    assert not any(entry_path(cache, path).exists() for path in ('first', 'vary'))
    assert entry_path(cache, 'second').is_file()

    with browser_session(peer, profile, disk, relay) as client:
        page = open_page(client, peer)
        document = navigate(client, page, 'second', True)
        fetch(client, page, document, peer, 'vary', 'en', 'language=en;cookie=cache=fixture')
        navigate(client, page, 'first', False)
    assert requests == [('first', None, None), ('vary', 'en', None), ('second', None, None),
                        ('vary', 'en', None), ('first', None, None)], requests
    name = 'Hydrogen' if clearer else 'Manganese'
    print(f'{name} clear: document and resource removed, new document hits after reopen, profile cookie survives',
          file=sys.stderr, flush=True)


def run(root: Path, browser: Path, candidate_first: bool) -> None:
    profile, disk = root / 'profile', root / 'disk'
    (profile / 'Default').mkdir(parents=True)
    fixture.LOG = root / 'relays.jsonl'
    requests: list[tuple[str, str | None, str | None]] = []

    class Origin(fixture.HTTP):
        protocol_version = 'HTTP/1.1'

        def do_GET(self) -> None:
            path = self.path.removeprefix('/')
            pressure = path.startswith('pressure-')
            if path not in (*DOCUMENTS, 'vary', 'stale', 'torn') and not pressure:
                self.send_error(404)
                return
            language = self.headers.get('Accept-Language') if path == 'vary' else None
            validator = self.headers.get('If-None-Match')
            requests.append((path, language, validator))
            self.send_response(304 if validator == ETAG else 200, 'Fine')
            self.send_header('Cache-Control', 'max-age=0' if path == 'stale' and not validator else 'max-age=3600')
            if path == 'stale':
                self.send_header('ETag', ETAG)
            self.send_header('Connection', 'close')
            if validator == ETAG:
                self.end_headers()
                return
            if path == 'vary':
                self.send_header('Vary', 'Accept-Language, Cookie')
            if pressure:
                self.send_header('Content-Type', 'text/plain')
                size = (int(path.removeprefix('pressure-fill-')) if path.startswith('pressure-fill-')
                        else 1 if path == 'pressure-tiny' or path.startswith('pressure-small-')
                        else 1024 * 1024 if path == 'pressure-trigger' else None)
                wire = PRESSURE_BODY[:size]
            elif path in DOCUMENTS:
                self.send_header('Content-Type', 'text/html')
                if path == 'first':
                    self.send_header('Set-Cookie', 'cache=fixture; Path=/; Max-Age=3600')
                wire = f'<p>{path}</p>'.encode()
            else:
                self.send_header('Content-Type', 'text/plain')
                self.send_header('Content-Encoding', 'gzip')
                count = sum(name == 'torn' for name, _, _ in requests)
                cookie = self.headers.get('Cookie')
                body = f'language={language};cookie={cookie}' if language else f'torn-{count}' if path == 'torn' else path
                wire = gzip.compress(body.encode(), mtime=0)
            self.send_header('Content-Length', str(len(wire)))
            self.end_headers()
            self.wfile.write(wire)

    with ExitStack() as cleanup:
        origin = cleanup.enter_context(fixture.Server(('127.0.0.1', 0), Origin))
        socks = cleanup.enter_context(fixture.Server(('127.0.0.1', 0), fixture.Socks))
        fixture.Socks.http_address = origin.server_address
        for server in (origin, socks):
            worker = Thread(target=server.serve_forever)
            worker.start()
            cleanup.callback(stop, server, worker)
        relay = f'127.0.0.1:{socks.server_address[1]}'
        print('case', root, relay, flush=True)
        writer, reader = (None, browser) if candidate_first else (browser, None)
        for phase, implementation in enumerate((writer, reader, writer)):
            with browser_session(implementation, profile, disk, relay) as client:
                page = open_page(client, implementation)
                for path in DOCUMENTS:
                    navigation = navigate(client, page, path, phase != 0)
                    if path == 'first':
                        if phase < 2:
                            fetch(client, page, navigation, implementation, 'vary', 'en', 'language=en;cookie=cache=fixture')
                        if phase > 0:
                            fetch(client, page, navigation, implementation, 'vary', 'fr', 'language=fr;cookie=cache=fixture')
                    else:
                        fetch(client, page, navigation, implementation, 'stale', 'en', 'stale')
                        fetch(client, page, navigation, implementation, 'torn', 'en', f'torn-{1 if phase == 0 else 2}')
            if phase == 0:
                cache = disk / 'Default/Cache/Cache_Data'
                entry = entry_path(cache, 'torn')
                stored = entry.read_bytes()
                assert f'{ORIGIN}/torn'.encode() in stored, entry
                entry.write_bytes(stored[:-12])
                index = cache / 'index-dir/the-real-index'
                assert index.is_file() is (writer is not None), index
                index.parent.mkdir(exist_ok=True)
                index.write_bytes(b'damaged Simple Cache index')

        expected = [('first', None, None), ('vary', 'en', None), ('second', None, None),
                    ('stale', None, None), ('torn', None, None), ('vary', 'fr', None),
                    ('stale', None, ETAG), ('torn', None, None)]
        assert requests == expected, (requests, expected)
        writer_name = 'Manganese' if candidate_first else 'Hydrogen'
        print(f'{writer_name} writer: two documents, Vary miss, 304, torn entry miss, corrupt index, final hits',
              file=sys.stderr, flush=True)
        requests.clear()
        evict(root / 'eviction', writer, reader, relay, requests)
        requests.clear()
        populate(root / 'populated', writer, reader, relay, requests)
        requests.clear()
        clear(root / 'clear', writer, reader, relay, requests)


def main() -> None:
    parser = ArgumentParser(description=__doc__, epilog='The browser_session Rust test supplies the candidate. '
                            'Ctrl-C closes the witness and exits by SIGINT. A second Ctrl-C forces exit.')
    parser.add_argument('root', type=Path, help='fresh scratch directory')
    parser.add_argument('browser', type=Path, help='verified Hydrogen executable')
    args = parser.parse_args()
    for candidate_first in (False, True):
        run(args.root / ('candidate-first' if candidate_first else 'frozen-first'), args.browser, candidate_first)


if __name__ == '__main__':
    run_interruptible(main, force_on_second=True)
