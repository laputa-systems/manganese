"""Save a loopback document with the unchanged production Onefile worker and popup."""

import base64
import hashlib
import json
import os
from pathlib import Path
import signal
import tempfile
import time
import zipfile

from journey import (
    application, banner, capture, installed_session, open_popup, peer_address, peer_click, peer_ctrl, peer_key,
    presented_frame, presented_png, quit_window, require_incomplete, screenshot_png, text, wait_color, window_process,
)
from right_click import package, wait_for
from settings import IDENTITY, button_center, press


PIXEL = base64.b64decode(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==')
# installed-capture.spec.ts checks byte preservation. Its IDAT has a bad checksum.
INSTALLED_PNG = bytes.fromhex(
    '89504e470d0a1a0a0000000d49484452'
    '000000010000000108060000001f15c4'
    '890000000d49444154789c63601805a3'
    '60188c0200000f0001f67553be000000'
    '0049454e44ae426082'
)
PAGE = '<!doctype html><html><head><title>Installed capture</title></head><body><p>捕获 fixture</p><img src="/image.png"></body></html>'


def validate(file: Path, url: str, png: bytes) -> None:
    if not file.name.endswith('.u.zip.html'):
        raise ValueError(f'unexpected archive name {file.name!r}')
    data = file.read_bytes()
    for expected in ['<html', '捕获 fixture', '<script id="onefile-loader">']:
        if expected.encode() not in data:
            raise ValueError(f'archive lacks {expected!r}')
    with zipfile.ZipFile(file) as archive:
        metadata = json.loads(archive.read('metadata.json'))
        if metadata.get('sourceUrl') != url:
            raise ValueError('wrong source URL')
        image, = [entry['name'] for entry in metadata['entries'] if entry['mime'] == 'image/png']
        if archive.read(image) != png or archive.testzip() is not None:
            raise ValueError('archive failed integrity checks')
    print(f'Onefile saved {len(data)} bytes, embedded loader, page text, metadata and the exact PNG', flush=True)


def source_frame(output: Path) -> bytes:
    # The compositor can present the paragraph even if CDP must reject the damaged image.
    deadline = time.monotonic() + 4
    while time.monotonic() < deadline:
        pixels = (output / 'frame.rgba').read_bytes()
        if pixels.startswith(b'\xff' * 4) and min(pixels[16 * 3200:36 * 3200:4]) < 100:
            return pixels
        time.sleep(.025)
    raise ValueError('missing Onefile source paragraph')


def renderers() -> dict[str, int]:
    manager = Path('/sys/fs/cgroup') / Path('/proc/self/cgroup').read_text().strip()[4:]
    live = {}
    for leaf in (manager.parent / 'renderers').glob('page-*'):
        try:
            pids = (leaf / 'cgroup.procs').read_text().split()
        except OSError:  # the browser removed this leaf after the listing
            continue
        if pids:
            live[leaf.name], = map(int, pids)
    return live


def wait_renderers(expected: set[str]) -> None:
    deadline = time.monotonic() + 6
    while (live := set(renderers())) != expected:
        if time.monotonic() >= deadline:
            raise ValueError(f'expected renderers {sorted(expected)}, saw {sorted(live)}')
        time.sleep(.025)


def standalone(
    browser: Path, tools: Path, root: Path, url: str, png: bytes, page: bytes, popup: bytes, center: tuple[float, float],
) -> None:
    with tempfile.TemporaryDirectory() as home, window_process(
        browser, tools, f'--load-extension={root}', environment={**os.environ, 'HOME': home},
    ) as (process, fd, runtime, output):
        downloads = Path(home) / 'Downloads'

        def request(previous: bytes | None = None) -> bytes:
            peer_ctrl(runtime, 18, shift=True)
            presented_png(output, popup)
            peer_click(runtime, round(center[0]), round(center[1]))
            prompt = banner(output)
            # The second line has the archive name, which includes the time in seconds.
            title = slice(0, 42 * 800 * 4)
            if previous is not None and prompt[title] != previous[title]:
                raise ValueError('expected the same archive prompt')
            if downloads.exists():
                raise ValueError('created a download before confirmation')
            return prompt

        wait_color(output, bytes.fromhex('ffffffff'))
        before = renderers()
        peer_ctrl(runtime, 38)
        peer_address(runtime, url)
        peer_key(runtime, 28)
        presented_frame(output, page)
        # Navigation replaces the blank page. Only the extension worker stays.
        idle = renderers()
        worker, = before.keys() & idle.keys()
        document, = idle.keys() - before.keys()

        prompt = request()
        peer_key(runtime, 1)
        presented_frame(output, page)
        request(prompt)
        os.kill(renderers()[worker], signal.SIGKILL)
        presented_frame(output, page)
        # The relay document must leave with its worker.
        wait_renderers({document})
        peer_ctrl(runtime, 31, shift=True)
        prompt = request(prompt)
        peer_ctrl(runtime, 31, shift=True)
        banner(output, previous=prompt)
        quit_window(process, fd, runtime)
        archive, = downloads.iterdir()
        validate(archive, url, png)
    print('Onefile cancelled, lost its worker and relay, then saved one archive without CDP', flush=True)


def exercise(
    browser: Path | capture.Cdp, *, suite: Path, directory: Path, helper: dict[str, str], tools: Path | None,
) -> None:
    for png in (PIXEL, INSTALLED_PNG):
        save(browser, suite, directory, helper, png, tools)


def save(
    browser: Path | capture.Cdp, suite: Path, directory: Path, helper: dict[str, str], png: bytes, tools: Path | None,
) -> None:
    assets = {'/menu': ('text/html; charset=utf-8', PAGE.encode()), '/image.png': ('image/png', png)}
    with tempfile.TemporaryDirectory() as tmp, application('', assets=assets) as (url, requests, _, _):
        root = Path(tmp).resolve() / 'suite'
        package(suite, root, full=True, organizer=False)
        for name, digest in (helper | {
            'inject/onefile/capture.js': '35b3174b9c5a678eb4095d60f64d18b20050765c4ea89c501e07d35ff375d85f',
            'inject/onefile/loader.js': 'b2dd74a4da628537e39add6a16662e1a9c39bc4ad078a67b0953e964ea6bfc99',
        }).items():
            if hashlib.sha256((root / name).read_bytes()).hexdigest() != digest:
                raise ValueError(f'expected suite asset {name} at extensions 7e3cbdc')
        reference = None
        with installed_session(browser, root, tools) as (client, desktop), capture.visit(client, url) as page:
            if isinstance(browser, Path):
                client.send('Browser.setDownloadBehavior', {'behavior': 'allow', 'eventsEnabled': True, 'downloadPath': str(directory)})
            wait_for(client, page, "document.title + '/' + document.images[0]?.complete", 'Installed capture/true')
            if png == PIXEL:
                wait_for(client, page, "document.title + '/' + document.images[0]?.naturalWidth", 'Installed capture/1')
            else:
                print('installed fixture image width', text(client, page, 'String(document.images[0].naturalWidth)'), flush=True)
            if png == INSTALLED_PNG and isinstance(browser, Path):
                require_incomplete(client, page)
            elif desktop is not None:
                presented_png(desktop[1], screenshot_png(client, page))
            if desktop is not None:
                source = source_frame(desktop[1])
            _, popup = open_popup(client, IDENTITY, url, 'Browser Extensions')
            wait_for(client, popup, "document.querySelector('[data-arc-state]')?.textContent ?? ''", 'Not active')
            if text(client, popup, "String(document.querySelector('[data-onefile-save]').disabled)") != 'false':
                raise ValueError('Onefile is disabled')
            if desktop is not None:
                panel = screenshot_png(client, popup)
                presented_png(desktop[1], panel)
                reference = source, panel, button_center(client, popup, 'onefile-save')
            press(client, popup, 'onefile-save', desktop)
            if client.wait_event('Target.detachedFromTarget', timeout=10).get('sessionId') != popup:
                raise ValueError('wrong popup detached')
            deadline = time.monotonic() + 20
            while time.monotonic() < deadline:
                output = list(directory.iterdir())
                if len(output) == 1 and output[0].name.endswith('.html'):
                    validate(output[0], url, png)
                    if desktop is not None:
                        text(client, page, "document.documentElement.style.background = '#46725e'")
                        wait_color(desktop[1], bytes.fromhex('46725eff'))
                    if png == INSTALLED_PNG and isinstance(browser, Path):
                        require_incomplete(client, page)
                    output[0].unlink()
                    break
                time.sleep(.05)
            else:
                paths = []
                while not requests.empty():
                    paths.append(requests.get_nowait()[0])
                raise ValueError(f'no archive, files {[p.name for p in directory.iterdir()]}, requests {paths!r}')
        if reference is not None and isinstance(browser, Path) and tools is not None:
            standalone(browser, tools.resolve(strict=True), root, url, png, *reference)
