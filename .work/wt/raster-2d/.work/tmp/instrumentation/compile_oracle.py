from pathlib import Path
import os, shlex, subprocess
out = Path('/work/out/chromium-wayland-release')
values = {}
for line in (out / 'obj/cc/paint/paint.ninja').read_text().splitlines():
    for name in ('defines', 'include_dirs', 'cflags', 'cflags_cc'):
        if line.startswith(name + ' = '):
            values[name] = shlex.split(line.split(' = ', 1)[1])
args = sum((values[name] for name in ('defines', 'include_dirs', 'cflags', 'cflags_cc')), [])
args = [arg for arg in args if not arg.startswith('-fcrash-diagnostics-dir=')]
subprocess.run(['/opt/chromium-llvm/bin/clang++', *args, '-c', '/oracle/paint_oracle.cc', '-o', '/tmp/oracle.o'], cwd=out, env=dict(os.environ, TMPDIR='/tmp'), check=True)
