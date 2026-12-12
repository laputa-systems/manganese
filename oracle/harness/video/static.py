from pathlib import Path
from subprocess import check_output
from corpus import STORE, blob

root = Path('.work/tmp')
STORE.mkdir(parents=True, exist_ok=True)
pins = Path('crates/video-frame/archives.sha256').read_text().splitlines()
for codec in ('av1', 'vpx', 'h264'):
    archive = root / f'video/first/libmn_{codec}.a'
    binary = root / f'target/x86_64-unknown-linux-musl/debug/video-{codec}'
    native = check_output(['llvm-readelf', '-hldW', archive], text=True)
    if native.count('REL (Relocatable file)') != 1 or 'INTERP' in native or 'NEEDED' in native:
        raise ValueError(archive)
    elf = check_output(['llvm-readelf', '-hldW', binary], text=True)
    if ('DYN (' not in elf or not any('(FLAGS_1)' in line and 'PIE' in line.split() for line in elf.splitlines())
            or 'interpreter: /lib/ld-musl-x86_64.so.1]' not in elf
            or elf.count('NEEDED') != 1 or '[libc.musl-x86_64.so.1]' not in elf):
        raise ValueError(binary)
    digest = blob(archive.read_bytes()).split()[0]
    if f'{digest}  {archive.name}' not in pins:
        raise ValueError(f'{archive} digest mismatch')
    print(codec, digest, 'static archive, musl-only PIE')
