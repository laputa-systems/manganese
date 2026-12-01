import json
import pathlib
import struct
import subprocess
import sys

root = pathlib.Path(__file__).resolve().parents[3]
sys.path.insert(0, str(root / 'oracle/launch'))
sys.path.insert(0, str(root / 'oracle/harness/cookies'))
import launch

import anchor_case

ORACLE = root / '.work/tmp/cookies/oracle'


def harness(record):
    process = subprocess.Popen([str(ORACLE)], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    process.stdin.write(b'MGB1')
    process.stdin.flush()
    if process.stdout.read(4) != b'MGB1':
        raise RuntimeError('the harness wrote an invalid protocol header')
    process.stdin.write(struct.pack('>I', len(record)) + record)
    process.stdin.flush()
    header = process.stdout.read(4)
    if len(header) != 4:
        raise RuntimeError('the harness stopped before responding')
    output = process.stdout.read(struct.unpack('>I', header)[0]).decode()
    process.stdin.close()
    if process.wait():
        raise RuntimeError('the harness failed')
    return output


def observed(output):
    cookies = [anchor_case.harness_line(line[2:]) for line in output.splitlines() if line.startswith('c ')]
    document = bytes.fromhex(next(line[5:] for line in output.splitlines() if line.startswith('line '))).decode()
    return sorted(cookies), sorted(pair for pair in document.split('; ') if pair)


def document_pairs(value):
    return sorted(pair for pair in value.split('; ') if pair)


def main():
    if not ORACLE.is_file():
        raise SystemExit(f'{ORACLE} is missing; run make cookies-harness')
    run_dir = launch.new_run_dir('cookies-anchor', 'headless')
    archive = launch.resolve_archive(run_dir, 'x86_64', None, None)
    session = launch.open_session(run_dir, archive)
    browser = None
    try:
        _, browser = session.start_browser('headless')
        output = session.sidecar(['python3', '-B', '/cookies/anchor-sidecar.py'],
                                 {root / 'oracle/harness/cookies': '/cookies:ro'}, timeout=600)
        (run_dir / 'observed.json').write_text(output)
        shutdown = session.probe('--close')
        if not shutdown.get('shutdown', {}).get('ok') or browser.wait(timeout=15) != 0:
            raise RuntimeError('browser shutdown failed')
    finally:
        if browser is not None and browser.poll() is None:
            browser.kill()
            browser.wait()
        session.close()

    frozen = json.loads(output)
    browser_cookies = frozen['cookies']
    browser_document = document_pairs(frozen['document'])
    harness_cookies, harness_document = observed(harness(anchor_case.record()))
    failures = []
    if browser_cookies != harness_cookies:
        missing = sorted(set(harness_cookies) - set(browser_cookies))
        extra = sorted(set(browser_cookies) - set(harness_cookies))
        failures.append(f'cookie jars differ\n  only in harness: {missing}\n  only in browser: {extra}')
    if browser_document != harness_document:
        failures.append(f'document.cookie differs\n  browser {browser_document!r}\n  harness {harness_document!r}')
    names = {line.split(' ', 1)[0].removeprefix('name=') for line in browser_cookies}
    expected = {'anchor_http', 'anchor_persist', 'anchor_domain', 'anchor_script', 'anchor_low',
                'anchor_cdp_domain', 'anchor_partitioned', 'anchor_cdp_session', 'anchor_elsewhere'}
    if names != expected:
        failures.append(f'cookie names are {sorted(names)!r}, not {sorted(expected)!r}')
    if any(line.startswith('name=anchor_http ') and 'httponly=1' not in line for line in browser_cookies):
        failures.append('the HttpOnly cookie lost its HttpOnly attribute')
    if 'anchor_http=' in frozen['document']:
        failures.append('document.cookie exposed the HttpOnly cookie')
    if not any(line.startswith('name=anchor_partitioned ') and 'partition=https://top.test,1' in line
               for line in browser_cookies):
        failures.append('the partitioned cookie lost its partition key')
    for failure in failures:
        print(failure, file=sys.stderr)
    if failures:
        raise SystemExit(f'anchor {len(failures)} checks failed')
    print(f'anchor 1/1: {len(browser_cookies)} jar cookies and {len(browser_document)} document.cookie '
          f'pairs agree with the source harness')


if __name__ == '__main__':
    main()
