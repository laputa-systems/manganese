"""Compare document cache decisions at a loopback HTTP origin and a browser's CDP endpoint."""

from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import subprocess
import sys
from threading import Event, Thread
from time import monotonic

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'launch'))
from cdp import Cdp


def compare(endpoint: str, origin: ThreadingHTTPServer, requests: list[tuple[int, str | None, str | None, str | None]], validate: bool) -> None:
    client = Cdp.connect(endpoint)
    url = f'http://127.0.0.1:{origin.server_port}/{"validate" if validate else "document"}'
    try:
        steps = ([('cold', 1, 1), ('validate', 2, 1), ('warm', 2, 1), ('bypass', 3, 3)] if validate
                 else [('cold', 1, 1), ('warm', 1, 1), ('bypass', 2, 2), ('after-no-store', 3, 3),
                       ('warm-before-clear', 3, 3), ('clear', 4, 4), ('warm-after-clear', 4, 4)])
        for step, expected, representation in steps:
            page = client.page()
            try:
                client.send('Network.enable', session=page)
                client.send('Network.setCacheDisabled', {'cacheDisabled': step == 'bypass'}, session=page)
                if step == 'clear':
                    other = client.page()
                    try:
                        client.send('Network.clearBrowserCache', session=other)
                    finally:
                        target = client.send('Target.getTargetInfo', session=other)['targetInfo']['targetId']
                        client.send('Target.closeTarget', {'targetId': target})
                navigation = client.send('Page.navigate', {'url': url}, session=page)
                response = client.wait_event('Network.responseReceived', session=page)
                finished = client.wait_event('Network.loadingFinished', session=page)
                loader = navigation['loaderId']
                if response['requestId'] != loader or finished['requestId'] != loader:
                    raise ValueError(f'{step}: the Network events belong to another navigation')
                head = response['response']
                body = client.send('Network.getResponseBody', {'requestId': loader}, session=page)
                actual = (len(requests), head['status'], head['statusText'], head['fromDiskCache'],
                          body, finished['encodedDataLength'])
                wanted = (expected, 200, 'Fine', step.startswith('warm'),
                          {'body': f'origin-{representation}', 'base64Encoded': False},
                          0 if step.startswith('warm') else requests[-1][0])
                if validate:
                    if step == 'validate' and requests[-1][1:3] != ('"one"', 'Tue, 01 Dec 2026 11:00:00 GMT'):
                        raise ValueError(f'{step}: origin validators differ: {requests[-1][1:3]}')
                    if step == 'bypass' and requests[-1][1:] != (None, None, 'proof=yes'):
                        raise ValueError(f'{step}: the unconditional request lacks the cookie from the 304: {requests[-1][1:]}')
                    generation = head['headers'].get('X-Generation')
                    if generation != ('validated' if step in ('validate', 'warm') else 'original'):
                        raise ValueError(f'{step}: wrong representation headers: {generation}')
                if actual != wanted:
                    raise ValueError(f'{step}: expected {wanted}, got {actual}')
            finally:
                target = client.send('Target.getTargetInfo', session=page)['targetInfo']['targetId']
                client.send('Target.closeTarget', {'targetId': target})
    finally:
        client.close()


def clear_during_transfer(endpoint: str, url: str, release: Event, hits: list[None]) -> None:
    client = Cdp.connect(endpoint)
    targets = []
    try:
        def page() -> str:
            session = client.page()
            targets.append(client.send('Target.getTargetInfo', session=session)['targetInfo']['targetId'])
            client.send('Network.enable', session=session)
            return session

        writer, observer = page(), page()
        first = client.send('Page.navigate', {'url': url}, session=writer)
        client.wait_event('Network.responseReceived', session=writer, timeout=5)
        client.send('Network.clearBrowserCache', session=observer, timeout=5)
        release.set()
        client.wait_event('Network.loadingFinished', session=writer, timeout=5)
        body = client.send('Network.getResponseBody', {'requestId': first['loaderId']}, session=writer)
        if body != {'body': 'q' * 65536, 'base64Encoded': False}:
            raise ValueError('clearing the cache interrupted the active document')
        client.send('Page.navigate', {'url': url}, session=observer)
        response = client.wait_event('Network.responseReceived', session=observer, timeout=5)
        if response['response']['fromDiskCache'] or len(hits) != 2:
            raise ValueError('a transfer begun before eviction repopulated the cache')
    finally:
        release.set()
        try:
            for target in targets:
                client.send('Target.closeTarget', {'targetId': target})
        finally:
            client.close()


