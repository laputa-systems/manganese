"""Capture the first HEADERS frame of a normal-cache frozen-browser navigation."""

from pathlib import Path
from tempfile import TemporaryDirectory

import fixture
from netlog import OUT

PREFACE = b'PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n'


def first_headers(wire: bytes) -> bytes:
    if not wire.startswith(PREFACE):
        raise SystemExit('the browser sent no HTTP/2 connection preface')
    frames = wire[len(PREFACE):]
    while len(frames) >= 9:
        end = 9 + int.from_bytes(frames[:3], 'big')
        if end > len(frames):
            break
        if frames[3] == 1:
            if not frames[4] & 4:
                raise SystemExit('the first HTTP/2 HEADERS frame has a continuation')
            return frames[:end]
        frames = frames[end:]
    raise SystemExit('the browser sent no complete HTTP/2 HEADERS frame')


def main() -> None:
    cases, policy, trust, moment = fixture.sample()
    result = fixture.run(cases, policy, trust, label='https-h2-navigation',
                         pinned_time=moment, http2_cases=('verified',), bypass_cache=False)
    evidence = result['evidence']
    comparison = evidence['comparisons'][0]
    if comparison['browser'].get('error') != 'OK' or not comparison['socks_connect']:
        raise SystemExit(f'the browser did not complete the verified navigation through SOCKS: {comparison}')
    frame = first_headers(bytes.fromhex(evidence['http2']['verified']))
    output = OUT.parent / 'wire' / 'browser-h2-navigation.headers'
    with TemporaryDirectory(dir=output.parent, prefix=f'.{output.name}.') as directory:
        staged = Path(directory) / output.name
        staged.write_text(frame.hex() + '\n', encoding='ascii')
        staged.replace(output)


if __name__ == '__main__':
    main()
