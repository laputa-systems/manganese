"""Compare the live document service with the frozen browser using the same CDP client, SOCKS relay and TLS origins."""

import argparse
from contextlib import nullcontext
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys


def observe_service(config: str) -> None:
    sys.path.insert(0, '/launch')
    from probe import readiness, shutdown

    trace_path = Path('/network-trace/events.json') if os.environ.get('MANGANESE_NETWORK_TRACE') == '1' else None
    output = trace_path.open('xb') if trace_path else nullcontext(None)
    settings = json.loads(config)
    command = ['/document-service', '/fixture/root.der']
    if settings.get('cookie_cross_site') is not None:
        default = Path('/profile/Default')
        default.mkdir(parents=True, exist_ok=True)
        (default / 'Preferences').write_text(json.dumps({'profile': {'cookie_controls_mode': int(settings['cookie_cross_site'])}}))
        settings['candidate_resources'] = True
        command.append('--cookie-cross-site-witness')
    with output as trace, subprocess.Popen(command, stdout=trace) as service:
        try:
            ready = readiness()
            if not ready['ok']:
                raise RuntimeError(f'document service did not become ready: {ready}')
            owner = Path(f'/proc/{service.pid}')
            children = (owner / f'task/{service.pid}/children').read_text().split()
            if len(children) != 1:
                raise RuntimeError(f'expected one network child, found {children}')
            child = Path('/proc') / children[0]
            if not os.path.samefile(owner / 'exe', child / 'exe'):
                raise RuntimeError('the network child did not exec the document service ELF')
            with (child / 'exe').open('rb') as executable:
                if hashlib.file_digest(executable, 'sha256').hexdigest() != os.environ['MANGANESE_LAUNCHER_SHA256']:
                    raise RuntimeError('running launcher differs from the selected candidate')
            code = subprocess.call([sys.executable, '-B', '/https/sidecar.py', json.dumps(settings)], timeout=150)
            if code:
                raise RuntimeError(f'HTTPS fixture client exited with {code}')
            if not json.loads(config)['observe_idle_shutdown']:
                endpoint = readiness()['version']['webSocketDebuggerUrl']
                result = shutdown(endpoint)
                if not result['ok'] or json.loads(result['reply']) != {'id': 1, 'result': {}}:
                    raise RuntimeError(f'appliance shutdown failed: {result}')
            if service.wait(timeout=8):
                raise RuntimeError('document service failed during shutdown')
            if child.exists():
                raise RuntimeError('the network process survived document service shutdown')
            if trace_path:
                verify_trace(trace_path, service.pid, int(children[0]))
        finally:
            if service.poll() is None:
                service.kill()
                service.wait()


def verify_trace(path: Path, browser: int, worker: int) -> None:
    events = json.loads(path.read_bytes())
    if not 0 < len(events) <= 4096 or {event['pid'] for event in events} != {browser, worker}:
        raise ValueError('expected a bounded trace from the browser and its network child')
    requests: dict[int, set[str]] = {}
    previous = 0
    for event in events:
        role = 'browser.' if event['pid'] == browser else 'network.'
        if (event['cat'], event['ph'], event['s']) != ('manganese.network', 'I', 't') or not event['name'].startswith(role):
            raise ValueError(f'invalid network trace event: {event}')
        if event['tid'] <= 0 or event['ts'] < previous or list(event['args']) != ['request']:
            raise ValueError(f'invalid network trace context: {event}')
        previous = event['ts']
        requests.setdefault(event['args']['request'], set()).add(event['name'])
    if not any({'browser.request_submitted', 'network.request_started', 'network.response_head',
                'network.request_finished', 'browser.request_ended'} <= names for names in requests.values()):
        raise ValueError('the trace has no complete request shared by both processes')


def verify_native_delivery(path: Path, expected: list[tuple[str, ...]]) -> None:
    requests: dict[int, list[str]] = {}
    for event in json.loads(path.read_bytes()):
        request = event['args']['request']
        name = event['name']
        if name == 'browser.request_submitted':
            if request in requests:
                raise ValueError(f'duplicate request submission {request}')
            requests[request] = []
        elif name in ('network.factory_started', 'browser.native_response_head',
                      'browser.native_redirect', 'browser.native_body_read'):
            requests[request].append(name)
    received = [tuple(events) for events in requests.values()]
    if received != expected:
        raise ValueError(f'native document delivery: expected {expected}, received {received}')


