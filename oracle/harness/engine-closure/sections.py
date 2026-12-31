"""Account for mold input sections in the final allocated ELF sections."""

from collections import Counter, defaultdict
from dataclasses import dataclass
import json
from pathlib import Path
import re
import subprocess
from typing import TypedDict


@dataclass(frozen=True)
class Section:
    address: int
    size: int
    executable: bool
    file_backed: bool


class Allocation(TypedDict):
    size: int
    attributed: int
    executable: bool
    file_backed: bool


class Report(TypedDict):
    allocated: dict[str, Allocation]
    retained: dict[str, Counter[str]]
    discarded_sections: dict[str, int]
    discarded_only: list[str]
    trace_only: list[str]


def allocated(binary: Path) -> dict[str, Section]:
    raw = subprocess.check_output(['llvm-readelf', '--elf-output-style=JSON', '-S', binary])
    result: dict[str, Section] = {}
    try:
        for row in json.loads(raw)[0]['Sections']:
            item = row['Section']
            flags = item['Flags']['Value']
            if not flags & 2:
                continue
            name = item['Name']['Name']
            if name in result:
                raise ValueError(f'duplicate ELF section {name}')
            result[name] = Section(item['Address'], item['Size'], bool(flags & 4), item['Type']['Name'] != 'SHT_NOBITS')
    except (IndexError, KeyError, TypeError) as error:
        raise ValueError('unexpected llvm-readelf section table') from error
    if '.text' not in result or not result['.text'].executable:
        raise ValueError('missing executable .text')
    return result


def owner(label: str, inputs: set[str]) -> str:
    name, sep, section = label.partition(':(')
    if name not in inputs or not sep or not section.endswith(')'):
        raise ValueError(f'unknown input section {label!r}')
    return name


def account(binary: Path, directory: Path, inputs: set[str]) -> Report:
    sections = allocated(binary)
    totals: Counter[str] = Counter()
    contributions: dict[str, Counter[str]] = defaultdict(Counter)
    seen: set[str] = set()
    name = ''
    current = None
    end = 0
    with (directory / 'browser.map').open() as stream:
        if stream.readline().strip() != 'VMA       Size Align Out     In      Symbol':
            raise ValueError('expected mold map columns')
        for number, line in enumerate(stream, 2):
            # Mold aligns the three label columns at offsets 36, 44 and 52.
            if line[36:52] == ' ' * 16:
                continue
            fields = line[:36].split()
            if len(fields) != 3 or len(line) < 38:
                raise ValueError(f'invalid map row {number}')
            address, size = int(fields[0], 0), int(fields[1])
            if size < 0:
                raise ValueError(f'negative map size at row {number}')
            if line[36] != ' ':
                name = line[36:].rstrip()
                current = sections.get(name)
                if current is not None:
                    if name in seen or (address, size) != (current.address, current.size):
                        raise ValueError(f'map differs from ELF for {name}')
                    seen.add(name)
                    end = address
                elif name not in ('EHDR', 'PHDR', 'SHDR') and address:
                    raise ValueError(f'unexpected allocated output {name}')
                continue
            if current is None or not size:
                continue
            source = owner(line[44:].rstrip(), inputs)
            if address < end or address + size > current.address + current.size:
                raise ValueError(f'overlapping or out-of-range input at map row {number}')
            end = address + size
            totals[name] += size
            contributions[source][name] += size
    if missing := sections.keys() - seen:
        raise ValueError(f'missing allocated sections {sorted(missing)}')
    if not totals['.text']:
        raise ValueError('map has no retained code')
    removed: Counter[str] = Counter()
    with (directory / 'browser.gc').open() as stream:
        for line in stream:
            if re.fullmatch(r'GC saved [0-9]+ bytes\n', line):
                if stream.read(1):
                    raise ValueError('trailing garbage collection records')
                break
            prefix = 'removing unused section '
            if not line.startswith(prefix):
                raise ValueError(f'invalid garbage collection record {line!r}')
            removed[owner(line[len(prefix):].rstrip(), inputs)] += 1
        else:
            raise ValueError('missing garbage collection summary')
    return {
        'allocated': {name: {'size': section.size, 'attributed': totals[name],
                             'file_backed': section.file_backed, 'executable': section.executable}
                      for name, section in sections.items()},
        'retained': dict(sorted(contributions.items())),
        'discarded_sections': dict(sorted(removed.items())),
        'discarded_only': sorted(removed.keys() - contributions.keys()),
        'trace_only': sorted(inputs - contributions.keys() - removed.keys()),
    }
