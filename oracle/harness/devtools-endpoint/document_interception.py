"""Compare document Fetch interception, alone and under HTTPS upgrades, with the pinned Hydrogen browser."""

from __future__ import annotations

import argparse
import base64
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread
from time import monotonic

from document_cache_restart import Cdp, browser_session, fixture, run_interruptible
from document_https_upgrades import ProbeSocks
from cdp import CdpError

PAGE = b'<!doctype html><link rel="icon" href="data:,"><title>Intercepted document</title>'
HTML = [{'name': 'Content-Type', 'value': 'text/html'}]
DOCUMENTS = [{'urlPattern': '*', 'resourceType': 'Document'}]

Decision = tuple[str, dict[str, object]] | None


def fulfill(code: int = 200, headers: list[dict[str, str]] | None = None, body: bytes = PAGE,
            phrase: str | None = None) -> Decision:
    params: dict[str, object] = {'responseCode': code, 'responseHeaders': HTML if headers is None else headers,
                                 'body': base64.b64encode(body).decode('ascii')}
    if phrase is not None:
        params['responsePhrase'] = phrase
    return 'Fetch.fulfillRequest', params


def fail(reason: str) -> Decision:
    return 'Fetch.failRequest', {'errorReason': reason}


def redirect(location: str) -> Decision:
    return fulfill(302, [{'name': 'Location', 'value': location}], b'')


CONTINUE: Decision = ('Fetch.continueRequest', {})
UNANSWERED: Decision = None


def command_error(client: Cdp, method: str, params: dict[str, object], page: str) -> tuple[object, object]:
    try:
        client.send(method, params, page, timeout=5)
    except CdpError as error:
        return error.error.get('code'), error.error.get('message')
    return 'accepted', method


def navigation(client: Cdp, page: str, url: str, decisions: list[Decision]) -> list[object]:
    client.next_id += 1
    call = client.next_id
    client.socket.send_text(json.dumps({'id': call, 'method': 'Page.navigate', 'params': {'url': url}, 'sessionId': page}))
    pending = list(decisions)
    trace: list[object] = []
    loader = reply = terminal = None
    deadline = monotonic() + 12
    while reply is None or terminal is None:
        message = client.next_message(deadline)
        if monotonic() > deadline:
            raise TimeoutError(f'{url} did not finish: {trace}')
        if message.get('id') == call:
            reply = message['result']
            continue
        if message.get('sessionId') != page:
            continue
        method, params = message.get('method'), message.get('params', {})
        if method == 'Network.requestWillBeSent' and params['type'] == 'Document':
            loader = params['loaderId']
            head = params.get('redirectResponse')
            previous = None if head is None else (head['status'], head['statusText'],
                        {name: head['headers'].get(name) for name in ('Location', 'Non-Authoritative-Reason')})
            trace.append(('sent', params['request']['url'], params['request']['method'], params['requestId'] == loader, previous))
        elif method == 'Fetch.requestPaused':
            trace.append(('paused', params['request']['url'], params['request']['method'], params['resourceType'],
                          params.get('networkId') == loader))
            if not pending:
                raise ValueError(f'{url} paused more often than scripted: {trace}')
            decision = pending.pop(0)
            if decision is not None:
                client.send(decision[0], {'requestId': params['requestId'], **decision[1]}, page, timeout=5)
        elif method == 'Network.responseReceived' and params['requestId'] == loader:
            head = params['response']
            headers = {name.lower(): value for name, value in head['headers'].items()}
            trace.append(('response', head['url'], head['status'], head['statusText'], head['mimeType'], headers.get('x-witness')))
        elif method == 'Network.loadingFinished' and params['requestId'] == loader:
            terminal = ('finished',)
        elif method == 'Network.loadingFailed' and params['requestId'] == loader:
            terminal = ('failed', params['errorText'], params['canceled'], params.get('blockedReason'))
    if pending:
        raise ValueError(f'{url} paused less often than scripted: {trace}')
    trace.append(terminal)
    trace.append(('reply', reply.get('loaderId') == loader, reply.get('errorText')))
    if terminal == ('finished',):
        content = client.send('Network.getResponseBody', {'requestId': loader}, page, timeout=5)
        body = base64.b64decode(content['body']) if content['base64Encoded'] else content['body'].encode()
        trace.append(('body', body.decode('latin-1')))
    return trace


def session(client: Cdp, patterns: list[dict[str, str]] = DOCUMENTS) -> str:
    page = client.page()
    client.send('Network.enable', session=page, timeout=5)
    client.send('Fetch.enable', {'patterns': patterns}, page, timeout=5)
    return page


