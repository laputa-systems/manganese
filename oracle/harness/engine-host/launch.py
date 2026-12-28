#!/usr/bin/python3 -B
"""Drive the pinned Ladybird host over a private WebDriver session."""

import argparse
from contextlib import ExitStack
from hashlib import sha256
from http.client import HTTPException
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
WPT = HERE.parent / 'wpt'
sys.path.insert(0, str(WPT))
import capture
from children_linux import adopt_descendants, reap
from driver import session
from runtime import replacements


def command(source: Path, profile: Path, extension: Path | None = None) -> list[str]:
    release = source / 'Build/release'
    deps = source / 'Build/release-deps/x64-linux-dynamic/lib'
    result = ['bwrap', '--unshare-all', '--share-net', '--die-with-parent', '--clearenv']
    if runtime := os.getenv('HOST_RUNTIME'):
        root = Path(runtime).resolve(strict=True)
        if Path(os.environ['TMPDIR']).resolve(strict=True) not in root.parents or os.getenv('HOST_OBSERVE'):
            raise ValueError('expected a staged runtime under TMPDIR without tracing')
        result.extend(['--ro-bind', str(root), '/'])
    else:
        for path in ['/usr', '/bin', '/lib', '/etc/fonts', '/etc/localtime', '/etc/ssl/certs',
                     '/etc/ssl/openssl.cnf', release / 'lib', release / 'libexec',
                     release / 'share', source / 'Base', deps]:
            result.extend(['--ro-bind', str(path), str(path)])
        result.extend(['--tmpfs', '/usr/share/vulkan/icd.d',
                       '--setenv', 'LADYBIRD_SYSTEM_FFMPEG_LIBAVCODEC', '/driver/libavcodec.so'])
        for dest, path in replacements(source).items():
            result.extend(['--ro-bind', str(path), str(dest)])
    result.extend(['--dev', '/dev', '--proc', '/proc', '--tmpfs', '/tmp', '--tmpfs', '/run',
                   '--perms', '0700', '--dir', '/run/home', '--perms', '0700', '--dir', '/run/session',
                   '--bind', str(profile), '/profile', '--chdir', '/run/home'])
    if extension is not None:
        if not runtime:
            raise ValueError('use a staged HOST_RUNTIME for the extension control')
        # The pinned WebDriver has no switch for passing the browser its extension path.
        binary = release / 'bin'
        staged = Path(runtime) / binary.relative_to('/')
        result.extend(['--ro-bind', str(extension), '/run/mv3', '--ro-bind', '/bin/busybox', '/run/sh',
                       '--tmpfs', str(binary),
                       '--ro-bind', str(staged / 'ladybird-driver'), str(binary / 'ladybird-driver'),
                       '--ro-bind', str(staged / 'ladybird'), str(binary / 'host'),
                       '--ro-bind', str(HERE / 'extension_linux.sh'), str(binary / 'ladybird')])
    env = {'HOME': '/run/home', 'XDG_RUNTIME_DIR': '/run/session', 'TMPDIR': '/tmp', 'TZ': 'UTC', 'LANG': 'C.UTF-8',
           'PATH': f'{release}/bin:/usr/bin:/bin', 'LADYBIRD_SOURCE_DIR': str(source),
           'LD_LIBRARY_PATH': f'/driver:{release}/lib:{deps}', 'LIBJS_JIT': 'off',
           'LIBWASM_JIT': 'off', 'LIBGC_MARKER_THREADS': '1'}
    for name, value in env.items():
        result.extend(['--setenv', name, value])
    program = ['ladybird-driver', '--port', '0', '--headless', '--force-cpu-painting',
               '--profile-path', '/profile']
    if observation := os.getenv('HOST_OBSERVE'):
        root = Path(observation).resolve(strict=True)
        if Path(os.environ['TMPDIR']).resolve(strict=True) not in root.parents:
            raise ValueError('expected a trace directory under TMPDIR')
        work = tempfile.mkdtemp(dir=root)
        result.extend(['--bind', work, '/log'])
        program = ['/usr/bin/strace', '-ff', '-y', '-s', '1024', '-o', '/log/trace',
                   '-e', 'trace=open,openat,execve,execveat,clone,clone3,fork,vfork,mmap', *program]
    return [*result, '--', *program]


