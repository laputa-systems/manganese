import struct
import subprocess
from pathlib import Path

ROLES = ("renderer", "network", "gpu", "utility")
ORACLE = Path(".work/tmp/sandbox/oracle")
REQUEST = struct.Struct("<BI6Q")
ALLOW = 0x7FFF0000
TRAP = 0x00030000
BROKER = TRAP | 1
ERRNO = 0x00050000


def check() -> None:
    count = 512
    frames = bytearray(b"MGB1")
    for role in range(len(ROLES)):
        for number in range(count):
            frames.extend(struct.pack(">I", REQUEST.size))
            frames.extend(REQUEST.pack(role, number, 0, 0, 0, 0, 0, 0))
    response = subprocess.run(
        [ORACLE], input=frames, stdout=subprocess.PIPE, check=True, timeout=30
    ).stdout
    if response[:4] != b"MGB1" or len(response) != 4 + 8 * count * len(ROLES):
        raise ValueError("incorrect oracle framing or response count")
    for role, name in enumerate(ROLES):
        actions = set()
        for index in range(count):
            offset = 4 + 8 * (role * count + index)
            if struct.unpack_from(">I", response, offset)[0] != 4:
                raise ValueError(f"{name} response length mismatch")
            action = struct.unpack_from("<I", response, offset + 4)[0]
            if action & 0xFFFF0000 == ERRNO and 1 <= action & 0xFFFF <= 4095:
                action = ERRNO
            actions.add(action)
        expected = {ALLOW, TRAP, ERRNO}
        if name in ("gpu", "network"):
            expected.add(BROKER)
        if actions != expected:
            raise ValueError(f"{name} unexpected decision classes {actions!r}")
        print(f"{name} verified {count} responses and {len(actions)} decision classes")


if __name__ == "__main__":
    check()
