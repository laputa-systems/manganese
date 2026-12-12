import hashlib
import os
import pathlib
import tempfile

from corpus import ORACLE, WORK, glyph_run, load_fonts, records

import fuzzdriver

store = pathlib.Path(os.environ.get('MANGANESE_STORE', pathlib.Path.home() / '.local/share/manganese/store')) / 'sha256'
store.mkdir(parents=True, exist_ok=True)


def save(data):
    digest = hashlib.sha256(data).hexdigest()
    path = store / digest
    if not path.exists():
        with tempfile.NamedTemporaryFile(dir=WORK) as staging:
            staging.write(data)
            staging.flush()
            try:
                os.link(staging.name, path)
            except FileExistsError:
                pass
    if path.read_bytes() != data:
        raise ValueError(f'incorrect contents at {path}')
    return digest, len(data)


peer = fuzzdriver.Peer('oracle', str(ORACLE.resolve()), 30, 4 * 1024 * 1024)
entries = {}
try:
    peer.handshake()
    for lane, name, request in records(load_fonts()):
        digest = hashlib.sha256(request).hexdigest()
        if digest in entries:
            if entries[digest][0] != lane:
                raise ValueError(f'{name} is duplicated across corpus lanes')
            continue
        response = peer.ask(request)
        if response[:1] == b'\0':
            glyph_run(response)
        elif response not in (b'\1', b'\2'):
            raise ValueError(f'{name}: unexpected response {response.hex()}')
        entries[digest] = (lane, name, *save(request), *save(response))
    peer.finish()
finally:
    peer.stop()

lock = pathlib.Path('goldens.lock')
existing = [line for line in lock.read_text().splitlines() if not line.startswith('shaping ')]
rows = ['shaping ' + ' '.join(map(str, row)) for row in sorted(entries.values())]
staging_lock = WORK / 'goldens.lock'
staging_lock.write_text('\n'.join(existing + rows) + '\n')
staging_lock.replace(lock)
print(f'recorded {len(rows)} shaping records')
