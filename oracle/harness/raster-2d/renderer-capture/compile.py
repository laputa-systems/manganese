from pathlib import Path
import os, shlex, subprocess
out = Path('/work/out/chromium-wayland-release')
env = dict(os.environ, TMPDIR='/tmp/raster-instrument', KACHE_DISABLED='1')
subprocess.run(['python3', '-B', '/input/prepare.py'], check=True, env=env)
values = {}
for line in (out / 'obj/cc/paint/paint.ninja').read_text().splitlines():
    for name in ('defines', 'include_dirs', 'cflags', 'cflags_cc'):
        if line.startswith(name + ' = '):
            values[name] = shlex.split(line.split(' = ', 1)[1])
args = sum((values[name] for name in ('defines', 'include_dirs', 'cflags', 'cflags_cc')), [])
args = [arg for arg in args if not arg.startswith('-fcrash-diagnostics-dir=')]
for name in ('display_item_list', 'paint_op'):
    subprocess.run(['/opt/chromium-llvm/bin/clang++', *args, '-c', '/tmp/raster-instrument/' + name + '.cc', '-o', '/output/' + name + '.o'], cwd=out, env=env, check=True)
