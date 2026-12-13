"""Run inside a private PID namespace with only the witness and its browser tree."""
from contextlib import closing
import fcntl
import json
from http.server import ThreadingHTTPServer
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/harness/blink-embed'))
from renderer import RelayPage, check_confinement, check_thread, check_threads, run_interruptible, thread_status
import appliance
import probe
from cdp import Cdp, WebSocket


def controls(browser: int, pid: int, profile: Path, port: int) -> None:
    thread = Path(f'/proc/{pid}/task/{pid}')
    fields = thread_status(thread)
    inherited = int(thread_status(Path(f'/proc/{browser}'))['Seccomp_filters'])
    check_thread(thread, fields, inherited)
    for key, value in [('Seccomp_filters', str(inherited)), ('CapInh', '1'),
                       ('CapPrm', '1'), ('CapEff', '1'), ('CapAmb', '1')]:
        try:
            check_thread(thread, {**fields, key: value}, inherited)
        except RuntimeError:
            print(f'rejected seeded {key} control')
        else:
            raise RuntimeError(f'thread control failed for {key}')
    renderer = next(item for item in probe.processes() if item['pid'] == pid)
    for key, value in [('no_new_privs', '0'), ('seccomp', '0'), ('nspid', [str(pid)])]:
        with patch.object(probe, 'processes', return_value=[{**renderer, key: value}]):
            result = probe.sandbox_witness(time.monotonic() + 1)
            if result.get('pid') != pid or result['ok']:
                raise RuntimeError(f'4.2 control failed for {key}: {result}')
        print(f'4.2 rejected seeded {key}={value}')
    result = subprocess.run(['/control', '--exact', 'renderer_profile_and_network', '--ignored', '--nocapture'],
        env={**os.environ, 'PROCESS_HOST_PROFILE': str(profile), 'PROCESS_HOST_RELAY': f'127.0.0.1:{port}'},
        stdout=subprocess.PIPE, check=True, timeout=5, text=True)
    if 'renderer filter denied profile and relay' not in result.stdout:
        raise RuntimeError(f'missing filter control: {result.stdout}')
    print(result.stdout.strip())


def roles(binary: Path, group: int, profile: Path, *, loaded: bool) -> tuple[int, int, int]:
    witness = probe.sandbox_witness(time.monotonic() + 5)
    renderer = witness.get('pid')
    if not witness['ok'] or not isinstance(renderer, int):
        raise RuntimeError(f'4.2 failed: {witness}')
    print(f'4.2 renderer {witness}')
    deadline = time.monotonic() + 1
    while True:
        try:
            members = [(pid, argv) for item in probe.processes()
                       if isinstance(pid := item['pid'], int) and os.getpgid(pid) == group
                       and isinstance(argv := item['argv'], list) and argv]
        except ProcessLookupError:
            if time.monotonic() >= deadline:
                raise
            continue
        browsers = [pid for pid, argv in members if argv[0] == str(binary)]
        if len(browsers) == 2:
            try:
                helper, = [pid for pid in browsers if (profile / 'cache/Default/Cache/Cache_Data').samefile(f'/proc/{pid}/cwd')]
                browser, = [pid for pid in browsers if pid != helper]
                child = Path(f'/proc/{helper}')
                status = dict(line.split(':', 1) for line in (child / 'status').read_text().splitlines())
                channel, = (child / 'fd').iterdir()
                if int(status['PPid']) != browser or not channel.is_socket() or not binary.samefile(child / 'exe'):
                    raise RuntimeError('invalid cache helper')
                print(f'cache helper {helper} holds the cache cwd and one socket')
                browsers = [browser]
                break
            except (FileNotFoundError, ProcessLookupError, ValueError):
                if time.monotonic() >= deadline:
                    raise
        if not loaded and len(browsers) == 1:
            break
        if time.monotonic() >= deadline:
            raise RuntimeError(f'unexpected browser and cache helper processes: {browsers}')
        time.sleep(0.01)
    browser, = browsers
    network, = [pid for pid, argv in members if argv[1:2] == ['--network-role']]
    for pid in (browser, network, renderer):
        if os.getpgid(pid) != group or not binary.samefile(f'/proc/{pid}/exe'):
            raise RuntimeError(f'wrong process image or group for {pid}')
    check_confinement(browser, renderer)
    check_threads(browser, network)
    seals = fcntl.F_SEAL_SHRINK | fcntl.F_SEAL_GROW | fcntl.F_SEAL_SEAL
    fonts = 0
    for fd in Path(f'/proc/{renderer}/fd').iterdir():
        if str(fd.readlink()) == '/memfd:manganese-font (deleted)':
            info = Path(f'/proc/{renderer}/fdinfo/{fd.name}').read_text()
            flags = next(line.split()[1] for line in info.splitlines() if line.startswith('flags:'))
            if int(flags, 8) & os.O_ACCMODE != os.O_RDONLY:
                raise RuntimeError('writable renderer font')
            with fd.open('rb') as font:
                if fcntl.fcntl(font, fcntl.F_GET_SEALS) & seals != seals:
                    raise RuntimeError('unsealed font')
            fonts += 1
    if not fonts:
        raise RuntimeError('no sealed renderer fonts')
    print(f'browser {browser}, network {network}, renderer {renderer}, {fonts} sealed font descriptors')
    return browser, network, renderer


