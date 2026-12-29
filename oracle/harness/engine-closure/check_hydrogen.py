"""Reconcile the Linux transfer table with both pinned Hydrogen recipes."""

from __future__ import annotations

import argparse
from enum import StrEnum
import hashlib
from pathlib import Path
import runpy
import subprocess
import sys
import tarfile
import tempfile


HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / 'launch'))
from witness_signals import run_interruptible

BUILD = HERE.parents[1] / 'build'
WORKSTATION = '2699c8f3834930284a2cda50ed108c44586f1db2'
TOPICS = {
    'unnecessary': {'toolchain', 'chrome', 'inactive'},
    'retained': {'target', 'isolation', 'surface', 'audio', 'codecs', 'filters', 'runtime', 'route', 'profile', 'files', 'cdp'},
    'excluded': {'platform', 'integration', 'hardware', 'print'},
}


def lines(*command: str | Path) -> list[str]:
    return subprocess.check_output(command, text=True).splitlines()


def profiles(root: Path, names: list[str]) -> set[str]:
    options = set(runpy.run_path(str(root / 'scripts/generate-gn-args.py'))['OPTIONAL_ARGS'])
    for name in names:
        for line in (root / 'config/profiles' / f'{name}.gn').read_text().splitlines():
            if line and not line.startswith('#'):
                options.add(line.split(' = ', 1)[0])
    return options


class PatchState(StrEnum):
    APPLY = 'apply'
    NOT_APPLICABLE = 'not-applicable'
    SUPERSEDED = 'superseded'


PATCH_TARGETS = {
    PatchState.APPLY: 'HDW',
    PatchState.NOT_APPLICABLE: '-',
    PatchState.SUPERSEDED: '-',
}


def check(repository: Path, archive: Path, desktop: Path) -> None:
    config = BUILD / 'config'
    lock = config / 'inputs.lock'
    digest, revision = lines('jaq', '-r', '.source_inputs.ungoogled | .sha512, .revision', lock)
    with archive.open('rb') as stream:
        if hashlib.file_digest(stream, 'sha512').hexdigest() != digest:
            raise ValueError('wrong ungoogled archive')
    with tarfile.open(archive) as tar:
        with tar.extractfile(f'ungoogled-chromium-{revision}/patches/series') as series:
            core = [name for raw in series if (name := raw.decode().partition('#')[0].strip())]
    subprocess.run(['git', '-C', repository, 'archive', '--format=tar', '-o', desktop / 'recipe.tar',
                    WORKSTATION, 'scripts', 'config/profiles', 'config/inputs.lock', 'config/patch-disposition.json',
                    'config/patch-inventory.json', 'config/patches/adblock-crates'], check=True)
    with tarfile.open(desktop / 'recipe.tar') as tar:
        tar.extractall(desktop, filter='data')
    for filename in ('patch-inventory.json', 'patch-disposition.json'):
        if (config / filename).read_bytes() != (desktop / 'config' / filename).read_bytes():
            raise ValueError(f'workstation {filename} differs')
    if lines('jaq', '-r', '.source_inputs.ungoogled.sha512', desktop / 'config/inputs.lock') != [digest]:
        raise ValueError('workstation ungoogled source differs')

    sys.path.insert(0, str(BUILD / 'scripts'))
    driver = runpy.run_path(str(BUILD / 'scripts/prepare-source-driver.py'))
    sys.path[0] = str(desktop / 'scripts')
    workstation = runpy.run_path(str(desktop / 'scripts/prepare-source-driver.py'))
    patches = {
        'H': set(driver['LOCAL_PATCHES']),
        'D': set(driver['DESKTOP_PATCHES']),
        'W': set(workstation['desktop_patches']('chromium-desktop-release')),
    }
    for target, root in [('D', BUILD), ('W', desktop)]:
        patches[target].update('adblock-crates/' + f.name for f in (root / 'config/patches/adblock-crates').glob('*.patch'))
    flags = {
        'H': profiles(BUILD, ['headless-debug', 'headless-release']),
        'D': profiles(BUILD, ['chromium-wayland-release']),
        'W': profiles(desktop, ['chromium-wayland-release', 'chromium-desktop-release']),
    }
    expected = {('ungoogled', name): 'HDW' for name in core}
    for source, matrix in [('gn', flags), ('local', patches)]:
        for name in set.union(*matrix.values()):
            expected[source, name] = ''.join(key for key, names in matrix.items() if name in names)
    for patch in (config / 'patches').glob('*.patch'):
        expected.setdefault(('local', patch.name), '-')
    inventory = lines('jaq', '-r', '.layers[] | .project as $p | .patches[] | [$p, .] | @tsv',
                      config / 'patch-inventory.json')
    decisions = lines('jaq', '-r', '.layers[] | .project as $p | .patches[] | [$p, .name, .state] | @tsv',
                      config / 'patch-disposition.json')
    if len(set(inventory)) != len(inventory) or sorted(inventory) != sorted(row.rsplit('\t', 1)[0] for row in decisions):
        raise ValueError('patch dispositions do not cover the inventory exactly once')
    for row in decisions:
        project, name, state = row.split('\t')
        expected[project, name] = PATCH_TARGETS[PatchState(state)]

    header, *rows = lines('jaq', '--from', 'tsv', '-r', '@tsv', HERE / 'hydrogen.tsv')
    if header.split('\t') != ['input', 'targets', 'disposition', 'topic', 'name']:
        raise ValueError('wrong transfer table header')
    for row in rows:
        source, targets, disposition, topic, name = row.split('\t')
        if expected.pop((source, name), None) != targets:
            raise ValueError(f'duplicate, unknown or wrong targets for {source} {name}')
        if topic not in TOPICS.get(disposition, ()) or (targets == '-') != (topic == 'inactive'):
            raise ValueError(f'invalid transfer decision for {source} {name}')
    if expected:
        raise ValueError(f'missing transfer decisions {sorted(expected)}')
    print('Matched Linux GN profiles and patch sets for Hydrogen r2 and workstation r3')


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__,
        epilog='Example: python3 -B oracle/harness/engine-closure/check_hydrogen.py '
               '../chromium-build ./ungoogled.tar.gz',
    )
    parser.add_argument('chromium_build', type=Path, help=f'local chromium-build repository containing {WORKSTATION}')
    parser.add_argument('ungoogled', type=Path, help='ungoogled source archive pinned in oracle/build/config/inputs.lock')
    args = parser.parse_args(sys.argv[1:] or ['--help'])
    try:
        with tempfile.TemporaryDirectory() as directory:
            check(args.chromium_build, args.ungoogled, Path(directory).resolve())
    except (OSError, ValueError, subprocess.CalledProcessError, tarfile.TarError) as error:
        sys.exit(f'{parser.prog}: {error}')


if __name__ == '__main__':
    run_interruptible(main)
