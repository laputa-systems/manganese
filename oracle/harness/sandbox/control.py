#!/usr/bin/env -S python3 -B
import os
import struct
import subprocess
import sys
from enum import IntEnum
from pathlib import Path

from check import ALLOW, ORACLE, REQUEST, TRAP

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import fuzzdriver

CANDIDATE = Path(".work/tmp/target/x86_64-unknown-linux-musl/debug/sandbox")
RECORD = REQUEST.pack(0, 0, 0, 0, 0, 0, 0, 0)

def flipped() -> None:
    if sys.stdin.buffer.read(4) != b"MGB1":
        raise ValueError("invalid handshake")
    sys.stdout.buffer.write(b"MGB1")
    sys.stdout.buffer.flush()
    frame = sys.stdin.buffer.read(57)
    if frame[4:] != RECORD:
        raise ValueError("unexpected control input")
    result = subprocess.run([CANDIDATE], input=b"MGB1" + frame, stdout=subprocess.PIPE,
                            check=True, timeout=10).stdout
    if result != b"MGB1" + (4).to_bytes(4, "big") + ALLOW.to_bytes(4, "little"):
        raise ValueError("unexpected unmodified response")
    sys.stdout.buffer.write(result[4:8] + TRAP.to_bytes(4, "little"))
    sys.stdout.buffer.flush()

class BrokerOperation(IntEnum):
    ACCESS = 4
    OPEN = 5
    STAT = 6


def responses(peer: Path, frames: bytearray, count: int) -> bytes:
    data = subprocess.run([peer], input=frames, stdout=subprocess.PIPE, check=True, timeout=60).stdout
    if len(data) != 4 + count * 8 or data[:4] != b"MGB1":
        raise ValueError(f"invalid response from {peer}")
    if any(data[i:i + 4] != b"\0\0\0\4" for i in range(4, len(data), 8)):
        raise ValueError(f"invalid frame length from {peer}")
    return data


def check_broker() -> None:
    paths = (b"/etc/hosts", b"/etc", b"/etc/hosts.old", b"/profile",
             b"/profile/file", b"/profile/cache/index", b"/profiles/file")
    modes = (os.O_RDONLY, os.O_WRONLY, os.O_RDWR)
    flags = (0, os.O_APPEND, os.O_CREAT, os.O_CREAT | os.O_EXCL, os.O_TRUNC,
             os.O_NOFOLLOW, os.O_NONBLOCK, os.O_DIRECTORY, os.O_SYNC)
    opens = [mode | flag for mode in modes for flag in flags]
    operations = ((BrokerOperation.ACCESS, range(8)), (BrokerOperation.OPEN, opens),
                  (BrokerOperation.STAT, (0,)))
    cases = [(operation, mode, path) for path in paths for operation, values in operations for mode in values]
    frames = bytearray(b"MGB1")
    for case in cases:
        frames.extend(REQUEST.size.to_bytes(4, "big"))
        frames.extend(struct.pack("<BI48s", *case))
    expected = responses(ORACLE, frames, len(cases))
    actual = responses(CANDIDATE, frames, len(cases))
    for index, case in enumerate(cases):
        offset = 4 + index * 8
        if actual[offset:offset + 8] != expected[offset:offset + 8]:
            raise ValueError(f"broker decision disagreement for {case}")
    print(f"{len(cases)} broker access, open and stat decisions match")


def check() -> None:
    check_broker()
    frames = bytearray(b"MGB1")
    probes = (0, 1, 2, 0x7fffffff, 0xffffffff, 1 << 32, 0xffffffff00000000, 0xffffffffffffffff)
    for role in range(4):
        for number in (*range(1026), 1 << 30, 0xffffffff):
            for value in probes:
                frames.extend(REQUEST.size.to_bytes(4, "big"))
                frames.extend(REQUEST.pack(role, number, *([value] * 6)))
    count = (len(frames) - 4) // (REQUEST.size + 4)
    if responses(ORACLE, frames, count) != responses(CANDIDATE, frames, count):
        raise ValueError("role or argument boundary disagreement")
    print(f"{count} syscall and argument boundary decisions match")
    env = dict(os.environ, FUZZ_ORACLE=str(ORACLE), FUZZ_CANDIDATE=__file__,
               FUZZ_RESULT=".work/tmp/sandbox/control-result")
    result = subprocess.run([sys.executable, "-B", __file__, "compare"], env=env,
                            capture_output=True, check=False, timeout=30)
    if result.returncode != 1 or b"divergence\n" not in result.stderr:
        raise ValueError("the differential runner did not report the injected decision")
    print("flipped renderer decision rejected by differential runner")

if __name__ == "__main__":
    if sys.argv[1:] == ["check"]:
        check()
    elif sys.argv[1:] == ["compare"]:
        fuzzdriver.run("sandbox-control", 1, 1, lambda _: RECORD)
    else:
        flipped()