def document(raw, case):
    import fixture
    from network import navigation, normalize

    name, url = case['name'], f"https://{case['host']}/"
    events = raw['network'][name]
    request = navigation(events, url)
    reply = raw['observed'][name]['navigate']
    loader = reply['loaderId']
    if not loader or request['requestId'] != loader or request['loaderId'] != loader or request['frameId'] != reply['frameId']:
        raise ValueError(f'{name}: document identifiers differ between Network and Page')
    if any(m['params']['requestId'] != loader for m in events):
        raise ValueError(f'{name}: a document event belongs to another loader')
    if not any(c['host'] == case['host'] and c['port'] == 443 for c in raw['connects'][name]):
        raise ValueError(f'{name}: the document did not reach the SOCKS relay')
    result = raw['observed'][name]
    if 'idle_shutdown' in raw:
        idle = raw['idle_shutdown']
        if not (idle['closed'] and idle['ping_ack'] and idle['during_shutdown']) or {1, 3, 7}.intersection(idle['frames']):
            raise ValueError(f'{name}: unexpected H2 shutdown {idle}')
        if len(raw['connects'][name]) != 1:
            raise ValueError(f'{name}: idle check opened another tunnel')
    elif name != 'mismatch':
        expected_url = 'about:blank' if reply.get('errorText') else url
        if result['target_url'] != expected_url:
            raise ValueError(f'{name}: committed URL {result["target_url"]!r}, expected {expected_url!r}')
    if case.get('supersede'):
        superseded = result['superseded']['result']
        previous = superseded.get('loaderId')
        if not previous or previous == loader or superseded != {
                'frameId': reply['frameId'], 'loaderId': previous, 'errorText': 'net::ERR_ABORTED', 'isDownload': False}:
            raise ValueError(f'{name}: previous navigation was not aborted on the same frame')
    headers = bytes.fromhex(raw['first_headers'][name]) if name in ('verified-h2', 'reset') or 'idle_shutdown' in raw else None
    return (reply.get('errorText'), reply['isDownload'], result.get('security'), headers,
            fixture.observed_view(result), normalize(events, url))


def response_body_cases():
    import gzip
    import fixture
    from cases import embedded_sct_list, pem_blocks
    from pki import octets

    cases, policy, trust, moment = fixture.sample()
    template = cases.pop()
    intermediate = template['chain'][1]
    payloads = [
        ('utf8', 'text/html; charset=utf-8', 'café 🥥'.encode()),
        ('invalid-utf8', 'text/html; charset=utf-8', b'<p>caf\xe9</p>'),
        ('gzip', 'text/html; charset=utf-8', gzip.compress(b'<p>decoded</p>', mtime=0)),
        ('plain', 'text/plain; charset=windows-1252', b'caf\xe9 \x80'),
        ('image', 'image/png', b'\x89PNG\r\n\x1a\n'),
        ('empty', 'text/plain', b''),
        ('embedded-sct', 'text/plain', b'document with certificate timestamps'),
    ]
    for name, mime, payload in payloads:
        host = f'{name}.body.test'
        extensions = []
        if name == 'embedded-sct':
            public_chain = fixture.ROOT / 'oracle/harness/cert-verify/fixtures/ct-public-chain.pem'
            timestamps, _, _ = embedded_sct_list(pem_blocks(public_chain)[0])
            extensions.append(fixture.extension('1.3.6.1.4.1.11129.2.4.2', octets(timestamps)))
        leaf = fixture.issue(host, template['key'], intermediate, names=[('dns', host)],
                             nb=moment - fixture.DAY, na=moment + fixture.DAY, extensions=extensions)
        head = f'HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {len(payload)}\r\nConnection: close\r\n'.encode()
        if name == 'gzip':
            head += b'Content-Encoding: gzip\r\n'
        cases.append({**template, 'host': host, 'name': name, 'chain': [leaf, intermediate],
                      'http1_response': head + b'\r\n' + payload})
    return cases, policy, trust, moment


