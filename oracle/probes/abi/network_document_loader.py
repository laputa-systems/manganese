"""Identify the managed document's factory, loader and response in Hydrogen's trace."""

import ast
import hashlib
from pathlib import Path
import struct
from typing import NamedTuple

import network_invitation as wire
from network_mojo_flow import method_names, unique


def document_loader(events: list[dict], network: int, url: str, *, response_url: str | None = None) -> tuple[set[tuple[int, int]], set[tuple[int, int]], set[tuple[int, int]], int, int]:
    browser = unique([e['pid'] for e in events if e['name'] == 'process_name' and
                      e['args']['name'] == 'Browser'], 'browser process')
    contexts_sent = method_names(events, 'NetworkService', 'CreateNetworkContext', browser, network)
    factories_sent = method_names(events, 'NetworkContext', 'CreateURLLoaderFactory', browser, network)
    clones = method_names(events, 'URLLoaderFactory', 'Clone', browser, network)
    if {method for method, _ in clones} != {0x73a2c0de}:
        raise ValueError('unexpected frozen URLLoaderFactory.Clone ordinal')
    received = [e for e in events if e['pid'] == network]
    slices = [e for e in received if e['ph'] == 'X']
    flows = [e for e in received if e['cat'] == 'loading' and e['ph'] in ('s', 'f')]

    def at_start(flow: dict) -> dict:
        matches = [e for e in slices if e['name'] == flow['name'] and
                   (e['tid'], e['ts']) == (flow['tid'], flow['ts'])]
        event, = matches
        return event

    def predecessor(event: dict) -> dict:
        end, = [e for e in flows if e['ph'] == 'f' and (e['tid'], e['ts']) == (event['tid'], event['ts'])]
        start, = [e for e in flows if e['ph'] == 's' and (e['name'], e['id']) == (end['name'], end['id'])]
        return at_start(start)

    def contains(parent: dict, child: dict) -> bool:
        return (parent['tid'] == child['tid'] and parent['ts'] <= child['ts'] and
                child['ts'] + child['dur'] <= parent['ts'] + parent['dur'])

    def dispatch(event: dict, interface: str, method: str) -> dict:
        stable = int.from_bytes(hashlib.sha256(f'network::mojom::{interface}::{method}'.encode()).digest()[:4], 'big')
        for parent in slices:
            if parent['name'] == 'Receive mojo message' and contains(parent, event):
                info = parent['args']['chrome_mojo_event_info']
                if info.get('ipc_hash') == stable and info.get('mojo_interface_tag') == f'network.mojom.{interface}':
                    return parent
        raise ValueError(f'{method} did not dispatch {event["name"]}')

    response, = [e for e in slices if e['name'] == 'network::URLLoader::SendResponseToClient' and e['args'].get('url') == (response_url or url)]
    loader = response
    while loader['name'] != 'CorsURLLoader::CorsURLLoader':
        previous = predecessor(loader)
        if previous['ts'] >= loader['ts']:
            raise ValueError('noncausal document loader flow')
        loader = previous
    if loader['args']['url'] != url:
        raise ValueError('document response originated from a different URL')
    request = dispatch(loader, 'URLLoaderFactory', 'CreateLoaderAndStart')
    start, = [e for e in slices if e['name'] == 'CorsURLLoaderFactory::CreateLoaderAndStart' and
              contains(request, e) and contains(e, loader)]
    factory = predecessor(start)
    if factory['name'] != 'CorsURLLoaderFactory::CorsURLLoaderFactory':
        raise ValueError('document request did not flow from factory creation')
    dispatch(factory, 'NetworkContext', 'CreateURLLoaderFactory')
    contexts = [e for e in slices if e['name'] == 'NetworkContext::NetworkContext' and e['ts'] < factory['ts']]
    if not contexts:
        raise ValueError('missing preceding network context creation')
    for context in contexts:
        dispatch(context, 'NetworkService', 'CreateNetworkContext')
    requests_sent = method_names(events, 'URLLoaderFactory', 'CreateLoaderAndStart', browser, network, request)
    return contexts_sent, factories_sent, requests_sent, request['args']['chrome_mojo_event_info']['data_num_bytes'], request['tid']


