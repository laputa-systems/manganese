import pathlib
import shutil
import subprocess
import tempfile

from corpus import FONTS, HB

out = pathlib.Path('/work/out/chromium-wayland-release')
source = pathlib.Path('/work/src')
destination = pathlib.Path('/lane/.work/tmp/shaping')
response = (out / 'obj/third_party/harfbuzz/harfbuzz_rust.rsp.rust').read_text().splitlines()
search = [arg for arg in response if arg.startswith('-Ldependency=')]
externs = [f'--extern={arg}' for index, arg in enumerate(response) if index and response[index - 1] == '--extern']
native = [arg for arg in response if arg.startswith('-Clink-arg=')]
command = [
    str(source / 'third_party/rust-toolchain/bin/rustc'),
    '--edition=2024',
    '--target=x86_64-unknown-linux-musl',
    '--sysroot=local_rustc_sysroot',
    '-Zunstable-options',
    '-Cpanic=immediate-abort',
    '-Clink-self-contained=no',
    '-Clinker-plugin-lto',
    '-Zsplit-lto-unit',
    '-Zexternal-clangrt',
    '-Copt-level=2',
    '-Clinker=/opt/chromium-llvm/bin/clang',
    '-Clink-arg=--target=x86_64-alpine-linux-musl',
    '-Clink-arg=-fuse-ld=lld',
    *search,
    *externs,
    *native,
    '/lane/oracle/harness/shaping/oracle.rs',
]
fixtures = destination / 'fonts'
fixtures.mkdir(exist_ok=True)
font_sources = {**FONTS, 'emoji-subset': f'{HB}/api/fonts/NotoColorEmoji.subset.ttf'}
with tempfile.TemporaryDirectory(dir=destination) as stage_path:
    stage = pathlib.Path(stage_path)
    for name, relative_path in font_sources.items():
        shutil.copyfile(source / relative_path, stage / name)
    oracle = stage / 'oracle'
    status = subprocess.run([*command, '-o', str(oracle)], cwd=out, check=False).returncode
    if status:
        raise SystemExit(status)
    for name in font_sources:
        (stage / name).replace(fixtures / name)
    oracle.replace(destination / 'oracle')
