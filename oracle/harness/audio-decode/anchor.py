import base64
from contextlib import closing
import hashlib
import json
import pathlib
import random
import struct
import sys

import corpus

sys.path[:0] = [
    str(corpus.ROOT / path) for path in ('oracle/harness', 'oracle/launch', 'oracle/harness/media-demux')
]
import launch
from fuzzdriver import Peer
from ogggen import head, page, tags


def pcm_digest(reply: bytes) -> dict[str, int | str]:
    if reply[:1] != b'\x01':
        raise ValueError('decoder rejected the anchor input')
    digest = hashlib.sha256()
    channels = rate = frames = 0
    cursor = 1
    while cursor < len(reply):
        packet_rate = struct.unpack_from('>I', reply, cursor)[0]
        cursor += 4
        if packet_rate == 0:
            continue
        packet_channels, packet_frames = struct.unpack_from('>II', reply, cursor)
        cursor += 8
        if rate and (packet_rate, packet_channels) != (rate, channels):
            raise ValueError('sample rate or channel count changed during the anchor')
        rate, channels = packet_rate, packet_channels
        frames += packet_frames
        end = cursor + 4 * channels * packet_frames
        if end > len(reply):
            raise ValueError('truncated PCM payload')
        digest.update(reply[cursor:end])
        cursor = end
    if not frames:
        raise ValueError('empty anchor output')
    return dict(rate=rate, channels=channels, frames=frames, sha256=digest.hexdigest())


def encoded_packets(reply: bytes) -> list[str]:
    if reply[:1] != b'\x01':
        raise ValueError('Opus encoder rejected the anchor input')
    packets = []
    cursor = 1
    while cursor < len(reply):
        size = struct.unpack_from('>I', reply, cursor)[0]
        cursor += 4
        end = cursor + size
        if not size or end > len(reply):
            raise ValueError('invalid Opus packet in the anchor reply')
        packets.append(base64.b64encode(reply[cursor:end]).decode('ascii'))
        cursor = end
    return packets


def ogg_opus(channels: int, mode: str, *, loss: bool = False, frame_size: int = 960) -> bytes:
    packets = corpus.opus_fixture(channels, mode, 'seen', frame_size)
    if loss:
        packets[2] = packets[2][:1]
    serial = 0x1234
    return (page(serial, 0, 0, 2, [head(channels=channels, pre_skip=0)])
            + page(serial, 1, 0, 0, [tags()])
            + page(serial, 2, frame_size * len(packets), 4, packets))


def main() -> None:
    mode = sys.argv[1:]
    if mode not in ([], ['--decode-only'], ['--ordinary']):
        raise SystemExit('usage: anchor.py [--decode-only | --ordinary]')
    rng = random.Random(224105)
    media = corpus.media('seen')
    inputs = {
        'wav-mono': (8000, corpus.wav(8000, 1, corpus.pcm_bytes(2, 303, rng))),
        'wav-stereo': (48000, corpus.wav(48000, 2, corpus.pcm_bytes(2, 1222, rng))),
        'flac-mono': (8000, media['flac-1ch-8-8000-576-4']),
        'flac-stereo': (44100, media['flac-2ch-16-44100-4096-12']),
        'mp3-mozart': (44100, corpus.mp3_excerpt(corpus.media('holdout')['fixture-mozart-mp3'])),
        'opus-silk-mono': (48000, ogg_opus(1, 'silk')),
        'opus-silk-stereo-loss': (48000, ogg_opus(2, 'silk', loss=True)),
    }
    if mode == ['--ordinary']:
        for codec in ('hybrid', 'celt'):
            for size in corpus.OPUS_FRAME_SIZES[codec]:
                for channels, layout in [(1, 'mono'), (2, 'stereo')]:
                    name = f'opus-{codec}-{layout}' + (f'-{size}' if size != 960 else '')
                    inputs[name] = (48000, ogg_opus(channels, codec, frame_size=size))
                    inputs[name + '-loss'] = (48000, ogg_opus(channels, codec, loss=True, frame_size=size))
    encode_inputs = {f'encode-opus-{channels}': corpus.opus_encode_request(channels, 32000 * channels, 3, 101)
                     for channels in (1, 2)} if not mode else {}
    observed_pcm = {}
    observed_packets = {}
    for role, path in (('oracle', corpus.ORACLE), ('candidate', corpus.CANDIDATE)):
        peer = Peer(role, path, 30, 1 << 26)
        try:
            peer.handshake()
            observed_pcm[role] = {name: pcm_digest(peer.ask(corpus.packetize(data, 0)))
                                  for name, (_, data) in inputs.items()}
            observed_packets[role] = {name: encoded_packets(peer.ask(request))
                                      for name, request in encode_inputs.items()}
            peer.finish()
        finally:
            peer.stop()

    run_dir = launch.new_run_dir('audio-decode-anchor', 'headless')
    inputs_json = {
        'decode': {name: {'rate': rate, 'data': base64.b64encode(data).decode('ascii')}
                   for name, (rate, data) in inputs.items()},
        'encode': {name: {'channels': request[4], 'bitrate': int.from_bytes(request[5:9], 'big'),
                          'data': base64.b64encode(request[9:]).decode('ascii')}
                   for name, request in encode_inputs.items()},
    }
    (run_dir / 'inputs.json').write_text(json.dumps(inputs_json))
    archive = launch.resolve_archive(run_dir, 'x86_64', None, None)
    with closing(launch.open_session(run_dir, archive)) as session:
        _, browser = session.start_browser('headless')
        try:
            observed = json.loads(session.sidecar(
                ['python3', '-B', '/audio-decode/anchor-sidecar.py'],
                {pathlib.Path(__file__).resolve().parent: '/audio-decode:ro', run_dir: '/inputs:ro'}, timeout=120))
            mismatches = []
            source_matches = 0
            for name in inputs:
                oracle, candidate = observed_pcm['oracle'][name], observed_pcm['candidate'][name]
                if observed[name] == oracle:
                    source_matches += 1
                if observed[name] != oracle or observed[name] != candidate:
                    mismatches.append(f'{name}: browser {observed[name]}, harness {oracle}, candidate {candidate}')
            for name in encode_inputs:
                expected = observed_packets['oracle'][name]
                actual = observed_packets['candidate'][name]
                browser_packets = observed[name][:len(expected)]
                if len(observed[name]) != 4 or len(expected) != 3:
                    mismatches.append(f'{name}: expected 3 packet outputs and 1 browser flush packet')
                if browser_packets != expected:
                    mismatches.append(f'{name}: source packets differ from frozen AudioEncoder')
                if browser_packets != actual:
                    mismatches.append(f'{name}: candidate packets differ from frozen AudioEncoder')
            shutdown = session.probe('--close')
            if not shutdown.get('shutdown', {}).get('ok') or browser.wait(timeout=15) != 0:
                raise RuntimeError('frozen browser shutdown failed')
            if mismatches:
                print(f'anchor {source_matches}/{len(inputs)} Web Audio digests agree with the source harness',
                      flush=True)
                raise ValueError('\n'.join(mismatches))
            print(f'anchor {len(inputs)} exact native-rate Web Audio PCM digests agree with frozen Hydrogen', flush=True)
            if encode_inputs:
                print(f'anchor {len(encode_inputs)} exact Opus streams agree with frozen AudioEncoder')
        finally:
            if browser.poll() is None:
                browser.kill()
                browser.wait()


if __name__ == '__main__':
    main()
