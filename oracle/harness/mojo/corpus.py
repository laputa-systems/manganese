from collections.abc import Iterator
import struct

from capture import ROOT, SCRATCH, inline_message

CANDIDATE = ROOT / '.work/tmp/target/x86_64-unknown-linux-musl/debug/mojo'
ORACLE = SCRATCH / 'oracle'
SERVICES = ROOT / 'crates/services/tests/data'

RUN = 0xFFFFFFFF
SET_PARAMS = 54424619
SET_NEEDS_BEGIN_FRAME = 1321258161
DID_NOT_PRODUCE_FRAME = 191617998
EXPECT_NEW_LOCAL_SURFACE_ID = 1550241225
BEGIN_FRAME_PAUSED_CHANGED = 227083623


def structure(size: int, version: int = 0) -> bytes:
    return struct.pack('<II', size, version) + bytes(size - 8)


def envelope(payload: bytes, *, version: int = 3, method: int = 314, flags: int = 0,
             interface: int = 0, nonce: int = 42, request_id: int = 79,
             ticks: int = -32, ids: tuple[int, ...] = ()) -> bytes:
    size = (24, 32, 48, 56)[min(version, 3)] + (8 if version > 3 else 0)
    header = struct.pack('<IIIIII', size, version, interface, method, flags, nonce)
    if version >= 1:
        header += struct.pack('<Q', request_id)
    if version >= 2:
        header += struct.pack('<QQ', size - 32, size + len(payload) - 40 if ids else 0)
    if version >= 3:
        header += struct.pack('<q', ticks)
    return header.ljust(size, b'\xa5') + payload + interface_array(ids)


def interface_array(ids: tuple[int, ...]) -> bytes:
    if not ids:
        return b''
    length = 8 + 4 * len(ids)
    return struct.pack('<II', length, len(ids)) + struct.pack(f'<{len(ids)}I', *ids) + bytes((-length) % 8)


def typed_message(method: int, selector: int, *, value: int = 7, version: int = 3) -> bytes:
    flags = 0
    if method == RUN:
        flags = 1 if selector < 2 else 2
        if selector == 3:
            payload = structure(24)
        else:
            payload = struct.pack('<IIIIQ', 24, 0, 16, selector if flags == 1 else 0, 8)
            payload += structure(8) if flags == 1 else struct.pack('<IIII', 16, 0, value, 0)
    elif method == SET_PARAMS:
        payload = struct.pack('<IIQIIQ', 16, 0, 8, 16, 0, value)
    elif method == DID_NOT_PRODUCE_FRAME:
        payload = struct.pack('<IIQIIQQqB7x', 16, 0, 8, 40, 0, value, 3, -70, selector)
    elif method == EXPECT_NEW_LOCAL_SURFACE_ID:
        payload = structure(8)
    else:
        payload = struct.pack('<IIQ', 16, 0, value)
    return envelope(payload, method=method, flags=flags, version=version)


def serialize_request(wire: bytes) -> bytes:
    size, version, interface, name, flags, nonce, request_id, payload, ids, ticks = struct.unpack_from('<6I3Qq', wire)
    if size != 56 or version != 3 or payload != 24:
        raise ValueError('expected a canonical version 3 header')
    start = size
    end = 40 + ids if ids else len(wire)
    count = struct.unpack_from('<I', wire, end + 4)[0] if ids else 0
    elements = wire[end + 8:end + 8 + 4 * count]
    fields = struct.pack('<4IQqII', interface, name, flags, nonce, request_id, ticks, end - start, count)
    return b'\1' + fields + wire[start:end] + elements


def handle_claims(handles: int, associated: int, claims: list[tuple[int, int]]) -> bytes:
    return b'\3' + struct.pack('<II', handles, associated) + b''.join(
        struct.pack('<BI', kind, index) for kind, index in claims)


