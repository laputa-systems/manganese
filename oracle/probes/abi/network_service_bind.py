"""Compare the frozen NetworkService startup parcels with Mojo dispatch on the receiving thread."""

import argparse
import ast
import base64
from collections.abc import Iterable, Iterator
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import sys

from network_mojo_flow import method_names, unique
from network_document_loader import DocumentRoute, check_document_headers, document_client_frames, document_loader, document_route
import network_invitation as wire

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'launch'))
import launch
from witness_signals import run_interruptible

INTERFACE = 'network.mojom.NetworkService'
METHODS = (
    'SetParams', 'GetNetworkChangeManager', 'QueryVersion', 'AttachNetLogProxy',
    'SetUpHttpAuth', 'ConfigureHttpAuthPrefs', 'SetGssapiLibraryLoadObserver',
    'UpdateCtLogList', 'SetMaxConnectionsPerProxyChain', 'ConfigureStubHostResolver',
    'ConfigureSCTAuditing', 'SetExplicitlyAllowedPorts', 'SetIPv6ReachabilityOverride',
    'SetTLS13EarlyDataEnabled', 'GetNetworkQualityEstimatorManager',
)


def channel_parcels(trace: Path, message_id: int = 20) -> Iterator[bytes]:
    invitation, _ = wire.capture(trace)
    files = list(trace.glob('trace.[0-9]*'))
    roles = wire.census.trace_roles(files)
    for path in files:
        if roles.get(int(path.suffix[1:])) != wire.NETWORK:
            continue
        with path.open() as lines:
            socket = None
            pending = bytearray()
            for line in lines:
                if not line.startswith('recvmsg(') or not (endpoint := wire.SOCKET.match(line)):
                    continue
                if socket is None:
                    if wire.frame(line.rstrip(), 0, 1) == invitation:
                        socket = endpoint[1]
                    continue
                if endpoint[1] != socket or not (match := re.search(r'iov_base=' + wire.QUOTED, line)):
                    continue
                chunk = ast.literal_eval('b' + match[1])
                if not line.rstrip().endswith(f' = {len(chunk)}'):
                    raise ValueError('truncated receiver capture before NetworkService startup completed')
                pending.extend(chunk)
                while len(pending) >= 16:
                    header_size, _, size = struct.unpack_from('<HHI', pending)
                    if header_size != 16 or size < 40 or size % 8:
                        raise ValueError('invalid ipcz channel extent')
                    if len(pending) < size:
                        break
                    frame = bytes(pending[:size])
                    del pending[:size]
                    if frame[18] != message_id:
                        continue
                    yield frame
            if socket is not None:
                if pending:
                    raise ValueError('incomplete frame on network invitation socket')
                return
    raise ValueError('missing network invitation socket')


def check_inline_response(frame: bytes, method_trace: Path) -> None:
    length = struct.unpack_from('<I', frame, 116)[0]
    message = frame[120:120 + length]
    events = json.loads(method_trace.read_bytes())['traceEvents']
    processes = [(e['args']['name'], e['pid']) for e in events if e['name'] == 'process_name']
    browser = unique([pid for role, pid in processes if role == 'Browser'], 'browser process')
    network = unique([pid for role, pid in processes if role == f'Service: {INTERFACE}'], 'network process')
    method_names(events, 'URLLoaderClient', 'OnReceiveResponse', network, browser, payload_size=length,
                 wire_identity=struct.unpack_from('<I4xI', message, 12))

    completions = method_names(events, 'URLLoaderClient', 'OnComplete', network, browser, payload_size=240)
    if {name for name, _ in completions} != {757711416}:
        raise ValueError('unexpected document client completion ordinal')

    def target(at: int) -> int:
        offset = struct.unpack_from('<Q', message, at)[0]
        if not offset or offset % 8 or at + offset + 8 > length:
            raise ValueError('invalid document response pointer')
        return at + offset

    def octets(at: int) -> bytes:
        array = target(at)
        size, count = struct.unpack_from('<II', message, array)
        if size != 8 + count or array + size > length:
            raise ValueError('invalid document response field extent')
        return message[array + 8:array + size]

    head = target(64)
    headers = target(head + 32)
    if (struct.unpack_from('<II', message, head) != (296, 0) or struct.unpack_from('<II', message, headers) != (16, 0)
            or struct.unpack_from('<q', message, head + 56)[0] != 8199
            or octets(head + 40) != b'text/html' or octets(head + 48) != b'utf-8'):
        raise ValueError('document response metadata differs from the origin')
    raw = octets(headers + 8).split(b'\0')
    if any(line.partition(b':')[0].lower() in {b'set-cookie', b'set-cookie2', b'clear-site-data'} for line in raw[1:]):
        raise ValueError('native response head retained cookie-setting headers')
    if raw[0] != b'HTTP/1.0 200 OK' or raw.count(b'X-Document-Head: ' + b'r' * 8192) != 1 or b'Content-Length: 8199' not in raw:
        raise ValueError('inline URLResponseHead lost the origin status or headers')


