import pathlib
import subprocess

out = pathlib.Path('/work/out/chromium-wayland-release')
scratch = pathlib.Path('/lane/.work/tmp/audio-decode')
ffmpeg = out / 'obj/third_party/ffmpeg'
clang = '/opt/chromium-llvm/bin/clang'
opus = out / 'obj/third_party/opus'
rust = out / 'obj/third_party/rust'
rustc = '/work/src/third_party/rust-toolchain/bin/rustc'
mp3 = scratch / 'libmp3.a'
mp3_crate = rust / 'symphonia_bundle_mp3/v0_6'
dependencies = [flag for flag in (mp3_crate / 'lib.rsp.rust').read_text().splitlines()
                if flag.startswith('-Ldependency=')]

subprocess.run([
    rustc, '--edition=2024', '--target=x86_64-unknown-linux-musl',
    '--sysroot=local_rustc_sysroot', '--crate-type=staticlib', '-Copt-level=3',
    '-Clinker-plugin-lto', '-Zsplit-lto-unit', '-Zexternal-clangrt',
    '-Zunstable-options', '-Cpanic=immediate-abort',
    *dependencies,
    '--extern', f'symphonia_core={rust}/symphonia_core/v0_6/lib/libsymphonia_core_lib.rlib',
    '--extern', f'symphonia_bundle_mp3={mp3_crate}/lib/libsymphonia_bundle_mp3_lib.rlib',
    '/lane/oracle/harness/audio-decode/mp3.rs', '-o', str(mp3),
], cwd=out, check=True)

subprocess.run([
    clang, '--target=x86_64-alpine-linux-musl', '-fuse-ld=lld',
    '-Wl,--thinlto-jobs=4', '-O2', '-Werror', '-ffp-contract=off',
    '-I/work/src/third_party/ffmpeg', '-I/work/src/third_party/opus/src/include',
    '/lane/oracle/harness/audio-decode/harness.c',
    '-Wl,--start-group', str(mp3), str(ffmpeg / 'libffmpeg_internal.a'),
    str(ffmpeg / 'libffmpeg_nasm.a'), str(opus / 'libopus.a'),
    *(str(path) for variant in ('opus_sse41', 'opus_avx2') for path in sorted((opus / variant).glob('*.o'))),
    '-Wl,--end-group', '-lm', '-o', str(scratch / 'oracle'),
], cwd=out, check=True)
