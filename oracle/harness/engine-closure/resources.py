"""Locate known embedded browser resources by exact byte content."""

import argparse
from collections.abc import Iterator
import hashlib
import json
import mmap
from pathlib import Path
import struct
import subprocess
import sys
from typing import TypedDict

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'wpt'))
import capture


class Match(TypedDict):
    source: str
    notice: str
    size: int
    sha256: str
    offset: int


def assets(ladybird: Path, atlas: Path, source: Path) -> Iterator[tuple[str, str, Path]]:
    fonts = 'oracle/harness/engine-page/README.md'
    for font in ('SerenitySans-Regular.ttf', 'NotoEmoji.ttf'):
        path = Path('Base/res/fonts') / font
        yield f'ladybird/{path}', fonts, ladybird / path
    for sheet in ('CSS/Default.css', 'CSS/QuirksMode.css', 'MathML/Default.css', 'SVG/Default.css'):
        path = Path('Libraries/LibWeb') / sheet
        yield f'ladybird/{path}', 'oracle/harness/engine-js/LICENSE.ladybird', ladybird / path
    yield 'address.gray', f'{fonts} (SerenitySans via address_font.rs)', atlas
    suffixes = 'crates/url/src/effective_tld_names.dat'
    yield suffixes, f'{suffixes} (MPL-2.0)', source / suffixes
    profile = 'crates/jpeg-encode/data/srgb-icc.bin'
    yield profile, 'docs/media-licensing.md (unresolved)', source / profile
    scripts = sorted((source / 'oracle/harness/engine-page').glob('extension-*.js'))
    if not scripts:
        raise ValueError('no extension scripts in the supplied source tree')
    for script in scripts:
        yield str(script.relative_to(source)), 'Manganese source', script


def locate(binary: mmap.mmap, source: str, notice: str, path: Path) -> Match:
    return locate_bytes(binary, source, notice, path.read_bytes())


def locate_bytes(binary: mmap.mmap, source: str, notice: str, data: bytes) -> Match:
    if not data:
        raise ValueError(f'empty resource: {source}')
    if source == 'address.gray' and len(data) != 95 * 481:
        raise ValueError('expected 95 advance bytes and 95 grayscale cells of 20 by 24 pixels')
    offset = binary.find(data, 0)
    if offset < 0:
        raise ValueError(f'resource missing or changed: {source}')
    return Match(source=source, notice=notice, size=len(data),
                 sha256=hashlib.sha256(data).hexdigest(), offset=offset)


def compiled_assets(binary: mmap.mmap, directory: Path) -> Iterator[Match]:
    hsts = 'HSTSPreloadData.cpp.o'
    chromium = 'transport_security_state_static.json (Chromium BSD notice, redistribution unresolved)'
    for name, section, notice in (
        ('icudt78l_dat.o', '.rodata', 'icu-copyright (Unicode License v3 and third-party notices)'),
        (hsts, '.rodata._ZN4HTTPL20s_hsts_preload_namesE', chromium),
        (hsts, '.rodata._ZN4HTTPL22s_hsts_preload_offsetsE', chromium),
    ):
        data = subprocess.check_output(['llvm-objcopy', '--dump-section', section + '=-',
                                        (directory / name).resolve(strict=True), '/dev/null'], timeout=30)
        yield locate_bytes(binary, f'{name}:{section}', notice, data)


def suffix_assets(binary: mmap.mmap, obj: Path) -> Iterator[Match]:
    # The pinned amd64 Rust build stores two anonymous arrays in the URL codegen unit.
    def section(index: int) -> bytes:
        pattern = rf'^\.rodata\.\.Lanon\.[0-9a-f]+\.{index}$'
        return subprocess.check_output(['llvm-objcopy', '--regex', '--only-section=' + pattern, '-O', 'binary',
                                        obj.resolve(strict=True), '-'], timeout=30)

    names, entries = section(0), section(1)
    record = struct.Struct('<IHBB')
    if not entries or len(entries) % record.size:
        raise ValueError('missing or incomplete suffix index')
    previous = b''
    end = 0
    for start, length, exact, children in record.iter_unpack(entries):
        name = names[start:start + length]
        if (start != end or len(name) != length or name <= previous or not name.isascii()
                or exact > 1 or children > 1):
            raise ValueError(f'invalid suffix record at {end}')
        previous = name
        end += length
    if end != len(names):
        raise ValueError('unindexed suffix names')
    notice = 'crates/url/src/effective_tld_names.dat (MPL-2.0)'
    yield locate_bytes(binary, 'SUFFIX_NAMES', notice, names)
    yield locate_bytes(binary, 'SUFFIX_ENTRIES', notice, entries)


def main() -> None:
    parser = capture.Parser(description=__doc__, allow_abbrev=False,
                            formatter_class=argparse.RawDescriptionHelpFormatter, epilog=f"""Example:
  python3 -B oracle/harness/engine-closure/resources.py manganese-crabc "$LADYBIRD_ROOT" "$ATLAS"

Use address.gray from the corresponding host build. Offsets are the first byte
match in the file. With --compiled, supply the object and provenance files
listed in README.md. This inventory does not prove license clearance or
exhaustive coverage. Use --verify with a previously saved JSON report.

Ctrl-C discards the result and exits by SIGINT (130 in a shell). A second Ctrl-C forces exit.

{capture.FOOTER}""")
    revision = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()[:12]
    version = f'%(prog)s 1 (source sha256 {revision})'
    parser.add_argument('-v', '--version', action='version',
                        version=version + ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    parser.add_argument('binary', type=Path, help='static browser executable')
    parser.add_argument('ladybird', type=Path, help='Ladybird source tree used by the build')
    parser.add_argument('atlas', type=Path, help='generated address.gray from the host build')
    parser.add_argument('--source', type=Path, default=capture.ROOT, help='matching Manganese source checkout')
    parser.add_argument('--compiled', type=Path, help='directory with matching ICU and HSTS inputs')
    parser.add_argument('--suffix-object', type=Path, help='amd64 URL object containing the generated suffix index')
    parser.add_argument('--verify', type=Path, help='compare with this saved inventory')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    with args.binary.open('rb') as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as binary:
        matches = [locate(binary, *asset) for asset in assets(args.ladybird, args.atlas, args.source)]
        inventory: dict[str, object] = {'binary_sha256': hashlib.sha256(binary).hexdigest(), 'resources': matches}
        if args.compiled:
            matches.extend(compiled_assets(binary, args.compiled))
            inventory['input_sha256'] = {name: hashlib.sha256((args.compiled / name).read_bytes()).hexdigest()
                                         for name in ('icu-copyright', 'icudt78l_dat.o', 'HSTSPreloadData.cpp.o',
                                                      'HSTSPreloadData.cpp', 'transport_security_state_static.json')}
        if args.suffix_object:
            matches.extend(suffix_assets(binary, args.suffix_object))
            inventory['suffix_object_sha256'] = hashlib.sha256(args.suffix_object.read_bytes()).hexdigest()
        report = json.dumps(inventory, indent=2)
    if args.verify and args.verify.read_text() != report + '\n':
        raise ValueError('resource inventory differs from saved report')
    print(report)


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f'resources.py: {error}')
