"""Inventory declared native browser roles and their required host interfaces.

This checks declarations and selected explicit requirements, not a syscall census.
Run with no arguments to print JSON; pass a JSON file to validate an inventory.
Use --self-test for the omission and unexpected-role controls.
"""

import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/harness/wpt'))
import capture

HARNESS = ROOT / 'oracle/harness/engine-page'
MAIN = 'crates/manganese/src/main.rs'
CHILD = 'crates/manganese/src/child.rs'

COMMON = ['linux', 'unix-seqpacket']
PAGE = ['memfd-seals', 'sendmsg-recvmsg', 'mmap', 'cgroup-v2', 'proc-self-cgroup', 'proc-self-status', 'rlimit', 'no-new-privs', 'seccomp-tsync', 'page-filter']
NETWORK = ['rlimit', 'no-new-privs', 'seccomp-tsync', 'native-network-filter', 'inherited-tcp']
MATRIX = {
    'browser': ['linux', 'unix-seqpacket', 'proc-self-exe', 'process-exec', 'prctl-pdeathsig', 'close-range', 'cgroup-v2', 'proc-self-cgroup'],
    '--page': COMMON + PAGE,
    '--frame': COMMON + PAGE,
    '--dedicated': COMMON + PAGE,
    '--service': COMMON + PAGE,
    '--network': COMMON + NETWORK,
    '--socket': COMMON + NETWORK,
}


def require(path, *needles):
    text = (ROOT / path).read_text()
    for needle in needles:
        if needle not in text:
            raise ValueError(f'{path}: missing declaration {needle!r}')


def assembled():
    script = (HARNESS / 'browser_linux.sh').read_text()
    names = re.findall(r'patch -s --batch --forward -F0 -d "\$wpt_stage" -p1 <"\$harness/([^"/]+\.patch)"', script)
    if not names:
        raise ValueError('no browser overlay patches found')
    with tempfile.TemporaryDirectory() as tmp:
        directory = Path(tmp)
        for path in (MAIN, CHILD):
            target = directory / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes((ROOT / path).read_bytes())
        for name in names:
            patch = (HARNESS / name).read_text()
            sections = re.split(r'(?=^--- a/)', patch, flags=re.MULTILINE)
            selected = ''.join(section for section in sections if any(section.startswith(f'--- a/{path}\n') for path in (MAIN, CHILD)))
            if selected:
                result = subprocess.run(['patch', '--batch', '--forward', '-F0', '-s', '-p1', '-d', str(directory)],
                                        input=selected, text=True, capture_output=True)
                if result.returncode:
                    raise ValueError(f'{name}: {result.stdout}{result.stderr}')
        main = (directory / MAIN).read_text()
        child = (directory / CHILD).read_text()
    entry = set(re.findall(r'role\s*==\s*"(--[a-z-]+)"', main))
    launches = set(re.findall(r'Role::\w+(?:\([^)]*\))?\s*=>\s*\("(--[a-z-]+)"', child))
    expected = set(MATRIX) - {'browser'}
    if entry != expected or launches != expected:
        raise ValueError(f'role declarations differ: entry={sorted(entry)} launches={sorted(launches)} expected={sorted(expected)}')
    for needle in ('SocketType::SEQPACKET', 'Command::new("/proc/self/exe")', 'SYS_prctl', 'PR_SET_PDEATHSIG', 'SYS_close_range'):
        if needle not in child:
            raise ValueError(f'child launch declaration missing {needle}')


def declarations():
    assembled()
    require('oracle/harness/engine-page/manifest.jaq', 'charged:["live"]', 'pixels:["charged"]', 'requests:["charged"]')
    require('oracle/harness/engine-page/browser_linux.sh', 'embedded:["local-page"]', '"$harness/pool.patch"')
    require('crates/manganese/src/packet.rs', 'memfd_create(', 'fcntl_add_seals', 'sendmsg(', 'recvmsg(')
    require('oracle/harness/engine-page/pool.patch', '"--page" | "--frame" | "--dedicated" | "--service"', 'pool::Charge::reserve()')
    require('oracle/harness/engine-page/pool.rs', '"/proc/self/cgroup"', '"cgroup.procs"')
    require('oracle/harness/engine-page/charged.rs', '"/proc/self/status"', 'set_no_new_privs(true)', 'sandbox::page_filter()', 'SECCOMP_FILTER_FLAG_TSYNC', 'setrlimit(', 'libc::mmap(')
    require('oracle/harness/engine-page/worker.rs', 'charged::restrict(bytes as u64)', 'restrict()?')
    require('oracle/harness/engine-page/dedicated.rs', 'super::restrict()?')
    require('crates/manganese/src/child.rs', 'set_no_new_privs(true)', 'SECCOMP_FILTER_FLAG_TSYNC', 'setrlimit(')
    require('crates/manganese/src/network/transport.rs', 'child::restrict(sandbox::native_network_filter()', 'TcpStream')
    require('oracle/harness/engine-page/socket-network.rs', 'child::restrict(sandbox::native_network_filter()', 'TcpStream')
    return {'version': 1, 'scope': 'declared interfaces, not a syscall census',
            'roles': {name: sorted(values) for name, values in sorted(MATRIX.items())}}


def validate(actual, expected):
    if actual != expected:
        raise ValueError('role/interface inventory differs from production declarations')


class Controls(unittest.TestCase):
    def test_omitted_interface(self):
        expected = declarations()
        actual = json.loads(json.dumps(expected))
        actual['roles']['--page'].remove('seccomp-tsync')
        with self.assertRaises(ValueError):
            validate(actual, expected)

    def test_unexpected_role(self):
        expected = declarations()
        actual = json.loads(json.dumps(expected))
        actual['roles']['--unexpected'] = []
        with self.assertRaises(ValueError):
            validate(actual, expected)


def main():
    parser = capture.Parser(description=__doc__, allow_abbrev=False,
                            formatter_class=argparse.RawDescriptionHelpFormatter,
                            epilog=f'''Example:
  python3 -B oracle/harness/engine-closure/roles.py --self-test

Ctrl-C discards the result and exits by SIGINT (130 in a shell). A second Ctrl-C forces exit.
Redirect stdout to a disposable file and retain it only after a successful exit.

{capture.FOOTER}''')
    revision = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version',
                        version=f'%(prog)s 1 (source sha256 {revision})' +
                        ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    parser.add_argument('inventory', nargs='?', type=Path, help='validate a previously emitted inventory')
    parser.add_argument('--self-test', action='store_true', help='run omission and unexpected-role controls')
    args = parser.parse_args()
    if args.self_test:
        if args.inventory:
            parser.error('--self-test does not accept an inventory')
        result = unittest.main(argv=[__file__], exit=False).result
        if not result.wasSuccessful():
            raise SystemExit(1)
        return
    expected = declarations()
    if args.inventory:
        validate(json.loads(args.inventory.read_text()), expected)
    print(json.dumps(expected, indent=2))


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, json.JSONDecodeError) as error:
        raise SystemExit(f'roles.py: {error}')
