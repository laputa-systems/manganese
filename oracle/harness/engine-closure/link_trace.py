"""Inventory the inputs reported by a Crabc browser linker trace."""

import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import re
import stat
import sys
from typing import TypedDict

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'wpt'))
import capture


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


def inventory(binary: Path, trace: Path) -> Inventory:
    with binary.open('rb') as source:
        digest = hashlib.file_digest(source, 'sha256').hexdigest()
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
         'container_present': container_present(Path(container))}
        for (container, member), count in sorted(counts.items(), key=lambda item: (item[0][0], item[0][1] or ''))
    ]
    return {'binary_sha256': digest, 'trace_sha256': hashlib.sha256(trace_bytes).hexdigest(),
            'observations': sum(counts.values()), 'inputs': inputs}


def main() -> None:
    parser = capture.Parser(description=__doc__, allow_abbrev=False, formatter_class=argparse.RawDescriptionHelpFormatter,
                            epilog=f'''Example:
  python3 -B oracle/harness/engine-closure/link_trace.py manganese-crabc browser-crabc.trace

Ctrl-C discards the result and exits by SIGINT (130 in a shell). A second Ctrl-C forces exit.
Redirect stdout to a disposable file and retain it only after a successful exit.

{capture.FOOTER}''')
    revision = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()[:12]
    version = f'%(prog)s 1 (source sha256 {revision})'
    parser.add_argument('-v', '--version', action='version',
                        version=version + ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    parser.add_argument('binary', type=Path, help='browser binary to identify by SHA-256')
    parser.add_argument('trace', type=Path, help='Crabc linker trace to inventory')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    print(json.dumps(inventory(args.binary, args.trace), indent=2))


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError) as error:
        sys.exit(f'link_trace.py: {error}')