def run(source: Path, profile: Path, bridge: Path, extension: Path | None = None) -> None:
    with tempfile.TemporaryFile() as log, subprocess.Popen(
        command(source, profile, extension), stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=log,
    ) as proc:
        try:
            with session(proc) as endpoint:
                subprocess.run([bridge, *endpoint], stdin=subprocess.DEVNULL, check=True)
        except BaseException:
            log.seek(0)
            sys.stderr.buffer.write(log.read(8192))
            raise
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()


def main() -> None:
    parser = capture.Parser(description=__doc__, allow_abbrev=False,
        formatter_class=argparse.RawDescriptionHelpFormatter, epilog=f"""Use the engine-page harness in a fresh loopback-only namespace on Threadripper.
Set LADYBIRD_ROOT to the pinned build, HOST_DRIVER to driver.sh output,
HOST_LIBS to webview.sh output, and TMPDIR to this checkout's scratch directory. Build the adapter with bridge.sh first.
  launch.py --headless --remote-debugging-port=0 about:blank

Ctrl-C stops the local trial and exits 130. A second Ctrl-C may
interrupt cleanup. Restart with a fresh test profile. The adapter
waits up to 30 seconds for a client to connect or reconnect.

{capture.FOOTER}""")
    inputs = [Path(__file__), HERE / 'children_linux.py', HERE / 'driver.py', HERE / 'runtime.py',
              HERE / 'HostInspection.h', WPT / 'ladybird.rev']
    for pattern in ('*.sh', '*.rs', '*.patch', '*.jaq'):
        inputs.extend(sorted(HERE.glob(pattern)))
    version = sha256(b''.join(path.read_bytes() for path in inputs)).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version', version=f'%(prog)s 1 (source sha256 {version})'
                        + ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    parser.add_argument('--headless', action='store_true', required=True)
    parser.add_argument('--remote-debugging-port', choices=['0'], required=True)
    parser.add_argument('--remote-debugging-address', choices=['127.0.0.1'])
    parser.add_argument('--user-data-dir', type=Path)
    parser.add_argument('--load-extension', type=Path, metavar='DIR',
                        help='load one test extension under TMPDIR with the staged HOST_RUNTIME')
    parser.add_argument('url', choices=['about:blank'])
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    if socket.gethostname() != 'threadripper' or {name for _, name in socket.if_nameindex()} != {'lo'}:
        parser.error('run in a loopback-only network namespace on Threadripper')
    if not all(os.getenv(key) for key in ('TMPDIR', 'CPU_SLOT_COUNT', 'LADYBIRD_ROOT')):
        parser.error('set TMPDIR and LADYBIRD_ROOT under agent-admit and cpu-slot')
    if not os.getenv('HOST_RUNTIME') and not (os.getenv('HOST_DRIVER') and os.getenv('HOST_LIBS')):
        parser.error('set HOST_DRIVER and HOST_LIBS or HOST_RUNTIME')
    source = Path(os.environ['LADYBIRD_ROOT']).resolve(strict=True)
    scratch = Path(os.environ['TMPDIR']).resolve(strict=True)
    if (source / 'Build/release/COMMIT').read_bytes().strip() != (WPT / 'ladybird.rev').read_bytes().strip():
        parser.error('wrong Ladybird revision')
    extension = args.load_extension
    if extension is not None:
        extension = extension.resolve(strict=True)
        if scratch not in extension.parents or not extension.is_dir() or not os.getenv('HOST_RUNTIME'):
            parser.error('expected a test extension directory under TMPDIR and a staged HOST_RUNTIME')
    bridge = scratch / 'host-cdp/x86_64-unknown-linux-musl/debug/examples/host-cdp'
    with ExitStack() as stack:
        profile = args.user_data_dir
        if profile is None:
            profile = Path(stack.enter_context(tempfile.TemporaryDirectory(dir=scratch)))
        profile = profile.resolve()
        if scratch not in profile.parents:
            parser.error('expected private test profile under TMPDIR')
        profile.mkdir(mode=0o700, exist_ok=True)
        adopt_descendants()
        try:
            run(source, profile, bridge, extension)
        except BaseException:
            try:
                reap()
            except OSError as error:
                print(f'launch.py: also failed to reap: {error}', file=sys.stderr)
            raise
        reap()


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (HTTPException, OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f'launch.py: {error}')
