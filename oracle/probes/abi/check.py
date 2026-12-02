"""Compare completed native x86-64 candidate traces with the frozen ABI census."""

import argparse
import os
import re
import sys
from pathlib import Path

import census

EXEC = re.compile(r'^execve\("([^"\\]+)", \[(.*?)\], .*\)\s+=\s+0\s*$')


def classify_candidate(executable: Path, harness: Path | None, line: str) -> str | None:
    execution = EXEC.match(line)
    if execution is None:
        return None
    path = Path(execution[1]).absolute()
    if harness is not None and path == harness:
        return 'harness'
    if path != executable:
        return None
    arguments = census.STRINGS.findall(execution[2])
    if arguments[1:2] == ['"--network-role"']:
        return 'network'
    return census.role(execution[2]) or 'browser'


def allowed_entries(path: Path) -> set[tuple[str, str]]:
    allowed = set()
    for line in path.read_text().splitlines():
        if not line or line.startswith('#'):
            continue
        match line.split('\t'):
            case [category, item] if category and item:
                allowed.add((category, item))
            case [category, item, 'crashpad-only'] if category and item:
                continue
            case _:
                raise ValueError(f'unrecognized frozen ABI row {line!r}')
    if not allowed:
        raise ValueError('frozen ABI census is empty')
    return allowed


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('trace_root', type=Path, help='directory of runs with status and trace.<pid> files')
    parser.add_argument('--executable', type=Path, required=True, help='candidate executable path as recorded by strace')
    parser.add_argument('--harness', type=Path, help='fixture supervisor executable path as recorded by strace')
    parser.add_argument('--role', action='append', help='limit a diagnostic to this exact role; repeat to select multiple')
    args = parser.parse_args()
    if os.uname().machine != 'x86_64' or sys.platform != 'linux':
        parser.error('the frozen census applies to native Linux x86-64')
    executable = args.executable.absolute()
    harness = args.harness.absolute() if args.harness else None
    if harness is not None and not args.role:
        parser.error('a fixture-supervised diagnostic requires explicit --role selection')
    try:
        observed = census.census(args.trace_root, exec_role=lambda line: classify_candidate(executable, harness, line))
        observed_roles = set().union(*observed.values())
        requested = set(args.role) if args.role else observed_roles
        if not requested:
            raise ValueError('candidate traces contain no observed roles')
        if missing_roles := requested - observed_roles:
            raise ValueError(f'candidate traces omitted roles {", ".join(sorted(missing_roles))}')
        allowed = allowed_entries(census.OUT)
    except (OSError, RuntimeError, ValueError) as error:
        parser.exit(1, f'{error}\n')
    checked = {key: roles & requested for key, roles in observed.items() if roles & requested}
    for category, item in sorted(checked.keys() - allowed):
        print(f'{category}\t{item}\t{",".join(sorted(checked[category, item]))}')
    count = len(checked.keys() - allowed)
    print(f'Checked {len(checked)} ABI entries across {", ".join(sorted(requested))}. {count} outside the frozen census.')
    return int(count != 0)


if __name__ == '__main__':
    sys.exit(main())
