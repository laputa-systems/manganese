"""Check the installed suite's module worker and repeat with two reduced policy controls."""

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile

from journey import capture, extension_path_id, prepare_loopback, renderer_pool, text, unpacked, worker_session
from right_click import wait_for
from settings import CURRENT_SUITE, IDENTITY, install_current
from transcript import SUBTITLES, video

GRANTED = ['EvalError', 'allowed', 'application/wasm', 1153610,
           'hackernews\nsubstack\nreddit\ngithub\ngmail\nchatgpt\nmastodon\ntwitter']
PROBE = """
async function probe(url) {
    const denied = callback => {
        try { callback(); } catch (e) { return e.name; }
        return 'allowed';
    };
    const stringCode = denied(() => eval('1 + 1'));
    const wasm = denied(() => new WebAssembly.Module(new Uint8Array([0,97,115,109,1,0,0,0])));
    let response;
    try { response = await fetch(url); }
    catch (error) { return [stringCode, wasm, error.name]; }
    const bytes = await response.arrayBuffer();
    const unexpected = () => { throw Error('unexpected Wasm import'); };
    const {instance} = await WebAssembly.instantiate(bytes, {'./defuddle_wasm_bg.js': {
        __wbindgen_init_externref_table: unexpected,
        __wbindgen_generic_0000000000000001: unexpected
    }});
    const api = instance.exports;
    const frame = api.__wbindgen_add_to_stack_pointer(-16);
    api.list_extractors(frame);
    const [start, size] = new Uint32Array(api.memory.buffer, frame, 2);
    const names = new TextDecoder().decode(new Uint8Array(api.memory.buffer, start, size));
    api.__wbindgen_add_to_stack_pointer(16);
    return [stringCode, wasm, response.headers.get('Content-Type'), bytes.byteLength, names];
}
"""
WORKER = PROBE + """
chrome.runtime.onMessage.addListener((_, sender, reply) => {
    probe(new URL('defuddle_wasm_bg.wasm', import.meta.url)).then(reply, error => reply(String(error)));
    return true;
});
"""


def check(browser: Path, root: Path, grant: bool) -> None:
    sources = "'self' 'wasm-unsafe-eval'" if grant else "'self'"
    manifest = {
        'manifest_version': 3, 'name': 'Packaged module', 'version': '1', 'options_page': 'test.html',
        'background': {'type': 'module', 'service_worker': 'worker.js'},
        'content_security_policy': {'extension_pages': f"script-src {sources}; object-src 'none'"},
    }
    (root / 'manifest.json').write_text(json.dumps(manifest), encoding='utf-8')
    url = f'chrome-extension://{extension_path_id(root)}/test.html'
    with unpacked(browser, root) as client, capture.visit(client, url) as page:
        result = client.evaluate(page, 'chrome.runtime.sendMessage({})', timeout=15)
        expected = GRANTED if grant else ['EvalError', 'CompileError', 'TypeError']
        if result != expected:
            raise ValueError(f'{sources}: expected {expected!r}, got {result!r}')
        print(sources, result, flush=True)
        wait_for(client, page, """JSON.stringify([
            blocked.sort(), document.querySelector('object').contentDocument === null,
            document.getElementById('fallback').offsetWidth > 0
        ])""", '[[["object-src","data"],["script-src-elem","https://example.test/remote.js"]],true,true]')
        print('blocked remote script and embedded document, displayed object fallback', flush=True)


def installed(browser: Path, root: Path) -> None:
    with unpacked(browser, root) as client, capture.visit(client, 'data:text/html,blank') as page:
        video(client, page, None)
        command = f"chrome.runtime.sendMessage('{IDENTITY}', {{action:'getSubtitle'}})"
        if client.evaluate(page, command, timeout=16) != {'transcript': SUBTITLES}:
            raise ValueError('the installed worker did not return the expected subtitles')
        _, worker = worker_session(client, IDENTITY)
        text(client, worker, "globalThis.moduleResult = 'pending'; (" + PROBE + """)(
            chrome.runtime.getURL('defuddle_wasm_bg.wasm')
        ).then(value => moduleResult = JSON.stringify(value), error => moduleResult = String(error)); 'started'""")
        wait_for(client, worker, 'moduleResult', json.dumps(GRANTED, separators=(',', ':')))
        print('installed suite worker returned subtitles and ran the packaged extractor list', flush=True)


def main() -> None:
    parser = capture.Parser(description=__doc__, allow_abbrev=False,
                            formatter_class=argparse.RawDescriptionHelpFormatter,
                            epilog=f"""Example on Threadripper inside the delegated 384 MiB loopback harness
  %(prog)s --browser ./manganese --suite ./dist/extension-suite

Use checkout scratch for TMPDIR. Exit 1 on failure, 2 for invalid arguments.
Ctrl-C requests cleanup (130). A second Ctrl-C forces exit. Restart from the beginning.

{capture.FOOTER}""")
    revision = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()[:12]
    version = f'%(prog)s 1 (source sha256 {revision})'
    parser.add_argument('-v', '--version', action='version',
                        version=version + ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    parser.add_argument('--browser', required=True, type=Path, help='combined static Manganese executable')
    parser.add_argument('--suite', required=True, type=Path, help='extensions a5b5f69e dist/extension-suite')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    prepare_loopback()
    name = 'defuddle_wasm_bg.wasm'
    module = (args.suite / name).read_bytes()
    if hashlib.sha256(module).hexdigest() != CURRENT_SUITE[name]:
        raise ValueError('unexpected suite module')
    with tempfile.TemporaryDirectory() as directory, renderer_pool.delegated():
        root = Path(directory).resolve()
        (root / name).write_bytes(module)
        (root / 'test.html').write_text("""
            <script src="observe.js"></script>
            <script src="https://example.test/remote.js"></script>
            <object data="data:text/html,loaded" type="text/html"><span id="fallback">blocked</span></object>
        """, encoding='utf-8')
        (root / 'observe.js').write_text("""
            globalThis.blocked = [];
            document.addEventListener('securitypolicyviolation', event => {
                blocked.push([event.effectiveDirective, event.blockedURI]);
            });
        """, encoding='utf-8')
        (root / 'worker.js').write_text(WORKER, encoding='utf-8')
        for grant in (False, True):
            check(args.browser.resolve(strict=True), root, grant)
        install_current(args.suite.resolve(strict=True), root / 'suite')
        installed(args.browser.resolve(strict=True), root / 'suite')


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f'package_wasm.py: {error}')
