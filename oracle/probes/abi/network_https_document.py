"""Capture a verified HTTPS document's native URLLoaderClient response on frozen Hydrogen."""

import argparse
import base64
import gzip
import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import zlib

from network_mojo_flow import method_names
from network_document_loader import MojoPayload, document_client, document_client_exchange, document_url
from network_service_bind import INTERFACE, channel_parcels, document_loader, launch
from witness_signals import run_interruptible

sys.path.insert(0, str(launch.ROOT / 'oracle/harness/https'))
import fixture
from page_navigate import http1


REDIRECT_AGENT = 'document-redirect-' + 'a' * 8192


def redirect_payload(frame: bytes) -> bytes:
    if struct.unpack_from('<III', frame, 88) != (96, 0, 0):
        raise ValueError('expected an inline redirect parcel without handles')
    size, length = struct.unpack_from('<II', frame, 112)
    if size != length + 8 or len(frame) != 112 + (size + 7) // 8 * 8:
        raise ValueError('invalid inline redirect extent')
    return frame[120:120 + length]


def check_redirect(events: list[dict], network: int, browser: int, redirect: bytes, follow: bytes, url: str, request_headers: dict[str, str]) -> None:
    for interface, method, sender, receiver, payload in [
        ('URLLoaderClient', 'OnReceiveRedirect', network, browser, redirect),
        ('URLLoader', 'FollowRedirect', browser, network, follow),
    ]:
        method_names(events, interface, method, sender, receiver, payload_size=len(payload),
                     wire_identity=struct.unpack_from('<I4xI', payload, 12))

    callback = MojoPayload(redirect)
    redirect_info = callback.structure(64, 24)
    info = callback.octets(redirect_info + 8)
    target_url = url.encode()
    if (struct.unpack_from('<III4sI', info) != (0, 302, 3, b'GET\0', len(target_url))
            or info[20:20 + len(target_url)] != target_url):
        raise ValueError('native redirect method, status or destination differs from the origin')
    head = callback.structure(72, 296)
    raw = callback.octets(callback.structure(head + 32, 16) + 8)
    status, *fields = raw.split(b'\0')
    expected_location = ('Location: /' + url.split('/', 3)[3]).encode()
    if status != b'HTTP/1.1 302 Found' or expected_location not in fields:
        raise ValueError('native redirect response headers differ from the origin')
    decision = MojoPayload(follow)
    if struct.unpack_from('<II', follow, 56) != (24, 0) or struct.unpack_from('<Q', follow, 72)[0] != 0:
        raise ValueError('unexpected FollowRedirect parameters or URL override')
    updates = decision.structure(64, 32)
    removed, count = decision.array(updates + 8, 8)
    removed_names = [decision.octets(removed + i * 8).lower() for i in range(count)]
    if b'sec-ch-ua' not in removed_names or decision.headers(updates + 24):
        raise ValueError('unexpected removed or CORS-exempt follow headers')
    modified = decision.headers(updates + 16)
    delivered = {name.lower().encode(): value.encode() for name, value in request_headers.items()}
    if any(delivered.get(name) != value for name, value in modified):
        raise ValueError('redirect header updates differ from the redirected document request')
    if (b'user-agent', REDIRECT_AGENT.encode()) not in modified:
        raise ValueError('browser follow decision lost its User-Agent header')