def busy_renderer(client: Cdp, page: str, pid: int) -> None:
    def user_ticks() -> int:
        return int(Path(f'/proc/{pid}/task/{pid}/stat').read_text().rsplit(')', 1)[1].split()[11])

    target = user_ticks() + max(1, os.sysconf('SC_CLK_TCK') // 10)
    client.next_id += 1
    client.socket.send_text(json.dumps({'id': client.next_id, 'sessionId': page, 'method': 'Runtime.evaluate',
                                        'params': {'expression': 'for (;;) {}'}}))
    deadline = time.monotonic() + 3
    while user_ticks() < target:
        if time.monotonic() >= deadline:
            raise RuntimeError('renderer did not enter the busy loop')
        time.sleep(0.01)
    print('renderer main thread busy in infinite JavaScript evaluation')


def run_browser(binary: Path, profile: Path, port: int, trace: Path | None, *, busy: bool) -> None:
    command = [binary, ROOT / 'crates/asm-headless-fetch/data/root.der',
               f'--user-data-dir={profile}', f'--disk-cache-dir={profile}/cache',
               f'--proxy-server=socks5://127.0.0.1:{port}']
    if trace:
        command = ['/lib/ld-musl-x86_64.so.1', '--library-path', '/trace-lib', '/tracer',
                   '-ff', '-qq', '-y', '--decode-pids=pidns', '-s', '256', '-o', trace / 'trace', *command]
    process = subprocess.Popen(command, start_new_session=True)
    try:
        ready = probe.readiness()
        version = ready.get('version')
        if not ready['ok'] or not ready['content_length'] or not isinstance(version, dict):
            raise RuntimeError(f'readiness failed: {ready}')
        endpoint = version.get('webSocketDebuggerUrl')
        if not isinstance(endpoint, str):
            raise RuntimeError(f'missing browser WebSocket: {version}')
        initial = roles(binary, process.pid, profile, loaded=False)
        if not trace and not busy:
            controls(initial[0], initial[2], profile, port)
        with closing(Cdp(endpoint)) as client:
            page = client.page()
            client.send('Page.enable', session=page)
            client.send('Page.navigate', {'url': 'http://renderer.test/redirect'}, session=page)
            client.wait_event('Page.loadEventFired', page, timeout=10)
            if client.evaluate(page, 'document.querySelector("#proof").textContent') != 'First':
                raise RuntimeError('unexpected committed document')
            print('SOCKS redirect committed in Blink and inspected through CDP')
            if roles(binary, process.pid, profile, loaded=True) != initial:
                raise RuntimeError('initial roles changed during first load')
            if busy:
                busy_renderer(client, page, initial[2])
        started = time.monotonic()
        deadline = started + appliance.CLOSE_DEADLINE_SECONDS
        with closing(WebSocket(endpoint)) as socket:
            socket.send_text('{"id":1,"method":"Browser.close"}')
            socket.receive_text()
        status = process.wait(timeout=max(0, deadline - time.monotonic()))
        survivors = [item['pid'] for item in probe.processes() if item['pid'] != os.getpid()]
        if status or survivors or time.monotonic() > deadline:
            raise RuntimeError(f'Browser.close status {status}, survivors {survivors}')
        print(f'Browser.close reaped the entire tree in {time.monotonic() - started:.3f}s')
        if trace:
            (trace / 'status').write_text('0\n')
    finally:
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()


def compare(root: Path, binary: Path) -> None:
    sys.path.insert(0, str(ROOT / 'oracle/probes/abi'))
    import check
    import census

    def classify(line: str) -> str | None:
        execution = check.EXEC.match(line)
        if execution and execution[1].startswith('/proc/self/'):
            args = census.STRINGS.findall(execution[2])
            if args[1:2] == ['"--renderer-role"']:
                return 'renderer-launcher'
            return check.classify_candidate(Path(execution[1]), None, line)
        return check.classify_candidate(binary, None, line)

    observed = census.census(root, exec_role=classify)
    allowed = check.allowed_entries(census.OUT)
    for role in ('browser', 'network', 'renderer-launcher', 'renderer'):
        if role not in observed.get(('syscall', 'execve'), set()):
            raise RuntimeError(f'missing {role} exec')
        entries = {key for key, roles in observed.items() if role in roles}
        print(f'{role}: {len(entries)} ABI entries, {len(entries - allowed)} outside the frozen census')
    for category, item in sorted(observed.keys() - allowed):
        print(category, item, ','.join(sorted(observed[category, item])), sep='\t')
    if observed.keys() - allowed:
        raise SystemExit(1)


def renderer_hangup(binary: Path) -> None:
    browser, renderer = socket.socketpair()
    with browser, renderer:
        process = subprocess.Popen([binary, '--renderer-role'], stdin=renderer, start_new_session=True)
        try:
            renderer.close()
            browser.settimeout(5)
            if browser.recv(1) != b'\x01':
                raise RuntimeError('missing confined renderer greeting')
            browser.close()
            if process.wait(timeout=5):
                raise RuntimeError('renderer failed after IPC hangup')
            print('renderer exited on IPC hangup with launcher alive')
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()


def main() -> None:
    mode, launcher = sys.argv[1:]
    binary = Path(launcher)
    if os.getpid() != 1 or os.uname().machine != 'x86_64':
        raise RuntimeError('expected a private x86-64 container')
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        if mode != 'abi-check':
            renderer_hangup(binary)
        with ThreadingHTTPServer(('127.0.0.1', 0), RelayPage) as server:
            thread = threading.Thread(target=server.serve_forever)
            thread.start()
            try:
                for case in ('page', 'busy'):
                    trace = root / 'abi' / case if mode == 'abi-check' else None
                    if trace:
                        trace.mkdir(parents=True)
                    run_browser(binary, root / case, server.server_port, trace, busy=case == 'busy')
            finally:
                server.shutdown()
                thread.join()
        if mode == 'abi-check':
            compare(root / 'abi', binary)


if __name__ == '__main__':
    run_interruptible(main, force_on_second=True)
