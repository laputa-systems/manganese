"""Link the raster oracle against the pinned read-only Chromium production objects."""

import os
from pathlib import Path
import shlex
import subprocess

out = Path('/work/out/chromium-wayland-release')
if (Path('/work/metadata/capture-series').read_text().strip()
        != '089df5777ac1867ec40d4e7548257211804d60d7e48264d8a65f743000d88100'):
    raise RuntimeError('source volume has the wrong capture series')
if 'MAJOR=156\n' not in Path('/work/src/chrome/VERSION').read_text():
    raise RuntimeError('source volume has the wrong Chromium version')
scratch = Path('/tmp/raster-oracle')
scratch.mkdir()
env = dict(os.environ, TMPDIR=str(scratch), KACHE_DISABLED='1')
clang = '/opt/chromium-llvm/bin/clang++'
values = {}
for line in (out / 'obj/cc/paint/paint.ninja').read_text().splitlines():
    for name in ('defines', 'include_dirs', 'cflags', 'cflags_cc'):
        if line.startswith(name + ' = '):
            values[name] = shlex.split(line.split(' = ', 1)[1])
args = sum((values[name] for name in ('defines', 'include_dirs', 'cflags', 'cflags_cc')), [])
args = [arg for arg in args if not arg.startswith('-fcrash-diagnostics-dir=')]
subprocess.run([clang, *args, '-c', '/input/paint_oracle.cc', '-o', str(scratch / 'harness.o')], cwd=out, env=env, check=True)
link = None
variables = {}
lines = (out / 'obj/chrome/chrome_initial.ninja').read_text().splitlines()
for index, line in enumerate(lines):
    if line.startswith('build ./chrome: link '):
        link = line
        for variable in lines[index + 1:]:
            if not variable.startswith('  '):
                break
            name, value = variable.split('=', 1)
            variables[name.strip()] = value.strip()
        break
if link is None:
    raise RuntimeError('no production chrome link edge')
explicit = link.split(' link ', 1)[1].split(' | ', 1)[0].split()
objects = [path for path in explicit if path.endswith('.o')]
archives = [path for path in explicit if path.endswith('.a')]
dropped = ('-Wl,--version-script=', '-Wl,--thinlto-cache-dir=', '-Wl,--thinlto-cache-policy=',
           '-Wl,--icf=', '-rdynamic', '-Wl,-mllvm,-enable-ext-tsp-block-placement')
ldflags = [flag for flag in shlex.split(variables['ldflags']) if not flag.startswith(dropped)]
ldflags.extend(['-Wl,--thinlto-cache-dir=' + str(scratch / 'thinlto'), '-Wl,--thinlto-jobs=1', '-Wl,--threads=1'])
command = [clang, *ldflags, '-Wl,--error-limit=0', '-o', str(scratch / 'oracle'), str(scratch / 'harness.o'),
           '-Wl,--start-lib', *objects, '-Wl,--end-lib', '-Wl,--start-group', *archives, '-Wl,--end-group',
           '-Wl,--start-group', *shlex.split(variables.get('rlibs', '')), '-Wl,--end-group',
           *shlex.split(variables.get('libs', ''))]
print('linking', len(objects), 'production objects and', len(archives), 'archives', flush=True)
subprocess.run(command, cwd=out, env=env, check=True)
subprocess.run([str(scratch / 'oracle'), '/output/clip.ccpaint', '/output/clip.rgba'], cwd=out, env=env, check=True)
subprocess.run([str(scratch / 'oracle'), '/output/transparent.ccpaint', '/output/transparent.rgba', 'transparent'], cwd=out, env=env, check=True)
