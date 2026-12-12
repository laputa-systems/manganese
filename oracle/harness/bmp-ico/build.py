import hashlib
import os
import pathlib
import shlex
import subprocess
import tempfile

out = pathlib.Path('/work/out/chromium-wayland-release')
scratch = pathlib.Path('/lane/.work/tmp/bmp-ico')
sources = pathlib.Path('/lane/oracle/harness/bmp-ico')
scratch.mkdir(parents=True, exist_ok=True)
env = dict(os.environ, TMPDIR=str(scratch))
clangxx = '/opt/chromium-llvm/bin/clang++'


def compile_flags(ninja: str) -> list[str]:
    fields = {}
    for line in (out / ninja).read_text().splitlines():
        name, _, value = line.partition(' = ')
        if name in ('defines', 'include_dirs', 'cflags', 'cflags_cc'):
            fields[name] = shlex.split(value)
    return [arg for key in ('defines', 'include_dirs', 'cflags', 'cflags_cc') for arg in fields[key]
            if not arg.startswith('-fcrash-diagnostics-dir=')]


def compile_object(source: pathlib.Path, flags: list[str]) -> str:
    content = source.read_bytes()
    digest = hashlib.sha256(('\0'.join(flags)).encode() + b'\0' + content).hexdigest()
    target = scratch / (digest + '.o')
    if not target.exists():
        print('compile', source, flush=True)
        with tempfile.NamedTemporaryFile(prefix=digest + '-', suffix='.o', dir=scratch, delete=False) as temporary:
            staged = pathlib.Path(temporary.name)
        try:
            subprocess.run([clangxx, *flags, '-c', source, '-o', staged], cwd=out, env=env, check=True)
            os.replace(staged, target)
        finally:
            staged.unlink(missing_ok=True)
    return str(target)


harness_flags = compile_flags('obj/third_party/blink/renderer/platform/image-decoders/image_decoders.ninja')
harness_flags = [flag for flag in harness_flags if flag != '-DBLINK_PLATFORM_IMPLEMENTATION=1'] + ['-DINSIDE_BLINK']
harness = compile_object(sources / 'harness.cc', harness_flags)

link_vars = {}
link = None
lines = (out / 'obj/chrome/chrome_initial.ninja').read_text(errors='replace').splitlines()
for index, line in enumerate(lines):
    if line.startswith('build ./chrome: link '):
        link = line
        for variable in lines[index + 1:]:
            if not variable.startswith('  '):
                break
            name, value = variable.split('=', 1)
            link_vars[name.strip()] = value.strip()
        break
if link is None:
    raise SystemExit('no chrome link edge')
explicit = link.split(' link ', 1)[1].split(' | ', 1)[0].split()
chrome_objects = [path for path in explicit if path.endswith('.o')]
archives = [path for path in explicit if path.endswith('.a')]
dropped = ('-Wl,--version-script=', '-Wl,--thinlto-cache-dir=', '-Wl,--thinlto-cache-policy=', '-Wl,--icf=', '-rdynamic', '-Wl,-mllvm,-enable-ext-tsp-block-placement')
ldflags = [flag for flag in shlex.split(link_vars['ldflags']) if not flag.startswith(dropped)]
ldflags += ['-Wl,--thinlto-cache-dir=' + str(scratch / 'thinlto-cache')]
host_absent = ('-lnspr4', '-lnss3', '-lnssutil3', '-lplc4', '-lplds4', '-lsmime3')
libs = [flag for flag in shlex.split(link_vars.get('libs', '')) if flag not in host_absent]


print('link harness with', len(chrome_objects), 'lazy chrome objects and', len(archives), 'archives', flush=True)
command = [clangxx, *ldflags, '-Wl,--error-limit=0', '-o', str(scratch / 'oracle'), harness,
           '-Wl,--start-lib', *chrome_objects, '-Wl,--end-lib',
           '-Wl,--start-group', *archives, '-Wl,--end-group',
           '-Wl,--start-group', *shlex.split(link_vars.get('rlibs', '')), '-Wl,--end-group', *libs]
subprocess.run(command, cwd=out, env=env, check=True)
print('built', scratch / 'oracle', flush=True)


fixture_groups = {
    'blink': pathlib.Path('/work/src/third_party/blink/renderer/platform/testing/data'),
    'skia': pathlib.Path('/work/src/third_party/skia/resources/images'),
}
for group, directory in fixture_groups.items():
    target = scratch / 'fixtures' / group
    target.mkdir(parents=True, exist_ok=True)
    for suffix in ('bmp', 'ico', 'cur'):
        for path in sorted(directory.glob(f'*.{suffix}')):
            if path.stat().st_size < 1 << 19:
                (target / path.name).write_bytes(path.read_bytes())