def recorded(only_lane: str | None = None) -> Iterator[tuple[str, str, bytes]]:
    fixtures = [
        ('seen', 'bind-network-service'), ('seen', 'network-query-version'),
        ('seen', 'network-set-params'), ('seen', 'attach-netlog-proxy'),
        ('seen', 'get-network-change-manager'), ('seen', 'document-start'),
        ('holdout', 'factory-create-fetcher'), ('holdout', 'configure-http-auth-digest'),
        ('holdout', 'configure-http-auth-basic'), ('holdout', 'document-client-inline-head'),
    ]
    for lane, name in fixtures:
        if only_lane is not None and lane != only_lane:
            continue
        data = inline_message((SERVICES / f'hydrogen-{name}.bin').read_bytes())
        if data is None:
            raise ValueError(f'fixture {name} has no inline bindings message')
        yield lane, name, b'\0' + data
        if name == 'network-query-version':
            yield lane, f'{name}-typed', b'\2' + data


def generated() -> Iterator[tuple[str, str, bytes]]:
    for version in (0, 1, 2, 3, 4, 255):
        for variant in (0, 1, 2):
            payload = struct.pack('<IIQ', 16, 0, (version << 8) | variant)
            wire = envelope(payload, version=version, flags=variant if version else 0,
                            ids=(17, 0x80000001) if version >= 2 and variant else ())
            lane = 'holdout' if variant == 2 or version == 4 else 'seen'
            yield lane, f'v{version}-header-{variant}', b'\0' + wire
            if version == 3:
                yield lane, f'v3-encode-{variant}', serialize_request(wire)
    for key, method in [('run', RUN), ('set-params', SET_PARAMS), ('needs', SET_NEEDS_BEGIN_FRAME),
                        ('ack', DID_NOT_PRODUCE_FRAME), ('expect-id', EXPECT_NEW_LOCAL_SURFACE_ID),
                        ('paused', BEGIN_FRAME_PAUSED_CHANGED)]:
        for variant in range(4):
            wire = typed_message(method, variant, value=0x988A12 ^ (variant << 17), version=variant + 1)
            lane = 'seen' if variant < 2 else 'holdout'
            yield lane, f'{key}-{variant}', b'\2' + wire
    wire = envelope(structure(8), ids=(5, 0x80000002))
    changes = [
        ('truncated-header', 0, wire[:9]),
        ('truncated-array', 0, wire[:-5]),
        ('missing-payload', 0, replace(wire, 32, '<Q', 0)),
        ('forward-overflow', 0, replace(wire, 32, '<Q', 1 << 36)),
        ('overlapping-payload', 0, replace(wire, 32, '<Q', 3)),
        ('invalid-combination', 0, replace(wire, 16, '<I', 3)),
        ('primary-associated-id', 0, replace(wire, 72, '<I', 0)),
        ('invalid-associated-id', 0, replace(wire, 76, '<I', 0xFFFFFFFF)),
        ('misaligned-array', 0, replace(wire, 40, '<Q', 25)),
        ('oversized-array', 0, replace(wire, 68, '<I', 0xFFFFFFFE)),
        ('misaligned-payload-struct', 2, replace(typed_message(SET_PARAMS, 1), 32, '<Q', 25)),
        ('overlapping-payload-struct', 2, replace(typed_message(SET_PARAMS, 1), 64, '<Q', 1)),
        ('invalid-viz-ack-size', 2, replace(typed_message(DID_NOT_PRODUCE_FRAME, 1), 72, '<I', 100)),
        ('unknown-control-union', 2, replace(typed_message(RUN, 1), 68, '<I', 31)),
    ]
    for index, (name, opcode, changed) in enumerate(changes):
        yield 'holdout' if index % 2 else 'seen', name, bytes([opcode]) + changed
    for name, count, associated, claims in [
        ('handles-ordered', 3, 4, [(0, 0), (1, 1), (0, 2), (1, 3)]),
        ('handles-nullable', 0, 0, [(2, 0xFFFFFFFF), (3, 0xFFFFFFFF)]),
        ('handles-duplicate', 1, 0, [(0, 0), (0, 0)]),
        ('handles-decreasing', 4, 3, [(1, 2), (0, 0), (1, 1)]),
        ('handles-out-of-range', 1, 0, [(0, 1)]),
        ('handles-required-null', 0, 0, [(1, 0xFFFFFFFF)]),
    ]:
        lane = 'holdout' if name in {'handles-decreasing', 'handles-required-null'} else 'seen'
        yield lane, name, handle_claims(count, associated, claims)


def replace(data: bytes, offset: int, shape: str, value: int) -> bytes:
    item = struct.pack(shape, value)
    return data[:offset] + item + data[offset + len(item):]
