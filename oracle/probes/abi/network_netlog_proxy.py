"""Match browser-originated Mojo AddEntry calls to the frozen network service's exported NetLog."""

from collections import defaultdict
import json
from pathlib import Path
import struct

import network_invitation as wire
from network_mojo_flow import method_names, unique
from network_service_bind import capture_startup, launch


def browser_entries(directory: Path) -> tuple[list[bytes], bytes]:
    invite, _ = wire.capture(directory)
    files = list(directory.glob('trace.[0-9]*'))
    roles = wire.census.trace_roles(files)
    traces = [p for p in files if roles.get(int(p.suffix[1:])) == 'browser']
    sockets = set()
    for path in traces:
        with path.open() as lines:
            for line in lines:
                if line.startswith('sendmsg(') and wire.frame(line.rstrip(), 0, 1) == invite:
                    sockets.add(wire.SOCKET.match(line)[1])
    socket = unique(list(sockets), 'network invitation socket')
    packets = []
    grants = []
    for path in traces:
        with path.open() as lines:
            for line in lines:
                endpoint = wire.SOCKET.match(line)
                if not endpoint or endpoint[1] != socket:
                    continue
                if line.startswith('sendmsg(') and 'cmsg_type=SCM_RIGHTS' in line and '</profile/events.json>]' in line:
                    if packet := wire.frame(line.rstrip(), 20, 1):
                        grants.append(packet)
                if line.startswith('sendto('):
                    if packet := wire.frame(line.rstrip(), 20, 0):
                        packets.append(packet)
    return packets, unique(grants, 'NetLog output file grant')


def compare(root: Path, trace: Path) -> tuple[bytes, bytes, bytes, int]:
    events = json.loads((root / 'profile/network-methods.json').read_bytes())['traceEvents']
    def pid(process):
        return unique(list({e['pid'] for e in events if e['name'] == 'process_name' and e['args']['name'] == process}), process)
    browser = pid('Browser')
    network = pid('Service: network.mojom.NetworkService')
    modes = method_names(events, 'NetLogProxySource', 'UpdateCaptureModes', network, browser)
    mode_method = unique(list({method for method, _ in modes}), 'capture-mode method')
    entries = method_names(events, 'NetLogProxySink', 'AddEntry', browser, network)
    attach = method_names(events, 'NetworkService', 'AttachNetLogProxy', browser, network)

    start = method_names(events, 'NetworkService', 'StartNetLog', browser, network)
    packets, grant = browser_entries(trace)
    def identity(packet):
        if len(packet) >= 144 and struct.unpack_from('<I', packet, 88) == (96,):
            return struct.unpack_from('<I4xI', packet, 132)
        return None
    registration = unique([p for p in packets if identity(p) in attach], 'NetLog proxy attachment')
    route, sequence = struct.unpack_from('<QQ', grant, 48)
    if identity(grant) not in start or sequence != 3:
        raise ValueError('file grant did not reach the network service in StartNetLog')
    if struct.unpack_from('<QQ', registration, 48) != (route, sequence + 1):
        raise ValueError('NetLog proxy attachment did not follow the output file grant')
    if struct.unpack_from('<QII', grant, 192) != (2**64 - 1, 1, 0):
        raise ValueError('expected unbounded default-mode JSON logging')
    routers = struct.unpack_from('<I', registration, 96)[0] + 16
    if struct.unpack_from('<II', registration, routers) != (200, 2):
        raise ValueError('proxy attachment did not transfer two routers')
    sink = struct.unpack_from('<Q', registration, routers + 8 + 96 + 8)[0]
    log = json.loads((root / 'profile/events.json').read_bytes())
    kind = log['constants']['logEventTypes']['CERT_VERIFY_PROC_CREATED']
    source_type = log['constants']['logSourceType']['CERT_VERIFY_PROC_CREATED']
    pairs = defaultdict(dict)
    for p in packets:
        if len(p) != 328 or identity(p) not in entries or struct.unpack_from('<Q', p, 48) != (sink,):
            continue
        event_type, phase = struct.unpack_from('<II', p, 184)
        source, source_id = struct.unpack_from('<Ii', p, 224)
        start, = struct.unpack_from('<q', p, 248)
        time, = struct.unpack_from('<q', p, 264)
        if (event_type, source) != (kind, source_type) or source_id >= 0 or phase not in (0, 1):
            continue
        expected = dict(type=kind, phase=phase + 1, time=str(time // 1000),
                        source=dict(type=source, id=source_id, start_time=str(start // 1000)))
        if expected not in log['events']:
            raise ValueError('wire entry did not match the exported event, source, phase and timestamps')
        pairs[source_id, start][phase] = p
    for pair in pairs.values():
        if 0 in pair and 1 in pair:
            return grant, pair[0], pair[1], mode_method
    raise ValueError('missing inline browser begin/end pair matched to dispatch and exported NetLog')


def main() -> None:
    root = launch.new_run_dir('network-netlog-proxy', 'x86_64-headed')
    trace = capture_startup(root, '--log-net-log=/profile/events.json')
    grant, begin, end, mode = compare(root, trace)
    (root / 'start-netlog.bin').write_bytes(grant)
    (root / 'add-entry-begin.bin').write_bytes(begin)
    (root / 'add-entry-end.bin').write_bytes(end)
    print(f'UpdateCaptureModes {mode:#x}; matched CERT_VERIFY_PROC_CREATED begin/end in frozen NetLog')
    print(root)


if __name__ == '__main__':
    main()
