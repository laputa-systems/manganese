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


def compare(endpoint: str, url: str, directory: Path, suggested: str, payloads: list[bytes], release: threading.Event, canceled: threading.Event) -> None:
    client = Cdp.connect(endpoint)
    try:
        for index, mode in enumerate(('allow', 'allow', 'allowAndName', 'deny', 'allow', 'allow', 'allow')):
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
                    if progress['guid'] != guid or not 0 <= progress['receivedBytes'] <= len(payloads[index]) or (index not in (5, 6) and previous > progress['receivedBytes']):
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
                if mode == 'deny' or index in (5, 6):
                    preserved = payloads[1 if mode == 'deny' else 4]
                    if progress['state'] != 'canceled' or (directory / suggested).read_bytes() != preserved:
                        raise ValueError('an interrupted or denied download changed the accepted file')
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
                if any(t['targetId'] == target for t in client.send('Target.getTargets')['targetInfos']):
                    client.send('Target.closeTarget', {'targetId': target})
        try:
            client.send('Browser.cancelDownload', {'guid': 'missing'})
        except CdpError as error:
            if error.error.get('code') != -32602 or 'No download item found for the given GUID' not in str(error):
                raise
        else:
            raise ValueError('an unknown download GUID was accepted')
    finally:
        client.close()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=Path)
    parser.add_argument('--bctl-session')
    args = parser.parse_args()
    payloads = [(f'attachment-{n}\n'.encode() * 14000) for n in range(7)]
    requests = []
    name = 'résumé.txt'
    release = threading.Event()
    canceled = threading.Event()

    class Origin(BaseHTTPRequestHandler):
        def do_GET(self) -> None:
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
