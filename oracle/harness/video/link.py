import hashlib
import os
import shlex
from pathlib import Path
import subprocess

here = Path(__file__).parent
root = Path('/lane/.work/tmp/video')
os.environ['TMPDIR'] = str(root)
llvm = Path('/opt/chromium-llvm/bin')
src = Path('../../src/third_party')


def run(*args: str | Path) -> None:
    subprocess.run(args, check=True)


def digest(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


for codec, library, headers in [
    ('av1', 'dav1d', ['libdav1d/include']),
    ('vpx', 'libvpx', ['source/libvpx']),
    ('h264', 'ffmpeg', ['chromium/config/Chrome/linux/x64', '.']),
]:
    flags = [llvm / 'clang', '--target=x86_64-alpine-linux-musl', '-O2', '-fPIC',
             '-DENTRY=mn_' + codec, *['-I' + str(src / library / h) for h in headers]]
    base = Path('obj/third_party') / library
    for name in ('first', 'second'):
        build = root / name
        bridge = build / f'{codec}.o'
        if codec == 'h264':
            line, = (line for line in (root / 'commands').read_text().splitlines()
                     if line.endswith('/allcodecs.o'))
            args = shlex.split(line)[1:]
            obj = build / args[-1]
            args[args.index('-MF') + 1] = str(obj) + '.d'
            args[-1] = str(obj)
            run(args[0], '-I' + str(here), *args[1:])
        run(*flags, '-c', here / f'{codec}.c', '-o', bridge)
        combined = build / f'{codec}-decoder.o'
        trace = build / f'{codec}.tsv'
        objects = sorted((build / base).glob('*/*.o'))
        run(llvm / 'ld.lld', '-r', '--gc-sections', '-u', 'mn_' + codec,
            '--thinlto-jobs=4', '--why-extract=' + str(trace),
            '-o', combined, bridge, '--start-lib', *objects, '--end-lib')
        run(llvm / 'llvm-objcopy', '--keep-global-symbol=mn_' + codec, combined)
        archive = build / f'libmn_{codec}.a'
        archive.unlink(missing_ok=True)
        run(llvm / 'llvm-ar', 'rcsD', archive, combined)
        elf = subprocess.check_output([llvm / 'llvm-readelf', '-hlWd', combined], text=True)
        if 'REL (Relocatable file)' not in elf or 'INTERP' in elf or 'NEEDED' in elf:
            raise ValueError(elf)
        print(name, archive.name, digest(archive), flush=True)
        if digest(archive) != digest(root / 'first' / archive.name):
            raise ValueError('non-reproducible archive')
    opus = Path('obj/third_party/opus')
    audio = [*sorted(opus.glob('opus_*/*.o')), opus / 'libopus.a'] if codec == 'h264' else []
    run(*flags, '-fuse-ld=lld', '-Wl,--thinlto-jobs=4', '-pthread', here / 'oracle.c',
        here / f'{codec}.c', '-Wl,--start-lib', *sorted(base.glob('*intrinsics*/*.o')),
        '-Wl,--end-lib', '-Wl,--start-group', *sorted(base.glob('*.a')), *audio, '-Wl,--end-group',
        '-o', root / f'oracle-{codec}')