def capture(root: Path, run_dir: Path, host: str, path: str, location: str | None, requests_cdp: list[dict]) -> bytes:
    trace, = root.glob('manganese-*')
    events = json.loads((run_dir / 'profile/network-methods.json').read_bytes())['traceEvents']
    pid, = {e['pid'] for e in events if e['name'] == 'process_name' and e['args']['name'] == 'Service: ' + INTERFACE}
    url = 'https://' + host + path
    final_url = ('https://' + host + location) if location else url
    _, _, requests, size, _ = document_loader(events, pid, url, response_url=final_url)
    clients = []
    frames = list(channel_parcels(trace))
    for frame in frames:
        data, _, routers = struct.unpack_from('<III', frame, 88)
        if data and struct.unpack_from('<I', frame, data + 20)[0] == size:
            payload = frame[data + 24:data + 24 + size]
            if struct.unpack_from('<I4xI', payload, 12) in requests and document_url(payload) == url.encode():
                if struct.unpack_from('<I', payload, 64)[0] != 0:
                    raise ValueError('expected document loader as the first endpoint')
                loader, = struct.unpack_from('<Q', frame, routers + 32)
                clients.append((loader, document_client(frame, payload, routers)))
    (loader, client), = clients
    redirects, head, _ = document_client_exchange(trace, client, inline_response_head=True, redirects=int(location is not None))
    length, = struct.unpack_from('<I', head, 116)
    payload = head[120:120 + length]
    browser, = {e['pid'] for e in events if e['name'] == 'process_name' and e['args']['name'] == 'Browser'}
    method_names(events, 'URLLoaderClient', 'OnReceiveResponse', pid, browser, payload_size=length,
                 wire_identity=struct.unpack_from('<I4xI', payload, 12))
    if location:
        follow, = [frame for frame in frames if struct.unpack_from('<QQ', frame, 48) == (loader, 0)]
        redirect = redirect_payload(redirects[0])
        decision = redirect_payload(follow)
        first, next_hop = [event['params'] for event in requests_cdp if event['method'] == 'Network.requestWillBeSent'
                           and event['params']['type'] == 'Document']
        if (first['request']['url'], next_hop['request']['url'], next_hop['redirectResponse']['status']) != (url, final_url, 302) or first['requestId'] != next_hop['requestId']:
            raise ValueError('CDP did not follow this document redirect on the same request')
        check_redirect(events, pid, browser, redirect, decision, final_url, next_hop['request']['headers'])
        (root / 'receive-redirect.bin').write_bytes(redirect)
        (root / 'follow-redirect.bin').write_bytes(decision)
    return payload


