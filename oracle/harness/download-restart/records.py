"""Inspect Chromium's shared ProtoDatabase download writes in a fresh LevelDB log."""

from pathlib import Path
import struct


def varint(data: bytes, offset: int) -> tuple[int, int]:
    value = 0
    for shift in range(0, 70, 7):
        if offset >= len(data):
            raise ValueError('truncated varint')
        byte = data[offset]
        offset += 1
        value |= (byte & 127) << shift
        if byte < 128:
            return value, offset
    raise ValueError('oversized varint')


def blob(data: bytes, offset: int) -> tuple[bytes, int]:
    size, offset = varint(data, offset)
    end = offset + size
    if end > len(data):
        raise ValueError('truncated byte string')
    return data[offset:end], end


def fields(data: bytes) -> dict[int, list]:
    result = {}
    position = 0
    while position < len(data):
        key, position = varint(data, position)
        number, wire = key >> 3, key & 7
        if wire == 0:
            value, position = varint(data, position)
        elif wire == 2:
            value, position = blob(data, position)
        else:
            raise ValueError(f'unsupported protobuf wire type {wire}')
        result.setdefault(number, []).append(value)
    return result


def download_records(log: Path, guid: str, *, include_receipt: bool = False) -> list[dict]:
    data = log.read_bytes()
    key = b'21_download,' + guid.encode('ascii')
    position = 0
    result = []
    while position < len(data):
        if len(data) - position < 7:
            raise ValueError('truncated LevelDB log header')
        _crc, length, kind = struct.unpack_from('<IHB', data, position)
        position += 7
        if kind != 1 or position + length > len(data):
            raise ValueError('expected complete LevelDB log records')
        batch = data[position:position + length]
        position += length
        if len(batch) < 12:
            raise ValueError('truncated LevelDB write batch')
        count = struct.unpack_from('<I', batch, 8)[0]
        cursor = 12
        for _ in range(count):
            operation = batch[cursor]
            cursor += 1
            entry_key, cursor = blob(batch, cursor)
            if operation == 1:
                value, cursor = blob(batch, cursor)
                if entry_key == key:
                    outer = fields(value)
                    info = fields(outer[1][0])
                    progress = fields(info[4][0])
                    def get(number: int, default: object = None) -> object:
                        return progress.get(number, [default])[0]
                    def text(number: int) -> str:
                        return get(number, b'').decode('utf-8')
                    def path(number: int) -> str:
                        raw = get(number, b'')
                        if len(raw) < 8:
                            raise ValueError('invalid serialized file path')
                        length = struct.unpack_from('<I', raw, 4)[0]
                        return raw[8:8 + length].decode('utf-8')
                    record = {'key': entry_key.decode('ascii'), 'guid': info[1][0].decode('ascii'),
                              'urls': [value.decode('utf-8') for value in progress.get(1, [])],
                              'etag': text(8), 'last_modified': text(9), 'total_bytes': get(10),
                              'current_path': path(13), 'target_path': path(14), 'received_bytes': get(15),
                              'hash_hex': get(19, b'').hex(), 'state': get(21), 'interrupt_reason': get(23)}
                    if include_receipt:
                        start_ms = get(16, (1 << 64) - 1)
                        if not isinstance(start_ms, int):
                            raise ValueError('checkpoint start time is not a protobuf integer')
                        record['receipt'] = {'start_time': 0 if start_ms == (1 << 64) - 1 else start_ms * 1000,
                                             'tab_url': text(4), 'mime_type': text(11), 'original_mime_type': text(12)}
                    result.append(record)
            elif operation != 0:
                raise ValueError(f'unknown LevelDB operation {operation}')
        if cursor != len(batch):
            raise ValueError('unexpected LevelDB write batch trailing bytes')
    return result
