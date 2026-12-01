"""Write a download or look up a stored download GUID through the browser endpoint."""

import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import subprocess
import sys
import threading

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'launch'))
from cdp import Cdp, CdpError


def inspect(client: Cdp, guid: str) -> None:
    client.send('Browser.cancelDownload', {'guid': guid})
    try:
        client.send('Browser.cancelDownload', {'guid': 'missing'})
    except CdpError as error:
        if error.error != {'code': -32602, 'message': 'No download item found for the given GUID'}:
            raise
    else:
        raise ValueError('the browser accepted an unknown download GUID')


def store(client: Cdp, url: str) -> str:
    client.send('Browser.setDownloadBehavior', {'behavior': 'allow', 'downloadPath': '/home/browser/Downloads', 'eventsEnabled': True})
    page = client.page()
    result = client.send('Page.navigate', {'url': url}, session=page)
    if not result.get('isDownload'):
        raise ValueError('the origin did not start a download')
    guid = client.wait_event('Browser.downloadWillBegin')['guid']
    while True:
        progress = client.wait_event('Browser.downloadProgress', timeout=10)
        if progress['guid'] != guid:
            raise ValueError('unexpected download')
        if progress['state'] != 'inProgress':
            if progress['state'] != 'completed' or progress.get('filePath') != '/home/browser/Downloads/history.bin':
                raise ValueError(f'download failed {progress}')
            return guid


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bctl-session')
    parser.add_argument('--guid', help='look up this stored GUID before writing a new download')
    parser.add_argument('--read-only', action='store_true')
    args = parser.parse_args()
    if args.read_only and not args.guid:
        parser.error('--read-only requires --guid')

    class Origin(BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            if self.path != '/attachment':
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header('Content-Type', 'application/octet-stream')
            self.send_header('Content-Disposition', 'attachment; filename=history.bin')
            self.send_header('Content-Length', '7')
            self.end_headers()
            self.wfile.write(b'history')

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
                client = Cdp.connect(endpoint)
                try:
                    if args.guid:
                        inspect(client, args.guid)
                    if not args.read_only:
                        print(store(client, f'http://127.0.0.1:{server.server_port}/attachment'), flush=True)
                finally:
                    client.close()
            finally:
                if args.bctl_session:
                    subprocess.run(['bctl', 'cdp-revoke', args.bctl_session, '--url', endpoint], check=True, stdout=subprocess.DEVNULL)
        finally:
            server.shutdown()
            worker.join()


if __name__ == '__main__':
    main()