def document_factory_close(directory: Path, start: bytes) -> bytes:
    factory, sequence = struct.unpack_from('<QQ', start, 48)
    closures = [packet for packet in channel_parcels(directory, 22)
                if struct.unpack_from('<Q', packet, 48)[0] == factory]
    close, = closures
    if (len(close) != 64 or struct.unpack_from('<Q', close, 40)[0] != 24
            or struct.unpack_from('<Q', close, 56)[0] != sequence + 1
            or struct.unpack_from('<Q', close, 24)[0] <= struct.unpack_from('<Q', start, 24)[0]):
        raise ValueError('factory closure does not follow the final document request')
    return close


def received_parcels(frames: Iterable[bytes]) -> tuple[bytes, list[bytes], bytes]:
    bind = manager = None
    service_route = manager_route = None
    parcels = []
    for frame in frames:
        sublink, sequence = struct.unpack_from('<QQ', frame, 48)
        if sublink == 1 and sequence == 1:
            if (len(frame) != 376 or struct.unpack_from('<II', frame, 216) != (36, 28)
                    or frame[224:252] != INTERFACE.encode()):
                raise ValueError('missing NetworkService receiver')
            _, central, buffer, _, state_size, decaying, outgoing, incoming, count, flags = wire.transferred_router(frame)
            if central == decaying or (buffer, state_size, outgoing, incoming, count, flags) != (0, 64, 0, 0, len(METHODS), 2):
                raise ValueError('unexpected NetworkService transfer descriptor')
            bind = frame
            service_route = decaying
        if sublink == manager_route and sequence == 0 and bind is not None and len(parcels) == 2:
            manager = frame
        if bind is not None and sublink == service_route:
            if sequence != len(parcels) or frame[88:92] != (96).to_bytes(4, 'little'):
                raise ValueError('unexpected queued NetworkService parcel')
            if sequence == 1:
                manager_route = wire.transferred_router(frame)[5]
            parcels.append(frame)
            if len(parcels) == len(METHODS):
                if manager is None:
                    raise ValueError('missing interleaved network change manager dispatch')
                return bind, parcels, manager
    raise ValueError('missing complete queued NetworkService transfer')


def managed_path(scheme: str) -> str:
    return '/protected?x=' + ('1' if scheme == 'basic' else '1' * 8192)


