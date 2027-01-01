"""Restore the pinned installed extension suite from its committed assets."""

import argparse
import base64
import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile

from journey import capture
from settings import CURRENT_SUITE, install_current


REVISION = 'a5b5f69efcd90f696fd86ac4b342ebaf99777c0f'
DIGEST = '2d934a6a7525ef19162b0653845c8864d9d6a4870df3d6341296abf097eaca6f'


def main() -> None:
    parser = capture.Parser(description=__doc__, allow_abbrev=False, formatter_class=argparse.RawDescriptionHelpFormatter,
                            epilog=f"""From a Manganese checkout on Threadripper
  python3 -B oracle/harness/engine-page/current_suite.py "$HOME/repos/extensions" ".work/tmp/extension-suite"

The checkout must have commit {REVISION}. The destination must be new.
Ctrl-C stops after the current operation, discards partial output and
exits by SIGINT (130 in a shell). A second Ctrl-C forces exit.
Rerun to restore a missing suite. Use cpu-slot to set CPU_SLOT_COUNT
for the subsequent browser test.

{capture.FOOTER}""")
    revision = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version', version=f'%(prog)s 1 (source sha256 {revision})'
                        + ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    parser.add_argument('extensions', type=Path, help='local extensions checkout with the pinned commit')
    parser.add_argument('destination', type=Path, help='new directory for the verified suite')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    if args.destination.exists() or args.destination.is_symlink():
        parser.error(f'refusing to replace {args.destination}')
    assets = subprocess.check_output(['git', '-C', args.extensions, 'show', f'{REVISION}:lib/generated/assets.ts'])
    if hashlib.sha256(assets).hexdigest() != DIGEST:
        raise ValueError('unexpected extension assets module')
    rows = subprocess.check_output([
        'jaq', '-Rer', 'select(startswith("  [")) | rtrimstr(",") | fromjson | @tsv',
    ], input=assets)
    with tempfile.TemporaryDirectory(dir=args.destination.parent) as directory:
        unpacked = Path(directory) / 'unpacked'
        for row in rows.splitlines():
            name, encoded = row.decode('ascii').split('\t')
            if name not in CURRENT_SUITE:
                raise ValueError(f'unexpected suite path {name!r}')
            path = unpacked / name
            path.parent.mkdir(parents=True, exist_ok=True)
            with path.open('xb') as output:
                output.write(base64.b64decode(encoded, validate=True))
        verified = Path(directory) / 'verified'
        install_current(unpacked, verified)
        verified.rename(args.destination)
    print(f'installed {len(CURRENT_SUITE)} verified files in {args.destination}')


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f'current_suite.py: {error}')