def check_tls(payload: bytes, observed: dict, peer: list[bytes], verified: list[bytes], http2: bool,
              body: bytes, wire_body: bytes, encoding: bytes) -> dict:
    view = MojoPayload(payload)
    def target(at: int) -> int:
        return view.object_at(at)[0]

    array = view.array
    octets = view.octets

    def certificate(pointer: int) -> list[bytes]:
        cert = target(pointer)
        if struct.unpack_from('<II', payload, cert) != (24, 0):
            raise ValueError('unexpected X509Certificate layout')
        entries, count = array(cert + 16, 8)
        return [octets(cert + 8), *(octets(entries + i * 8) for i in range(count))]

    head = target(64)
    if struct.unpack_from('<II', payload, head) != (296, 0):
        raise ValueError('unexpected URLResponseHead layout')
    alpn = b'h2' if http2 else b'http/1.1'
    flags, connection = struct.unpack_from('<II', payload, head + 80)
    raw_headers = octets(target(head + 32) + 8)
    status, *fields = raw_headers.split(b'\0')
    headers = [field.split(b':', 1) for field in fields if field]
    lengths = [value.strip() for name, value in headers if name.lower() == b'content-length']
    encodings = [value.strip() for name, value in headers if name.lower() == b'content-encoding']
    if lengths != [str(len(wire_body)).encode()] or encodings != ([encoding] if encoding else []):
        raise ValueError('serialized headers differ from the origin representation')
    length, = struct.unpack_from('<q', payload, head + 56)
    if (octets(head + 104) != alpn or connection != (4 if http2 else 1) or flags & 12 != (12 if http2 else 8)
            or status != (b'HTTP/1.1 200' if http2 else b'HTTP/1.1 200 OK')
            or length != (-1 if encoding else len(body)) or array(head + 272, 4)[1] != 0):
        raise ValueError('connection metadata differs from the negotiated protocol or origin response')
    ssl = target(head + 200)
    if struct.unpack_from('<II', payload, ssl) != (64, 0):
        raise ValueError('unexpected SSLInfo layout')
    if certificate(ssl + 8) != verified or certificate(ssl + 16) != peer:
        raise ValueError('native verified or peer certificate chain differs from its source')
    hashes, count = array(ssl + 48, 8)
    keys = [octets(target(hashes + i * 8) + 8) for i in range(count)]
    if keys != [hashlib.sha256(fixture.spki(cert)).digest() for cert in verified]:
        raise ValueError('native public key hashes differ from the verified path')
    handshake, ct = struct.unpack_from('<II', payload, ssl + 40)
    ct_map = {
        1: ('not-compliant', 'NotEnoughScts'),
        3: ('unknown', 'BuildNotTimely'),
    }
    if (handshake != 2 or ct not in ct_map or array(ssl + 56, 8)[1] != 0
            or observed['certificateTransparencyCompliance'] != ct_map[ct][0]):
        raise ValueError('unexpected handshake type or certificate transparency evidence')
    cert_status, group, signature, connection_status = struct.unpack_from('<IHHI', payload, ssl + 24)
    if ((cert_status, group, connection_status) != (0, 4588, 0x601302)
            or (observed['keyExchangeGroup'], observed['protocol'], observed['cipher']) != ('X25519MLKEM768', 'TLS 1.3', 'AES_256_GCM')
            or signature != observed['serverSignatureAlgorithm']):
        raise ValueError('unexpected negotiated certificate or connection parameters')
    return {'headers': raw_headers.hex(), 'length': None if length == -1 else length, 'encoded': struct.unpack_from('<q', payload, head + 64)[0],
            'alpn': alpn.decode('ascii'), 'body': body.hex(), 'peer': [cert.hex() for cert in peer],
            'verified': [cert.hex() for cert in verified], 'hashes': [key.hex() for key in keys], 'group': group,
            'signature': signature, 'connection': connection_status, 'certStatus': cert_status, 'knownRoot': bool(payload[ssl + 36] & 1), 'handshake': 'Full', 'ct': ct_map[ct][1]}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Example: python3 -B oracle/probes/abi/network_https_document.py --http2')
    parser.add_argument('--http2', action='store_true', help='negotiate HTTP/2 instead of HTTP/1.1')
    compression = parser.add_mutually_exclusive_group()
    compression.add_argument('--deflate', choices=('zlib', 'raw'), help='send HTTP deflate with or without the zlib wrapper')
    compression.add_argument('--gzip', action='store_true', help='send a gzip-encoded document from the origin')
    parser.add_argument('--network-witness', type=Path, help='compare the candidate network-role-witness against the same origin')
    parser.add_argument('--redirect', action='store_true', help='capture a frozen HTTP/1.1 redirect callback and browser follow decision')
    args = parser.parse_args()
    if args.redirect and args.http2:
        parser.error('--redirect currently requires the HTTP/1.1 fixture')
    if os.uname().machine != 'x86_64':
        raise ValueError('the frozen HTTPS document comparison requires a native x86_64 host')
    root = launch.new_run_dir('network-https-document', 'x86_64')
    os.environ['MANGANESE_ABI_TRACE'] = str(root)
    os.environ['MANGANESE_ABI_TRACE_STRING_BYTES'] = '32768'
    cases, policy, trust, moment = fixture.sample()
    case, = cases
    path = '/secure?x=' + '1' * 8192
    body = b'<!doctype html><link rel="icon" href="data:,">' + b'z' * 8192
    headers = b'Content-Type: text/html; charset=utf-8\r\nX-Document-Head: ' + b'r' * 8192 + b'\r\n'
    wire_body, encoding = body, b''
    if args.deflate:
        encoder = zlib.compressobj(wbits=15 if args.deflate == 'zlib' else -15)
        if args.deflate == 'raw':
            # A nonfinal one-byte stored block starts with a valid zlib header (78 01).
            wire_body = b'\x78\x01\x00\xfe\xff' + body[:1] + encoder.compress(body[1:])
        else:
            wire_body = encoder.compress(body)
        wire_body += encoder.flush()
        encoding = b'deflate'
    elif args.gzip:
        wire_body, encoding = gzip.compress(body, mtime=0), b'gzip'
    if encoding:
        headers += b'Content-Encoding: ' + encoding + b'\r\n'
    case.update(path=path, http1_alpn=True, http1_response=http1('200 OK', headers, wire_body))
    if args.http2:
        size = str(len(wire_body)).encode()
        block = (b'\x88\x00\x0econtent-length' + bytes([len(size)]) + size
                 + b'\x00\x0ccontent-type\x09text/html')
        if encoding:
            block += b'\x00\x10content-encoding' + bytes([len(encoding)]) + encoding
        split = 6 if args.deflate == 'raw' else 0
        frames = [(0, 0, wire_body[i:i + 1].hex()) for i in range(split)]
        case['h2_response'] = [(1, 4, block.hex()), *frames, (0, 1, wire_body[split:].hex())]
    location = '/after?x=' + 'y' * 8192 if args.redirect else None
    agent = ()
    if location:
        case['http1_routes'] = {path: b'HTTP/1.1 302 Found\r\nLocation: ' + location.encode()
                               + b'\r\nConnection: close\r\nContent-Length: 100\r\n\r\npartial'}
        agent = ('--user-agent=' + REDIRECT_AGENT,)
    categories = 'mojom,mojom.flow,disabled-by-default-mojom,loading'
    disabled, = (flag for flag in launch.appliance.HEADLESS_SWITCHES if flag.startswith('--disable-features='))
    result = fixture.run(cases, policy, trust, label='https-document-response', pinned_time=moment,
                         http2_cases=(case['name'],) if args.http2 else (), capture_network=True, capture_response_body=True,
                         extra=(*agent, disabled + ',NetworkServiceInProcess2', f'--trace-startup={categories}', '--trace-startup-format=json',
                         '--trace-startup-duration=0', '--trace-startup-file=/profile/network-methods.json'))
    raw = json.loads(result['output'])
    payload = capture(root, result['run_dir'], case['host'], path, location, raw['network'][case['name']])
    observation = raw['observed'][case['name']]
    response, = [event['params']['response'] for event in raw['network'][case['name']]
                 if event['method'] == 'Network.responseReceived' and event['params']['response']['url'] == 'https://' + case['host'] + (location or path)]
    peer = [cert.der for cert in case['chain']]
    verified = [base64.b64decode(cert, validate=True) for cert in observation['chain']]
    if observation['error'] != 'OK' or verified != [*peer, trust[0].der]:
        raise ValueError('frozen document did not verify to the configured trust anchor')
    if observation['body'] != {'body': body.decode('ascii'), 'base64Encoded': False}:
        raise ValueError('frozen document body differs from origin bytes')
    expected = check_tls(payload, response['securityDetails'], peer, verified, args.http2, body, wire_body, encoding)
    expected['redirects'] = []
    if location:
        callback = MojoPayload((root / 'receive-redirect.bin').read_bytes())
        redirect_info = callback.octets(callback.structure(64, 24) + 8)
        (root / 'redirect-info.bin').write_bytes(redirect_info)
        head = callback.structure(72, 296)
        encoded_length, = struct.unpack_from('<q', callback.payload, head + 64)
        length, = struct.unpack_from('<q', callback.payload, head + 56)
        ssl = callback.structure(head + 200, 64)
        cert = callback.structure(ssl + 16, 24)
        entries, count = callback.array(cert + 16, 8)
        chain = [callback.octets(cert + 8), *(callback.octets(entries + i * 8) for i in range(count))]
        expected['redirects'].append({
            'url': 'https://' + case['host'] + location,
            'headers': callback.octets(callback.structure(head + 32, 16) + 8).hex(),
            'length': None if length == -1 else length, 'encoded': encoded_length,
            'alpn': callback.octets(head + 104).decode('ascii'), 'peer': [der.hex() for der in chain],
        })
    if args.network_witness:
        files = result['run_dir'] / 'fixture'
        (files / 'root.der').write_bytes(trust[0].der)
        if location:
            origin = 'https://' + case['host']
            result['config']['native_redirect_requests'] = [
                {'path': event['params']['request']['url'].removeprefix(origin), 'headers': event['params']['request']['headers']}
                for event in raw['network'][case['name']]
                if event['method'] == 'Network.requestWillBeSent' and event['params']['type'] == 'Document']
        candidate = subprocess.check_output(['docker', 'run', '--rm', '--network', 'none',
            '-v', f'{args.network_witness.resolve(strict=True)}:/network-witness:ro', '-v', f'{files}:/fixture:ro',
            '-v', f'{launch.ROOT}/oracle/launch:/launch:ro', '-v', f'{launch.ROOT}/oracle/harness/https:/https:ro',
            launch.PROBE_IMAGE, 'python3', '-B', '/https/sidecar.py', json.dumps(result['config']), '--native-document',
            *([REDIRECT_AGENT] if location else [])], timeout=60)
        actual = json.loads(candidate)
        if actual != expected:
            fields = sorted(key for key in actual.keys() | expected.keys() if actual.get(key) != expected.get(key))
            raise ValueError(f'native document differs from Hydrogen in {fields}')
        print('Candidate and Hydrogen match on the native response metadata and document bytes.')
    (root / 'secure-response.bin').write_bytes(payload)
    print(root, flush=True)


if __name__ == '__main__':
    run_interruptible(main)
