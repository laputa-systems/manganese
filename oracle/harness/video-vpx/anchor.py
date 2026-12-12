import base64
import hashlib
import json
import pathlib
import struct
import sys
from contextlib import ExitStack, closing
from typing import TypedDict

from corpus import CANDIDATE, ORACLE, Peer, encode, encode_peer, packets

ROOT = pathlib.Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
import launch


class Frame(TypedDict):
    width: int
    height: int
    format: str
    timestamp: int
    sha256: str


class Case(TypedDict):
    name: str
    codec: str
    packets: list[str]


class Observation(TypedDict):
    name: str
    frames: list[Frame]


def observations(record: bytes) -> list[Frame]:
    if record[:1] != b'\x01':
        raise ValueError('decoder rejected anchor packets')
    frames: list[Frame] = []
    body = memoryview(record)[1:]
    while body:
        width, height, bits, x_shift, y_shift = struct.unpack_from('>IIBBB', body)
        chroma_w = (width + (1 << x_shift) - 1) >> x_shift
        chroma_h = (height + (1 << y_shift) - 1) >> y_shift
        length = (width * height + 2 * chroma_w * chroma_h) * (1 if bits == 8 else 2)
        sample_bytes = body[11:11 + length]
        if len(sample_bytes) != length or (x_shift, y_shift) != (1, 1) or bits not in (8, 10):
            raise ValueError('unexpected anchor plane layout')
        frames.append({'width': width, 'height': height, 'format': 'I420' if bits == 8 else 'I420P10',
                       'timestamp': 33333 * len(frames), 'sha256': hashlib.sha256(sample_bytes).hexdigest()})
        body = body[11 + length:]
    return frames


def main() -> None:
    cases: list[Case] = []
    expected: list[Observation] = []
    candidate_errors = []
    with ExitStack() as stack:
        encoder = encode_peer()
        oracle = Peer('oracle', ORACLE, 30, 1 << 24)
        candidate = Peer('candidate', CANDIDATE, 30, 1 << 24)
        for peer in (encoder, oracle, candidate):
            stack.callback(peer.stop)
            peer.handshake()
        for codec, profile, codec_string in ((0, 0, 'vp8'), (1, 0, 'vp09.00.10.08'),
                                              (1, 2, 'vp09.02.10.10')):
            for width, height, count, pattern, quantizer in ((16, 16, 1, 0, 21), (32, 24, 3, 1, 35),
                                                               (64, 42, 3, 2, 51)):
                name = f'{codec_string}-{width}x{height}-{count}f'
                record = encode(encoder, codec, profile, width, height, count, quantizer, 3, pattern, 23)
                cases.append({'name': name, 'codec': codec_string, 'packets': [
                    base64.b64encode(packet).decode() for packet in packets(record[1:])]})
                source = oracle.ask(record)
                expected.append({'name': name, 'frames': observations(source)})
                if candidate.ask(record) != source:
                    candidate_errors.append(name)
        for peer in (encoder, oracle, candidate):
            peer.finish()

    run_dir = launch.new_run_dir('video-vpx-anchor', 'headless')
    (run_dir / 'inputs.json').write_text(json.dumps(cases))
    archive = launch.resolve_archive(run_dir, 'x86_64', None, None)
    with closing(launch.open_session(run_dir, archive)) as session:
        _, browser = session.start_browser('headless')
        try:
            actual = json.loads(session.sidecar(
                ['python3', '-B', '/video-vpx/anchor-sidecar.py'],
                {ROOT / 'oracle/harness/video-vpx': '/video-vpx:ro', run_dir: '/inputs:ro'}, timeout=120))
            (run_dir / 'observed.json').write_text(json.dumps(actual, indent=2) + '\n')
            if not isinstance(actual, list) or len(actual) != len(expected):
                raise ValueError('wrong number of frozen browser results')
            differences = [source['name'] for source, observed in zip(expected, actual, strict=True)
                           if observed != source]
            shutdown = session.probe('--close').get('shutdown')
            if not isinstance(shutdown, dict) or not shutdown.get('ok') or browser.wait(timeout=15) != 0:
                raise RuntimeError('frozen browser shutdown failed')
            frames = sum(len(case['frames']) for case in expected if case['name'] not in differences)
            print(f'frozen browser and libvpx agree on {frames} frames across {len(expected) - len(differences)} clips')
            if differences or candidate_errors:
                raise RuntimeError(f'browser/source differences {differences}; candidate/source differences {candidate_errors}')
        finally:
            if browser.poll() is None:
                browser.kill()
                browser.wait()


if __name__ == '__main__':
    main()
