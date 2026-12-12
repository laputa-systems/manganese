import hashlib
import itertools
import os
import pathlib
import subprocess
import tempfile
import xml.etree.ElementTree as ET

from assets import ASSETS, ROOT, SCRATCH, replace_bytes

DATA = ROOT / 'crates/font-match/src'


def oracle(mode: str, data: str = '') -> list[str]:
    with tempfile.TemporaryDirectory(dir=SCRATCH, prefix='metadata-') as scratch:
        result = subprocess.run([SCRATCH / 'oracle', mode], input=data, capture_output=True,
                                text=True, check=True, timeout=60,
                                env=dict(os.environ, GOLDENS_SCRATCH=scratch))
        return result.stdout.splitlines()


def ranges(points: str) -> str:
    values = (int(point, 16) for point in points.rstrip(',').split(',') if point)
    groups = itertools.groupby(enumerate(values), key=lambda pair: pair[1] - pair[0])
    results = []
    for _, group in groups:
        first = last = next(group)[1]
        for _, last in group:
            pass
        results.append(f'{first:x}' if first == last else f'{first:x}-{last:x}')
    return ','.join(results)


def normalized(name: str) -> str:
    return name.replace(' ', '').lower()


def main() -> None:
    faces = []
    installed = set()
    actual_files = set()
    for row in oracle('metadata'):
        name, index, weight, slant, width, generic, order, version, postscript, families, langs, charset = row.split('\t')
        file = ASSETS / 'fonts/noto' / name
        actual_files.add(file)
        digest = hashlib.sha256(file.read_bytes()).hexdigest()
        if width != '100' or not charset:
            raise ValueError(f'unexpected frozen font pattern: {name}')
        names = families.split('|')
        installed.update(names)
        faces.append('\t'.join((name, index, weight, slant, generic, order, version, postscript,
                                families, langs.rstrip(','), ranges(charset), digest)))
    if set((ASSETS / 'fonts/noto').glob('*.ttf')) != actual_files:
        raise ValueError('font inventory differs from the frozen files')

    # Include alias sources, targets and conditional family names from the configuration.
    names = set(installed) | {'', 'sans', 'serif', 'sans-serif', 'monospace'}
    for xml in sorted((ASSETS / 'fontconfig/conf.d').glob('*.conf')):
        root = ET.parse(xml).getroot()
        names.update((node.text or '').strip() for node in root.iter('family'))
        for rule in root.iter():
            if rule.attrib.get('name') == 'family':
                names.update((node.text or '').strip() for node in rule.iter('string'))

    exact = sorted({name.lower(): name for name in sorted(names, reverse=True)}.items())
    loose = sorted({normalized(name): name + ' ' for name in sorted(names, reverse=True)}.items())
    ordered = exact + loose
    patterns = oracle('patterns', ''.join(f'{name}\n' for _, name in ordered))
    fallback, emoji, math, *queries = patterns
    installed_keys = {normalized(name) for name in installed}

    def compact(pattern: str) -> str:
        first, generic, langs, families = pattern.split('\t')
        kept = []
        for i, value in enumerate(families.split('|')):
            strong, family = value.split(':', 1)
            if normalized(family) in installed_keys:
                kept.append(f'{i}:{strong}:{normalized(family)}')
        return '\t'.join((first, generic, langs, '|'.join(kept)))

    substitutions = []
    for (key, name), query in zip(ordered, queries, strict=True):
        first, generic, langs, filtered = compact(query).split('\t')
        if first.casefold() == name.casefold():
            first = '='
        substitutions.append('\t'.join((key, first, generic, langs, filtered)))
    substitutions.insert(len(exact), '')
    defaults = [compact(query) for query in (fallback, emoji, math)]
    replace_bytes(DATA / 'faces.tsv', ('\n'.join(faces) + '\n').encode())
    replace_bytes(DATA / 'substitutions.tsv', ('\n'.join(defaults + substitutions) + '\n').encode())
    print(f'compiled metadata for {len(faces)} faces and {len(substitutions)} family substitutions')


if __name__ == '__main__':
    main()
