import base64
import hashlib
import json
import sys
from contextlib import closing
from typing import TypedDict

from corpus import ROOT, SCRATCH, fixtures, frames, generated, ivf, record

sys.path[:0] = [str(ROOT / 'oracle/harness'), str(ROOT / 'oracle/launch')]
import launch
from fuzzdriver import Peer

CANDIDATE = ROOT / '.work/tmp/target/x86_64-unknown-linux-musl/debug/video-av1'
DIRECTORY = ROOT / 'oracle/harness/video-av1'


class Input(TypedDict):
    name: str
    codec: str
    packets: list[str]


class Observation(TypedDict):
    timestamp: int
    width: int
    height: int
    format: str
    sha256: str


def comparisons() -> tuple[list[Input], list[list[Observation]]]:
    inputs = fixtures()
    streams = [
        ('odd', 'av01.0.08M.08', generated('a')),
        ('tiled', 'av01.0.08M.08', generated('b')),
        ('film-grain', 'av01.0.08M.08', ivf(inputs['av1-film_grain.ivf'], 4)),
        ('show-existing', 'av01.0.08M.08', ivf(inputs['av1-show_existing_frame.ivf'], 8)),
        ('444', 'av01.1.08M.08', ivf(inputs['blackwhite_yuv444p-frame.av1.ivf'], 1)),
        ('444-10bit', 'av01.1.08M.10', ivf(inputs['bear_av1_720p_444_10bit.ivf'], 2)),
    ]
    stimuli: list[Input] = []
    expected: list[list[Observation]] = []
    oracle = Peer('oracle', SCRATCH / 'oracle', 30, 1 << 26)
    try:
        candidate = Peer('candidate', CANDIDATE, 30, 1 << 26)
        try:
            oracle.handshake()
            candidate.handshake()
            for name, codec, packets in streams:
                request = record(packets)
                reference = oracle.ask(request)
                if candidate.ask(request) != reference:
                    raise ValueError(f'{name}: source and Rust decoders differ')
                observations: list[Observation] = []
                for timestamp, width, height, layout, depth, pixels in frames(reference):
                    pixel_format = ('I400', 'I420', 'I422', 'I444')[layout]
                    if depth != 8:
                        pixel_format += f'P{depth}'
                    observations.append({
                        'timestamp': timestamp, 'width': width, 'height': height,
                        'format': pixel_format, 'sha256': hashlib.sha256(pixels).hexdigest(),
                    })
                expected.append(observations)
                stimuli.append({'name': name, 'codec': codec, 'packets': [
                    base64.b64encode(packet).decode('ascii') for packet in packets
                ]})
            oracle.finish()
            candidate.finish()
        finally:
            candidate.stop()
    finally:
        oracle.stop()
    return stimuli, expected


def main() -> None:
    stimuli, expected = comparisons()
    run_dir = launch.new_run_dir('video-av1-anchor', 'headless')
    (run_dir / 'inputs.json').write_text(json.dumps(stimuli))
    archive = launch.resolve_archive(run_dir, 'x86_64', None, None)
    with closing(launch.open_session(run_dir, archive)) as session:
        _, browser = session.start_browser('headless')
        result = json.loads(session.sidecar(
            ['python3', '-B', '/video-av1/anchor-sidecar.py'],
            {DIRECTORY: '/video-av1:ro', run_dir: '/inputs:ro'},
            timeout=120,
        ))
        if not isinstance(result, list) or len(result) != len(expected):
            raise RuntimeError('missing frozen browser observations')
        for stream, actual, wanted in zip(stimuli, result, expected, strict=True):
            if actual != wanted:
                raise RuntimeError(f"{stream['name']}: browser {actual!r}; source and Rust {wanted!r}")
        shutdown = session.probe('--close').get('shutdown')
        if not isinstance(shutdown, dict) or shutdown.get('ok') is not True or browser.wait(timeout=15) != 0:
            raise RuntimeError('frozen browser shutdown failed')
    print(f'Frozen WebCodecs matched {sum(map(len, expected))} AV1 frames in {len(stimuli)} streams')


if __name__ == '__main__':
    main()
