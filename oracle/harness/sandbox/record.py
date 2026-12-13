import hashlib
import os
import struct
import subprocess
from pathlib import Path

from check import ORACLE, REQUEST

def cases() -> list[bytes]:
    items = []
    for role in range(4):
        for number in (0, 1, 2, 9, 10, 16, 41, 56, 59, 72, 101, 157, 202, 257, 262, 317, 332, 435, 1024, 1025, 0x40000000):
            for value in (0, 1, 0x100000000):
                items.append(REQUEST.pack(role, number, *([value] * 6)))
    for path in (b"/etc/hosts", b"/etc/other", b"/profile", b"/profile/cache/file", b"/profiles/file"):
        for operation in (4, 5, 6):
            for mode in ((0,) if operation == 6 else (0, 1, 2, 3, 4, 6, 64, 512)):
                items.append(struct.pack("<BI48s", operation, mode, path))
    return items

def record() -> None:
    store = Path(os.environ.get("MANGANESE_STORE", Path.home() / ".local/share/manganese/store")) / "sha256"
    store.mkdir(parents=True, exist_ok=True)
    items = cases()
    frames = b"MGB1" + b"".join(struct.pack(">I", len(item)) + item for item in items)
    result = subprocess.run([ORACLE], input=frames, stdout=subprocess.PIPE, check=True, timeout=30).stdout
    if result[:4] != b"MGB1" or len(result) != 4 + 8 * len(items):
        raise ValueError("invalid oracle response")
    rows = []
    for index, item in enumerate(items):
        start = 4 + 8 * index
        if result[start:start+4] != struct.pack(">I", 4):
            raise ValueError("invalid record")
        lane = "holdout" if index % 5 in (2, 4) else "seen"
        row = f"sandbox {lane} decision-{index:03d}"
        for data in (item, result[start+4:start+8]):
            digest = hashlib.sha256(data).hexdigest()
            path = store / digest
            try:
                with path.open("xb") as stream:
                    stream.write(data)
            except FileExistsError:
                if path.read_bytes() != data:
                    raise ValueError(f"corrupt blob {digest}") from None
            row += f" {digest} {len(data)}"
        rows.append(row)
    lock = Path("goldens.lock")
    existing = [line for line in lock.read_text().splitlines() if not line.startswith("sandbox ")]
    lock.write_text("\n".join(existing + rows) + "\n")
    print("recorded", len(items))

if __name__ == "__main__":
    record()
