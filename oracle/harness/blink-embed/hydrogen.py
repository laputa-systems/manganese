"""Capture two ordinary Hydrogen navigations for the Blink embedding witness."""
import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import os
from pathlib import Path
import signal
import sys
import tempfile
import threading

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/harness/session-storage'))
sys.path.insert(0, str(ROOT / 'oracle/launch'))
from restore import start
from witness_signals import run_interruptible

PAGES = Path(__file__).resolve().parent / 'pages'


class Page(BaseHTTPRequestHandler):
    page_script = b''

    def do_GET(self) -> None:
        if self.path == '/redirect':
            self.send_response(302)
            self.send_header('Location', '/first')
            self.send_header('Content-Length', '0')
            self.end_headers()
            return
        if self.path not in ('/first', '/second'):
            self.send_error(404)
            return
        body = (PAGES / (self.path[1:] + '.html')).read_bytes()
        body += self.page_script
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_args):
        pass


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Example: python3 -B oracle/harness/blink-embed/hydrogen.py --browser /path/to/chrome --scratch .work/tmp --output .work/tmp/blink-hydrogen.txt. Ctrl-C stops the witness and cleans up; a second signal forces exit.')
    parser.add_argument('--browser', type=Path, required=True)
    parser.add_argument('--scratch', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--lifecycle-output', type=Path, help='write loader-associated lifecycle event order')
    parser.add_argument('--page-script', action='store_true', help='append lifecycle listeners to both pages')
    args = parser.parse_args()
    class CapturePage(Page):
        page_script = (PAGES / 'lifecycle.html').read_bytes() if args.page_script else b''

    server = ThreadingHTTPServer(('127.0.0.1', 0), CapturePage)
    thread = threading.Thread(target=server.serve_forever)
    thread.start()
    try:
        with tempfile.TemporaryDirectory(prefix='blink-hydrogen-', dir=args.scratch) as directory:
            process, client = start(args.browser, Path(directory), False)
            try:
                page = client.page()
                client.send('Page.enable', session=page)
                if args.lifecycle_output:
                    client.send('Page.setLifecycleEventsEnabled', {'enabled': True}, session=page)
                results = []
                lifecycle = []
                for path in ('/redirect', '/second'):
                    navigation = client.send('Page.navigate', {'url': f'http://127.0.0.1:{server.server_port}{path}'}, session=page)
                    if args.lifecycle_output:
                        observed = []
                        while 'load' not in observed:
                            event = client.wait_event('Page.lifecycleEvent', session=page, timeout=15)
                            if event.get('frameId') == navigation['frameId'] and event.get('loaderId') == navigation['loaderId'] and event.get('name') in ('DOMContentLoaded', 'load'):
                                observed.append(event['name'])
                        lifecycle.append(','.join(observed))
                    else:
                        client.wait_event('Page.loadEventFired', session=page, timeout=15)
                    if args.page_script:
                        reply = client.send('Runtime.evaluate', {'expression': 'afterLoad()'}, session=page)
                        error = reply['exceptionDetails']['exception']
                        if error['subtype'] != 'error':
                            raise ValueError(f'unexpected page exception: {error!r}')
                        message = error['description'].splitlines()[0]
                    result = client.evaluate(page, """(() => {
                      const node = document.getElementById('proof');
                      const r = node.getBoundingClientRect();
                      return [document.URL, document.baseURI, node.textContent,
                              [r.x, r.y, r.width, r.height].join(' ')];
                    })()""")
                    if not isinstance(result, list) or len(result) != 4 or any('\n' in value for value in result):
                        raise ValueError(f'unexpected Hydrogen observation: {result!r}')
                    results.extend(result)
                    if args.page_script:
                        results.append(message)
                client.send('Browser.close')
                if process.wait(timeout=15) != 0:
                    raise RuntimeError('Hydrogen did not close cleanly')
                descriptor, temporary = tempfile.mkstemp(prefix='.blink-observations-', dir=args.output.parent)
                try:
                    with os.fdopen(descriptor, 'w') as output:
                        output.write('\n'.join(results) + '\n')
                    os.replace(temporary, args.output)
                    if args.lifecycle_output:
                        lifecycle_fd, lifecycle_temp = tempfile.mkstemp(prefix='.blink-lifecycle-', dir=args.lifecycle_output.parent)
                        try:
                            with os.fdopen(lifecycle_fd, 'w') as output:
                                output.write('\n'.join(lifecycle) + '\n')
                            os.replace(lifecycle_temp, args.lifecycle_output)
                        finally:
                            Path(lifecycle_temp).unlink(missing_ok=True)
                finally:
                    Path(temporary).unlink(missing_ok=True)
            finally:
                client.close()
                if process.poll() is None:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.wait()
    finally:
        server.shutdown()
        thread.join()
        server.server_close()


if __name__ == '__main__':
    run_interruptible(main)
