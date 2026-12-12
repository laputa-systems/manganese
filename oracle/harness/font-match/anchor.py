from contextlib import closing
from dataclasses import dataclass
import json
import sys

from corpus import CANDIDATE, ORACLE, ROOT, face_name, fallback, family

sys.path[:0] = [str(ROOT / 'oracle/launch'), str(ROOT / 'oracle/harness')]
import launch
from fuzzdriver import Peer


@dataclass(frozen=True)
class Case:
    font: str
    text: str
    lang: str
    requests: tuple[bytes, ...]


CASES = (
    Case('32px "Noto Sans"', 'ax', 'en', (family('Noto Sans'),)),
    Case('italic 700 32px "Noto Sans"', 'ax', 'en', (family('Noto Sans', 700, 1),)),
    Case('italic 32px "Noto Serif Display"', 'ax', 'en', (family('Noto Serif Display', 400, 1),)),
    Case('700 32px "Noto Sans Mono"', 'ax', 'en', (family('Noto Sans Mono', 700),)),
    Case('32px sans-serif', 'ax', 'en', (family('sans-serif'),)),
    Case('32px serif', 'ax', 'en', (family('serif'),)),
    Case('32px monospace', 'ax', 'en', (family('monospace'),)),
    Case('32px "Definitely Absent", "Noto Serif"', 'ax', 'en',
         (family('Definitely Absent'), family('Noto Serif'))),
    Case('32px "Noto Sans"', '⟰', 'en', (fallback('⟰', 'en'),)),
    Case('32px "Noto Sans"', '🜁', 'fr', (fallback('🜁', 'fr'),)),
    Case('32px "Noto Sans"', '👪', 'en', (fallback('👪', 'und-zsye'),)),
    Case('32px "Noto Sans"', 'Я', 'ru', (family('Noto Sans'),)),
    Case('32px "Noto Sans"', 'ϑ', 'el', (family('Noto Sans'),)),
)
MISSING = (('日', 'ja'), ('汉', 'zh-CN'), ('한', 'ko'), ('😀', 'und-zsye'), ('🦄', 'und-zsye'))


def expected_faces() -> list[str]:
    peers: list[Peer] = []
    try:
        for role, path in (('anchor-oracle', ORACLE), ('anchor-candidate', CANDIDATE)):
            peer = Peer(role, path, 30, 256)
            peers.append(peer)
            peer.handshake()

        def witness(request: bytes) -> str | None:
            expected = peers[0].ask(request)
            actual = peers[1].ask(request)
            if actual != expected:
                raise ValueError(f'oracle/candidate disagreement on {request!r}: {expected!r} versus {actual!r}')
            return face_name(actual)

        faces = []
        for case in CASES:
            identities = [witness(request) for request in case.requests]
            if any(identities[:-1]) or identities[-1] is None:
                raise ValueError(f'invalid browser fixture {case}: {identities}')
            faces.append(identities[-1])
        for text, locale in (*MISSING, ('\U0010ffff', '')):
            if witness(fallback(text, locale)) is not None:
                raise ValueError(f'expected a coverage gap for {text!r} in {locale}')
        for peer in peers:
            peer.finish()
        return faces
    finally:
        for peer in peers:
            peer.stop()


def main() -> None:
    faces = expected_faces()
    postscripts = {}
    for line in (ROOT / 'crates/font-match/src/faces.tsv').read_text().splitlines():
        columns = line.split('\t')
        postscripts[columns[0]] = columns[7]
    run_dir = launch.new_run_dir('font-match-anchor', 'headless')
    payload = {'styles': [{'font': c.font, 'text': c.text, 'lang': c.lang} for c in CASES],
               'missing': [text for text, _ in MISSING]}
    (run_dir / 'inputs.json').write_text(json.dumps(payload))
    archive = launch.resolve_archive(run_dir, 'x86_64', None, None)
    with closing(launch.open_session(run_dir, archive)) as session:
        _, browser = session.start_browser('headless')
        try:
            result = json.loads(session.sidecar(
                ['python3', '-B', '/font-match/anchor-sidecar.py'],
                {ROOT / 'oracle/harness/font-match': '/font-match:ro', run_dir: '/inputs:ro'}, timeout=120))
            (run_dir / 'result.json').write_text(json.dumps(result, indent=2))
            mismatches = []
            for case, filename, fonts in zip(CASES, faces, result['fonts'], strict=True):
                expected = [(postscripts[filename], len(case.text), False)]
                actual = [(font['postScriptName'], font['glyphCount'], font['isCustomFont']) for font in fonts]
                if actual != expected:
                    mismatches.append(f'{case}: expected {expected}, got {actual}')
            expected_canvas = {'visible': True, 'distinguishesLatin': True, 'missing': [True] * len(MISSING)}
            if result['canvas'] != expected_canvas:
                mismatches.append(f'missing glyph metrics or pixels differ: {result["canvas"]}')
            if mismatches:
                raise RuntimeError('\n'.join(mismatches))
            shutdown = session.probe('--close')
            if not shutdown.get('shutdown', {}).get('ok') or browser.wait(timeout=15) != 0:
                raise RuntimeError('frozen browser shutdown failed')
            print(f'anchor {len(CASES)} CSS platform face identities and {len(MISSING)} missing-glyph canvas comparisons agree')
        finally:
            if browser.poll() is None:
                browser.kill()
                browser.wait()


if __name__ == '__main__':
    main()