class DocumentRoute(NamedTuple):
    factory: bytes
    context: bytes
    browser_factory: bytes
    client: int
    start_frame: bytes


def document_url(payload: bytes) -> bytes:
    def dereference(at: int) -> int:
        return at + struct.unpack_from('<Q', payload, at)[0]
    request = dereference(80)
    method = dereference(request + 8)
    if payload[method:method + 11] != struct.pack('<II', 11, 3) + b'GET':
        raise ValueError('unexpected managed request method')
    address = dereference(request + 16)
    text = dereference(address + 8)
    extent, length = struct.unpack_from('<II', payload, text)
    if extent != 8 + length or text + extent > len(payload):
        raise ValueError('invalid managed request URL extent')
    return payload[text + 8:text + extent]


def document_client(frame: bytes, payload: bytes, routers: int) -> int:
    client_index, version = struct.unpack_from('<II', payload, 88)
    if version != 0 or not routers:
        raise ValueError('missing document URLLoaderClient remote')
    extent, count = struct.unpack_from('<II', frame, routers + 16)
    if extent != 8 + 96 * count or client_index >= count or routers + 16 + extent > len(frame):
        raise ValueError('invalid document client descriptor index')
    client, = struct.unpack_from('<Q', frame, routers + 32 + client_index * 96)
    return client


def document_route(frames: list[bytes], contexts: set[tuple[int, int]], factory_ids: set[tuple[int, int]], requests: set[tuple[int, int]], size: int, url: str) -> DocumentRoute:
    transfers: dict[int, bytes] = {}
    context_routes: dict[int, bytes] = {}
    factories = []
    browser_factory = None
    for frame in frames:
        route, = struct.unpack_from('<Q', frame, 48)
        data, _, routers = struct.unpack_from('<III', frame, 88)
        payload = b''
        if data:
            length, = struct.unpack_from('<I', frame, data + 20)
            payload = frame[data + 24:data + 24 + length]
        identity = struct.unpack_from('<I4xI', payload, 12) if len(payload) >= 56 else None
        if (identity in factory_ids and len(payload) == 528 and browser_factory is None
                and struct.unpack_from('<II', payload, 88) == (16, 0)):
            browser_factory = payload
        if identity in requests and len(payload) == size and document_url(payload) == url.encode():
            clone = transfers.get(route)
            factory = None if clone is None else transfers.get(struct.unpack_from('<Q', clone, 48)[0])
            if factory is None or struct.unpack_from('<Q', factory, 48)[0] not in context_routes:
                raise ValueError('document factory receiver did not originate on a captured NetworkContext')
            client = document_client(frame, payload, routers)
            factories.append((factory, context_routes[struct.unpack_from('<Q', factory, 48)[0]], client, frame))
        if not routers:
            continue
        extent, count = struct.unpack_from('<II', frame, routers + 16)
        if extent != 8 + 96 * count or routers + 16 + extent > len(frame):
            raise ValueError('invalid captured router table')
        central, = struct.unpack_from('<Q', frame, routers + 32)
        if central in transfers:
            raise ValueError('duplicate transferred receiver')
        transfers[central] = frame
        if identity in contexts:
            if struct.unpack_from('<III', payload, 56) != (24, 0, 0):
                raise ValueError('unexpected NetworkContext receiver index')
            context_routes[central] = payload
    if browser_factory is None:
        raise ValueError('missing inline browser-owned factory parameters')
    factory, context, client, start_frame = unique(factories, 'factory for the inline managed document request')
    return DocumentRoute(factory, context, browser_factory, client, start_frame)


def document_client_frames(trace: Path, client: int, *, inline_response_head: bool = False) -> tuple[bytes, bytes]:
    _, head, end = document_client_exchange(trace, client, inline_response_head=inline_response_head)
    return head, end


