"""Compare document cache decisions at a loopback HTTP origin and a browser's CDP endpoint."""

from __future__ import annotations

import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import subprocess
import sys
from threading import Thread

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'launch'))
from cdp import Cdp


def compare(endpoint: str, origin: ThreadingHTTPServer, requests: list[tuple[int, str | None, str | None, str | None]], validate: bool) -> None:
    client = Cdp.connect(endpoint)
    url = f'http://127.0.0.1:{origin.server_port}/{"validate" if validate else "document"}'
    try:
        steps = ([('cold', 1, 1), ('validate', 2, 1), ('warm', 2, 1), ('bypass', 3, 3)] if validate
                 else [('cold', 1, 1), ('warm', 1, 1), ('bypass', 2, 2), ('after-no-store', 3, 3)])
        for step, expected, representation in steps:
            page = client.page()
            try:
                client.send('Network.enable', session=page)
                client.send('Network.setCacheDisabled', {'cacheDisabled': step == 'bypass'}, session=page)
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
                wanted = (expected, 200, 'Fine', step == 'warm',
                          {'body': f'origin-{representation}', 'base64Encoded': False},
                          0 if step == 'warm' else requests[-1][0])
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


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bctl-session', help='an isolated headless session permitting the loopback fixture')
    args = parser.parse_args()
    requests = []

    class Origin(BaseHTTPRequestHandler):
        def do_GET(self) -> None:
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
                compare(endpoint, origin, requests, False)
                requests.clear()
                compare(endpoint, origin, requests, True)
            finally:
                if args.bctl_session:
                    subprocess.run(['bctl', 'cdp-revoke', args.bctl_session, '--url', endpoint], check=True, stdout=subprocess.DEVNULL)
        finally:
            origin.shutdown()
            worker.join()


if __name__ == '__main__':
    main()
