"""Record the normalized NetLog of the pinned http1 wire cases through the source harness.

Each case is the http1 box record already checked in under crates/asm-headless-fetch/data/wire,
and the script refuses to record unless it is the corpus case of that name. The harness runs with
--netlog, so its existing response is unchanged and the section follows it. The cancellation case
is the same record run with --cancel=body: the transaction reaches the response head and one body
read, then destroys itself with the next read outstanding, which is how a cancelled navigation
stops the transaction. The record file holds one line per event,
`type|phase|source|order|key=value;key=value`, with source order counting instances of one source
type, private source ids and dependency ids dropped, event and source timestamps dropped, and the
port of an address-like parameter reduced to `port`.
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
CASES = (
    ('seen-url-00', False),
    ('seen-random-280', False),
    ('seen-upload-chunked-00', False),
    ('seen-upload-chunked-04', False),
    ('seen-end-length-short-2', True),
)
HEADER = '# type|phase|source|order|key=value;key=value'
END_HANG = 2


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


def capture(process: subprocess.Popen[bytes], name: str, cancel: bool) -> None:
    payload = pinned(name)
    if cancel and payload[-1] != END_HANG:
        raise SystemExit(f'{name}: a cancellation capture needs a record whose server hangs')
    output = ask(process, payload)
    if not output.startswith(b'sent '):
        raise SystemExit(f'{name}: the oracle rejected the record as {output.decode().strip()}')
    if cancel and b'\ncancel body\n' not in output:
        raise SystemExit(f'{name}: the record did not reach the declared cancellation point')
    lines = netlog(output)
    staged = OUT / f'.{name}.netlog'
    header = [HEADER, f'# case {name}']
    if cancel:
        header.append('# cancel body')
    staged.write_text('\n'.join([*header, *lines]) + '\n')
    staged.replace(OUT / f'{name}.netlog')
    print(f'{name}: {len(lines)} events{" (cancel body)" if cancel else ""}')


def run(cases: list[tuple[str, bool]]) -> None:
    cancel = any(flag for _, flag in cases)
    arguments = [str(ORACLE), '--netlog'] + (['--cancel=body'] if cancel else [])
    process = subprocess.Popen(arguments, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    process.stdin.write(b'MGB1')
    process.stdin.flush()
    if process.stdout.read(4) != b'MGB1':
        raise SystemExit('the harness wrote an invalid protocol header')
    try:
        for name, flag in cases:
            capture(process, name, flag)
    finally:
        process.stdin.close()
        status = process.wait()
    if status:
        raise SystemExit('the harness failed')


def main():
    if not ORACLE.is_file():
        raise SystemExit(f'{ORACLE} is missing; run make http1-harness')
    OUT.mkdir(parents=True, exist_ok=True)
    run([case for case in CASES if not case[1]])
    run([case for case in CASES if case[1]])


if __name__ == '__main__':
    main()