def document_client_exchange(trace: Path, client: int, *, inline_response_head: bool, redirects: int = 0) -> tuple[list[bytes], bytes, bytes]:
    invitation, _ = wire.capture(trace)
    paths = list(trace.glob('trace.[0-9]*'))
    roles = wire.census.trace_roles(paths)
    network = [p for p in paths if roles.get(int(p.suffix[1:])) == wire.NETWORK]
    channels = []
    for path in network:
        with path.open() as lines:
            for line in lines:
                if line.startswith('recvmsg(') and wire.frame(line.rstrip(), 0, 1) == invitation:
                    channels.append(wire.SOCKET.match(line)[1])
    channel = unique(channels, 'network invitation channel')
    packets = {}
    body_updates = []
    closures = {}
    for path in network:
        with path.open() as lines:
            for line in lines:
                if not line.startswith(('sendmsg(', 'sendto(')) or not (socket := wire.SOCKET.match(line)) or socket[1] != channel:
                    continue
                packet = wire.frame(line.rstrip(), 20, int(line.startswith('sendmsg(')))
                if packet is None:
                    close = wire.frame(line.rstrip(), 22, 0)
                    if close and len(close) == 64:
                        route, sequence_length = struct.unpack_from('<QQ', close, 48)
                        closures[route] = sequence_length, struct.unpack_from('<Q', close, 24)[0]
                    continue
                if packet and len(packet) == 112 and struct.unpack_from('<I', packet, 84) == (64,):
                    body_updates.append(packet)
                if packet and len(packet) >= 112 and struct.unpack_from('<Q', packet, 48) == (client,):
                    sequence, = struct.unpack_from('<Q', packet, 56)
                    if sequence in packets:
                        raise ValueError('duplicate document client parcel')
                    packets[sequence] = packet
    if len(packets) < redirects + 2 or packets.keys() != set(range(len(packets))):
        raise ValueError('missing document client parcel or sequence')
    head, end = packets[redirects], packets[len(packets) - 1]
    if any(len(packets[i]) != 112 or packets[i][88:] != bytes(24) for i in range(redirects + 1, len(packets))):
        raise ValueError('unexpected handles or inline data after document response')
    handles = struct.unpack_from('<I', head, 92)[0] + 16
    if inline_response_head:
        size = struct.unpack_from('<I', head, 116)[0]
        if struct.unpack_from('<I', head, 88)[0] != 96 or handles != 120 + (size + 7) // 8 * 8:
            raise ValueError('large document response head did not travel inline')
    elif handles != 112:
        raise ValueError('expected the document head in primary shared memory')
    if (len(head) != handles + 208 or struct.unpack_from('<H', head, 2) != (1,)
            or struct.unpack_from('<IIII', head, handles) != (16, 2, 1, 0)
            or struct.unpack_from('<II', head, handles + 144) != (8, 5)):
        raise ValueError('document response did not transfer a data pipe and portal')
    if len(end) != 112 or struct.unpack_from('<Q', end, 72) != (0,) or end[88:] != bytes(24):
        raise ValueError('expected final document client parcel in primary shared memory')
    body_route, = struct.unpack_from('<Q', head, handles + 32)
    writes = sorted((struct.unpack_from('<Q', packet, 56)[0], packet) for packet in body_updates
                    if struct.unpack_from('<Q', packet, 48)[0] == body_route)
    if not writes or [sequence for sequence, _ in writes] != list(range(len(writes))):
        raise ValueError('missing sequenced writes on the transferred document body portal')
    for route, count, last in [(client, len(packets), end), (body_route, len(writes), writes[-1][1])]:
        length, node_sequence = closures[route]
        if length != count or node_sequence <= struct.unpack_from('<Q', last, 24)[0]:
            raise ValueError('document client or body portal closed at an unexpected sequence')
    return [packets[i] for i in range(redirects)], head, end


