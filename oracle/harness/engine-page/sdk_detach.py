"""Compare SHD-56 root session lifetimes in paired SDK debug traces."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import sys

from journey import capture


def compare(hydrogen: Path, candidate: Path) -> None:
    detached = 0
    for line in hydrogen.read_text().splitlines():
        trace = json.loads(line)
        root = trace['context']
        if any(event['method'] == 'Target.detachedFromTarget' and event['rootSession'] is True
               and event['targetType'] == 'page' and event['sessionId'] == root['sessionId']
               and event['contextTargetId'] == root['targetId'] and event['url'] == trace['url']
               for event in trace['events']):
            detached += 1
    if not detached:
        raise ValueError('Hydrogen did not detach a root page session')

    remaining = {f'{batch}-{tab}' for batch in range(4) for tab in range(3)}
    for line in candidate.read_text().splitlines():
        trace = json.loads(line)
        url = trace['url']
        if re.fullmatch(r'http://127\.0\.0\.1:\d+/worker', url):
            continue
        combo = re.fullmatch(r'http://127\.0\.0\.1:\d+/combo\?r=(\d-\d)', url)
        if not combo or combo[1] not in remaining or trace['error'] != 'successful render':
            raise ValueError(f'unexpected, duplicate or unsuccessful navigation {url}')
        root = trace['context']
        final = root['lastFrameUrl']
        if not root['targetId'] or not root['sessionId'] or not re.fullmatch(r'http://localhost:\d+/final', final):
            raise ValueError(f'missing root or final destination for {url}')
        navigated = []
        for event in trace['events']:
            if event.get('rootSession') or event['method'] == 'Target.attachedToTarget':
                raise ValueError(f'target lifecycle changed for {url}')
            if (event['method'] == 'Page.frameNavigated' and event.get('frameId') == root['targetId']
                    and event['sessionId'] == root['sessionId']):
                navigated.append(event['url'])
        if navigated != [url, final]:
            raise ValueError(f'expected both navigations on the same root for {url}, got {navigated}')
        remaining.remove(combo[1])
    if remaining:
        raise ValueError(f'missing combo traces {sorted(remaining)}')
    print(f'Hydrogen root detach traces {detached}, Manganese retained roots 12/12')


def main() -> None:
    parser = capture.Parser(description=__doc__, allow_abbrev=False, formatter_class=argparse.RawDescriptionHelpFormatter,
                            epilog=f"""Use one trace object per line from the pinned shd56_detach fixture.
Include successful renders in the candidate debug log. This diagnoses a
lifecycle difference. It does not certify the original detach assertion.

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
        main()
    except (OSError, ValueError, TypeError, KeyError, AttributeError) as error:
        sys.exit(f'sdk_detach.py: {error}')
