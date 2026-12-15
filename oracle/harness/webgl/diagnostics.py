import sys
from pathlib import Path

import corpus

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from fuzzdriver import Peer


def main() -> None:
    lane = sys.argv[1]
    oracle = Peer('oracle', corpus.SCRATCH / 'oracle', 30, 65536)
    candidate = Peer('candidate', corpus.CANDIDATE, 30, 65536)
    try:
        oracle.handshake()
        candidate.handshake()
        passed = 0
        for name, request in corpus.diagnostics(lane == 'holdout'):
            expected, actual = oracle.ask(request), candidate.ask(request)
            if expected != actual:
                raise SystemExit(f'{lane}/{name}: {request!r}\nHydrogen {expected!r}\nManganese {actual!r}')
            passed += 1
        val_passed = 0
        for name, request in corpus.values(lane == 'holdout'):
            expected, actual = oracle.ask(request), candidate.ask(request)
            if expected != actual:
                raise SystemExit(f'{lane}/value/{name}: {request!r}\nHydrogen {expected[:16]!r} (len={len(expected)})\nManganese {actual[:16]!r} (len={len(actual)})')
            val_passed += 1
        oracle.finish()
        candidate.finish()
        print(f'webgl diagnostics lane={lane} passed={passed} values={val_passed}')
    finally:
        oracle.stop()
        candidate.stop()


if __name__ == '__main__':
    main()
