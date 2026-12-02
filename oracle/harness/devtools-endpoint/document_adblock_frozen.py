"""Observe the frozen browser's offline adblock decisions at the SOCKS relay."""

from __future__ import annotations

import json
import sys
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread
from time import monotonic, sleep

from document_cache_restart import browser_session, fixture

DOCUMENT = 'http://forms.test/page/bouncy.php?ad=1'
AD = 'pagead2.googlesyndication.com'
AD_SCRIPT = f'https://{AD}/pagead/js/adsbygoogle.js'


def probe(browser: Path | None, scratch: Path) -> None:
    with TemporaryDirectory(prefix='adblock-frozen-', dir=scratch) as directory:
        root = Path(directory)
        fixture.LOG = root / 'relay.jsonl'
        fixture.READY = root / 'unused-readiness'
        with fixture.Server(('127.0.0.1', 0), fixture.HTTP) as http, fixture.Server(('127.0.0.1', 0), fixture.Socks) as socks:
            fixture.Socks.http_address = http.server_address
            origin = Thread(target=http.serve_forever)
            relay = Thread(target=socks.serve_forever)
            origin.start()
            try:
                relay.start()
                try:
                    address = f'127.0.0.1:{socks.server_address[1]}'
                    if browser is None:
                        print(address, flush=True)
                        if input() != 'done' or count_ad_connections() != 1:
                            raise ValueError('only the resource with filtering disabled may reach the ad relay')
                    else:
                        compare(browser, root, address)
                finally:
                    socks.shutdown()
                    relay.join()
            finally:
                http.shutdown()
                origin.join()


def compare(browser: Path, root: Path, relay: str) -> None:
    for enabled in (True, False):
        profile = root / str(enabled)
        (profile / 'Default').mkdir(parents=True)
        (profile / 'Default' / 'Preferences').write_text(json.dumps({'adblock': {'enabled': enabled}}))
        fixture.LOG.write_text('')
        with browser_session(browser, profile, root / ('disk-' + str(enabled)), relay) as client:
            page = client.page()
            client.send('Page.enable', session=page, timeout=5)
            client.send('Page.navigate', {'url': 'http://forms.test/'}, session=page, timeout=5)
            client.wait_event('Page.loadEventFired', session=page, timeout=5)
            if enabled:
                generation = profile / 'Default' / 'AdBlock' / 'generation.json'
                deadline = monotonic() + 25
                while not generation.is_file():
                    if monotonic() >= deadline:
                        raise TimeoutError('Hydrogen did not install the offline filter generation')
                    sleep(0.05)
            client.evaluate(page, f'fetch({json.dumps(AD_SCRIPT)}, {{mode:"no-cors"}}).catch(() => {{}})', timeout=5)
            document = client.send('Page.navigate', {'url': DOCUMENT}, session=page, timeout=5)
        ad_connections = count_ad_connections()
        outcome = (document.get('errorText'), ad_connections)
        expected = ('net::ERR_BLOCKED_BY_CLIENT', 0) if enabled else (None, 1)
        if outcome != expected:
            raise ValueError(f'adblock.enabled={enabled}: expected {expected}, got {outcome}')
        print(f'adblock.enabled={enabled}: {outcome}', flush=True)


def count_ad_connections() -> int:
    return sum(json.loads(row)['host'] == AD for row in fixture.LOG.read_text().splitlines())


if __name__ == '__main__':
    if len(sys.argv) != 3:
        raise SystemExit('usage: document_adblock_frozen.py HYDROGEN_CHROME|--candidate SCRATCH_DIRECTORY')
    browser = None if sys.argv[1] == '--candidate' else Path(sys.argv[1]).resolve(strict=True)
    probe(browser, Path(sys.argv[2]).resolve(strict=True))
