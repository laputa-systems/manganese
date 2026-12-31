"""Inventory the inputs reported by a Crabc browser linker trace."""

import argparse
from collections import Counter, defaultdict
import hashlib
import json
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
from tempfile import TemporaryDirectory
from typing import TypedDict

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'wpt'))
import capture
import sections


class Input(TypedDict):
    container: str
    member: str | None
    observations: int
    container_present: bool


class Inventory(TypedDict):
    binary_sha256: str
    trace_sha256: str
    observations: int
    inputs: list[Input]


def container_present(path: Path) -> bool:
    try:
        mode = path.stat().st_mode
    except FileNotFoundError:
        return False
    if not stat.S_ISREG(mode):
        raise ValueError(f'not a regular file: {path}')
    return True


def sha256(path: Path) -> str:
    with path.open('rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()


def inventory(binary: Path, trace: Path, *, live: bool = True) -> Inventory:
    digest = sha256(binary)
    counts = Counter()
    trace_bytes = trace.read_bytes()
    for number, line in enumerate(trace_bytes.decode('utf-8').splitlines(), 1):
        match = re.fullmatch(r'trace: (/[^()\r\n]+?)(?:\(([^()]+)\))?', line)
        if not match:
            raise ValueError(f'invalid trace line {number}: {line!r}')
        counts[match[1], match[2]] += 1
    if not counts:
        raise ValueError('empty linker trace')
    inputs: list[Input] = [
        {'container': container, 'member': member, 'observations': count,
         'container_present': not live or container_present(Path(container))}
        for (container, member), count in sorted(counts.items(), key=lambda item: (item[0][0], item[0][1] or ''))
    ]
    return {'binary_sha256': digest, 'trace_sha256': hashlib.sha256(trace_bytes).hexdigest(),
            'observations': sum(counts.values()), 'inputs': inputs}


def retained(binary: Path, trace: Path, directory: Path, *, verify: bool, diagnostics: bool = False) -> Inventory:
    if verify:
        return snapshots(binary, trace, directory, verify=True)
    if directory.exists() or directory.is_symlink():
        raise FileExistsError(f'input directory already exists: {directory}')
    with TemporaryDirectory(dir=directory.parent) as staging:
        if diagnostics:
            for name in ('browser.map', 'browser.gc'):
                shutil.copyfile(trace.with_name(name), Path(staging) / name)
        result = snapshots(binary, trace, Path(staging), verify=False)
        Path(staging).rename(directory)
        return result


def snapshots(binary: Path, trace: Path, directory: Path, *, verify: bool) -> Inventory:
    result = inventory(binary, trace, live=False)
    manifest = directory / 'manifest.json'
    files: dict[str, str] = {}

    def snapshot(name: str) -> Path:
        path = directory / hashlib.sha256(name.encode()).hexdigest()
        if name not in files:
            if not verify:
                if not container_present(Path(name)):
                    raise ValueError(f'missing link input: {name}')
                shutil.copyfile(name, path)
            if not stat.S_ISREG(path.lstat().st_mode):
                raise ValueError(f'invalid snapshot: {name}')
            files[name] = sha256(path)
        return path

    positions: dict[str, dict[str, list[int]]] = {}
    thin: set[str] = set()
    for entry in result['inputs']:
        name, member = entry['container'], entry['member']
        path = snapshot(name)
        if member is None:
            continue
        if name not in positions:
            with path.open('rb') as archive:
                if archive.read(8) == b'!<thin>\n':
                    thin.add(name)
            names = subprocess.check_output(['llvm-ar', 't', path], text=True).splitlines()
            index: dict[str, list[int]] = defaultdict(list)
            for ordinal, item in enumerate(names, 1):
                index[item].append(ordinal)
            positions[name] = index
        matches = positions[name].get(member, [])
        if not matches or len(matches) > 1 and len(matches) != entry['observations']:
            raise ValueError(f'unresolved archive member: {name}({member})')
        if name in thin:
            if not Path(member).is_absolute():
                raise ValueError(f'expected an absolute thin archive member: {member}')
            snapshot(member)
    record: dict[str, object] = {'inventory': result, 'sha256': files, 'archive_positions': positions}
    sidecars = (directory / 'browser.map', directory / 'browser.gc')
    if any(path.exists() for path in sidecars):
        record['diagnostics'] = {path.name: sha256(path) for path in sidecars}
    receipt = json.dumps(record, sort_keys=True)
    if verify:
        if manifest.read_text() != receipt:
            raise ValueError('link inputs differ from the recorded manifest')
    else:
        manifest.write_text(receipt)
    return result


def main() -> None:
    parser = capture.Parser(description=__doc__, allow_abbrev=False, formatter_class=argparse.RawDescriptionHelpFormatter,
                            epilog=f'''Example:
  python3 -B oracle/harness/engine-closure/link_trace.py manganese-crabc browser-crabc.trace

Use --retain DIR inside the linker wrapper before rustc removes its inputs.
Snapshots are named by the SHA-256 of the original path. The manifest binds
their bytes and one-based archive positions to the binary and trace.
Use --verify DIR to replay without the original checkout. Discard partial
directories on failure and preserve the manifest digest independently.

Ctrl-C discards the result and exits by SIGINT (130 in a shell). A second Ctrl-C forces exit.
Redirect stdout to a disposable file and retain it only after a successful exit.

{capture.FOOTER}''')
    revision = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()[:12]
    version = f'%(prog)s 1 (source sha256 {revision})'
    parser.add_argument('-v', '--version', action='version',
                        version=version + ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    parser.add_argument('binary', type=Path, help='browser binary to identify by SHA-256')
    parser.add_argument('trace', type=Path, help='Crabc linker trace to inventory')
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--retain', type=Path, metavar='DIR', help='save live link inputs to a new directory')
    mode.add_argument('--verify', type=Path, metavar='DIR', help='check saved inputs against their manifest')
    parser.add_argument('--sections', action='store_true',
                        help='retain the adjacent browser.map and browser.gc or report their verified ELF contributions')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    directory = args.retain or args.verify
    if args.sections and not directory:
        parser.error('--sections requires --retain or --verify')
    result = (retained(args.binary, args.trace, directory, verify=args.verify is not None, diagnostics=args.sections)
              if directory else inventory(args.binary, args.trace))
    if args.sections and args.verify:
        names = {item['container'] + (f"({item['member']})" if item['member'] else '') for item in result['inputs']}
        report = sections.account(args.binary, directory, names)
        print(json.dumps({'manifest_sha256': sha256(directory / 'manifest.json'), **report}, indent=2))
        return
    print(json.dumps(result, indent=2))


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f'link_trace.py: {error}')
