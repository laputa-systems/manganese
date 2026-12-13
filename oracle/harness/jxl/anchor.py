from base64 import b64encode
import hashlib
import json
import os
from pathlib import Path
import struct
import sys

from fixtures import directory

root = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(root / 'oracle/launch'))
sys.path.insert(0, str(root / 'oracle/harness'))
import launch
from fuzzdriver import Peer


def expected(reply: bytes) -> dict[str, object]:
    width, height, _, _, _, icc = struct.unpack_from('>6I', reply)
    frames = []
    size = width * height * 4
    for start in range(24 + icc, len(reply), 16 + 2 * size):
        partial, duration = struct.unpack_from('>IQ', reply, start)
        if partial or struct.unpack_from('>I', reply, start+12+size)[0] != 1:
            raise ValueError('partial or unconverted anchor frame')
        frames.append([duration, b64encode(reply[start+12:start+12+size]).decode()])
    canvas = bytearray(reply[40+icc+size:40+icc+2*size])
    for i in range(0, len(canvas), 4):
        alpha = canvas[i+3]
        for c in range(i, i+3):
            canvas[c] = round(round(canvas[c]*alpha/255)*255/alpha) if alpha else 0
    return dict(width=width, height=height, pixels=b64encode(canvas).decode(), frames=frames)


names = ['3x3_srgb_lossless', '3x3_srgb_lossy', '3x3a_srgb_lossless',
         '3x3_jpeg_recompression', 'animated-red-green', 'animation-1loop', 'gray-32x32']
store = Path(os.environ.get('MANGANESE_STORE', Path.home() / '.local/share/manganese/store')) / 'sha256'
digests = {fields[2]: fields[3] for row in Path('goldens.lock').read_text().splitlines()
           if (fields := row.split())[:2] == ['jxl', 'seen']}
images = []
for name in names:
    digest = digests['seen-' + name]
    data = (store / digest).read_bytes()
    if hashlib.sha256(data).hexdigest() != digest:
        raise ValueError(f'corrupt anchor input {name}')
    images.append(data)
oracle = Peer('oracle', directory / 'oracle', 30, 1 << 25)
try:
    oracle.handshake()
    reference = [expected(oracle.ask(image)) for image in images]
    oracle.finish()
finally:
    oracle.stop()

run = launch.new_run_dir('jxl-anchor', 'headless')
session = launch.open_session(run, launch.resolve_archive(run, 'x86_64', None, None))
browser = None
try:
    _, browser = session.start_browser('headless')
    payload = json.dumps([b64encode(image).decode() for image in images])
    results = json.loads(session.sidecar(['python3', '-B', '/jxl/sidecar.py', payload],
                                        {root / 'oracle/harness/jxl': '/jxl:ro'}, timeout=120))
    mismatches = []
    for name, result, wanted in zip(names, results, reference, strict=True):
        if result != wanted:
            keys = [key for key in wanted if result[key] != wanted[key]]
            mismatches.append((name, keys))
    if mismatches:
        raise ValueError(f'anchor differs for {mismatches}')
    print(f'{len(names)} canvas images and {sum(len(i["frames"]) for i in reference)} ImageDecoder frames agree')
    if not session.probe('--close')['shutdown']['ok'] or browser.wait(timeout=15):
        raise RuntimeError('Hydrogen shutdown failed')
finally:
    if browser is not None and browser.poll() is None:
        browser.kill()
        browser.wait()
    session.close()
