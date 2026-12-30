"""Check the pinned Grab reveal policy by reopening its mirror with the origin stopped."""

import argparse
from hashlib import sha256
import os
from pathlib import Path
import subprocess
import sys
import tempfile

import pool
from journey import application, capture, connected, prepare_loopback, renderer_pool, text


FIXTURE = 'a2ab36ad0bf0619f79297676b3b23cc78f843a0651c1fd3899b2b77ceec092f1'
STATE = """(() => {
    const content = document.getElementById('content');
    const modal = document.getElementById('closed-modal');
    const slider = document.querySelector('.flickity-slider');
    const visible = node => {
        const style = getComputedStyle(node);
        return style.visibility === 'visible' && style.opacity !== '0' && node.getBoundingClientRect().height > 0;
    };
    return [content.textContent, visible(content), content.hasAttribute('data-grab-reveal-finalized'),
            visible(modal), modal.hasAttribute('data-grab-reveal-finalized'),
            slider.hasAttribute('data-grab-static-carousel'), slider.children.length,
            slider.querySelector('[aria-selected=true] img').alt,
            slider.querySelector('img[alt=other]') !== null, getComputedStyle(slider).transform === 'none'].join('|');
})()"""


def archive(grab: Path, browser: Path, root: Path, html: bytes, reveal: bool) -> Path:
    assets = {'/': ('text/html', html),
              '/carousel.svg': ('image/svg+xml', b'<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"/>')}
    output = root / 'out'
    with application('', assets=assets) as (menu, *_):
        command = [grab, '--binary', browser, '--no-ublock', '--out', output, '--profile-root', root / 'profile',
                   '--workers', '1', '--asset-workers', '1', '--browser-pages', '1', '--http-only', '--robots']
        if not reveal:
            command.append('--no-offline-reveal')
        command.append(menu.removesuffix('menu'))
        env = dict(os.environ, GRAB_HOME=str(root / 'home'), MANGANESE_TEST_LAUNCH='1')
        result = pool.run_client([str(item) for item in command], 100, env=env)
        print(result.stdout, end='', flush=True)
        result.check_returncode()
    return output / '127.0.0.1'


def reopen(browser: Path, mirror: Path, reveal: bool) -> None:
    mime = {'.svg': 'image/svg+xml', '.html': 'text/html', '.css': 'text/css'}
    assets = {'/' + file.relative_to(mirror).as_posix(): (mime[file.suffix], file.read_bytes())
              for file in mirror.rglob('*') if file.suffix in mime}
    if '/index.html' not in assets:
        raise ValueError('Grab did not save the fixture')
    with application('', assets=assets) as (menu, requests, *_), connected(browser) as client:
        with capture.visit(client, menu.removesuffix('menu') + 'index.html') as page:
            state = text(client, page, STATE)
            expected = 'true|true|false|false|true|1|selected|false|true' if reveal else 'false|false|false|false|false|2|selected|true|false'
            if state != 'content without reveal callback|' + expected:
                raise ValueError(f'reopened mirror with reveal={reveal}: {state}')
            fetched = {requests.get_nowait()[0] for _ in range(requests.qsize())}
            if '/_grab/127.0.0.1/carousel.svg' not in fetched.intersection(assets):
                raise ValueError(f'missing offline carousel image in {fetched}')
            print(f'reveal={reveal} {state}', flush=True)


def main() -> None:
    parser = capture.Parser(description=__doc__, allow_abbrev=False, formatter_class=argparse.RawDescriptionHelpFormatter,
                            epilog=f"""On isolated loopback with the managed SDK launch adapter:
  cpu-slot run --cpus 2 -- agent-admit --memory-max 384M --pids-max 384 -- unshare -Urn python3 -B oracle/harness/engine-page/sdk_reveal.py "$GRAB" "$BROWSER" "$FIXTURE"

Ctrl-C discards temporary mirrors and stops the run (SIGINT, shell status 130).
A second Ctrl-C forces exit. Rerun from the start.
Exit 1 on failure, 2 on invalid arguments.

{capture.FOOTER}""")
    revision = sha256(Path(__file__).read_bytes()).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version', version=f'%(prog)s 1 (source sha256 {revision})'
                        + ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    parser.add_argument('grab', type=Path, help='pinned managed Grab binary')
    parser.add_argument('browser', type=Path, help='static Manganese browser staged as chrome for SDK profile ownership')
    parser.add_argument('fixture', type=Path, help='SDK tests/fixtures/reveal-finalization/index.html')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    if not os.getenv('TMPDIR') or not os.getenv('CPU_SLOT_COUNT'):
        parser.error('run under cpu-slot with TMPDIR set to checkout scratch')
    html = args.fixture.read_bytes()
    if sha256(html).hexdigest() != FIXTURE:
        raise ValueError('changed SDK reveal fixture')
    prepare_loopback()
    browser = args.browser.resolve(strict=True)
    os.umask(0o077)
    with renderer_pool.delegated():
        for reveal in (False, True):
            with tempfile.TemporaryDirectory() as directory:
                mirror = archive(args.grab.resolve(strict=True), browser, Path(directory), html, reveal)
                reopen(browser, mirror, reveal)


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'sdk_reveal.py: {error}')
