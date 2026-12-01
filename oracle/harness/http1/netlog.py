"""Record the normalized NetLog of the four pinned http1 wire cases through the source harness.

Each case is the http1 box record already checked in under crates/asm-headless-fetch/data/wire,
and the script refuses to record unless it is the corpus case of that name. The harness runs with
--netlog, so its existing response is unchanged and the section follows it. The record file holds
one line per event, `type|phase|source|order|key=value;key=value`, with source order counting
instances of one source type, private source ids and dependency ids dropped, event and source
timestamps dropped, and the port of an address-like parameter reduced to `port`.
"""

import pathlib
import struct
import subprocess
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from cases import generate

root = pathlib.Path(__file__).resolve().parents[3]
WIRE = root / 'crates/asm-headless-fetch/data/wire'
OUT = root / 'crates/asm-headless-fetch/data/netlog'
ORACLE = root / '.work/tmp/http1/oracle'
CASES = ('seen-url-00', 'seen-random-280', 'seen-upload-chunked-00', 'seen-upload-chunked-04')
HEADER = '# type|phase|source|order|key=value;key=value'


def pinned(name):
    record = (WIRE / f'{name}.request').read_bytes()
    generated = dict(generate('seen')).get(name)
    if generated != record:
        raise SystemExit(f'{name}: {WIRE / (name + ".request")} is not the generated corpus case')
    return record


def ask(process, record):
    process.stdin.write(struct.pack('>I', len(record)) + record)
    process.stdin.flush()
    size = struct.unpack('>I', process.stdout.read(4))[0]
    return process.stdout.read(size)


def netlog(output):
    at = output.rfind(b'\nnetlog ')
    if at < 0:
        raise SystemExit('the harness wrote no netlog section; rebuild it from this tree')
    header, _, body = output[at + 1:].partition(b'\n')
    count = int(header.split()[1])
    lines = body.split(b'\n')[:count]
    if len(lines) != count:
        raise SystemExit('the netlog section ends early')
    return [line.decode() for line in lines]


def main():
    if not ORACLE.is_file():
        raise SystemExit(f'{ORACLE} is missing; run make http1-harness')
    OUT.mkdir(parents=True, exist_ok=True)
    process = subprocess.Popen([str(ORACLE), '--netlog'], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    process.stdin.write(b'MGB1')
    process.stdin.flush()
    if process.stdout.read(4) != b'MGB1':
        raise SystemExit('the harness wrote an invalid protocol header')
    try:
        for name in CASES:
            output = ask(process, pinned(name))
            if not output.startswith(b'sent '):
                raise SystemExit(f'{name}: the oracle rejected the record as {output.decode().strip()}')
            lines = netlog(output)
            staged = OUT / f'.{name}.netlog'
            staged.write_text('\n'.join([HEADER, f'# case {name}', *lines]) + '\n')
            staged.replace(OUT / f'{name}.netlog')
            print(f'{name}: {len(lines)} events')
    finally:
        process.stdin.close()
        status = process.wait()
    if status:
        raise SystemExit('the harness failed')


if __name__ == '__main__':
    main()
