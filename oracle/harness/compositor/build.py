import os
from pathlib import Path
import shlex
import subprocess

out = Path('/work/out/chromium-wayland-release')
lane = Path('/lane/.work/tmp/compositor')
clang = '/opt/chromium-llvm/bin/clang++'


def variables(lines: list[str]) -> dict[str, list[str]]:
    return {
        name.strip(): shlex.split(value.strip().replace('$:', ':'))
        for line in lines if ' = ' in line and not line.lstrip().startswith('build ')
        for name, value in [line.split(' = ', 1)]
    }


flags = variables((out / 'obj/components/viz/service/service.ninja').read_text().splitlines())
args = [arg for key in ('defines', 'include_dirs', 'cflags', 'cflags_cc')
        for arg in flags[key] if not arg.startswith('-fcrash-diagnostics-dir=')]
obj = lane / 'harness.o'
env = dict(os.environ, TMPDIR=str(lane))
status = subprocess.run([clang, *args, '-isystem', '../../src/build/config/musl-compat/include',
                         '-c', '/lane/oracle/harness/compositor/harness.cc', '-o', obj],
                        cwd=out, env=env).returncode
if status:
    raise SystemExit(f'Chromium harness compile exited {status}')

lines = (out / 'obj/chrome/chrome_initial.ninja').read_text().splitlines()
edge, = [line for line in lines if line.startswith('build ./chrome: link ')]
objects = edge.split(' link ', 1)[1].split(' | ', 1)[0].split()
flags = variables(lines[lines.index(edge) + 1:])
ldflags = [flag for flag in flags['ldflags']
           if not flag.startswith('-Wl,--thinlto-') and flag != '-rdynamic']
direct = [obj for obj in objects if obj.endswith('.o')]
archives = [obj for obj in objects if obj.endswith('.a')]
if len(direct) + len(archives) != len(objects):
    raise ValueError('unexpected Chrome link input')
status = subprocess.run([clang, *ldflags, '-Wl,--thinlto-jobs=4', '-Wl,--threads=4',
                         '-o', lane / 'oracle', obj,
                         '-Wl,--start-lib', *direct, '-Wl,--end-lib',
                         '-Wl,--start-group', *archives, *flags.get('rlibs', []), '-Wl,--end-group', *flags['libs']],
                        cwd=out, env=env).returncode
if status:
    raise SystemExit(f'Chromium harness link exited {status}')
