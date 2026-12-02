"""Compare the frozen NetworkService startup parcels with Mojo dispatch on the receiving thread."""

import ast
import hashlib
import json
import os
from pathlib import Path
import re
import struct
import sys

import network_invitation as wire

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'launch'))
import launch

INTERFACE = 'network.mojom.NetworkService'
METHODS = (
    'SetParams', 'GetNetworkChangeManager', 'QueryVersion', 'AttachNetLogProxy',
    'SetUpHttpAuth', 'ConfigureHttpAuthPrefs', 'SetGssapiLibraryLoadObserver',
    'UpdateCtLogList', 'SetMaxConnectionsPerProxyChain', 'ConfigureStubHostResolver',
    'ConfigureSCTAuditing', 'SetExplicitlyAllowedPorts', 'SetIPv6ReachabilityOverride',
    'SetTLS13EarlyDataEnabled', 'GetNetworkQualityEstimatorManager',
)


def received_parcels(trace: Path) -> tuple[bytes, list[bytes], bytes]:
    invitation, _ = wire.capture(trace)
    files = list(trace.glob('trace.[0-9]*'))
    roles = wire.census.trace_roles(files)
    for path in files:
        if roles.get(int(path.suffix[1:])) != wire.NETWORK:
            continue
        with path.open() as lines:
            socket = None
            pending = bytearray()
            bind = None
            manager = None
            parcels = []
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
                    if frame[18] != 20:
                        continue
                    sublink, sequence = struct.unpack_from('<QQ', frame, 48)
                    if sublink == 1 and sequence == 1:
                        if (len(frame) != 376 or struct.unpack_from('<II', frame, 216) != (36, 28)
                                or frame[224:252] != INTERFACE.encode()):
                            raise ValueError('missing NetworkService receiver')
                        _, central, buffer, _, state_size, decaying, outgoing, incoming, count, flags = wire.transferred_router(frame)
                        if (central, buffer, state_size, decaying, outgoing, incoming, count, flags) != (15, 0, 64, 16, 0, 0, len(METHODS), 2):
                            raise ValueError('unexpected NetworkService transfer descriptor')
                        bind = frame
                    if sublink == 22 and sequence == 0 and bind is not None and len(parcels) == 2:
                        manager = frame
                    if bind is not None and sublink == 16:
                        if sequence != len(parcels) or frame[88:92] != (96).to_bytes(4, 'little'):
                            raise ValueError('unexpected queued NetworkService parcel')
                        parcels.append(frame)
                        if len(parcels) == len(METHODS):
                            if manager is None:
                                raise ValueError('missing interleaved network change manager dispatch')
                            return bind, parcels, manager
    raise ValueError('missing complete queued NetworkService transfer')


def compare(trace: Path, method_trace: Path) -> tuple[bytes, list[bytes], bytes]:
    bind, parcels, manager = received_parcels(trace)
    recorded = json.loads(method_trace.read_bytes())['traceEvents']
    processes = {e['pid'] for e in recorded if e['name'] == 'process_name' and e['args']['name'] == f'Service: {INTERFACE}'}
    if len(processes) != 1:
        raise ValueError('missing unique network process in Mojo dispatch trace')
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
    return bind, parcels, manager


def capture_startup(root: Path, *extra: str) -> Path:
    if os.uname().machine != 'x86_64':
        raise ValueError('the frozen NetworkService comparison requires a native x86_64 host')
    trace = root / 'trace'
    trace.mkdir()
    os.environ['MANGANESE_ABI_TRACE'] = str(trace)
    os.environ['MANGANESE_ABI_TRACE_STRING_BYTES'] = '32768'
    session = launch.open_session(root, launch.resolve_archive(root, 'x86_64', None, None))
    try:
        _, browser = session.start_browser('headed', extra=(
            '--trace-startup=mojom,mojom.flow,toplevel,toplevel.flow,ipc,disabled-by-default-mojom', '--trace-startup-format=json',
            '--trace-startup-duration=0', '--trace-startup-file=/profile/network-methods.json', *extra))
        try:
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
    root = launch.new_run_dir('network-service-bind', 'x86_64-headed')
    directory = capture_startup(root)
    bind, parcels, manager = compare(directory, root / 'profile/network-methods.json')
    (root / 'bind-network-service.bin').write_bytes(bind)
    (root / 'queued-manager.bin').write_bytes(manager)
    for sequence, (method, parcel) in enumerate(zip(METHODS, parcels, strict=True)):
        (root / f'queued-{sequence}-{method}.bin').write_bytes(parcel)
        print(f'{sequence:2} {method:34} {len(parcel):5} bytes')
    print(root)


if __name__ == '__main__':
    main()
