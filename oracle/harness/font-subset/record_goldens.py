import pathlib
import tempfile

from fixtures import ORACLE, SCRATCH, STORE, cases, load_fonts
from record import blob

from fuzzdriver import Peer


def main() -> None:
    STORE.mkdir(parents=True, exist_ok=True)
    fonts = load_fonts()
    rows = []
    oracle = Peer('record-font-subset', ORACLE, 30, 1 << 20)
    try:
        oracle.handshake()
        for lane, name, payload in cases(fonts):
            reply = oracle.ask(payload)
            rows.append(f'font-subset {lane} {name} {blob(STORE, payload)} {blob(STORE, reply)}\n')
        oracle.finish()
    finally:
        oracle.stop()

    lock = pathlib.Path('goldens.lock')
    retained = [row for row in lock.read_text().splitlines(keepends=True) if not row.startswith('font-subset ')]
    with tempfile.TemporaryDirectory(dir=SCRATCH, prefix='record-') as work:
        replacement = pathlib.Path(work) / lock.name
        replacement.write_text(''.join(retained + rows))
        replacement.chmod(lock.stat().st_mode & 0o777)
        replacement.replace(lock)
    print(f'recorded {len(rows)} font subset goldens')


if __name__ == '__main__':
    main()
