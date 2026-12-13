import os
from pathlib import Path
import re
import shlex
import subprocess
import sys

sys.path.insert(0, '/lane/oracle/harness/blink-embed')
from reference import embed_font_assets
sys.path.insert(0, '/work/src/tools/grit')
from grit.format.data_pack import ReadDataPack

out = Path('/work/out/chromium-wayland-release')
lane = Path('/lane/.work/tmp/svg')
clang = '/opt/chromium-llvm/bin/clang++'


def variables(lines: list[str]) -> dict[str, list[str]]:
    return {
        name.strip(): shlex.split(value.strip().replace('$:', ':'))
        for line in lines if ' = ' in line and not line.lstrip().startswith('build ')
        for name, value in [line.split(' = ', 1)]
    }


flags = variables((out / 'obj/third_party/blink/renderer/core/core.ninja').read_text().splitlines())
args = [arg for key in ('defines', 'include_dirs', 'cflags', 'cflags_cc')
        for arg in flags[key] if not arg.startswith('-fcrash-diagnostics-dir=')]
embed_font_assets(lane.parent / 'font-match/assets', lane)
args.extend(['-I' + str(lane), '-I' + str(out), '-I../../src/third_party/fontconfig/include', '-Wno-c23-extensions'])
obj = lane / 'harness.o'
env = dict(os.environ, TMPDIR=str(lane))
status = subprocess.run([clang, *args, '-isystem', '../../src/build/config/musl-compat/include',
                         '-c', '/lane/oracle/harness/svg/harness.cc', '-o', obj],
                        cwd=out, env=env).returncode
if status:
    raise SystemExit(f'Chromium harness compile exited {status}')

resources = ReadDataPack(str(out / 'resources.pak')).resources
ids = (out / 'gen/third_party/blink/public/resources/grit/blink_resources.h').read_text()
cases = []
for name in ('HTML', 'QUIRKS', 'SVG'):
    match = re.search(rf'^#define IDR_UASTYLE_{name}_CSS (\d+)$', ids, re.MULTILINE)
    if not match:
        raise ValueError(f'missing Blink stylesheet {name}')
    key = int(match[1])
    packed = resources[key]
    if packed[:2] != bytes([0x1e, 0x9b]):
        raise ValueError(f'unexpected {name} stylesheet encoding')
    css = subprocess.run([out / 'brotli', '-d', '-c'], input=packed[8:], stdout=subprocess.PIPE,
                         env=env, check=True).stdout
    if len(css) != int.from_bytes(packed[2:8], 'little') or not css.isascii():
        raise ValueError(f'invalid {name} stylesheet')
    (lane / f'{name}.css').write_bytes(css)
    cases.append(f'case {key}: {{ static constexpr char data[] = {{\n#embed "{name}.css"\n, 0}}; return data; }}')

source = Path('/lane/oracle/harness/blink-embed/bridge.cc').read_text()
marker = '  explicit BridgePlatform('
if source.count(marker) != 1:
    raise ValueError('unexpected Blink bridge platform')
method = 'std::string GetDataResourceString(int id) override { switch (id) {\n'
method += '\n'.join(cases) + '\ndefault: return {}; } }\n'
(lane / 'bridge.cc').write_text(source.replace(marker, method + marker))
bridge = lane / 'bridge.o'
subprocess.run([clang, *args, '-UINSIDE_BLINK', '-c', lane / 'bridge.cc', '-o', bridge],
               cwd=out, env=env, check=True)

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
status = subprocess.run([clang, *ldflags, '-Wl,--thinlto-cache-dir=' + str(lane / 'cache'), '-Wl,--thinlto-jobs=4', '-Wl,--lto-O0', '-Wl,--lto-CGO0', '-Wl,--threads=4',
                         '-o', lane / 'oracle', obj, bridge,
                         '-Wl,--start-lib', *direct, '-Wl,--end-lib',
                         '-Wl,--start-group', *archives, *flags.get('rlibs', []), '-Wl,--end-group', *flags['libs']],
                        cwd=out, env=env).returncode
if status:
    raise SystemExit(f'Chromium harness link exited {status}')
