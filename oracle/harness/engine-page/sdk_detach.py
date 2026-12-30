"""Compare SHD-56 root session lifetimes in paired SDK debug traces."""

import argparse
from dataclasses import dataclass
import hashlib
import json
from pathlib import Path
import re
import sys

from journey import capture


@dataclass(frozen=True)
class RootTrace:
    url: str
    final: str
    navigations: tuple[str, ...]
    detached: bool
    changed: bool
    captured: bool


def decode(line: str) -> RootTrace:
    trace = json.loads(line)
    root = trace['context']
    url, final = trace['url'], root['lastFrameUrl']
    session, target = root['sessionId'], root['targetId']
    if not all(isinstance(value, str) and value for value in (url, session, target)) or not isinstance(final, str):
        raise ValueError('missing root session, target or URL')
    navigations = []
    detached = changed = captured = False
    for event in trace['events']:
        match event['method']:
            case 'Target.detachedFromTarget' if event['rootSession'] is True:
                if (event['targetType'] == 'page' and event['sessionId'] == session
                        and event['contextTargetId'] == target and event['url'] == url):
                    detached = True
                changed = True
            case 'Target.attachedToTarget':
                changed = True
            case 'Page.frameNavigated' if event.get('frameId') == target and event['sessionId'] == session:
                navigations.append(event['url'])
            case 'html_captured':
                captured = True
    return RootTrace(url, final, tuple(navigations), detached, changed,
                     captured and root['timedOut'] is False and root['rootDocumentSeen'] is True)


def compare(hydrogen: Path, candidate: Path) -> None:
    detached = sum(decode(line).detached for line in hydrogen.read_text().splitlines())
    if not detached:
        raise ValueError('Hydrogen did not detach a root page session')

    remaining = {f'{batch}-{tab}' for batch in range(4) for tab in range(3)}
    for line in candidate.read_text().splitlines():
        trace = decode(line)
        url = trace.url
        if re.fullmatch(r'http://127\.0\.0\.1:\d+/worker', url):
            continue
        combo = re.fullmatch(r'http://127\.0\.0\.1:\d+/combo\?r=(\d-\d)', url)
        if not combo or combo[1] not in remaining or not trace.captured:
            raise ValueError(f'unexpected, duplicate or unsuccessful navigation {url}')
        if not re.fullmatch(r'http://localhost:\d+/final', trace.final):
            raise ValueError(f'missing final destination for {url}')
        if trace.changed:
            raise ValueError(f'target lifecycle changed for {url}')
        if trace.navigations != (url, trace.final):
            raise ValueError(f'expected both navigations on the same root for {url}, got {trace.navigations}')
        remaining.remove(combo[1])
    if remaining:
        raise ValueError(f'missing combo traces {sorted(remaining)}')
    print(f'Hydrogen root detach traces {detached}, Manganese retained roots 12/12')


def main() -> None:
    parser = capture.Parser(description=__doc__, allow_abbrev=False, formatter_class=argparse.RawDescriptionHelpFormatter,
                            epilog=f"""Use one trace object per line from the pinned shd56_detach fixture.
Include successful renders in the candidate debug log. This diagnoses a
lifecycle difference. It does not certify the original detach assertion.
Ctrl-C stops the comparison (SIGINT, shell status 130). A second Ctrl-C forces exit.
Inputs are unchanged. Run again from the start.
Exit 1 on invalid evidence or a failed comparison, 2 on invalid arguments.

  python3 -B oracle/harness/engine-page/sdk_detach.py hydrogen.jsonl candidate.jsonl

{capture.FOOTER}""")
    revision = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()[:12]
    parser.add_argument('-v', '--version', action='version',
                        version=f'%(prog)s 1 (source sha256 {revision})' + ('\n' + capture.FOOTER if sys.stdout.isatty() else ''))
    parser.add_argument('hydrogen', type=Path, help='Hydrogen error traces')
    parser.add_argument('candidate', type=Path, help='Manganese traces including successful renders')
    if not sys.argv[1:]:
        parser.print_help()
        return
    args = parser.parse_args()
    compare(args.hydrogen, args.candidate)


if __name__ == '__main__':
    try:
        capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, TypeError, KeyError, AttributeError) as error:
        sys.exit(f'sdk_detach.py: {error}')
