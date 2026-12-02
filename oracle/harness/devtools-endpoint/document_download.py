"""Exercise document downloads through CDP and verify the files on the appliance's share."""

import argparse
import gzip
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import subprocess
import sys
import threading
from uuid import UUID

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'launch'))
from cdp import Cdp, CdpError
from document_download_types import CASES, close_target, compare_types


def compare(endpoint: str, url: str, directory: Path, suggested: str, payloads: list[bytes], release: threading.Event, canceled: threading.Event) -> None:
    client = Cdp.connect(endpoint)
    try:
        for index, mode in enumerate(('allow', 'allow', 'allowAndName', 'deny', 'allow', 'allow', 'allow', 'default')):
            address = f'{url}/{index}'
            client.send('Browser.setDownloadBehavior', {'behavior': mode, 'downloadPath': '/home/browser/Downloads',
                                                        'eventsEnabled': True})
            page = client.page()
            target = client.send('Target.getTargetInfo', session=page)['targetInfo']['targetId']
            try:
                if index == 4:
                    client.send('Page.navigate', {'url': url + '/document'}, session=page)
                result = client.send('Page.navigate', {'url': address}, session=page)
                begin = client.wait_event('Browser.downloadWillBegin', timeout=10)
                guid = begin['guid']
                if str(UUID(guid)) != guid or begin['suggestedFilename'] != suggested or begin['url'] != address:
                    raise ValueError(f'{mode}: unexpected download identity {begin}')
                if not result['isDownload'] or result.get('errorText') != 'net::ERR_ABORTED' or result['frameId'] != begin['frameId']:
                    raise ValueError(f'{mode}: navigation did not transfer to the download manager')
                previous = 0
                requested_cancel = False
                while True:
                    progress = client.wait_event('Browser.downloadProgress', timeout=10)
                    if progress['guid'] != guid or not 0 <= progress['receivedBytes'] <= len(payloads[index]) or (progress['state'] != 'canceled' and index != 5 and previous > progress['receivedBytes']):
                        raise ValueError(f'{mode}: invalid progress {progress}')
                    previous = progress['receivedBytes']
                    if index == 4 and previous > 0 and not release.is_set():
                        if progress['state'] != 'inProgress' or previous >= len(payloads[index]):
                            raise ValueError('missing progress while the origin was waiting')
                        client.send('Target.closeTarget', {'targetId': target})
                        release.set()
                    if index == 6 and previous > 0 and not requested_cancel:
                        client.send('Browser.cancelDownload', {'guid': guid})
                        requested_cancel = True
                    if progress['state'] != 'inProgress':
                        break
                if mode in ('deny', 'default') or index in (5, 6):
                    preserved = payloads[1 if mode == 'deny' else 4]
                    if (progress['state'], previous) != ('canceled', 0) or (directory / suggested).read_bytes() != preserved:
                        raise ValueError(f'{index}/{mode}: interrupted or denied download did not preserve the previous file and zero-byte cancellation: {progress}')
                    if index == 6:
                        if not requested_cancel:
                            raise ValueError('canceled before the debugger requested it')
                        canceled.set()
                else:
                    name = guid if mode == 'allowAndName' else suggested
                    if (progress['state'], previous, progress['totalBytes'], progress.get('filePath')) != (
                            'completed', len(payloads[index]), len(payloads[index]), '/home/browser/Downloads/' + name):
                        raise ValueError(f'{mode}: wrong completion {progress}')
                    if index == 2:
                        client.send('Browser.cancelDownload', {'guid': guid})
                    if (directory / name).read_bytes() != payloads[index]:
                        raise ValueError(f'{mode}: the published file differs from the received entity')
            finally:
                close_target(client, target)
        try:
            client.send('Browser.cancelDownload', {'guid': 'missing'})
        except CdpError as error:
            if error.error.get('code') != -32602 or 'No download item found for the given GUID' not in str(error):
                raise
        else:
            raise ValueError('an unknown download GUID was accepted')
    finally:
        client.close()


RESUME_PREFIX = 114688
RESUME_BODY = bytes(range(251)) * 2300
OLD_DATE = 'Sat, 01 Nov 2025 00:00:00 GMT'


