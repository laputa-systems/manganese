"""Run one frozen WebGL2 context per MGB1 adapter, keeping browser files outside L0."""

import hashlib
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
from typing import BinaryIO

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'devtools-endpoint'))
from document_cache_restart import Cdp, appliance, browser_session
from witness_signals import run_interruptible
import seam


def serve(stream: BinaryIO, client: Cdp, page: str, setup: str) -> None:
    renderer = client.evaluate(page, setup)
    if not isinstance(renderer, str) or 'SwiftShader' not in renderer:
        raise RuntimeError(renderer)
    try:
        while header := stream.read(4):
            size = int.from_bytes(header)
            if len(header) != 4 or size > 4096:
                raise ValueError('bad WebGL2 frame')
            data = stream.read(size)
            if len(data) != size:
                raise EOFError('short WebGL2 request')
            try:
                refused = seam.declared_refusal(data)
            except Exception as error:
                print(f'WebGL2 seam guard failed on {len(data)}-byte request: '
                      f'{type(error).__name__}: {error}', file=sys.stderr, flush=True)
                raise RuntimeError(f'WebGL2 seam guard error: {error}') from error
            if refused:
                result = b'\x00'
            else:
                reply = client.evaluate(page, f'draw2({json.dumps(list(data))})')
                if not isinstance(reply, list) or not 1 <= len(reply) <= 1025:
                    raise ValueError('invalid browser response')
                result = bytes(reply)
            stream.write(len(result).to_bytes(4) + result)
            stream.flush()
    finally:
        client.evaluate(page, 'release()')


def frozen_browser() -> Path:
    digest = '0103d7fded225b8c03883cb82fd15887939facafaba33d75d7831dcb2fa926e7'
    root = Path(os.environ.get('BLINK_HYDROGEN', f'.work/tmp/browser-roots/{digest}/browser'))
    manifest = json.loads(Path('oracle/frozen/amd64-r2/package-manifest.json').read_text())
    hashes = {item['path']: item['sha256'] for item in manifest['files']}
    for name in ('chromium', 'chrome', 'libEGL.so', 'libGLESv2.so', 'libvk_swiftshader.so',
                 'libvulkan.so.1', 'vk_swiftshader_icd.json'):
        with (root / name).open('rb') as source:
            if hashlib.file_digest(source, 'sha256').hexdigest() != hashes[name]:
                raise ValueError(f'{root / name} differs from frozen Hydrogen')
    return (root / 'chromium').resolve(strict=True)


def run(directory: Path) -> int:
    setup = f"({(HERE / 'draw2.js').read_text()})()"
    browser = frozen_browser()
    appliance.HEADLESS_SWITCHES = tuple(s for s in appliance.HEADLESS_SWITCHES if s != '--disable-gpu') + (
        '--use-gl=angle', '--use-angle=swiftshader')
    with socket.socket(socket.AF_UNIX) as listener:
        address = str(directory / 'oracle.sock')
        listener.bind(address)
        listener.listen()
        listener.settimeout(0.2)
        with browser_session(browser, directory / 'profile', directory / 'disk', '127.0.0.1:1') as client:
            page = client.page()
            with subprocess.Popen(sys.argv[1:], env=dict(os.environ, WEBGL_SOCKET=address)) as command:
                try:
                    while command.poll() is None:
                        try:
                            connection, _ = listener.accept()
                        except TimeoutError:
                            continue
                        with connection, connection.makefile('rwb') as stream:
                            connection.settimeout(300)
                            serve(stream, client, page, setup)
                    return command.returncode
                finally:
                    if command.poll() is None:
                        command.kill()


def main() -> None:
    short = Path.home() / '.s' / f'mn-gl2-{os.getpid()}'
    short.parent.mkdir(exist_ok=True)
    short.symlink_to(Path('.work/tmp').resolve())
    try:
        os.environ['TMPDIR'] = str(short)
        with tempfile.TemporaryDirectory(dir=short) as directory:
            status = run(Path(directory))
    finally:
        short.unlink()
    if status < 0:
        os.kill(os.getpid(), -status)
    sys.exit(status)


if __name__ == '__main__':
    run_interruptible(main, force_on_second=True)
