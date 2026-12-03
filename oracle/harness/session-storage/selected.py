"""Compare selected session tabs through the pinned browser and the candidate."""

import json
import os
from pathlib import Path
import signal
import sys
import threading
import time
import urllib.request
from http.server import ThreadingHTTPServer

from restore import Cdp, Page, start
from cdp import CdpError
from witness_signals import run_interruptible


def pages(client, origin):
    return [item for item in client.send('Target.getTargets')['targetInfos']
            if item['type'] == 'page' and item['url'].startswith(origin)]


def focus(client, target):
    session = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True})['sessionId']
    return client.evaluate(session, "({focused: document.hasFocus(), visibility: document.visibilityState})")


def main():
    browser, profile = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
    profile.mkdir(parents=True, exist_ok=True)
    verify = len(sys.argv) == 5 and sys.argv[3] == '--verify-only'
    port = int(sys.argv[4]) if verify else 0
    server = ThreadingHTTPServer(('127.0.0.1', port), Page)
    thread = threading.Thread(target=server.serve_forever)
    thread.start()
    process = None
    client = None
    try:
        origin = f'http://127.0.0.1:{server.server_port}'
        print(server.server_port, flush=True)
        if verify:
            process, client = start(browser, profile, True)
            deadline = time.monotonic() + 30
            while len(pages(client, origin)) != 2:
                if time.monotonic() >= deadline:
                    raise RuntimeError('Hydrogen did not restore both pages')
                time.sleep(.05)
            restored = pages(client, origin)
            focused = {item['url']: focus(client, item['targetId']) for item in restored}
            if focused[origin + '/second']['visibility'] != 'visible' or focused[origin + '/first']['visibility'] != 'hidden':
                raise RuntimeError(f'Hydrogen restored selection: {focused!r}')
            client.send('Browser.close')
            if process.wait(timeout=15) != 0:
                raise RuntimeError('Hydrogen did not close')
            print(json.dumps({'selected': focused}), flush=True)
            return
        process, client = start(browser, profile, False)
        initial = [item['targetId'] for item in client.send('Target.getTargets')['targetInfos'] if item['type'] == 'page']
        first = client.send('Target.createTarget', {'url': origin + '/first'})['targetId']
        second = client.send('Target.createTarget', {'url': origin + '/second'})['targetId']
        for target in initial:
            client.send('Target.closeTarget', {'targetId': target})
        deadline = time.monotonic() + 30
        while len(pages(client, origin)) != 2:
            if time.monotonic() >= deadline:
                raise RuntimeError('Hydrogen did not open both pages')
            time.sleep(.05)
        for target, path in [(first, '/first'), (second, '/second')]:
            session = client.send('Target.attachToTarget', {'targetId': target, 'flatten': True})['sessionId']
            while client.evaluate(session, 'location.href') != origin + path:
                if time.monotonic() >= deadline:
                    raise RuntimeError(f'Hydrogen did not commit {path}')
                time.sleep(.05)
        client.send('Target.activateTarget', {'targetId': first})
        if not focus(client, first)['focused']:
            raise RuntimeError('Hydrogen did not focus the first tab')
        client.send('Browser.close')
        if process.wait(timeout=15) != 0:
            raise RuntimeError('Hydrogen did not close')
        client.close()
        client = None
        process = None
        if len(sys.argv) == 4 and sys.argv[3] == '--capture-only':
            print('captured', flush=True)
            return
        print('start', flush=True)
        endpoint = sys.stdin.readline().strip()
        client = Cdp.connect(endpoint)
        observed = pages(client, origin)
        if [item['url'] for item in observed] != [origin + '/first', origin + '/second']:
            raise RuntimeError(f'candidate tab order: {observed!r}')
        deadline = time.monotonic() + 30
        for item in observed:
            session = client.send('Target.attachToTarget', {'targetId': item['targetId'], 'flatten': True})['sessionId']
            while True:
                try:
                    client.send('DOMStorage.getDOMStorageItems', {'storageId': {'securityOrigin': origin, 'isLocalStorage': False}}, session=session)
                    break
                except CdpError as error:
                    if error.error.get('message') != 'Frame not found for the given storage id':
                        raise
                    if time.monotonic() >= deadline:
                        raise RuntimeError(f'candidate did not commit {item["url"]}') from error
                    time.sleep(.05)
        with urllib.request.urlopen(endpoint + '/json/list', timeout=10) as response:
            listing = json.load(response)
        if listing[0]['url'] != origin + '/first':
            raise RuntimeError(f'candidate selected tab: {listing!r}')
        client.send('Target.activateTarget', {'targetId': observed[1]['targetId']})
        with urllib.request.urlopen(endpoint + '/json/list', timeout=10) as response:
            listing = json.load(response)
        if listing[0]['url'] != origin + '/second':
            raise RuntimeError(f'candidate changed selection: {listing!r}')
        client.send('Browser.close')
        client.close()
        client = None
        print('closed', flush=True)
        if sys.stdin.readline().strip() != 'closed':
            raise RuntimeError('candidate did not finish saving')
        process, client = start(browser, profile, True)
        deadline = time.monotonic() + 30
        while len(pages(client, origin)) != 2:
            if time.monotonic() >= deadline:
                raise RuntimeError('Hydrogen did not restore both pages')
            time.sleep(.05)
        restored = pages(client, origin)
        focused = {item['url']: focus(client, item['targetId']) for item in restored}
        if focused[origin + '/second']['visibility'] != 'visible' or focused[origin + '/first']['visibility'] != 'hidden':
            raise RuntimeError(f'Hydrogen restored selection: {focused!r}')
        client.send('Browser.close')
        if process.wait(timeout=15) != 0:
            raise RuntimeError('Hydrogen did not close')
        print(json.dumps({'selected': focused}), flush=True)
    finally:
        if client is not None:
            client.close()
        if process is not None and process.poll() is None:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()
        server.shutdown()
        thread.join()
        server.server_close()


if __name__ == '__main__':
    run_interruptible(main)
