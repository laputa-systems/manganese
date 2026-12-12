import json
import sys
from collections.abc import Sequence
from contextlib import closing
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(ROOT / 'oracle/launch'))
import launch


def browser(inputs: Sequence[object]) -> list[list[object]]:
    run_dir = launch.new_run_dir('video-anchor', 'headless')
    (run_dir / 'inputs.json').write_text(json.dumps(inputs))
    archive = launch.resolve_archive(run_dir, 'x86_64', None, None)
    with closing(launch.open_session(run_dir, archive)) as session:
        _, process = session.start_browser('headless')
        result = json.loads(session.sidecar(
            ['python3', '-B', '/video/anchor-sidecar.py'],
            {HERE: '/video:ro', run_dir: '/inputs:ro'}, timeout=120))
        shutdown = session.probe('--close').get('shutdown')
        if not shutdown or not shutdown['ok'] or process.wait(timeout=15):
            raise RuntimeError('browser shutdown failed')
    if (not isinstance(result, list) or len(result) != len(inputs)
            or not all(isinstance(row, list) for row in result)):
        raise ValueError('incomplete browser observations')
    return result


if __name__ == '__main__':
    streams: list[dict[str, object]] = []
    for codec in ['avc1.42E01E', 'avc1.4D401E', 'avc1.640028', 'vp8', 'vp09.00.10.08', 'av01.0.04M.08']:
        for index in range(12):
            streams.append(dict(codec=codec, seed=index, width=64 + index * 2, height=48 + 6 * (index % 5)))
    packets = browser(streams)
    for stream, encoded in zip(streams, packets, strict=True):
        if len(encoded) != 3 or not all(isinstance(p, str) and p for p in encoded):
            raise ValueError(stream)
        stream['packets'] = encoded
    (ROOT / '.work/tmp/video/streams.json').write_text(json.dumps(streams))
    print(f'encoded {len(streams)} streams')
