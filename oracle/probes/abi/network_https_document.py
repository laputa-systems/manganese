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

from network_mojo_flow import method_names
from network_document_loader import document_client, document_url
from network_service_bind import INTERFACE, channel_parcels, document_client_frames, document_loader, launch
from witness_signals import run_interruptible

sys.path.insert(0, str(launch.ROOT / 'oracle/harness/https'))
import fixture
from page_navigate import http1


def capture(root: Path, run_dir: Path, host: str, path: str) -> bytes:
    trace, = root.glob('manganese-*')
    events = json.loads((run_dir / 'profile/network-methods.json').read_bytes())['traceEvents']
    pid, = {e['pid'] for e in events if e['name'] == 'process_name' and e['args']['name'] == 'Service: ' + INTERFACE}
    url = 'https://' + host + path
    _, _, requests, size, _ = document_loader(events, pid, url)
    clients = []
    for frame in channel_parcels(trace):
        data, _, routers = struct.unpack_from('<III', frame, 88)
        if data and struct.unpack_from('<I', frame, data + 20)[0] == size:
            payload = frame[data + 24:data + 24 + size]
            if struct.unpack_from('<I4xI', payload, 12) in requests and document_url(payload) == url.encode():
                clients.append(document_client(frame, payload, routers))
    client, = clients
    head, _ = document_client_frames(trace, client, inline_response_head=True)
    length, = struct.unpack_from('<I', head, 116)
    payload = head[120:120 + length]
    browser, = {e['pid'] for e in events if e['name'] == 'process_name' and e['args']['name'] == 'Browser'}
    method_names(events, 'URLLoaderClient', 'OnReceiveResponse', pid, browser, payload_size=length,
                 wire_identity=struct.unpack_from('<I4xI', payload, 12))
    return payload


