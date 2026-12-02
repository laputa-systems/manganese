"""Extract ipcz greetings and optional initial parcels from a frozen headed launch trace."""

import argparse
import ast
import re
import struct
import tempfile
from pathlib import Path

import census

NETWORK = 'utility:network.mojom.NetworkService'
SOCKET = re.compile(r'^\w+\(\d+<socket:\[(\d+)\]>')
QUOTED = r'("(?:[^"\\]|\\.)*")'
PAYLOAD = re.compile(r'(?:iov_base=|^sendto\(\d+<socket:\[\d+\]>, )' + QUOTED + r',')
MEMORY = re.compile(r'cmsg_type=SCM_RIGHTS, cmsg_data=\[(\d+</memfd:shared-memory-region>\(deleted\))\]')


def frame(line: str, message: int, handles: int) -> bytes | None:
    match = PAYLOAD.search(line)
    if not match:
        return None
    data = ast.literal_eval('b' + match[1])
    if len(data) < 40 or not line.endswith(f' = {len(data)}'):
        return None
    if struct.unpack_from('<HHI', data) != (16, handles, len(data)):
        return None
    if data[16:24] != bytes([24, 0, message, 0, 0, 0, 0, 0]):
        return None
    return data


def capture(directory: Path) -> tuple[bytes, bytes]:
    if (directory / 'status').read_text().strip() != '0':
        raise ValueError('the tracer did not finish successfully')
    files = list(directory.glob('trace.[0-9]*'))
    roles = census.trace_roles(files)
    network = [path for path in files if roles.get(int(path.suffix[1:])) == NETWORK]
    invitations = []
    greetings = []
    for path in network:
        lines = path.read_text().splitlines()
        for index, line in enumerate(lines):
            socket = SOCKET.match(line)
            if not socket:
                continue
            if line.startswith('sendto(') and (reply := frame(line, 1, 0)):
                greetings.append((socket[1], reply))
            if not line.startswith('recvmsg(') or not (memory := MEMORY.search(line)):
                continue
            if not (invitation := frame(line, 0, 1)):
                continue
            descriptor = re.escape(memory[1])
            mapping = re.compile(rf'^mmap\(NULL, 131072, PROT_READ\|PROT_WRITE, MAP_SHARED, {descriptor}, 0\) = 0x[0-9a-f]+$')
            for following in lines[index + 1:]:
                if following.startswith(f'close({memory[1]})'):
                    break
                if mapping.fullmatch(following):
                    invitations.append((socket[1], invitation))
                    break
    if len(invitations) != 1:
        raise ValueError(f'expected one network invitation with a mapped link buffer, found {len(invitations)}')
    channel, invitation = invitations[0]
    replies = [data for endpoint, data in greetings if endpoint == channel]
    if len(replies) != 1:
        raise ValueError(f'expected one child greeting on the invitation socket, found {len(replies)}')
    for path in files:
        if roles.get(int(path.suffix[1:])) != 'browser':
            continue
        with path.open() as trace:
            if any(line.startswith('sendmsg(') and MEMORY.search(line) and
                   frame(line.rstrip(), 0, 1) == invitation for line in trace):
                return invitation, replies[0]
    raise ValueError('browser did not send the observed invitation with its shared-memory descriptor')


def initial_parcels(directory: Path, invitation: bytes) -> dict[str, bytes]:
    files = sorted(directory.glob('trace.[0-9]*'))
    roles = census.trace_roles(files)
    network = [p for p in files if roles.get(int(p.suffix[1:])) == NETWORK]
    broker = [p for p in files if roles.get(int(p.suffix[1:])) == 'browser']
    channel = next((SOCKET.match(line)[1] for path in network for line in path.read_text().splitlines()
                    if line.startswith('recvmsg(') and frame(line, 0, 1) == invitation), None)
    first = inline = None
    for path in network:
        for line in path.read_text().splitlines():
            sock = SOCKET.match(line)
            if not sock or sock[1] != channel:
                continue
            if line.startswith('recvmsg(') and (match := re.search(r'iov_base=' + QUOTED, line)):
                data = ast.literal_eval('b' + match[1])
                if len(data) >= 120 and data[16:19] == bytes([24, 0, 20]) and data[24:32] == bytes(8):
                    size, = struct.unpack_from('<I', data, 4)
                    if size <= len(data) and size >= 120 and struct.unpack_from('<Q', data, 48) == (1,):
                        first = data[:size]
            if inline is None and line.startswith('sendto(') and (data := frame(line, 20, 0)):
                if len(data) >= 120 and struct.unpack_from('<Q', data, 48) == (2,) and data[92:112] == bytes(20):
                    inline = data
    if not first or not inline:
        raise ValueError('missing complete initial parcels; capture 512 bytes per trace string')
    for path in broker:
        with path.open() as trace:
            if any(line.startswith('sendto(') and frame(line.rstrip(), 20, 0) == first for line in trace):
                return {'first-browser-parcel': first, 'network-inline-parcel': inline}
    raise ValueError('first parcel received on sublink 1 did not match a browser send')


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('trace', type=Path)
    parser.add_argument('output', type=Path, help='new directory for the captured wire messages')
    parser.add_argument('--parcels', action='store_true', help='also capture the first browser parcel and an inline child parcel')
    args = parser.parse_args()
    try:
        invitation, reply = capture(args.trace)
        parcels = initial_parcels(args.trace, invitation) if args.parcels else {}
        if args.output.exists():
            raise FileExistsError(f'output directory already exists: {args.output}')
        with tempfile.TemporaryDirectory(dir=args.output.parent) as staging:
            output = Path(staging) / 'messages'
            output.mkdir()
            (output / 'broker-to-network.bin').write_bytes(invitation)
            (output / 'network-to-broker.bin').write_bytes(reply)
            for name, data in parcels.items():
                (output / f'{name}.bin').write_bytes(data)
            output.rename(args.output)
        print(f'broker-to-network: {len(invitation)} bytes; network-to-broker: {len(reply)} bytes')
    except (OSError, ValueError) as error:
        parser.exit(1, f'{parser.prog}: {error}\n')



if __name__ == '__main__':
    main()
