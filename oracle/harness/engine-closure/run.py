"""Reduce a pinned test-web build and replay local documents with no host library mounts."""

import argparse
from collections import Counter
from contextlib import ExitStack
from dataclasses import dataclass, field
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import sys
import tempfile

WPT = Path(__file__).resolve().parents[1] / 'wpt'
sys.path.insert(0, str(WPT))
import capture
import local

RELEASE = Path('Build/release')
DEPS = Path('Build/release-deps/x64-linux-dynamic/lib')
BINARY = RELEASE / 'bin/test-web'
HELPERS = RELEASE / 'libexec'
PYTHON = Path('/usr/bin/python3')
LOADER = Path('/lib/ld-musl-x86_64.so.1')
HOST = [Path(p) for p in ['/usr', '/lib', '/etc/ssl/certs', '/etc/ssl/openssl.cnf', '/etc/fonts', '/etc/localtime']]
LINKS = ['Fixtures', 'test-web', 'Text/input/wpt-import/_wpttools', 'Ref/input/wpt-import/fonts']


def verify(source: Path) -> None:
    revision = (WPT / 'ladybird.rev').read_text().strip()
    def git(*args: str) -> str:
        return subprocess.check_output(['git', '--no-optional-locks', '-C', source, *args], text=True,
                                       env=dict(os.environ, GIT_NO_LAZY_FETCH='1', GIT_ALLOW_PROTOCOL=''), timeout=30)
    if git('rev-parse', 'HEAD').strip() != revision or git('status', '--porcelain'):
        raise ValueError(f'expected clean Ladybird {revision}')
    if (source / RELEASE / 'COMMIT').read_text().strip() != revision:
        raise ValueError('wrong build revision')
    print('Ladybird', revision, 'test-web', local.digest(source / BINARY), flush=True)


def fixtures(source: Path, work: Path) -> dict[str, str]:
    tree = work / 'tests'
    for kind in ['Accessibility', 'Layout', 'Ref', 'Crash', 'Screenshot', 'Text']:
        (tree / kind / 'input').mkdir(parents=True)
    (tree / 'Text/expected').mkdir()
    for name in LINKS:
        link = tree / name
        link.parent.mkdir(parents=True, exist_ok=True)
        link.symlink_to(source / 'Tests/LibWeb' / name)
    expected, _ = local.fixtures(tree / 'Text/input')
    # LibWebView/Application.cpp starts the decoder capability query one second after GPU discovery.
    probe = 'video-capability.html'
    (tree / 'Text/input' / probe).write_text("""<!doctype html><script>
        addEventListener('load', () => setTimeout(() => {
            const video = document.createElement('video');
            const answer = video.canPlayType('video/webm; codecs="vp9"');
            const valid = ['', 'maybe', 'probably'].includes(answer) && video.canPlayType('invalid') === '';
            internals.signalTestIsDone(valid ? 'valid' : 'invalid');
        }, 2000));
    </script>""")
    expected[probe] = 'valid'
    target = tree / 'Ref/expected'
    target.mkdir()
    (tree / 'Ref/input/live.html').write_text(
        '<!doctype html><link rel=match href="../expected/green.html">'
        '<link rel=mismatch href="../expected/red.html"><body>'
        '<script>document.body.appendChild(document.createElement("div")).style.cssText='
        '"width:64px;height:31px;background:green"</script>')
    for color in ['green', 'red']:
        (target / f'{color}.html').write_text(f'<!doctype html><div style="width:64px;height:31px;background:{color}"></div>')
    return expected


@dataclass
class Trace:
    opened: set[Path] = field(default_factory=set)
    executed: Counter[Path] = field(default_factory=Counter)
    mapped: set[Path] = field(default_factory=set)
    processes: int = 1
    binds: int = 0
    terminations: dict[str, str] = field(default_factory=dict)

    def record_file(self, line: str) -> None:
        if line.startswith(('open(', 'openat(')):
            if match := re.search(r' = \d+<(/[^>]+)>$', line):
                self.opened.add(Path(match[1]))
        elif line.startswith(('execve(', 'execveat(')) and line.endswith(' = 0'):
            match = re.match(r'execve\("([^"]+)"|execveat\(\d+<([^>]+)>', line)
            if not match:
                raise ValueError(line)
            self.executed[Path(match[1] or match[2])] += 1
        elif line.startswith('mmap(') and ('PROT_EXEC' in line or '.so' in line) and ' = 0x' in line:
            if match := re.search(r'\d+<(/[^>]+)>', line):
                self.mapped.add(Path(match[1]))


