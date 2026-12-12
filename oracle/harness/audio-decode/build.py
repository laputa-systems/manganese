import pathlib
import subprocess

out = pathlib.Path('/work/out/chromium-wayland-release')
scratch = pathlib.Path('/lane/.work/tmp/audio-decode')
ffmpeg = out / 'obj/third_party/ffmpeg'
clang = '/opt/chromium-llvm/bin/clang'
opus = out / 'obj/third_party/opus'

subprocess.run([
    clang, '--target=x86_64-alpine-linux-musl', '-fuse-ld=lld',
    '-Wl,--thinlto-jobs=4', '-O2', '-Werror', '-ffp-contract=off',
    '-I/work/src/third_party/ffmpeg', '-I/work/src/third_party/opus/src/include',
    '/lane/oracle/harness/audio-decode/harness.c',
    '-Wl,--start-group', str(ffmpeg / 'libffmpeg_internal.a'),
    str(ffmpeg / 'libffmpeg_nasm.a'), str(opus / 'libopus.a'),
    *(str(path) for variant in ('opus_sse41', 'opus_avx2') for path in sorted((opus / variant).glob('*.o'))),
    '-Wl,--end-group', '-lm', '-o', str(scratch / 'oracle'),
], cwd=out, check=True)
