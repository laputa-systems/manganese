"""Extract the ipcz greetings from one completed frozen headed launch trace."""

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


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('trace', type=Path)
    parser.add_argument('output', type=Path, help='new directory for both captured wire messages')
    args = parser.parse_args()
    try:
        invitation, reply = capture(args.trace)
        if args.output.exists():
            raise FileExistsError(f'output directory already exists: {args.output}')
        with tempfile.TemporaryDirectory(dir=args.output.parent) as staging:
            output = Path(staging) / 'messages'
            output.mkdir()
            (output / 'broker-to-network.bin').write_bytes(invitation)
            (output / 'network-to-broker.bin').write_bytes(reply)
            output.rename(args.output)
        print(f'broker-to-network: {len(invitation)} bytes; network-to-broker: {len(reply)} bytes')
    except (OSError, ValueError) as error:
        parser.exit(1, f'{parser.prog}: {error}\n')



if __name__ == '__main__':
    main()