def navigate_before_headers(client: Cdp, endpoint: str, url: str, targets: dict[str, str],
                            origin_entered: Event, release_headers: Event) -> dict:
    first, second = targets
    other = Cdp.connect(endpoint)
    observer = Cdp.connect(endpoint)
    try:
        attach = {'targetId': targets[second], 'flatten': True}
        issuer = other.send('Target.attachToTarget', attach)['sessionId']
        watch = observer.send('Target.attachToTarget', attach)['sessionId']
        observer.send('Network.enable', session=watch)
        with ThreadPoolExecutor(max_workers=2) as pool:
            one = pool.submit(client.send, 'Page.navigate', {'url': url}, first, 6)
            try:
                if not origin_entered.wait(5):
                    raise TimeoutError('the first request did not reach the origin')
                two = pool.submit(other.send, 'Page.navigate', {'url': url}, issuer, 6)
                observer.wait_event('Network.requestWillBeSent', session=watch, timeout=5)
            finally:
                release_headers.set()
            return {first: one.result(), second: two.result()}
    finally:
        other.close()
        observer.close()


def concurrent_readers(endpoint: str, url: str, release: Event, hits: list[None], close_first: bool, truncated: bool, head_gate: tuple[Event, Event] | None) -> None:
    client = Cdp.connect(endpoint)
    targets = {}
    try:
        for _ in range(2):
            page = client.page()
            targets[page] = client.send('Target.getTargetInfo', session=page)['targetInfo']['targetId']
            client.send('Network.enable', session=page)
        first, second = targets
        replies = navigate_before_headers(client, endpoint, url, targets, *head_gate) if head_gate else {}
        loaders = {}
        for page in (first, second):
            navigation = replies.get(page) or client.send('Page.navigate', {'url': url}, session=page, timeout=5)
            loaders[page] = navigation['loaderId']
            response = client.wait_event('Network.responseReceived', session=page, timeout=5)
            if response['requestId'] != loaders[page] or response['response']['fromDiskCache'] != (page == second):
                raise ValueError(f'unexpected concurrent response on reader {1 if page == first else 2}, origin requests={len(hits)}')
        if loaders[first] == loaders[second]:
            raise ValueError('concurrent pages reused a loader identifier')
        if close_first:
            client.send('Target.closeTarget', {'targetId': targets.pop(first)})
        release.set()
        for page in targets:
            if truncated:
                failed = client.wait_event('Network.loadingFailed', session=page, timeout=5)
                if failed['requestId'] != loaders[page] or failed['errorText'] != 'net::ERR_CONTENT_LENGTH_MISMATCH':
                    raise ValueError(f'unexpected concurrent failure {failed}')
                continue
            terminal = client.wait_event('Network.loadingFinished', session=page, timeout=5)
            body = client.send('Network.getResponseBody', {'requestId': loaders[page]}, session=page)
            if terminal['requestId'] != loaders[page] or body != {'body': 'q' * 65536, 'base64Encoded': False}:
                raise ValueError('a concurrent reader lost the document')
        if len(hits) != 1:
            raise ValueError(f'concurrent pages made {len(hits)} origin requests')
    finally:
        release.set()
        try:
            for target in targets.values():
                client.send('Target.closeTarget', {'targetId': target})
        finally:
            client.close()


