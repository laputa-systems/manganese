"""Exercise ordinary profile startup and two navigations before shutdown."""

import signal
import os
import sys
import threading
from http.server import ThreadingHTTPServer

from restore import Cdp, Page


def main() -> None:
    server = ThreadingHTTPServer(('127.0.0.1', 0), Page)
    thread = threading.Thread(target=server.serve_forever)
    thread.start()
    client = None
    try:
        origin = f'http://127.0.0.1:{server.server_port}'
        print(server.server_port, flush=True)
        client = Cdp.connect(sys.stdin.readline().strip())
        page = client.page()
        client.send('Network.enable', session=page)
        for path in ('/first', '/second'):
            client.send('Page.navigate', {'url': origin + path}, session=page)
            client.wait_event('Network.loadingFinished', session=page)
        client.send('Browser.close')
        print('closed', flush=True)
    finally:
        if client is not None:
            client.close()
        server.shutdown()
        thread.join()
        server.server_close()


class Interrupted(BaseException):
    def __init__(self, signum: int) -> None:
        self.signum = signum


def interrupt(signum: int, _frame: object) -> None:
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP, signal.SIGQUIT):
        signal.signal(sig, signal.SIG_DFL)
    raise Interrupted(signum)


if __name__ == '__main__':
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP, signal.SIGQUIT):
        signal.signal(sig, interrupt)
    try:
        main()
    except Interrupted as error:
        print('interrupted; server stopped', file=sys.stderr)
        os.kill(os.getpid(), error.signum)