def exercise(client: Cdp) -> dict[str, object]:
    observed: dict[str, object] = {}

    def run(name: str, url: str, *decisions: Decision, patterns: list[dict[str, str]] = DOCUMENTS) -> None:
        observed[name] = navigation(client, session(client, patterns), url, list(decisions))

    run('redirected fulfillment', 'https://audio.test/redirect',
        redirect('https://audio.test/document'),
        fulfill(201, HTML + [{'name': 'X-Witness', 'value': 'fixture'}], phrase='Fixture Response'))
    run('sniffed fulfillment', 'https://audio.test/sniffed', fulfill(headers=[]))
    for reason in ('Failed', 'Aborted', 'TimedOut', 'AccessDenied', 'ConnectionRefused', 'NameNotResolved',
                   'BlockedByClient', 'BlockedByResponse'):
        run(f'failed {reason}', f'https://audio.test/{reason}', fail(reason))
    run('continued', 'https://audio.test/continued', CONTINUE)

    wildcards = [{'urlPattern': 'https://audio.test/q?x', 'resourceType': 'Document'},
                 {'urlPattern': 'https://audio.test/literal\\?v=*'},
                 {'urlPattern': '*/tail*'}]
    for path, paused in (('qx', True), ('qax', True), ('qaax', False), ('literal?v=1', True), ('literalxv=1', False),
                         ('a/tail', True), ('a/tai', False)):
        run(f'pattern {path}', f'https://audio.test/{path}', *((fulfill(),) if paused else ()), patterns=wildcards)

    run('upgrade fulfilled', 'http://fulfilled.example.com/', fulfill())
    for reason in ('ConnectionRefused', 'Failed', 'Aborted', 'AccessDenied', 'BlockedByResponse'):
        host = f'http://{reason.lower()}.example.com/'
        run(f'upgrade failed {reason}', host, fail(reason), fulfill())
    run('upgrade blocked', 'http://blocked.example.com/', fail('BlockedByClient'))
    run('allowance after interception failure', 'http://connectionrefused.example.com/', fulfill())
    run('upgrade redirect loop', 'http://loop.example.com/', redirect('http://loop.example.com/'), fulfill())
    run('upgrade held past timeout', 'http://held.example.com/', UNANSWERED, fulfill())

    run('fulfilled cookie and transport security', 'https://headers.test/', fulfill(headers=HTML + [
        {'name': 'Set-Cookie', 'value': 'fulfilled=1; Path=/; Secure'},
        {'name': 'Strict-Transport-Security', 'value': 'max-age=60'}]))
    page = session(client)
    observed['fulfilled cookies'] = sorted((cookie['name'], cookie['value'], cookie['domain'], cookie['secure'])
        for cookie in client.send('Network.getAllCookies', session=page, timeout=5)['cookies'])
    run('after fulfilled transport security', 'http://headers.test/', fulfill())

    page = client.page()
    observed['enable errors'] = [command_error(client, 'Fetch.enable', params, page) for params in (
        {'patterns': [], 'handleAuthRequests': True},
        {'patterns': [{'resourceType': 'Bogus'}]})]
    page = session(client)
    client.next_id += 1
    call = client.next_id
    client.socket.send_text(json.dumps({'id': call, 'method': 'Page.navigate',
                                        'params': {'url': 'https://audio.test/errors'}, 'sessionId': page}))
    request = client.wait_event('Fetch.requestPaused', page, timeout=5)['requestId']
    observed['resolution errors'] = [command_error(client, method, {'requestId': request, **params}, page) for method, params in (
        ('Fetch.failRequest', {'errorReason': 'Nope'}),
        ('Fetch.fulfillRequest', {'responseCode': 599}),
        ('Fetch.fulfillRequest', {'responseCode': 200, 'responseHeaders': [{'name': 'Bad Name', 'value': 'x'}]}),
        ('Fetch.fulfillRequest', {'responseCode': 200, 'responseHeaders': [], 'binaryResponseHeaders': ''}))]
    client.send('Fetch.fulfillRequest', {'requestId': request, 'responseCode': 599, 'responsePhrase': 'Fixture'}, page, timeout=5)
    client.wait_event('Network.loadingFinished', page, timeout=5)
    return observed


def observe(chrome: Path | None, root: Path, address: str) -> tuple[dict[str, object], list[tuple[str, int]]]:
    fixture.LOG.write_text('')
    profile = root / ('native' if chrome is not None else 'candidate')
    with browser_session(chrome, profile, root / 'disk', address) as client:
        observed = exercise(client)
    attempts = [json.loads(line) for line in fixture.LOG.read_text().splitlines()]
    return observed, [(row['host'], row['port']) for row in attempts]


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('scratch', type=Path)
    parser.add_argument('--frozen-browser', type=Path, required=True)
    args = parser.parse_args()
    chrome = args.frozen_browser.resolve(strict=True)
    with TemporaryDirectory(prefix='fetch-policy-', dir=args.scratch.absolute()) as scratch:
        root = Path(scratch)
        print(root, flush=True)
        fixture.LOG = root / 'relay.jsonl'
        fixture.READY = root / 'unused-readiness'
        with fixture.Server(('127.0.0.1', 0), ProbeSocks) as relay:
            address = f'127.0.0.1:{relay.server_address[1]}'
            print(address, flush=True)
            thread = Thread(target=relay.serve_forever)
            thread.start()
            try:
                native, native_attempts = observe(chrome, root, address)
                candidate, candidate_attempts = observe(None, root, address)
            finally:
                relay.shutdown()
                thread.join()
    differences = [f'{name}:\n  native    {native[name]}\n  candidate {candidate.get(name)}'
                   for name in native if native[name] != candidate.get(name)]
    if native_attempts != candidate_attempts:
        differences.append(f'SOCKS destinations:\n  native    {native_attempts}\n  candidate {candidate_attempts}')
    if differences:
        raise ValueError('\n'.join(differences))


if __name__ == '__main__':
    run_interruptible(main)
