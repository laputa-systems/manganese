import os
from pathlib import Path
import re
import shlex
import subprocess

out = Path('/work/out/chromium-wayland-release')
lane = Path('/lane/.work/tmp/mojo')
env = dict(os.environ, TMPDIR=str(lane))
clang = '/opt/chromium-llvm/bin/clang++'

def variables(path: Path) -> dict[str, list[str]]:
    return {key: shlex.split(value.replace('$:', ':'))
            for line in path.read_text().splitlines()
            if (match := re.fullmatch(r' *(\w+) = (.*)', line))
            for key, value in [match.groups()]
            if key in ('defines', 'include_dirs', 'cflags', 'cflags_cc', 'ldflags', 'libs', 'rlibs')}

bindings = out / 'obj/mojo/public/cpp/bindings/bindings_base.ninja'
compile_flags = variables(bindings)
args = [arg for key in ('defines', 'include_dirs', 'cflags', 'cflags_cc')
        for arg in compile_flags[key] if not arg.startswith('-fcrash-diagnostics-dir=')]
viz = 'obj/services/viz/public/mojom/mojom_shared_cpp_sources'
args.extend(variables(out / f'{viz}.ninja')['include_dirs'])
args.extend(variables(out / 'obj/services/viz/public/mojom/mojom.ninja')['include_dirs'])
obj = str(lane / 'harness.o')
subprocess.run([clang, *args, '-isystem', '../../src/build/config/musl-compat/include',
                '-c', '/lane/oracle/harness/mojo/harness.cc', '-o', obj],
               cwd=out, env=env, check=True)

benchmark = out / 'obj/skia/image_operations_bench.ninja'
link_flags = variables(benchmark)
ldflags = [flag for flag in link_flags['ldflags']
           if not flag.startswith('-Wl,--thinlto-') and flag != '-rdynamic']
edge = next(line for line in benchmark.read_text().splitlines()
            if line.startswith('build ./image_operations_bench: link '))
items = edge.split(' | ', 1)[0].split()[3:]
prefixes = ('obj/base/', 'obj/buildtools/third_party/lib', 'obj/build/rust/',
            'obj/third_party/perfetto/', 'obj/third_party/abseil-cpp/',
            'obj/third_party/crashpad/', 'obj/third_party/boringssl/', 'obj/third_party/zlib/')
support = [item for item in items if item.startswith(prefixes)]
mojo = [str(path.relative_to(out)) for path in sorted((out / 'obj/mojo').rglob('*.a'))]
ipcz = [str(path.relative_to(out)) for path in sorted((out / 'obj/third_party/ipcz/src').rglob('*.o'))
        if path.parent.name in ('ipcz', 'impl', 'util')]
core = [str(path.relative_to(out)) for path in sorted((out / 'obj/mojo/core/impl_for_embedder').glob('*.o'))]
generated = [f'{viz}/{name}.mojom-shared.o' for name in ('compositor_frame_sink', 'begin_frame_args')]
generated.append('obj/mojo/public/interfaces/bindings/bindings_shared_cpp_sources/'
                 'interface_control_messages.mojom-shared.o')
objects = [*core, *ipcz, *generated, *(item for item in support if item.endswith('.o'))]
archive = str(lane / 'oracle-support.a')
Path(archive).unlink(missing_ok=True)
subprocess.run(['/opt/chromium-llvm/bin/llvm-ar', 'rcsT', archive, *objects], cwd=out, env=env, check=True)
subprocess.run([clang, *ldflags, '-Wl,--thinlto-jobs=3', '-o', str(lane / 'oracle'), obj,
                '-Wl,--start-group', *mojo, archive,
                *(item for item in support if item.endswith('.a')), *link_flags['rlibs'],
                '-Wl,--end-group', *link_flags['libs']], cwd=out, env=env, check=True)
