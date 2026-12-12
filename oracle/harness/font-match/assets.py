import hashlib
import json
import pathlib
import sys
import tempfile
from collections.abc import Iterator

ROOT = pathlib.Path(__file__).resolve().parents[3]
SCRATCH = ROOT / '.work/tmp/font-match'
ASSETS = SCRATCH / 'assets'

sys.path.insert(0, str(ROOT / 'oracle/launch'))
import launch


def replace_bytes(path: pathlib.Path, data: bytes) -> None:
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as output:
        temporary = pathlib.Path(output.name)
        try:
            output.write(data)
            output.close()
            temporary.chmod(0o644)
            temporary.replace(path)
        finally:
            temporary.unlink(missing_ok=True)


def verified_assets(browser: pathlib.Path) -> Iterator[tuple[str, bytes]]:
    manifest = json.loads((ROOT / 'oracle/frozen/amd64-r2/package-manifest.json').read_text())
    prefixes = ('fonts/', 'fontconfig/')
    for entry in manifest['files']:
        path = entry['path']
        if not path.startswith(prefixes):
            continue
        source = browser / path
        data = source.read_bytes()
        if hashlib.sha256(data).hexdigest() != entry['sha256']:
            raise ValueError(f'frozen asset digest mismatch: {path}')
        yield path, data


def main() -> None:
    run = launch.new_run_dir('font-match-assets', 'headless')
    browser = launch.verified_root(launch.resolve_archive(run, 'x86_64', None, None))
    count = 0
    for path, data in verified_assets(browser):
        destination = ASSETS / path
        destination.parent.mkdir(parents=True, exist_ok=True)
        replace_bytes(destination, data)
        count += 1
    print(f'staged {count} verified frozen font and configuration files')


if __name__ == '__main__':
    main()
