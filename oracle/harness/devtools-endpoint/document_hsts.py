"""Check the CDP redirect that precedes an HSTS-upgraded navigation."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread

from document_cache_restart import Cdp, browser_session, fixture


FIXTURE_HOST = 'verified.https.test'


def learn(client: Cdp, host: str) -> None:
    page = client.page()
    result = client.send('Page.navigate', {'url': f'https://{host}/learn'}, session=page)
    if 'errorText' in result:
        raise ValueError(f'could not learn the authenticated rule: {result}')


def check(client: Cdp, host: str, expected_error: str | None, *, rule: bool = True) -> None:
    page = client.page()
    client.send('Network.enable', session=page)
    initial = f'http://{host}/hsts-probe'
    upgraded = f'https://{host}/hsts-probe'
    result = client.send('Page.navigate', {'url': initial}, session=page)
    if result.get('errorText') != expected_error:
        raise ValueError(f'expected {expected_error}, got {result}')
    requests = [event['params'] for event in client.events
                if event.get('method') == 'Network.requestWillBeSent' and event.get('sessionId') == page]
    expected_urls = [initial, upgraded] if rule else [initial, upgraded, initial]
    if [event['request']['url'] for event in requests] != expected_urls:
        raise ValueError(f'expected {expected_urls}, got {requests}')
    if not rule:
        reasons = [event['redirectResponse']['headers'].get('Non-Authoritative-Reason') for event in requests[1:]]
        if reasons != ['HttpsUpgrades', 'HttpsUpgrades']:
            raise ValueError(f'a host without a rule should only be upgraded and fall back: {requests}')
        return
    if requests[0].get('loaderId') != result['loaderId'] or requests[1].get('loaderId') != result['loaderId']:
        raise ValueError('the HSTS redirect must retain the navigation loader')
    redirect = requests[1].get('redirectResponse')
    expected = {
        'status': 307, 'statusText': 'Internal Redirect', 'protocol': 'http/1.1', 'mimeType': '',
        'headers': {'Cross-Origin-Resource-Policy': 'Cross-Origin', 'Location': upgraded, 'Non-Authoritative-Reason': 'HSTS'},
    }
    if not isinstance(redirect, dict) or any(redirect.get(key) != value for key, value in expected.items()):
        raise ValueError(f'wrong HSTS redirect: {redirect}')


def frozen_rule(client: Cdp, host: str, *, install: bool) -> None:
    page = client.page()
    client.send('Page.enable', session=page, timeout=5)
    client.send('Page.navigate', {'url': 'chrome://net-internals/#hsts'}, session=page, timeout=5)
    client.wait_event('Page.loadEventFired', session=page, timeout=5)
    expression = '''(async () => {
        const deadline = performance.now() + 3000;
        while (!document.querySelector('#hsts-view-query-output') && performance.now() < deadline)
            await new Promise(resolve => setTimeout(resolve, 10));
        if (!document.querySelector('#hsts-view-query-output')) return 'HSTS WebUI did not load';
        const {sendWithPromise} = await import('chrome://resources/js/cr.js');
        const host = HOST;
        if (INSTALL) chrome.send('hstsAdd', [host, false]);
        let rule;
        do {
            rule = await sendWithPromise('hstsQuery', host);
            if (rule.dynamic_sts_domain === host) return rule;
            await new Promise(resolve => setTimeout(resolve, 20));
        } while (performance.now() < deadline);
        return rule;
    })()'''.replace('HOST', json.dumps(host)).replace('INSTALL', json.dumps(install))
    result = client.evaluate(page, expression, timeout=5)
    if not isinstance(result, dict) or result.get('dynamic_sts_domain') != host or result.get('dynamic_upgrade_mode') != 0:
        raise ValueError(f'frozen Chromium did not expose the fixture rule: {result}')


def probe_frozen(chrome: Path, root: Path, host: str, *, handoff: bool = False) -> None:
    fixture.LOG = root / 'relay.jsonl'
    fixture.READY = root / 'unused-readiness'
    with fixture.Server(('127.0.0.1', 0), fixture.Socks) as relay:
        worker = Thread(target=relay.serve_forever)
        worker.start()
        try:
            address = f'127.0.0.1:{relay.server_address[1]}'
            with browser_session(chrome, root / 'profile', root / 'disk', address) as client:
                if handoff:
                    frozen_rule(client, host, install=False)
                check(client, host, 'net::ERR_SOCKS_CONNECTION_FAILED')
            if handoff:
                with browser_session(chrome, root / 'frozen-profile', root / 'disk', address) as client:
                    frozen_rule(client, host, install=True)
        finally:
            relay.shutdown()
            worker.join()
    requests = [json.loads(line) for line in fixture.LOG.read_text().splitlines()]
    endpoints = [(row['host'], row['port']) for row in requests]
    if endpoints != [(host, 443)]:
        raise ValueError(f'the relay should only receive the upgraded HTTPS address: {endpoints}')


def handoff(root: Path, chrome: Path | None) -> None:
    profile, disk = root / 'profile', root / 'disk'
    with browser_session(None, profile, disk, '') as client:
        learn(client, FIXTURE_HOST)
    with browser_session(None, profile, disk, '') as client:
        check(client, FIXTURE_HOST, None)
    if chrome is not None:
        probe_frozen(chrome, root, FIXTURE_HOST, handoff=True)
        frozen_profile = root / 'frozen-profile'
        if not (frozen_profile / 'Default' / 'TransportSecurity').is_file():
            raise ValueError('frozen Chromium did not write Default/TransportSecurity')
        with browser_session(None, frozen_profile, disk, '') as client:
            check(client, FIXTURE_HOST, None)


def observe_preload(client: Cdp, host: str, expected_error: str | None) -> bool:
    page = client.page()
    client.send('Network.enable', session=page)
    initial = f'http://{host}/hsts-probe'
    upgraded = f'https://{host}/hsts-probe'
    result = client.send('Page.navigate', {'url': initial}, session=page)
    if result.get('errorText') != expected_error:
        raise ValueError(f'expected {expected_error}, got {result}')
    requests = [event['params'] for event in client.events
                if event.get('method') == 'Network.requestWillBeSent' and event.get('sessionId') == page]
    urls = [event['request']['url'] for event in requests]
    if urls == [initial, upgraded]:
        if requests[0].get('loaderId') != result['loaderId'] or requests[1].get('loaderId') != result['loaderId']:
            raise ValueError('the HSTS redirect must retain the navigation loader')
        redirect = requests[1].get('redirectResponse')
        expected = {
            'status': 307, 'statusText': 'Internal Redirect', 'protocol': 'http/1.1', 'mimeType': '',
            'headers': {'Cross-Origin-Resource-Policy': 'Cross-Origin', 'Location': upgraded, 'Non-Authoritative-Reason': 'HSTS'},
        }
        if not isinstance(redirect, dict) or any(redirect.get(key) != value for key, value in expected.items()):
            raise ValueError(f'wrong HSTS redirect: {redirect}')
        return True
    if urls == [initial, upgraded, initial]:
        reasons = [event['redirectResponse']['headers'].get('Non-Authoritative-Reason') for event in requests[1:]]
        if reasons != ['HttpsUpgrades', 'HttpsUpgrades']:
            raise ValueError(f'a host without a rule should only be upgraded and fall back: {requests}')
        return False
    raise ValueError(f'unexpected navigation requests for {host}: {requests}')


def preloads(root: Path, chrome: Path) -> None:
    hosts = ('github.com', 'probe.foo', 'at.search.yahoo.com', 'probe.at.search.yahoo.com', 'example.com')
    fixture.LOG = root / 'relay.jsonl'
    fixture.READY = root / 'unused-readiness'
    with fixture.Server(('127.0.0.1', 0), fixture.Socks) as relay:
        address = f'127.0.0.1:{relay.server_address[1]}'
        print(address, flush=True)
        worker = Thread(target=relay.serve_forever)
        worker.start()
        try:
            with browser_session(chrome, root / 'native', root / 'disk', address) as client:
                cases = tuple((host, observe_preload(client, host, 'net::ERR_SOCKS_CONNECTION_FAILED')) for host in hosts)
            observed_flags = tuple(preloaded for _, preloaded in cases)
            if observed_flags not in ((True, True, True, False, False), (False, False, False, False, False)):
                raise ValueError(f'unexpected frozen browser preload pattern: {cases}')
            with browser_session(None, root / 'profile', root / 'disk', address) as client:
                for host, preloaded in cases:
                    check(client, host, 'net::ERR_SOCKS_CONNECTION_FAILED', rule=preloaded)
        finally:
            relay.shutdown()
            worker.join()
    expected = [(host, port) for host, preloaded in cases for port in ((443,) if preloaded else (443, 80))] * 2
    requests = [json.loads(line) for line in fixture.LOG.read_text().splitlines()]
    endpoints = [(row['host'], row['port']) for row in requests]
    if endpoints != expected:
        raise ValueError(f'expected {expected}, got {endpoints}')


if __name__ == '__main__':
    if len(sys.argv) == 3 and sys.argv[1] == '--candidate':
        client = Cdp.connect(sys.argv[2])
        try:
            learn(client, FIXTURE_HOST)
            check(client, FIXTURE_HOST, None)
        finally:
            client.close()
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument('scratch', type=Path)
        parser.add_argument('--frozen-browser', type=Path)
        mode = parser.add_mutually_exclusive_group()
        mode.add_argument('--handoff', action='store_true')
        mode.add_argument('--preloads', action='store_true')
        arguments = parser.parse_args()
        scratch = arguments.scratch.resolve(strict=True)
        chrome = arguments.frozen_browser.resolve(strict=True) if arguments.frozen_browser is not None else None
        if arguments.handoff:
            handoff(scratch, chrome)
        elif arguments.preloads and chrome is not None:
            preloads(scratch, chrome)
        elif chrome is not None:
            with TemporaryDirectory(prefix='hsts-frozen-', dir=scratch) as directory:
                probe_frozen(chrome, Path(directory), 'github.com')
        else:
            parser.error('supply --frozen-browser for the preload probe')