def lock_timeout(endpoint: str, url: str, entered: Event, release: Event, arrivals: list[float]) -> None:
    with ExitStack() as stack:
        pages = []
        for _ in range(3):
            client = Cdp.connect(endpoint)
            stack.callback(client.close)
            session = client.page()
            target = client.send('Target.getTargetInfo', session=session)['targetInfo']['targetId']
            stack.callback(client.send, 'Target.closeTarget', {'targetId': target})
            client.send('Network.enable', session=session)
            pages.append((client, session))

        def load(client: Cdp, session: str) -> tuple[bool, dict]:
            navigation = client.send('Page.navigate', {'url': url}, session=session, timeout=35)
            response = client.wait_event('Network.responseReceived', session=session)
            finished = client.wait_event('Network.loadingFinished', session=session)
            loader = navigation['loaderId']
            if response['requestId'] != loader or finished['requestId'] != loader:
                raise ValueError('cache-lock events belong to another navigation')
            body = client.send('Network.getResponseBody', {'requestId': loader}, session=session)
            return response['response']['fromDiskCache'], body

        with ThreadPoolExecutor(max_workers=1) as pool:
            owner = pool.submit(load, *pages[0])
            try:
                if not entered.wait(5):
                    raise TimeoutError('the first request did not reach the origin')
                follower = load(*pages[1])
            finally:
                release.set()
            first = owner.result()
        third = load(*pages[2])
        expected = [
            (False, {'body': 'owner', 'base64Encoded': False}),
            (False, {'body': 'bypass', 'base64Encoded': False}),
            (True, {'body': 'owner', 'base64Encoded': False}),
        ]
        if [first, follower, third] != expected or len(arrivals) != 2:
            raise ValueError(f'cache-lock timeout: got {[first, follower, third]}, origin requests={len(arrivals)}')
        if not 19 <= arrivals[1] - arrivals[0] < 35:
            raise ValueError('the second origin request did not wait for the 20-second cache lock')


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bctl-session', help='an isolated headless session permitting the loopback fixture')
    parser.add_argument('--lock-timeout', action='store_true', help='hold the first response past the cache-lock timeout')
    args = parser.parse_args()
    requests = []
    release = Event()
    outstanding = []
    head_gate = (Event(), Event())
    lock_arrivals: list[float] = []
    lock_gate = (Event(), Event())
    transfers = {path: (Event(), []) for path in ('/parallel', '/close-first', '/truncated', '/before-head')}
    transfers['/outstanding'] = (release, outstanding)

    class Origin(BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            if self.path == '/lock-timeout':
                lock_arrivals.append(monotonic())
                first = len(lock_arrivals) == 1
                if first:
                    lock_gate[0].set()
                    if not lock_gate[1].wait(40):
                        return
                body = b'owner' if first else b'bypass'
                self.send_response(200)
                self.send_header('Cache-Control', 'max-age=600')
                self.send_header('Content-Type', 'text/plain')
                self.send_header('Content-Length', str(len(body)))
                self.end_headers()
                self.wfile.write(body)
                return
            if self.path in transfers:
                resume, hits = transfers[self.path]
                hits.append(None)
                if self.path == '/before-head':
                    head_gate[0].set()
                    if not head_gate[1].wait(10):
                        return
                self.send_response(200)
                self.send_header('Cache-Control', 'max-age=3600')
                self.send_header('Content-Type', 'text/plain')
                self.send_header('Content-Length', '65536')
                self.end_headers()
                self.wfile.write(b'q' * 8192)
                self.wfile.flush()
                if resume.wait(10) and self.path != '/truncated':
                    self.wfile.write(b'q' * (65536 - 8192))
                return
            if self.path not in ('/document', '/validate'):
                self.send_error(404)
                return
            number = len(requests) + 1
            body = f'origin-{number}'.encode('ascii')
            policy = 'no-store' if number == 2 else 'max-age=3600'
            raw = (f'HTTP/1.1 200 Fine\r\nContent-Type: text/plain\r\nCache-Control: {policy}\r\n'
                   f'Content-Length: {len(body)}\r\nConnection: close\r\n\r\n').encode('ascii') + body
            etag = self.headers.get('If-None-Match')
            modified = self.headers.get('If-Modified-Since')
            if self.path == '/validate':
                if etag == '"one"':
                    raw = (b'HTTP/1.1 304 Not Modified\r\nCache-Control: max-age=3600\r\n'
                           b'X-Generation: validated\r\nSet-Cookie: proof=yes; Path=/\r\nConnection: close\r\n\r\n')
                else:
                    raw = (b'HTTP/1.1 200 Fine\r\nContent-Type: text/plain\r\nCache-Control: max-age=0\r\n'
                           b'ETag: "one"\r\nLast-Modified: Tue, 01 Dec 2026 11:00:00 GMT\r\nX-Generation: original\r\n'
                           + f'Content-Length: {len(body)}\r\nConnection: close\r\n\r\n'.encode('ascii') + body)
            requests.append((len(raw), etag, modified, self.headers.get('Cookie')))
            self.wfile.write(raw)
            self.close_connection = True

        def log_message(self, *_args: object) -> None:
            pass

    with ThreadingHTTPServer(('127.0.0.1', 0), Origin) as origin:
        worker = Thread(target=origin.serve_forever)
        worker.start()
        try:
            if args.bctl_session:
                endpoint = subprocess.check_output(['bctl', 'cdp-url', args.bctl_session], text=True).strip()
            else:
                print(f'127.0.0.1:{origin.server_port}', flush=True)
                endpoint = input()
            try:
                if args.lock_timeout:
                    lock_timeout(endpoint, f'http://127.0.0.1:{origin.server_port}/lock-timeout',
                                 *lock_gate, lock_arrivals)
                    return
                compare(endpoint, origin, requests, False)
                requests.clear()
                compare(endpoint, origin, requests, True)
                clear_during_transfer(endpoint, f'http://127.0.0.1:{origin.server_port}/outstanding', release, outstanding)
                for path in ('/parallel', '/close-first', '/truncated', '/before-head'):
                    concurrent_readers(endpoint, f'http://127.0.0.1:{origin.server_port}{path}', *transfers[path],
                                       close_first=path == '/close-first', truncated=path == '/truncated',
                                       head_gate=head_gate if path == '/before-head' else None)
            finally:
                if args.bctl_session:
                    subprocess.run(['bctl', 'cdp-revoke', args.bctl_session, '--url', endpoint], check=True, stdout=subprocess.DEVNULL)
        finally:
            origin.shutdown()
            worker.join()


if __name__ == '__main__':
    main()
