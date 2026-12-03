"""Compare generated PBKDF2 values on Hydrogen and the Rust backend."""

import os
from pathlib import Path
import subprocess
import tempfile

from compare import ROOT, frozen, origin


def main() -> None:
    browser = Path(os.environ['MANGANESE_FROZEN_CHROME']).resolve(strict=True)
    scratch = ROOT / '.work' / 'tmp'
    scratch.mkdir(parents=True, exist_ok=True)
    env = {**os.environ, 'TMPDIR': str(scratch), 'RUSTC_WRAPPER': 'kache'}
    candidate = subprocess.run(['cargo', 'run', '--quiet', '--locked', '--offline', '--target', 'x86_64-unknown-linux-musl',
                                '-p', 'web-crypto', '--example', 'pbkdf2_parity'], cwd=ROOT, env=env, check=True, timeout=120,
                               capture_output=True, text=True)
    expected = dict(line.split('=', 1) for line in candidate.stdout.splitlines())
    with tempfile.TemporaryDirectory(prefix='web-crypto-pbkdf2-', dir=scratch) as profile, origin() as url:
        actual = frozen(browser, Path(profile), url, 'pbkdf2.js')
    if actual != expected:
        differences = {key: (actual.get(key), expected.get(key)) for key in actual.keys() | expected.keys() if actual.get(key) != expected.get(key)}
        raise AssertionError(f'Hydrogen and Rust differ: {differences!r}')
    print(f'matched {len(expected)} generated PBKDF2 observations')


if __name__ == '__main__':
    main()