def observe(work: Path) -> Trace:
    trace = Trace()
    logs = sorted(work.glob('trace.*'))
    for log in logs:
        lines = log.read_text().splitlines()
        if not lines or not lines[-1].startswith(('+++ killed by ', '+++ exited with ')):
            raise ValueError(f'missing task exit in {log}')
        if lines[-1] != '+++ exited with 0 +++':
            trace.terminations[log.name] = lines[-1]
        for line in lines:
            trace.record_file(line)
            if line.startswith(('clone(', 'clone3(', 'fork(', 'vfork(')) and 'CLONE_THREAD' not in line:
                if re.search(r' = [1-9]\d*$', line):
                    trace.processes += 1
            elif line.startswith('connect(') and 'AF_INET' in line:
                raise ValueError(f'unexpected network connection: {line}')
            elif line.startswith('bind(') and 'AF_INET' in line and line.endswith(' = 0'):
                trace.binds += 1
    if not trace.binds or not trace.executed[PYTHON] or not trace.mapped:
        raise ValueError('missing fixture listener, Python or executable mappings')
    (work / 'observed.json').write_text(json.dumps({
        'opened': sorted(map(str, trace.opened)), 'mapped': sorted(map(str, trace.mapped)),
        'executed': {str(p): n for p, n in trace.executed.items()},
        'starts': trace.processes, 'binds': trace.binds, 'traced_tasks': len(logs),
        'abnormal_task_exits': trace.terminations,
    }, indent=2) + '\n')
    print(work.name, 'exec', {p.name: count for p, count in trace.executed.items()},
          'process starts', trace.processes, 'INET binds', trace.binds, 'INET connects 0', flush=True)
    if trace.terminations:
        print(work.name, 'abnormal task exits', trace.terminations, flush=True)
    else:
        print(work.name, 'clean task exits', len(logs), flush=True)
    return trace


def instrumentation(stage: Path, cleanup: ExitStack) -> list[str]:
    tracer = '/usr/bin/strace'
    paths = subprocess.check_output([LOADER, '--list', tracer], env={}, text=True, timeout=10)
    mounts = []
    for path in [tracer, *re.findall(r'=> (/\S+)', paths)]:
        destination = inside(stage, Path(path))
        if not destination.exists():
            destination.touch(exist_ok=False)
            cleanup.callback(destination.unlink)
            mounts.extend(['--ro-bind', path, path])
    return mounts


def check_exit(code: int, output: str, binary: Path, missing: str | None) -> None:
    if missing is not None:
        expected = f'Error loading shared library {missing}: No such file or directory (needed by {binary})'
        if code != 127 or output.splitlines()[:1] != [expected]:
            raise RuntimeError(f'expected a loader refusal for {missing}, got {code}: {output[:512]}')
        return
    if code:
        raise RuntimeError(f'{binary} exit {code}: {output[-1024:]}')
    for line in output.splitlines():
        if re.search(r'Failed to read (?:HTTPS )?echo server port', line):
            raise RuntimeError(f'{binary} fixture startup: {line[:512]}')


def check_status(status: str, count: int) -> None:
    expected = [
        'reason: completed', f'completed: {count}/{count}', f'pass: {count}', 'fail: 0',
        'timeout: 0', 'crashed: 0', 'skipped: 0', 'remaining: 0', 'active views:',
    ]
    lines = status.splitlines()
    if count < 1 or lines[:len(expected)] != expected:
        raise RuntimeError(f'incomplete or inconsistent test-web results: {status[:512]}')
    for line in lines[len(expected):]:
        if not re.fullmatch(r'  - View [0-9]+ \(pid [0-9]+\): .* \(no active test\)', line):
            raise RuntimeError(f'unexpected final view status: {line[:512]}')


