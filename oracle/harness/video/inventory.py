from functools import cache
import hashlib
from pathlib import Path


@cache
def digest(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def inventory(build: Path, codec: str) -> str:
    rows = []
    for line in (build / f'{codec}.tsv').read_text().splitlines()[1:]:
        parent, member, symbol = line.split('\t')
        obj = Path(member)
        deps = Path(member + '.d').read_text().partition(':')[2].split()
        inputs = sorted({Path(name) for name in deps if name != chr(92)})
        if not inputs:
            raise ValueError(member)
        hashes = ''.join(f'{digest(path)}  {path}\n' for path in inputs)
        source = hashlib.sha256(hashes.encode()).hexdigest()
        rows.append(f'{obj.relative_to(build)} {digest(obj)} {source} {Path(parent).name} {symbol}\n')
    return ''.join(sorted(rows))


if __name__ == '__main__':
    root = Path('/lane/.work/tmp/video')
    for codec in ('av1', 'vpx', 'h264'):
        first = inventory(root / 'first', codec)
        if not first or first != inventory(root / 'second', codec):
            raise ValueError(f'{codec} member mismatch')
        if first != Path(__file__).with_name(f'{codec}.members').read_text():
            raise ValueError(f'{codec} changed native inputs')
        print(codec, len(first.splitlines()), 'members')
