from pathlib import Path
import os, shlex, subprocess
out = Path('/work/out/chromium-wayland-release')
lines = (out / 'obj/chrome/chrome_initial.ninja').read_text().splitlines()
for index, line in enumerate(lines):
    if line.startswith('build ./chrome: link '):
        break
else:
    raise RuntimeError('missing production link edge')
explicit = line.split(' link ', 1)[1].split(' | ', 1)[0].split()
if explicit.count('obj/cc/paint/libcc_paint.a') != 1:
    raise RuntimeError('unexpected cc paint archive')
variables = {}
for variable in lines[index + 1:]:
    if not variable.startswith('  '):
        break
    name, value = variable.split('=', 1)
    variables[name.strip()] = value.strip()
ldflags = [flag for flag in shlex.split(variables['ldflags']) if not flag.startswith(('-Wl,--thinlto-cache-dir=', '-Wl,--thinlto-cache-policy='))]
ldflags += ['-Wl,--thinlto-cache-dir=/tmp/thinlto', '-Wl,--thinlto-jobs=1', '-Wl,--threads=1']
command = ['/opt/chromium-llvm/bin/clang++', *ldflags, '-o', '/output/chrome', '/input/display_item_list.o', '/input/paint_op.o', *explicit, *shlex.split(variables.get('rlibs', '')), *shlex.split(variables.get('libs', ''))]
subprocess.run(command, cwd=out, env=dict(os.environ, TMPDIR='/tmp'), check=True)
