from __future__ import annotations

import json
import os
from pathlib import Path
import shutil
import subprocess

ROOT = Path(__file__).resolve().parents[3]
WORK = ROOT / '.work/tmp/indexeddb-scope-recovery'
SESSION = ROOT / 'oracle/harness/profile-handoff/session.py'


def run(*args: str, env: dict[str, str] | None = None) -> str:
    return subprocess.run(args, check=True, cwd=ROOT, env=env, text=True, capture_output=True).stdout


def fixture(profile: Path, mode: str) -> None:
    env = dict(os.environ, SCOPE_RECOVERY_PROFILE=str(profile), SCOPE_RECOVERY_MODE=mode)
    run('cargo', 'test', '--locked', '--offline', '-p', 'profile-indexeddb',
        'scope_recovery_oracle_fixture', '--', '--ignored', env=env)


def observe(profile: Path) -> list[str]:
    return json.loads(run('python3', '-B', str(SESSION), 'idb-read', str(profile)).splitlines()[0])['idb']


def main() -> None:
    WORK.mkdir(parents=True, exist_ok=True)
    seed = WORK / 'seed'
    run('python3', '-B', str(SESSION), 'idb-write', str(seed))
    baseline = observe(seed)
    profiles = {}
    for mode in ('control', 'native', 'rust'):
        path = WORK / mode
        if path.exists():
            shutil.rmtree(path)
        shutil.copytree(seed, path)
        fixture(path, 'control' if mode == 'control' else 'inject')
        profiles[mode] = path
    fixture(profiles['rust'], 'recover')
    control = observe(profiles['control'])
    native = observe(profiles['native'])
    rust = observe(profiles['rust'])
    assert control != baseline and control[0] == 'database "handoff-records" version 9'
    assert native == baseline == rust
    print('Hydrogen and Rust restore the same interrupted database version and records')


if __name__ == '__main__':
    main()
