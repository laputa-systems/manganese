"""Inventory and compare static WPT reference pairs."""

from dataclasses import dataclass
from enum import StrEnum
import hashlib
from html.parser import HTMLParser
import json
from pathlib import Path
from urllib.parse import urljoin, urlsplit

from resources_linux import InvalidPath, directory, html_files, read_at


class Decision(StrEnum):
    REQUIRE = 'require'
    DEFER = 'defer'


class Basis(StrEnum):
    HYDROGEN = 'hydrogen'
    STANDARD = 'standard'
    OBSERVE = 'observe'


class Relation(StrEnum):
    MATCH = 'match'
    MISMATCH = 'mismatch'


@dataclass(frozen=True, slots=True)
class Pair:
    path: str
    relation: Relation
    reference: str


class Links(HTMLParser):
    def __init__(self) -> None:
        super().__init__()
        self.pairs: list[tuple[Relation, str]] = []
        self.static = True

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        fields = {k: v or '' for k, v in attrs}
        if (len(fields) != len(attrs) or tag in {'script', 'iframe', 'frame', 'embed', 'object', 'video', 'audio',
                                                 'base', 'canvas', 'animate', 'animatemotion', 'animatetransform'}
                or any(name.startswith('on') for name in fields)
                or 'reftest-wait' in fields.get('class', '').split()
                or 'test-wait' in fields.get('class', '').split()):
            self.static = False
        if tag == 'meta':
            if fields.get('name', '').lower() in {'fuzzy', 'variant', 'viewport'} or 'http-equiv' in fields:
                self.static = False
            if fields.get('name') == 'flags' and set(fields.get('content', '').split()) & {'interact', 'paged'}:
                self.static = False
        if tag == 'link':
            for token in fields.get('rel', '').lower().split():
                if token in (Relation.MATCH, Relation.MISMATCH):
                    self.pairs.append((Relation(token), fields.get('href', '')))


def local(path: str) -> bool:
    return (path.isascii() and path.isprintable() and path.endswith('.html')
            and not any(char in path for char in ' ?#%:\\')
            and not any(part in ('', '.', '..') for part in path.split('/'))
            and not any(marker in path for marker in ('.https.', '.sub.', '-manual.', '-print.', '-crash.')))


def scan(tree: Path, path: str) -> Links | None:
    if not local(path):
        return None
    *parts, name = path.split('/')
    try:
        with directory(tree, parts) as fd:
            source = read_at(fd, name).decode('utf-8')
    except (FileNotFoundError, NotADirectoryError, InvalidPath, UnicodeDecodeError):
        return None
    if '@keyframes' in source.lower():
        return None
    links = Links()
    links.feed(source)
    links.close()
    return links if links.static else None


def pair(tree: Path, path: str) -> Pair | None:
    links = scan(tree, path)
    if links is None or len(links.pairs) != 1:
        return None
    relation, href = links.pairs[0]
    url = urlsplit(href)
    if url.scheme or url.netloc or url.query or url.fragment or not href or href.startswith('//'):
        return None
    reference = urljoin('/' + path, href).removeprefix('/')
    if path == reference or scan(tree, reference) is None:
        return None
    return Pair(path, relation, reference)


def inventory(tree: Path, inputs: list[str]) -> list[Pair]:
    pairs: dict[str, Pair] = {}
    for entry in inputs:
        if entry.startswith('!'):
            if pairs.pop(entry[1:], None) is None:
                raise ValueError(f'unmatched reference exclusion: {entry}')
            continue
        if local(entry):
            selected = pair(tree, entry)
            found = [selected] if selected is not None else []
        else:
            if not entry.startswith('css/') or not local(entry + '/test.html'):
                raise ValueError(f'expected a CSS directory: {entry}')
            try:
                found = [p for path in html_files(tree, entry) if (p := pair(tree, path))]
            except (FileNotFoundError, NotADirectoryError) as error:
                raise ValueError(f'expected a CSS directory: {entry}') from error
        if not found:
            raise ValueError(f'no static reference pair for {entry}')
        for item in found:
            if item.path in pairs:
                raise ValueError(f'duplicate reference test: {item.path}')
            pairs[item.path] = item
    if not pairs:
        raise ValueError('empty reference set')
    return sorted(pairs.values(), key=lambda item: item.path)


def verdicts(pairs: list[Pair], images: dict[str, str]) -> dict[str, bool]:
    paths = {path for p in pairs for path in (p.path, p.reference)}
    if paths != images.keys():
        raise ValueError('incomplete reference capture')
    return {p.path: (images[p.path] == images[p.reference]) == (p.relation is Relation.MATCH) for p in pairs}


def standard_pairs(results: dict[str, bool], decisions: str) -> set[str]:
    required: set[str] = set()
    seen: set[str] = set()
    for row in decisions.splitlines():
        decision, path = row.split('\t')
        if path in seen or results.get(path) is not False:
            raise ValueError(f'invalid standard decision for {path}')
        seen.add(path)
        if Decision(decision) is Decision.REQUIRE:
            required.add(path)
    return required


def encode_pairs(pin: str, browser: str, pairs: list[Pair], first: dict[str, str], second: dict[str, str],
                 expected: str | None, *, decisions: str | None = None) -> str:
    results = verdicts(pairs, first)
    repeat = verdicts(pairs, second)
    if results != repeat:
        changed = [path for path, result in results.items() if repeat.get(path) != result]
        raise ValueError(f'reference verdicts differed across fresh profiles: {", ".join(changed)}')
    if first != second:
        unstable = [path for path, digest in first.items() if second[path] != digest]
        raise ValueError(f'reference pixels differed across fresh profiles: {", ".join(unstable)}')
    report = {'wpt': pin, 'hydrogen': browser,
              'pairs': [[p.path, p.relation, p.reference, results[p.path]] for p in pairs]}
    encoded = json.dumps(report, sort_keys=True, indent=2) + '\n'
    digest = hashlib.sha256(encoded.encode()).hexdigest()
    if expected is not None and expected != digest:
        raise ValueError('reference pin, browser, links or results changed')
    if decisions is None:
        return encoded
    if expected is None:
        raise ValueError('only recorded pairs may become a target')
    required = standard_pairs(results, decisions)
    rows = [f'wpt-ref-v1\t{pin}\t{browser}\t{digest}\n']
    for p in pairs:
        if results[p.path]:
            basis = Basis.HYDROGEN
        elif p.path in required:
            basis = Basis.STANDARD
        else:
            basis = Basis.OBSERVE
        rows.append(f'{p.path}\t{basis}\t{p.relation}\t{p.reference}\n')
    return ''.join(rows)