def compare(trace: Path, method_trace: Path, managed: str | None = None, origin_request: Path | None = None) -> tuple[bytes, list[bytes], bytes, DocumentRoute | None]:
    with closing(channel_parcels(trace)) as frames:
        document_frames = list(frames) if managed == 'digest' else []
        bind, parcels, manager = received_parcels(document_frames if managed == 'digest' else frames)
    recorded = json.loads(method_trace.read_bytes())['traceEvents']
    processes = {e['pid'] for e in recorded if e['name'] == 'process_name' and e['args']['name'] == f'Service: {INTERFACE}'}
    if len(processes) != 1:
        raise ValueError('missing unique network process in Mojo dispatch trace')
    route = None
    if managed:
        url = 'http://localhost' + managed_path(managed)
        context_ids, factory_ids, request_ids, size, thread = document_loader(recorded, next(iter(processes)), url)
        if managed == 'digest':
            route = document_route(document_frames, context_ids, factory_ids, request_ids, size, url)
            initial = check_document_headers(route, trace / f'trace.{thread}', managed_path(managed))
            if origin_request is not None:
                origin_request.write_bytes(initial)
    events = sorted((e for e in recorded if e['pid'] in processes and e['name'] == 'Receive mojo message'
                     and e.get('args', {}).get('chrome_mojo_event_info', {}).get('mojo_interface_tag') == INTERFACE),
                    key=lambda e: e['ts'])
    if len(events) < len(METHODS) or len({(e['pid'], e['tid']) for e in events[:len(METHODS)]}) != 1:
        raise ValueError('missing initial NetworkService dispatch on one receiving thread')
    for sequence, (name, packet, event) in enumerate(zip(METHODS, parcels, events[:len(METHODS)], strict=True)):
        size, = struct.unpack_from('<I', packet, 116)
        info = event['args']['chrome_mojo_event_info']
        expected = int.from_bytes(hashlib.sha256(f'network::mojom::NetworkService::{name}'.encode()).digest()[:4], 'big')
        if name == 'QueryVersion':
            expected = None
            if (size != 88 or struct.unpack_from('<II', packet, 132) != (0xffffffff, 1)
                    or struct.unpack_from('<IIIIQQ', packet, 176) != (24, 0, 16, 0, 8, 8)):
                raise ValueError('expected a Mojo Run control request')
        if expected != info.get('ipc_hash') or size != info['data_num_bytes'] or 120 + size > len(packet):
            raise ValueError(f'wire and dispatch differ for queued parcel {sequence} ({name})')
    listener_hash = int.from_bytes(hashlib.sha256(b'network::mojom::NetworkChangeManager::BindNetworkInterfaceChangeListener').digest()[:4], 'big')
    manager_events = [e for e in recorded if e['pid'] in processes and e['name'] == 'Receive mojo message'
                      and e.get('args', {}).get('chrome_mojo_event_info', {}).get('mojo_interface_tag') == 'network.mojom.NetworkChangeManager'
                      and e['args']['chrome_mojo_event_info'].get('ipc_hash') == listener_hash]
    if not any(e['args']['chrome_mojo_event_info']['data_num_bytes'] == len(manager) - 120
               and events[1]['ts'] <= e['ts'] for e in manager_events):
        raise ValueError('interleaved manager request did not match dispatch')
    return bind, parcels, manager, route


def auth_policies(scheme: str) -> dict[str, str]:
    other = 'digest' if scheme == 'basic' else 'basic'
    return {name: json.dumps({'AuthSchemes': value}) for name, value in [('10-default', other), ('20-selected', scheme)]}