def check_tls(payload: bytes, observed: dict, peer: list[bytes], verified: list[bytes], http2: bool,
              body: bytes, wire_body: bytes, compressed: bool) -> dict:
    def target(at: int) -> int:
        offset, = struct.unpack_from('<Q', payload, at)
        if not offset or offset % 8 or at + offset + 8 > len(payload):
            raise ValueError('invalid response pointer')
        return at + offset

    def array(at: int, stride: int) -> tuple[int, int]:
        at = target(at)
        size, count = struct.unpack_from('<II', payload, at)
        if size != 8 + stride * count or at + size > len(payload):
            raise ValueError('invalid response array')
        return at + 8, count

    def octets(pointer: int) -> bytes:
        at, size = array(pointer, 1)
        return payload[at:at + size]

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
    if lengths != [str(len(wire_body)).encode()] or encodings != ([b'gzip'] if compressed else []):
        raise ValueError('serialized headers differ from the origin representation')
    length, = struct.unpack_from('<q', payload, head + 56)
    if (octets(head + 104) != alpn or connection != (4 if http2 else 1) or flags & 12 != (12 if http2 else 8)
            or status != (b'HTTP/1.1 200' if http2 else b'HTTP/1.1 200 OK')
            or length != (-1 if compressed else len(body)) or array(head + 272, 4)[1] != 0):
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
    if ((handshake, ct) != (2, 1) or array(ssl + 56, 8)[1] != 0
            or observed['certificateTransparencyCompliance'] != 'not-compliant'):
        raise ValueError('unexpected handshake type or certificate transparency evidence')
    cert_status, group, signature, connection_status = struct.unpack_from('<IHHI', payload, ssl + 24)
    if ((cert_status, group, connection_status) != (0, 4588, 0x601302)
            or (observed['keyExchangeGroup'], observed['protocol'], observed['cipher']) != ('X25519MLKEM768', 'TLS 1.3', 'AES_256_GCM')
            or signature != observed['serverSignatureAlgorithm']):
        raise ValueError('unexpected negotiated certificate or connection parameters')
    return {'headers': raw_headers.hex(), 'length': None if length == -1 else length, 'encoded': struct.unpack_from('<q', payload, head + 64)[0],
            'alpn': alpn.decode('ascii'), 'body': body.hex(), 'peer': [cert.hex() for cert in peer],
            'verified': [cert.hex() for cert in verified], 'hashes': [key.hex() for key in keys], 'group': group,
            'signature': signature, 'connection': connection_status, 'certStatus': cert_status, 'knownRoot': bool(payload[ssl + 36] & 1), 'handshake': 'Full', 'ct': 'NotEnoughScts'}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog='Example: python3 -B oracle/probes/abi/network_https_document.py --http2')
    parser.add_argument('--http2', action='store_true', help='negotiate HTTP/2 instead of HTTP/1.1')
    parser.add_argument('--gzip', action='store_true', help='send a gzip-encoded document from the origin')
    parser.add_argument('--network-witness', type=Path, help='compare the candidate network-role-witness against the same origin')
    args = parser.parse_args()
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
    wire_body = gzip.compress(body, mtime=0) if args.gzip else body
    if args.gzip:
        headers += b'Content-Encoding: gzip\r\n'
    case.update(path=path, http1_alpn=True, http1_response=http1('200 OK', headers, wire_body))
    if args.http2:
        size = str(len(wire_body)).encode()
        block = (b'\x88\x00\x0econtent-length' + bytes([len(size)]) + size
                 + b'\x00\x0ccontent-type\x09text/html')
        if args.gzip:
            block += b'\x00\x10content-encoding\x04gzip'
        case['h2_response'] = [(1, 4, block.hex()), (0, 1, wire_body.hex())]
    categories = 'mojom,mojom.flow,disabled-by-default-mojom,loading'
    disabled, = (flag for flag in launch.appliance.HEADLESS_SWITCHES if flag.startswith('--disable-features='))
    result = fixture.run(cases, policy, trust, label='https-document-response', pinned_time=moment,
                         http2_cases=(case['name'],) if args.http2 else (), capture_network=True, capture_response_body=True,
                         extra=(disabled + ',NetworkServiceInProcess2', f'--trace-startup={categories}', '--trace-startup-format=json',
                         '--trace-startup-duration=0', '--trace-startup-file=/profile/network-methods.json'))
    payload = capture(root, result['run_dir'], case['host'], path)
    raw = json.loads(result['output'])
    observation = raw['observed'][case['name']]
    response, = [event['params']['response'] for event in raw['network'][case['name']]
                 if event['method'] == 'Network.responseReceived' and event['params']['response']['url'] == 'https://' + case['host'] + path]
    peer = [cert.der for cert in case['chain']]
    verified = [base64.b64decode(cert, validate=True) for cert in observation['chain']]
    if observation['error'] != 'OK' or verified != [*peer, trust[0].der]:
        raise ValueError('frozen document did not verify to the configured trust anchor')
    if observation['body'] != {'body': body.decode('ascii'), 'base64Encoded': False}:
        raise ValueError('frozen document body differs from origin bytes')
    expected = check_tls(payload, response['securityDetails'], peer, verified, args.http2, body, wire_body, args.gzip)
    if args.network_witness:
        files = result['run_dir'] / 'fixture'
        (files / 'root.der').write_bytes(trust[0].der)
        candidate = subprocess.check_output(['docker', 'run', '--rm', '--network', 'none',
            '-v', f'{args.network_witness.resolve(strict=True)}:/network-witness:ro', '-v', f'{files}:/fixture:ro',
            '-v', f'{launch.ROOT}/oracle/launch:/launch:ro', '-v', f'{launch.ROOT}/oracle/harness/https:/https:ro',
            launch.PROBE_IMAGE, 'python3', '-B', '/https/sidecar.py', json.dumps(result['config']), '--native-document'], timeout=60)
        actual = json.loads(candidate)
        if actual != expected:
            fields = sorted(key for key in actual.keys() | expected.keys() if actual.get(key) != expected.get(key))
            raise ValueError(f'native document differs from Hydrogen in {fields}')
        print('Candidate and Hydrogen match on the native response metadata and document bytes.')
    (root / 'secure-response.bin').write_bytes(payload)
    print(root, flush=True)


if __name__ == '__main__':
    run_interruptible(main)
