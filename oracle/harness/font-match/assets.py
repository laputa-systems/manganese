import hashlib
import json
import pathlib
import sys
import tempfile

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


def main() -> None:
    run = launch.new_run_dir('font-match-assets', 'headless')
    browser = launch.verified_root(launch.resolve_archive(run, 'x86_64', None, None))
    manifest = json.loads((ROOT / 'oracle/frozen/amd64-r2/package-manifest.json').read_text())
    prefixes = ('fonts/', 'fontconfig/')
    paths = [entry for entry in manifest['files'] if entry['path'].startswith(prefixes)]
    for entry in paths:
        path = entry['path']
        source = browser / path
        data = source.read_bytes()
        if hashlib.sha256(data).hexdigest() != entry['sha256']:
            raise ValueError(f'frozen asset digest mismatch: {path}')
        destination = ASSETS / path
        destination.parent.mkdir(parents=True, exist_ok=True)
        replace_bytes(destination, data)
    print(f'staged {len(paths)} verified frozen font and configuration files')


if __name__ == '__main__':
    main()