def capture_startup(root: Path, *extra: str, auth_schemes: str | None = None, inline_response_head: bool = False) -> Path:
    if os.uname().machine != 'x86_64':
        raise ValueError('the frozen NetworkService comparison requires a native x86_64 host')
    trace = root / 'trace'
    trace.mkdir()
    os.environ['MANGANESE_ABI_TRACE'] = str(trace)
    os.environ['MANGANESE_ABI_TRACE_STRING_BYTES'] = '32768'
    session = launch.open_session(root, launch.resolve_archive(root, 'x86_64', None, None))
    try:
        if auth_schemes is not None:
            session.root('mkdir -p /etc/chromium/policies/managed')
            for name, policy in auth_policies(auth_schemes).items():
                encoded = base64.b64encode(policy.encode()).decode('ascii')
                session.root(f'echo {encoded} | base64 -d > /etc/chromium/policies/managed/{name}.json')
        categories = 'mojom,mojom.flow,toplevel,toplevel.flow,ipc,disabled-by-default-mojom'
        if auth_schemes is not None:
            categories += ',loading'
        _, browser = session.start_browser('headed', extra=(
            f'--trace-startup={categories}', '--trace-startup-format=json',
            '--trace-startup-duration=0', '--trace-startup-file=/profile/network-methods.json', *extra))
        try:
            if auth_schemes is not None:
                script = '/repo/oracle/harness/http-auth-combined/witness.py'
                output = session.sidecar(['python3', '-B', script, '--managed', auth_schemes, '--probe-and-close', '--document-path', managed_path(auth_schemes),
                                       *(['--inline-response-head'] if inline_response_head else [])],
                                      {launch.ROOT / 'oracle': '/repo/oracle:ro'}, timeout=80)
                output, report = output.rstrip().rsplit('\n', 1)
                observed = json.loads(report)
                (root / 'abi-shutdown.json').write_text(report)
                print(output, flush=True)
            else:
                observed = session.probe('--close')
            if not observed['readiness']['ok'] or not observed['shutdown']['ok'] or browser.wait(timeout=15):
                raise ValueError('frozen NetworkService launch or shutdown failed')
        finally:
            if browser.poll() is None:
                browser.kill()
                browser.wait()
    finally:
        session.close()
    directory, = session.trace_dirs
    return directory


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--auth-schemes', choices=('basic', 'digest'))
    parser.add_argument('--document-service', type=Path, help='also exercise this candidate executable under the same managed policy')
    parser.add_argument('--inline-response-head', action='store_true', help='capture the full native response head for the managed Digest document')
    args = parser.parse_args()
    if args.inline_response_head and args.auth_schemes != 'digest':
        parser.error('--inline-response-head requires --auth-schemes digest')
    if args.document_service and not args.auth_schemes:
        parser.error('--document-service requires --auth-schemes')
    root = launch.new_run_dir('network-service-bind', 'x86_64-headed')
    directory = capture_startup(root, auth_schemes=args.auth_schemes, inline_response_head=args.inline_response_head)
    bind, parcels, manager, route = compare(directory, root / 'profile/network-methods.json', args.auth_schemes, root / 'document-get.http')
    if args.auth_schemes:
        packet = parcels[METHODS.index('ConfigureHttpAuthPrefs')][120:]
        params = 64 + struct.unpack_from('<Q', packet, 64)[0]
        schemes = params + 8 + struct.unpack_from('<Q', packet, params + 8)[0]
        if struct.unpack_from('<II', packet, schemes) != (16, 1):
            raise ValueError('managed auth preference did not carry a single allowed scheme')
        string = schemes + 8 + struct.unpack_from('<Q', packet, schemes + 8)[0]
        size, length = struct.unpack_from('<II', packet, string)
        if size != 8 + length or packet[string + 8:string + size] != args.auth_schemes.encode():
            raise ValueError('managed auth preference differs from the configured scheme')
    if route is not None:
        (root / 'browser-factory.bin').write_bytes(route.browser_factory)
        (root / 'document-start.bin').write_bytes(route.start_frame)
        (root / 'document-factory-close.bin').write_bytes(document_factory_close(directory, route.start_frame))
        (root / 'document-factory-transfer.bin').write_bytes(route.factory)
        head, end = document_client_frames(directory, route.client, inline_response_head=args.inline_response_head)
        if args.inline_response_head:
            check_inline_response(head, root / 'profile/network-methods.json')
        (root / 'document-client-head.bin').write_bytes(head)
        (root / 'document-client-end.bin').write_bytes(end)
    (root / 'bind-network-service.bin').write_bytes(bind)
    (root / 'queued-manager.bin').write_bytes(manager)
    for sequence, (method, parcel) in enumerate(zip(METHODS, parcels, strict=True)):
        (root / f'queued-{sequence}-{method}.bin').write_bytes(parcel)
        print(f'{sequence:2} {method:34} {len(parcel):5} bytes')
    if args.document_service:
        policies = root / 'managed'
        policies.mkdir()
        for name, policy in auth_policies(args.auth_schemes).items():
            (policies / f'{name}.json').write_text(policy)
        subprocess.run(['docker', 'run', '--rm', '--network', 'none',
                        '-v', f'{launch.ROOT}/oracle:/repo/oracle:ro',
                        '-v', f'{policies}:/etc/chromium/policies/managed:ro',
                        '-v', f'{args.document_service.resolve(strict=True)}:/document-service:ro',
                        '-v', f'{launch.ROOT}/crates/asm-headless-fetch/data/root.der:/root.der:ro',
                        launch.PROBE_IMAGE, 'python3', '-B', '/repo/oracle/harness/http-auth-combined/witness.py',
                        '--managed', args.auth_schemes, '--document-path', managed_path(args.auth_schemes), '--document-service', '/document-service',
                        *(['--inline-response-head'] if args.inline_response_head else [])], check=True, timeout=90)
    print(root)


if __name__ == '__main__':
    run_interruptible(main)
