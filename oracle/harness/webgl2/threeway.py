"""Compare the seam guard, candidate adapter and raw frozen Hydrogen on every corpus request."""

import json
import os
from pathlib import Path
import sys
import tempfile

import browser
import corpus
import seam

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / 'devtools-endpoint'))
sys.path.insert(0, str(Path(__file__).resolve().parent.parent.parent / 'launch'))
from fuzzdriver import Peer
from document_cache_restart import browser_session
import appliance


def run(directory: Path, holdout: bool) -> int:
    lane = 'holdout' if holdout else 'seen'
    setup = f"({(browser.HERE / 'draw2.js').read_text()})()"
    frozen = browser.frozen_browser()
    appliance.HEADLESS_SWITCHES = tuple(s for s in appliance.HEADLESS_SWITCHES if s != '--disable-gpu') + (
        '--use-gl=angle', '--use-angle=swiftshader')
    candidate = Peer('candidate', corpus.CANDIDATE, 300, 1025)
    counts = {'items': 0, 'guard_mismatch': 0, 'byte_mismatch': 0, 'errors': 0}
    failures = []
    try:
        candidate.handshake()
        with browser_session(frozen, directory / 'profile', directory / 'disk', '127.0.0.1:1') as client:
            page = client.page()
            renderer = client.evaluate(page, setup)
            if not isinstance(renderer, str) or 'SwiftShader' not in renderer:
                raise RuntimeError(renderer)
            for raw_lane, name, request in corpus.cases(holdout):
                counts['items'] += 1
                try:
                    guard = seam.declared_refusal(request)
                except Exception as error:
                    counts['errors'] += 1
                    failures.append((name, f'guard error {type(error).__name__}: {error}'))
                    continue
                try:
                    actual = candidate.ask(request)
                except Exception as error:
                    counts['errors'] += 1
                    failures.append((name, f'candidate error {type(error).__name__}: {error}'))
                    continue
                candidate_refused = actual == b'\x00'
                if guard != candidate_refused:
                    counts['guard_mismatch'] += 1
                    failures.append((name, f'guard={guard} candidate_refused={candidate_refused} '
                                           f'candidate={actual[:12].hex()}'))
                    continue
                if guard:
                    continue
                try:
                    reply = client.evaluate(page, f'draw2({json.dumps(list(request))})')
                    hydrogen = bytes(reply)
                except Exception as error:
                    counts['errors'] += 1
                    failures.append((name, f'hydrogen error {type(error).__name__}: {error}'))
                    continue
                if actual != hydrogen:
                    counts['byte_mismatch'] += 1
                    failures.append((name, f'candidate={actual[:12].hex()} hydrogen={hydrogen[:12].hex()}'))
        candidate.finish()
    except Exception as error:
        counts['errors'] += 1
        failures.append(('setup', f'{type(error).__name__}: {error}'))
    finally:
        candidate.stop()
    if failures:
        print(f'threeway lane={lane} items={counts["items"]} guard_mismatch={counts["guard_mismatch"]} '
              f'byte_mismatch={counts["byte_mismatch"]} errors={counts["errors"]}', flush=True)
        for name, detail in failures[:20]:
            print(f'threeway disagreement {name}: {detail}', file=sys.stderr, flush=True)
        return 1
    print(f'threeway lane={lane} items={counts["items"]} guard_mismatch=0 byte_mismatch=0 errors=0', flush=True)
    return 0


def main() -> None:
    if len(sys.argv) != 2 or sys.argv[1] not in ('seen', 'holdout'):
        raise SystemExit('usage: threeway.py seen|holdout')
    short = Path.home() / '.s' / f'mn-gl3-{os.getpid()}'
    short.parent.mkdir(exist_ok=True)
    if short.exists() or short.is_symlink():
        short.unlink()
    short.symlink_to(Path('.work/tmp').resolve())
    try:
        os.environ['TMPDIR'] = str(short)
        with tempfile.TemporaryDirectory(dir=short) as directory:
            status = run(Path(directory), sys.argv[1] == 'holdout')
    finally:
        short.unlink(missing_ok=True)
    sys.exit(status)


if __name__ == '__main__':
    main()
