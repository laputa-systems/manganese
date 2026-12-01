"""Record the normalized NetLog of the http2 case the assembly compares.

The case is crates/asm-headless-fetch/data/wire/h2-witness.request, the record the assembly's
HTTP/2 witness decodes. The harness runs with --netlog, so its existing response is unchanged and
the section follows it; the record format and normalization are the ones the http1 script documents.
"""

import pathlib
import struct
import subprocess

root = pathlib.Path(__file__).resolve().parents[3]
WIRE = root / 'crates/asm-headless-fetch/data/wire'
OUT = root / 'crates/asm-headless-fetch/data/netlog'
ORACLE = root / '.work/tmp/http2/oracle'
CASES = ('h2-witness',)
HEADER = '# type|phase|source|order|key=value;key=value'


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
        raise SystemExit(f'{ORACLE} is missing; run make http2-harness')
    OUT.mkdir(parents=True, exist_ok=True)
    process = subprocess.Popen([str(ORACLE), '--netlog'], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    process.stdin.write(b'MGB1')
    process.stdin.flush()
    if process.stdout.read(4) != b'MGB1':
        raise SystemExit('the harness wrote an invalid protocol header')
    try:
        for name in CASES:
            output = ask(process, (WIRE / f'{name}.request').read_bytes())
            if not output.startswith(b'wire '):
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
