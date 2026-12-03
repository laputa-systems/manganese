"""Compare restored session storage across Hydrogen and the document service."""

import json
import os
from pathlib import Path
import signal
import sys
import threading
import time
from http.server import ThreadingHTTPServer

from restore import Cdp, Page, start
from cdp import CdpError


def main() -> None:
    browser, profile = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
    mode = sys.argv[3]
    profile.mkdir(parents=True, exist_ok=True)
    server = ThreadingHTTPServer(('127.0.0.1', 0), Page)
    thread = threading.Thread(target=server.serve_forever)
    thread.start()
    origin = f'http://127.0.0.1:{server.server_port}'
    print(server.server_port, flush=True)
    process = None
    client = None
    try:
        if mode in ('existing', 'empty'):
            process, client = start(browser, profile, False)
            page = client.page()
            client.send('Page.enable', session=page)
            client.send('Page.navigate', {'url': origin + '/'}, session=page)
            client.wait_event('Page.loadEventFired', session=page)
            observed = client.evaluate(page, "sessionStorage.setItem('from-hydrogen', 'yes'); sessionStorage.getItem('from-hydrogen')")
            assert observed == 'yes'
            client.send('Browser.close')
            if process.wait(timeout=15) != 0:
                raise RuntimeError('Hydrogen did not shut down cleanly')
            client.close()
            client = None
            process = None
        if mode == 'empty':
            print('prepare-empty', flush=True)
            if sys.stdin.readline().strip() != 'prepared':
                raise RuntimeError('the empty session was not prepared')
        print('start', flush=True)
        endpoint = sys.stdin.readline().strip()
        client = Cdp.connect(endpoint)
        if mode == 'empty':
            pages = [item for item in client.send('Target.getTargets')['targetInfos'] if item['type'] == 'page' and item['url'] == 'about:blank']
            page = client.send('Target.attachToTarget', {'targetId': pages[0]['targetId'], 'flatten': True})['sessionId']
            client.send('Network.enable', session=page)
            client.send('Page.navigate', {'url': origin + '/'}, session=page)
            client.wait_event('Network.loadingFinished', session=page)
        deadline = time.monotonic() + 30
        while True:
            pages = [item for item in client.send('Target.getTargets')['targetInfos'] if item['type'] == 'page' and item['url'] == origin + '/']
            if pages:
                page = client.send('Target.attachToTarget', {'targetId': pages[0]['targetId'], 'flatten': True})['sessionId']
                try:
                    entries = client.send('DOMStorage.getDOMStorageItems', {'storageId': {'securityOrigin': origin, 'isLocalStorage': False}}, session=page)['entries']
                    break
                except CdpError as error:
                    if error.error.get('message') != 'Frame not found for the given storage id':
                        raise
            if time.monotonic() >= deadline:
                raise RuntimeError('the candidate did not restore its document')
            time.sleep(.05)
        assert entries == ([['from-hydrogen', 'yes']] if mode == 'existing' else []), entries
        other = client.page()
        client.send('Network.enable', session=other)
        client.send('Page.navigate', {'url': origin + '/'}, session=other)
        client.wait_event('Network.loadingFinished', session=other)
        storage_id = {'securityOrigin': origin, 'isLocalStorage': False}
        empty = client.send('DOMStorage.getDOMStorageItems', {'storageId': storage_id}, session=other)['entries']
        assert empty == [], empty
        client.send('DOMStorage.setDOMStorageItem', {'storageId': storage_id, 'key': 'other', 'value': 'isolated'}, session=other)
        other_id = client.send('Target.getTargetInfo', session=other)['targetInfo']['targetId']
        closed = client.send('Target.closeTarget', {'targetId': other_id})
        assert closed == {'success': True}
        retained = client.send('DOMStorage.getDOMStorageItems', {'storageId': storage_id}, session=page)['entries']
        assert retained == entries, retained
        client.send('DOMStorage.setDOMStorageItem', {'storageId': storage_id, 'key': '\ud801', 'value': '\udffe'}, session=page)
        retained = client.send('DOMStorage.getDOMStorageItems', {'storageId': storage_id}, session=page)['entries']
        assert ['\ud801', '\udffe'] in retained, retained
        client.send('DOMStorage.removeDOMStorageItem', {'storageId': storage_id, 'key': '\ud801'}, session=page)
        client.send('DOMStorage.setDOMStorageItem', {'storageId': {'securityOrigin': origin, 'isLocalStorage': False}, 'key': 'from-rust', 'value': '\ud800'}, session=page)
        client.send('Network.enable', session=page)
        client.send('Page.navigate', {'url': origin + '/second'}, session=page)
        client.wait_event('Network.loadingFinished', session=page)
        client.send('Browser.close')
        client.close()
        client = None
        print('closed', flush=True)
        if sys.stdin.readline().strip() != 'closed':
            raise RuntimeError('the candidate did not finish its session write')
        endpoint = sys.stdin.readline().strip()
        client = Cdp.connect(endpoint)
        deadline = time.monotonic() + 30
        while True:
            pages = [item for item in client.send('Target.getTargets')['targetInfos'] if item['type'] == 'page' and item['url'] == origin + '/second']
            if pages:
                page = client.send('Target.attachToTarget', {'targetId': pages[0]['targetId'], 'flatten': True})['sessionId']
                try:
                    reloaded = client.send('DOMStorage.getDOMStorageItems', {'storageId': {'securityOrigin': origin, 'isLocalStorage': False}}, session=page)['entries']
                    break
                except CdpError as error:
                    if error.error.get('message') != 'Frame not found for the given storage id':
                        raise
            if time.monotonic() >= deadline:
                raise RuntimeError('the candidate did not reopen its navigation')
            time.sleep(.05)
        assert ['from-rust', '\ud800'] in reloaded, reloaded
        client.send('Browser.close')
        client.close()
        client = None
        print('reclosed', flush=True)
        if sys.stdin.readline().strip() != 'reclosed':
            raise RuntimeError('the candidate did not finish its second session write')
        process, client = start(browser, profile, True)
        deadline = time.monotonic() + 30
        while True:
            pages = [item for item in client.send('Target.getTargets')['targetInfos'] if item['type'] == 'page' and item['url'] == origin + '/second']
            if pages:
                break
            if time.monotonic() >= deadline:
                raise RuntimeError(f'Hydrogen did not restore the candidate session: {client.send("Target.getTargets")}')
            time.sleep(.05)
        page = client.send('Target.attachToTarget', {'targetId': pages[0]['targetId'], 'flatten': True})['sessionId']
        deadline = time.monotonic() + 15
        while client.evaluate(page, 'location.origin') != origin:
            if time.monotonic() >= deadline:
                raise RuntimeError('Hydrogen did not commit the restored document')
            time.sleep(.05)
        observed = client.evaluate(page, "sessionStorage.getItem('from-rust')")
        assert observed == '\ud800', repr(observed)
        client.evaluate(page, 'history.back(); 0')
        deadline = time.monotonic() + 15
        while client.evaluate(page, 'location.pathname') != '/':
            if time.monotonic() >= deadline:
                raise RuntimeError('Hydrogen did not retain the prior navigation')
            time.sleep(.05)
        client.send('Browser.close')
        if process.wait(timeout=15) != 0:
            raise RuntimeError('Hydrogen did not shut down cleanly')
        print(json.dumps({'hydrogen_to_candidate': entries, 'candidate_to_hydrogen': observed}), flush=True)
    finally:
        if client is not None:
            client.close()
        if process is not None and process.poll() is None:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()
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
        print('interrupted; browser and server stopped', file=sys.stderr)
        os.kill(os.getpid(), error.signum)