def main() -> None:
    import fixture
    import launch

    root = fixture.ROOT
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--candidate', type=Path, help='use this prebuilt document_service executable')
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument('--idle', action='store_true')
    modes.add_argument('--cookies', action='store_true')
    modes.add_argument('--bodies', action='store_true')
    modes.add_argument('--cookie-management', action='store_true')
    modes.add_argument('--cookie-cross-site', choices=['allow', 'block'])
    args = parser.parse_args()
    if args.candidate is None:
        target = Path(os.environ.get('CARGO_TARGET_DIR', root / '.work/tmp/target')).resolve()
        env = {**os.environ, 'CARGO_TARGET_DIR': str(target), 'TMPDIR': str(root / '.work/tmp'), 'RUSTC_WRAPPER': 'kache'}
        subprocess.run(['cargo', 'build', '--locked', '--offline', '--target', 'x86_64-unknown-linux-musl',
                        '-p', 'asm-headless-fetch', '--no-default-features', '--example', 'document_service'],
                       cwd=root, env=env, check=True)
        binary = target / 'x86_64-unknown-linux-musl/debug/examples/document_service'
    else:
        binary = args.candidate.resolve(strict=True)
    with binary.open('rb') as candidate_file:
        digest = hashlib.file_digest(candidate_file, 'sha256').hexdigest()
    print(f'candidate {binary} sha256 {digest}', flush=True)
    from page_navigate import document_cases
    idle, cookies, bodies = args.idle, args.cookies, args.bodies
    if bodies:
        cases, policy, trust, moment = response_body_cases()
    else:
        cases, policy, trust, moment = fixture.sample() if idle or cookies or args.cookie_management or args.cookie_cross_site else document_cases()
    if args.cookie_management:
        cases = cases[:1]
    cross_site = None
    if args.cookie_cross_site:
        from cookie_management import cross_site_cases
        cases = cross_site_cases(fixture, cases[0], moment)
        cross_site = args.cookie_cross_site == 'block'
    if cookies:
        case = cases[0]
        other = 'separate.cookie.test'
        intermediate = case['chain'][1]
        leaf = fixture.issue(other, case['key'], intermediate, names=[('dns', other)],
                             nb=moment - fixture.DAY, na=moment + fixture.DAY)
        case.update(path='/start', http1_routes={
            '/start': (b'HTTP/1.1 302 Found\r\nLocation: /app/next\r\nSet-Cookie: host=a; Secure; HttpOnly; Path=/\r\n'
                       b'Set-Cookie: scoped=b; Secure; Path=/app; Partitioned\r\nSet-Cookie: bad=c; Domain=invalid.test\r\n'
                       b'Set-Cookie: strict=d; Secure; SameSite=Strict; Path=/\r\n'
                       b'Content-Length: 0\r\nConnection: close\r\n\r\n'),
            '/app/next': (b'HTTP/1.1 302 Found\r\nLocation: /outside\r\nContent-Length: 0\r\nConnection: close\r\n\r\n'),
            '/outside': (b'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nSet-Cookie: bad=e; Domain=invalid.test\r\n'
                         b'X-Document: visible\r\nContent-Length: 6\r\nConnection: close\r\n\r\nhello!'),
        })
        cases.append({**case, 'name': 'separate', 'host': other, 'chain': [leaf, intermediate], 'path': '/outside',
                      'http1_routes': {'/outside': (f'HTTP/1.1 302 Found\r\nLocation: https://{case["host"]}/return\r\n'
                                                    'Content-Length: 0\r\nConnection: close\r\n\r\n').encode('ascii')}})
    result = fixture.run(cases, policy, trust, label='document-service-idle' if idle else 'document-service',
                         pinned_time=moment, capture_network=True, bypass_cache=not idle,
                         http2_cases=('verified',) if idle else ('verified-h2', 'reset'), observe_idle_shutdown=idle,
                         capture_request_cookies=cookies or cross_site is not None, capture_response_body=bodies,
                         capture_cookie_management=args.cookie_management, cookie_cross_site=cross_site)
    files = result['run_dir'] / 'fixture'
    (files / 'root.der').write_bytes(trust[0].der)
    trace_args = []
    if os.environ.get('MANGANESE_NETWORK_TRACE') == '1':
        trace_dir = result['run_dir'] / 'network-trace'
        trace_dir.mkdir()
        trace_args = ['-e', 'MANGANESE_NETWORK_TRACE=1', '-v', f'{trace_dir}:/network-trace']
    candidate = subprocess.run([
        'docker', 'run', '--rm', '--network', 'none',
        '-e', f'MANGANESE_LAUNCHER_SHA256={digest}',
        '-v', f'{binary}:/document-service:ro', '-v', f'{files}:/fixture:ro',
        '-v', f'{root / "oracle/launch"}:/launch:ro', '-v', f'{Path(__file__).resolve().parent}:/https:ro',
        *trace_args,
        launch.PROBE_IMAGE, 'python3', '-B', '/https/document_service.py', '--observe', json.dumps(result['config']),
    ], stdout=subprocess.PIPE, text=True)
    if candidate.returncode:
        raise RuntimeError(f'document service observation exited with {candidate.returncode}')
    (result['run_dir'] / 'candidate.json').write_text(candidate.stdout)
    raw = json.loads(candidate.stdout)
    reference = json.loads(result['output'])
    if args.cookie_management:
        name = cases[0]['name']
        want = reference['observed'][name]['cookie_management']
        got = raw['observed'][name]['cookie_management']
        differences = [label for label in sorted(want.keys() | got.keys()) if got.get(label) != want.get(label)]
        if differences:
            raise ValueError(f'{len(differences)} cookie management differences in {result["run_dir"]}: {", ".join(differences)}')
        print(f'Cookie management matched Hydrogen on {len(want)} observations.')
        return
    if cross_site is not None:
        from cookie_management import compare_cross_site
        compare_cross_site(reference, raw, cross_site)
        return
    if bodies:
        for case in cases:
            name = case['name']
            want = reference['observed'][name].get('body')
            if want is None:
                raise ValueError(f"{name}: reference returned {reference['observed'][name].get('error')} without a body")
            got = raw['observed'][name].get('body')
            if got is None:
                raise ValueError(f"{name}: candidate returned {raw['observed'][name].get('error')} without a body")
            if got != want:
                raise ValueError(f'{name}: expected {want}, received {got}')
            print(f'{name}: matching response body and base64 flag')
        if trace_args:
            response = ('network.factory_started', 'browser.native_response_head')
            expected = [response + ('browser.native_body_read',) if reference['observed'][case['name']]['body']['body']
                        else response for case in cases]
            verify_native_delivery(trace_dir / 'events.json', expected)
        return
    if cookies:
        host = cases[0]['host']
        expected = [[host, '/start', []], [host, '/app/next', ['scoped=b; host=a; strict=d']],
                    [host, '/outside', ['host=a; strict=d']], [other, '/outside', []], [host, '/return', ['host=a; strict=d']]]
        for name, observation in [('frozen browser', reference), ('document service', raw)]:
            if observation['request_cookies'] != expected:
                raise ValueError(f"{name}: expected {expected}, received {observation['request_cookies']}")
            fields = [message['params'][key]['headers'] for events in observation['network'].values()
                      for message in events for key in ('request', 'response', 'redirectResponse') if key in message['params']]
            if (any(key.lower() in ('cookie', 'set-cookie') for headers in fields for key in headers)
                    or not any(headers.get('X-Document') == 'visible' for headers in fields)):
                raise ValueError(f'{name}: unexpected document cookie visibility in Network events')
        if trace_args:
            redirect = ('network.factory_started', 'browser.native_redirect')
            body = ('network.factory_started', 'browser.native_response_head', 'browser.native_body_read')
            verify_native_delivery(trace_dir / 'events.json', [redirect, redirect, body, redirect, body])
            print('The browser consumed three native redirect callbacks and two native document bodies.')
        print('Both peers received the scoped and HttpOnly cookies on matching requests and no cookies at the separate origin.')
        return
    differences = []
    for case in cases:
        want, got = document(reference, case), document(raw, case)
        if got != want:
            differences.append(f'{case["name"]}: expected {want}, received {got}')
        else:
            print(f'{case["name"]}: matching navigation, certificate result and Network transfer')
    if idle and not differences:
        print('Both peers received a PING ACK on the completed document connection and EOF on Browser.close.')
    if differences:
        raise ValueError('\n'.join(differences))


if __name__ == '__main__':
    if sys.argv[1:2] == ['--observe']:
        observe_service(sys.argv[2])
    else:
        main()