class MojoPayload:
    def __init__(self, payload: bytes):
        self.payload = payload

    def object_at(self, pointer: int) -> tuple[int, int, int]:
        distance, = struct.unpack_from('<Q', self.payload, pointer)
        at = pointer + distance
        if distance < 8 or at % 8 or at + 8 > len(self.payload):
            raise ValueError('invalid Mojo object pointer')
        extent, count = struct.unpack_from('<II', self.payload, at)
        if extent < 8 or at + extent > len(self.payload):
            raise ValueError('invalid Mojo object extent')
        return at, extent, count

    def structure(self, pointer: int, size: int) -> int:
        at, extent, version = self.object_at(pointer)
        if (extent, version) != (size, 0):
            raise ValueError('unexpected Mojo structure')
        return at

    def array(self, pointer: int, stride: int) -> tuple[int, int]:
        at, extent, count = self.object_at(pointer)
        if extent != 8 + stride * count:
            raise ValueError('unexpected Mojo array')
        return at + 8, count

    def octets(self, pointer: int) -> bytes:
        at, count = self.array(pointer, 1)
        return self.payload[at:at + count]

    def headers(self, pointer: int) -> list[tuple[bytes, bytes]]:
        table = self.structure(pointer, 16)
        pointers, count = self.array(table + 8, 8)
        fields = []
        for i in range(count):
            pair = self.structure(pointers + 8 * i, 24)
            key = self.octets(pair + 8)
            value = self.structure(pair + 16, 16)
            fields.append((key.lower(), self.octets(value + 8)))
        return fields


def document_request_headers(frame: bytes) -> tuple[list[tuple[bytes, bytes]], bool]:
    data, = struct.unpack_from('<I', frame, 88)
    length, = struct.unpack_from('<I', frame, data + 20)
    payload = frame[data + 24:data + 24 + length]

    view = MojoPayload(payload)
    request = view.structure(80, 304)
    fields = view.headers(request + 72) + view.headers(request + 80)
    if not fields:
        raise ValueError('expected browser headers on the managed document request')
    trusted = request + 208
    activated = bool(struct.unpack_from('<Q', payload, trusted)[0] and payload[view.structure(trusted, 104) + 16] & 2)
    return fields, activated


def check_document_headers(route: DocumentRoute, trace: Path, path: str) -> bytes:
    context = route.context
    params = 72 + struct.unpack_from('<Q', context, 72)[0]
    if struct.unpack_from('<II', context, params) != (264, 0):
        raise ValueError('unexpected NetworkContextParams layout')
    expected, activated = document_request_headers(route.start_frame)
    for name, field in [(b'user-agent', 8), (b'accept-language', 16)]:
        pointer = params + field
        string = pointer + struct.unpack_from('<Q', context, pointer)[0]
        extent, length = struct.unpack_from('<II', context, string)
        if extent != 8 + length or string + extent > len(context):
            raise ValueError('invalid NetworkContext header string')
        expected.append((name, context[string + 8:string + extent]))

    request = b'GET ' + path.encode() + b' HTTP/1.1'
    streams: dict[str, bytearray] = {}
    with trace.open() as lines:
        for line in lines:
            if not line.startswith('sendto(') or not (endpoint := wire.SOCKET.match(line)):
                continue
            _, result = line.rstrip().rsplit(' = ', 1)
            if not result.isdecimal() or int(result) == 0:
                continue
            match = wire.PAYLOAD.search(line)
            if match is None:
                raise ValueError('incomplete capture of network-thread send')
            data = ast.literal_eval('b' + match[1])
            if len(data) < int(result):
                raise ValueError('truncated network-thread send')
            streams.setdefault(endpoint[1], bytearray()).extend(data[:int(result)])
    initial = []
    count = 0
    for stream in streams.values():
        start = stream.find(request + b'\r\n')
        if start < 0:
            continue
        end = stream.index(b'\r\n\r\n', start)
        fields = [bytes(line).split(b': ', 1) for line in stream[start:end].split(b'\r\n')[1:]]
        if [v for k, v in fields if k.lower() == b'sec-fetch-user'] != ([b'?1'] if activated else []):
            raise ValueError('origin Sec-Fetch-User differs from the native trusted activation')
        for name, value in expected:
            if [v for k, v in fields if k.lower() == name] != [value]:
                raise ValueError(f'origin request differs from the native request or context for {name!r}')
        if not any(key.lower() == b'authorization' for key, _ in fields):
            initial.append(bytes(stream[start:end + 4]))
        count += 1
    if count != 2:
        raise ValueError('expected context headers on both managed origin connections')
    return unique(initial, 'initial unauthenticated origin request')