def replay(source: Path, work: Path, stage: Path | None, *, trace: bool, missing: str | None = None,
           direct: bool = False) -> Trace | None:
    expected = fixtures(source, work)
    env = {'PATH': '/usr/bin', 'PYTHONDONTWRITEBYTECODE': '1', 'PYTHONPYCACHEPREFIX': '/work/cache',
           'LADYBIRD_SOURCE_DIR': str(source), 'LD_LIBRARY_PATH': f'{source / RELEASE}/lib:{source / DEPS}'}
    for key in ['HOME', 'XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'XDG_CACHE_HOME', 'XDG_RUNTIME_DIR', 'TMPDIR']:
        (work / key).mkdir(mode=0o700)
        env[key] = '/work/' + key
    command = ['bwrap', '--die-with-parent', '--unshare-all', '--clearenv']
    if stage is None:
        for path in [*HOST, source]:
            command += ['--ro-bind', str(path), str(path)]
    else:
        command += ['--ro-bind', str(stage), '/']
    command += ['--dev', '/dev', '--proc', '/proc', '--tmpfs', '/tmp', '--bind', str(work), '/work',
                '--chdir', str(source)]
    for key, value in env.items():
        command += ['--setenv', key, value]
    command += ['--']
    if trace:
        command += ['/usr/bin/strace', '-ff', '-y', '-s', '1024', '-o', '/work/trace', '-e',
                    'trace=open,openat,execve,execveat,connect,bind,clone,clone3,fork,vfork,mmap,'
                    'prctl,kill,tkill,tgkill,pidfd_send_signal,wait4,waitid']
    command += [str(source / BINARY), '--python-executable', str(PYTHON), '--test-path', '/work/tests',
                '--results-dir', '/work/results', '--test-concurrency', '1', '--rebaseline']
    if direct:
        command.append('--disable-zygote')
    with ExitStack() as cleanup, (work / 'output').open('wb') as out:
        if trace and stage is not None:
            position = command.index('--dev')
            command[position:position] = instrumentation(stage, cleanup)
        result = subprocess.run(command, stdin=subprocess.DEVNULL, stdout=out, stderr=subprocess.STDOUT, timeout=90)
    output = (work / 'output').read_text(errors='replace')
    check_exit(result.returncode, output, source / BINARY, missing)
    if missing is not None:
        print('negative', missing, 'missing, loader exit 127')
        return None
    check_status((work / 'results/harness-status.txt').read_text(), len(expected) + 1)
    files = work / 'tests/Text/expected'
    actual = {p.stem + '.html': p.read_text().rstrip('\n') for p in files.glob('*.txt')}
    if actual != expected:
        raise ValueError({k: (expected.get(k), actual.get(k)) for k in expected.keys() | actual.keys()
                          if expected.get(k) != actual.get(k)})
    print(work.name, 'exact text', len(actual), 'reference match and mismatch passed', flush=True)
    return observe(work) if trace else None


def shared(path: Path) -> bool:
    return path.name.endswith('.so') or '.so.' in path.name


def inside(stage: Path, path: Path) -> Path:
    if '..' in path.parts:
        raise ValueError(path)
    return stage / path.relative_to('/')


def reduce_tree(source: Path, stage: Path, trace: Trace) -> set[Path]:
    files = {LOADER, source / 'LICENSE', source / RELEASE / 'LICENSES.txt'}
    for name in ['dev', 'proc', 'tmp', 'work']:
        (stage / name).mkdir(parents=True)
    for path in trace.opened | trace.executed.keys() | trace.mapped:
        if not any(path.is_relative_to(root) for root in [source, *HOST]):
            continue
        if path.is_relative_to(source / HELPERS) and path not in trace.executed:
            continue
        if path.is_dir():
            inside(stage, path).mkdir(parents=True, exist_ok=True)
        elif path.is_file() and (not shared(path) or path in trace.mapped):
            files.add(path.resolve(strict=True))
    for path in sorted(files):
        target = inside(stage, path)
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(path, target)
    aliases = [PYTHON, Path('/etc/localtime')]
    for parent in [source / RELEASE / 'lib', source / DEPS, Path('/lib'), Path('/usr/lib'),
                   Path('/usr/lib/pulseaudio'), Path('/etc/fonts/conf.d'), Path('/etc/ssl/certs')]:
        if parent.is_dir():
            aliases.extend(parent.iterdir())
    for path in aliases:
        if path.is_symlink() and path.resolve() in files:
            target = inside(stage, path)
            target.parent.mkdir(parents=True, exist_ok=True)
            target.symlink_to(os.path.relpath(path.resolve(), path.parent))
    return files


def build_inputs(source: Path, work: Path) -> set[Path]:
    release = source / RELEASE
    ninja = source / 'Build/ninja/usr/lib/ninja-build/bin/ninja'
    inputs = subprocess.check_output([ninja, '-t', 'inputs', 'test-web'], cwd=release, text=True, timeout=30)
    (work / 'inputs.txt').write_text(inputs)
    paths = {release / line for line in inputs.splitlines()}
    log = (release / '.ninja_log').read_text().splitlines()
    built = {release / line.split('\t')[3] for line in log if not line.startswith('#')}
    recorded = paths & built
    if source / BINARY not in recorded:
        raise ValueError('test-web missing from Ninja build log')
    (work / 'recorded.txt').write_text(''.join(f'{p}\n' for p in sorted(recorded)))
    print('Ninja distinct paths', len(paths), 'recorded outputs', len(recorded), 'objects',
          sum(p.suffix == '.o' for p in recorded), 'archives', sum(p.suffix == '.a' for p in paths))
    return paths


def elf_report(source: Path, work: Path, trace: Trace) -> None:
    roots = {p.resolve(strict=True) for p in trace.executed}
    objects = trace.mapped | roots | {LOADER}
    names = {p.name: p for p in objects}
    names['libc.musl-x86_64.so.1'] = LOADER
    graph = {}
    for path in sorted(objects):
        table = subprocess.check_output(['readelf', '-Wd', path], text=True, env=dict(os.environ, LC_ALL='C'), timeout=10)
        tags = re.findall(r'\((NEEDED|SONAME)\).*?\[(.*?)\]', table)
        for tag, name in tags:
            if tag == 'SONAME' and names.setdefault(name, path) != path:
                raise ValueError(f'ambiguous provider for {name}')
        graph[path] = [value for tag, value in tags if tag == 'NEEDED']
    (work / 'needed.json').write_text(json.dumps({str(p): libs for p, libs in graph.items()}, indent=2) + '\n')
    seen = set()
    while roots:
        path = roots.pop()
        if path in seen:
            continue
        seen.add(path)
        for lib in graph[path]:
            if lib not in names:
                raise ValueError(f'unobserved dependency of {path}: {lib}')
            roots.add(names[lib])
    extra = objects - seen
    (work / 'additional.txt').write_text(''.join(f'{p}\n' for p in sorted(extra)))
    print('ELF objects', len(objects), 'reachable from exec roots', len(seen), 'additional', len(extra))
    print('test-web direct', ' '.join(graph[source / BINARY]))


def inventory(source: Path, work: Path, files: set[Path], inputs: set[Path]) -> None:
    candidates = files.copy()
    for folder in [RELEASE / 'lib', DEPS]:
        candidates.update(p for p in (source / folder).iterdir() if shared(p) and p.is_file() and not p.is_symlink())
    for folder in [HELPERS, RELEASE / 'share', *(Path('Tests/LibWeb') / name for name in LINKS)]:
        candidates.update(p for p in (source / folder).rglob('*') if p.is_file() and not p.is_symlink()
                          and '__pycache__' not in p.parts)
    counts = Counter()
    sizes = Counter()
    with (work / 'inventory.tsv').open('w') as out:
        out.write('action\tgroup\tbytes\tninja_input\tsha256\tpath\n')
        for path in sorted(candidates):
            if path.is_relative_to(source):
                group = str(path.relative_to(source).parent) if shared(path) else 'resources'
                if path.is_relative_to(source / HELPERS):
                    group = 'helpers'
                elif path == source / BINARY:
                    group = 'runner'
            else:
                group = 'host-ELF' if shared(path) or path == PYTHON.resolve() else 'host-data'
            action = 'keep' if path in files else 'omit'
            size = path.stat().st_size
            counts[action, group] += 1
            sizes[action, group] += size
            out.write(f'{action}\t{group}\t{size}\t{int(path in inputs)}\t{local.digest(path)}\t{path}\n')
    for key in sorted(counts):
        print(*key, counts[key], sizes[key])
    print('regular bytes', sizes.total(), 'to', sum(n for (action, _), n in sizes.items() if action == 'keep'))


def experiment(source: Path, work: Path) -> None:
    verify(source)
    inputs = build_inputs(source, work)
    stage = work / 'root'
    baseline = Trace()
    for run in ['upstream1', 'upstream2']:
        observed = replay(source, work / run, None, trace=True)
        if observed is None:
            raise ValueError('no upstream trace')
        baseline.opened.update(observed.opened)
        baseline.executed |= observed.executed
        baseline.mapped.update(observed.mapped)
    helpers = ['render', 'gpu', 'net', 'video', 'media']
    required = {source / BINARY, PYTHON, *(source / HELPERS / f'ladybird-{p}' for p in helpers)}
    if not required <= baseline.executed.keys():
        raise ValueError('incomplete helper coverage across upstream runs')
    files = reduce_tree(source, stage, baseline)
    elf_report(source, work, baseline)
    inventory(source, work, files, inputs)
    reduced = replay(source, work / 'reduced', stage, trace=True)
    if reduced is None or not required <= reduced.executed.keys() <= baseline.executed.keys():
        raise ValueError('unexpected reduced helpers')
    if reduced.mapped - baseline.mapped:
        raise ValueError(f'new mappings in reduced root: {reduced.mapped - baseline.mapped}')
    print('upstream-only mappings', len(baseline.mapped - reduced.mapped))
    direct = replay(source, work / 'direct', stage, trace=True, direct=True)
    if direct is None or not required <= direct.executed.keys() <= baseline.executed.keys():
        raise ValueError('unexpected direct-launch helpers')
    if direct.mapped - baseline.mapped:
        raise ValueError(f'new mappings in direct launch: {direct.mapped - baseline.mapped}')
    if direct.terminations:
        raise ValueError(f'abnormal direct-launch exits: {direct.terminations}')
    replay(source, work / 'standalone', stage, trace=False)
    name = 'liblagom-webview.so.0'
    library = inside(stage, source / RELEASE / 'lib' / name)
    held = work / 'withheld'
    library.rename(held)
    try:
        replay(source, work / 'negative', stage, trace=False, missing=name)
    finally:
        held.rename(library)
    verify(source)


def main() -> None:
    parser = capture.Parser(description=__doc__, allow_abbrev=False, formatter_class=argparse.RawDescriptionHelpFormatter,
                            epilog=f"""Example on Threadripper under agent-admit and cpu-slot:
  python3 -B oracle/harness/engine-closure/run.py --ladybird "$LADYBIRD_ROOT"

Use the checkout's .work/tmp as TMPDIR. CPU_SLOT_COUNT comes from cpu-slot.
A successful replay keeps logs and a reduced root under TMPDIR.
Ctrl-C discards an incomplete run and exits by SIGINT. Rerun from the beginning.
A second Ctrl-C forces exit.

{capture.FOOTER}""")
    modules = [Path(__file__), *(WPT / f for f in ['local.py', 'local.json', 'ladybird.rev', 'capture.py', 'resources_linux.py'])]
    revision = hashlib.sha256(b''.join(module.read_bytes() for module in modules)).hexdigest()[:12]
    version = f'%(prog)s 1 (source sha256 {revision})'
    parser.add_argument('-v', '--version', action='version',
                        version=version + ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    parser.add_argument('--ladybird', type=Path, required=True, action='append', metavar='DIR',
                        help='clean pinned source with musl Build/release (required once)')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    if len(args.ladybird) != 1:
        parser.error('supply --ladybird once')
    if socket.gethostname() != 'threadripper' or not os.getenv('CPU_SLOT_COUNT'):
        parser.error('run under cpu-slot on Threadripper')
    scratch = WPT.parents[2] / '.work/tmp'
    if os.getenv('TMPDIR') != str(scratch):
        parser.error(f'set TMPDIR to {scratch}')
    source = args.ladybird[0].resolve(strict=True)
    with tempfile.TemporaryDirectory(dir=scratch, prefix='closure-') as tmp:
        work = Path(tmp) / 'trial'
        work.mkdir()
        experiment(source, work)
        destination = Path(tmp).with_suffix('.verified')
        work.rename(destination)
        print('verified', destination)


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'run.py: {error}')