def compare_recovery(client: Cdp, base: str, directory: Path, requests: dict[str, list]) -> None:
    for kind, validator in [('etag', '"revision-1"'), ('date', OLD_DATE), ('restart', None), ('changed', '"revision-1"'), ('exhaust', None)]:
        address = base + '/recovery/' + kind
        page = client.page()
        target = client.send('Target.getTargetInfo', session=page)['targetInfo']['targetId']
        try:
            client.send('Page.navigate', {'url': address}, session=page)
            guid = client.wait_event('Browser.downloadWillBegin', timeout=5)['guid']
            while True:
                progress = client.wait_event('Browser.downloadProgress', timeout=10)
                if progress['guid'] != guid:
                    raise ValueError(f'{kind}: transfer identity changed on retry')
                if progress['state'] != 'inProgress':
                    break
            if kind == 'exhaust':
                if (progress['state'], progress['receivedBytes']) != ('canceled', 0) or requests[kind] != [(None, None, 'document')] + [(None, None, 'empty')] * 5:
                    raise ValueError(f'{kind}: unexpected retry budget {requests[kind]}, {progress}')
                if (directory / 'recovered.bin').read_bytes() != RESUME_BODY[::-1]:
                    raise ValueError('retry exhaustion replaced the previous download')
                continue
            expected = RESUME_BODY[::-1] if kind == 'changed' else RESUME_BODY
            if (progress['state'], progress['receivedBytes'], progress.get('filePath')) != (
                    'completed', len(expected), '/home/browser/Downloads/recovered.bin'):
                raise ValueError(f'{kind}: interrupted file did not recover {progress}')
            if (directory / 'recovered.bin').read_bytes() != expected:
                raise ValueError(f'{kind}: received inconsistent representation after recovery')
            resume_range = f'bytes={RESUME_PREFIX}-' if validator else None
            if requests[kind] != [(None, None, 'document'), (resume_range, validator, 'empty')]:
                raise ValueError(f'{kind}: wrong request sequence {requests[kind]}')
        finally:
            close_target(client, target)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=Path)
    parser.add_argument('--bctl-session')
    args = parser.parse_args()
    payloads = [(f'attachment-{n}\n'.encode() * 14000) for n in range(8)]
    requests = []
    recovery = {}
    name = 'résumé.txt'
    release = threading.Event()
    canceled = threading.Event()

    class Origin(BaseHTTPRequestHandler):
        def recovery(self, kind: str) -> None:
            self.protocol_version = 'HTTP/1.1'
            attempts = recovery.setdefault(kind, [])
            attempts.append((self.headers.get('Range'), self.headers.get('If-Range'), self.headers.get('Sec-Fetch-Dest')))
            if len(attempts) > (6 if kind == 'exhaust' else 2):
                self.send_error(404)
                return
            retry = len(attempts) > 1
            partial = retry and kind in ('etag', 'date')
            body = RESUME_BODY[::-1] if retry and kind == 'changed' else RESUME_BODY
            start = RESUME_PREFIX if partial else 0
            self.send_response(206 if partial else 200)
            self.send_header('Content-Type', 'application/octet-stream')
            self.send_header('Content-Disposition', 'attachment; filename=recovered.bin')
            self.send_header('Connection', 'close')
            self.send_header('Cache-Control', 'no-store')
            self.send_header('Content-Length', str(len(body) - start))
            if partial:
                self.send_header('Content-Range', f'bytes {start}-{len(body) - 1}/{len(body)}')
            if kind in ('etag', 'changed'):
                self.send_header('ETag', '"revision-2"' if retry and kind == 'changed' else '"revision-1"')
            if kind == 'date':
                self.send_header('Last-Modified', OLD_DATE)
            if kind == 'restart':
                self.send_header('ETag', 'W/"revision-1"')
            self.end_headers()
            self.wfile.write(body[start:] if retry and kind != 'exhaust' else body[:RESUME_PREFIX])

        def do_GET(self) -> None:
            if self.path.startswith('/media/'):
                mime, disposition, _, _ = CASES[int(self.path.split('/')[2])]
                body = b'fixture document'
                self.send_response(200)
                self.send_header('Content-Type', mime)
                self.send_header('Content-Length', str(len(body)))
                if disposition:
                    self.send_header('Content-Disposition', disposition)
                self.end_headers()
                self.wfile.write(body)
                return
            if self.path.startswith('/recovery/'):
                self.recovery(self.path.rsplit('/', 1)[1])
                return
            if self.path == '/attachment/document':
                self.send_response(200)
                self.send_header('Content-Type', 'text/html')
                self.send_header('Content-Length', '8')
                self.end_headers()
                self.wfile.write(b'<p>x</p>')
                return
            if self.path not in [f'/attachment/{i}' for i in range(len(payloads))]:
                self.send_error(404)
                return
            index = int(self.path.rsplit('/', 1)[1])
            if index == 5 and index in requests:
                self.send_error(404)
                return
            requests.append(index)
            self.send_response(200)
            self.send_header('Content-Type', 'application/octet-stream')
            self.send_header('Content-Disposition', "attachment; filename=report.txt; filename*=UTF-8''r%C3%A9sum%C3%A9.txt")
            self.send_header('Cache-Control', 'no-store')
            body = payloads[index]
            if index == 2:
                body = gzip.compress(body, mtime=0)
                self.send_header('Content-Encoding', 'gzip')
            self.send_header('Content-Length', str(len(body)))
            self.end_headers()
            if index in (4, 5, 6):
                self.wfile.write(body[:65536])
                self.wfile.flush()
                if index == 6:
                    canceled.wait(10)
                if index == 4 and release.wait(8):
                    self.wfile.write(body[65536:])
            else:
                self.wfile.write(body)

        def log_message(self, *_args: object) -> None:
            pass

    with ThreadingHTTPServer(('127.0.0.1', 0), Origin) as server:
        worker = threading.Thread(target=server.serve_forever)
        worker.start()
        try:
            if args.bctl_session:
                endpoint = subprocess.check_output(['bctl', 'cdp-url', args.bctl_session], text=True).strip()
            else:
                print(f'127.0.0.1:{server.server_port}', flush=True)
                endpoint = input()
            try:
                compare(endpoint, f'http://127.0.0.1:{server.server_port}/attachment', args.directory, name, payloads, release, canceled)
                client = Cdp.connect(endpoint)
                try:
                    client.send('Browser.setDownloadBehavior', {'behavior': 'allow', 'downloadPath': '/home/browser/Downloads', 'eventsEnabled': True})
                    base = f'http://127.0.0.1:{server.server_port}'
                    compare_recovery(client, base, args.directory, recovery)
                    compare_types(client, base)
                finally:
                    client.close()
            finally:
                if args.bctl_session:
                    subprocess.run(['bctl', 'cdp-revoke', args.bctl_session, '--url', endpoint], check=True, stdout=subprocess.DEVNULL)
        finally:
            release.set()
            canceled.set()
            server.shutdown()
            worker.join()


if __name__ == '__main__':
    main()
