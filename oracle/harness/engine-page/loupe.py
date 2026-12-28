"""Serve the pinned Loupe reader and verify a complete Wasm extraction."""

import hashlib
import json
from pathlib import Path


JS = '/defuddle_wasm.js'
WASM = '/defuddle_wasm_bg.wasm'

FIRST = 'On Tuesday the expedition returned from the first field trip.'
SECOND = 'The map contains a precise path to the π observatory. This sentence contains a comma, an em dash — and a star ★.'
ARTICLE = f'<article><h2>Orion</h2>\n<p>{FIRST}</p>\n<p>{SECOND}</p>\n'
DOCUMENT = ('<!doctype html><meta charset=utf-8><title>Field report</title>\n'
            f'<meta name=author content="Ann K">{ARTICLE}<iframe src="about:blank"></iframe></article>')

PAGE = f"""<!doctype html><meta charset=utf-8><title>Loupe</title>
<script>window.outcome = 'pending';</script>
<script type=module>
import init, {{ list_extractors, parse_page }} from './defuddle_wasm.js';
init().then(() => {{
    const names = list_extractors().split('\\n');
    const page = JSON.parse(parse_page({json.dumps(DOCUMENT)}, 'https://notes.example/report', ''));
    window.outcome = JSON.stringify({{names, page}});
}}).catch(error => window.outcome = JSON.stringify({{error: String(error)}}));
</script>"""

EXPECTED = {
    'names': ['hackernews', 'substack', 'reddit', 'github', 'gmail', 'chatgpt', 'mastodon', 'twitter'],
    'page': {
        'content': ARTICLE + '</article>',
        'content_markdown': f'## Orion\n\n{FIRST}\n\n{SECOND}',
        'title': 'Field report', 'author': 'Ann K', 'description': '', 'published': '',
        'site': 'Ann K', 'domain': 'notes.example', 'extractor_type': None,
    },
}


class InputMismatch(ValueError):
    def __init__(self, file: Path):
        self.file = file
        super().__init__(f'unexpected Loupe input: {file}')


def pinned(file: Path, size: int, digest: str) -> bytes:
    with file.open('rb') as stream:
        data = stream.read(size + 1)
    if len(data) != size or hashlib.sha256(data).hexdigest() != digest:
        raise InputMismatch(file)
    return data


def assets(source: Path) -> dict[str, tuple[str, bytes]]:
    script = pinned(source / JS[1:], 9586, 'a01958b1e31372937ca713b55b36784901449c14fd6b787c85c23477e78d9d4e')
    module = pinned(source / WASM[1:], 1153039, 'c106c49409b105db00a5c9dab4d8650c5b32dd04c09dd0fabcf68213759ef7b2')
    return {
        '/loupe': ('text/html', PAGE.encode()),
        JS: ('text/javascript', script),
        WASM: ('application/wasm', module),
    }
