"""Drive the candidate download worker through held-body shutdown and SIGKILL."""

from contextlib import ExitStack
import json
import os
from pathlib import Path
import select
import signal
import shutil
import socketserver
import subprocess
import sys
from threading import Thread
from time import monotonic, sleep

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'launch'))
import peer
from records import download_records
from witness import history
from witness_signals import run_interruptible


STARTUP_TIMEOUT = 45
RESUME_TIMEOUT = 45


def latest(profile: Path, guid: str, *, include_receipt: bool = False) -> dict:
    log = next((profile / 'Default/shared_proto_db').glob('*.log'))
    return download_records(log, guid, include_receipt=include_receipt)[-1]


def observe(binary: str, mode: str, root: Path, abrupt: bool, *, durable: bool = True, validator: str = 'strong') -> str:
    profile, downloads, files = (root / name for name in ('profile', 'downloads', 'fixture'))
    for directory in (profile, downloads, files):
        directory.mkdir(parents=True)
    peer.FILES, peer.VALIDATOR, peer.HOLD_PREFIX = files, validator, True
    peer.RESTART_LOCATION = None
    with ExitStack() as cleanup:
        server = cleanup.enter_context(socketserver.ThreadingTCPServer(('127.0.0.1', 0), peer.Peer))
        server.daemon_threads = True
        worker = Thread(target=server.serve_forever)
        worker.start()
        cleanup.callback(worker.join)
        cleanup.callback(server.shutdown)
        cleanup.callback((files / 'release').touch)
        relay = f'127.0.0.1:{server.server_address[1]}'
        with subprocess.Popen([binary, f'--download-profile-{mode}', relay, profile, downloads],
                              stdout=subprocess.PIPE, start_new_session=True, text=True) as process:
            try:
                client = connect_candidate(process)
                try:
                    client.send('Browser.setDownloadBehavior', {'behavior': 'allow', 'downloadPath': peer.DOWNLOAD_PATH, 'eventsEnabled': True})
                    navigation = client.send('Page.navigate', {'url': 'http://forms.test/attachment'}, session=client.page())
                    if (navigation.get('errorText'), navigation.get('isDownload')) != ('net::ERR_ABORTED', True):
                        raise ValueError(f'download navigation differs: {navigation}')
                    guid = client.wait_event('Browser.downloadWillBegin', timeout=15)['guid']
                    name = f'.{guid}.crdownload'
                    partial = downloads / name
                    deadline = monotonic() + 15
                    while monotonic() < deadline:
                        if partial.is_file() and partial.stat().st_size == peer.PREFIX:
                            break
                        sleep(0.02)
                    if partial.read_bytes() != peer.BODY[:peer.PREFIX]:
                        raise ValueError('candidate did not stage the exact held prefix')
                    if abrupt:
                        wait_for_checkpoint(profile, guid, peer.PREFIX if durable else 0)
                        kill(process)
                    else:
                        client.send('Browser.close', timeout=10)
                    status = process.wait(timeout=15)
                    if status != (-signal.SIGKILL if abrupt else 0):
                        raise ValueError(f'unexpected candidate exit status: {status}')
                finally:
                    client.close()
            finally:
                if process.poll() is None:
                    kill(process)
        if len((files / 'requests.jsonl').read_text().splitlines()) != 1:
            raise ValueError('candidate issued an extra request before restart')
        if abrupt:
            expected = {'key': f'21_download,{guid}', 'guid': guid, 'urls': ['http://forms.test/attachment'],
                        'etag': '"download-restart"' if validator == 'strong' else '',
                        'last_modified': 'Sat, 01 Nov 2025 00:00:00 GMT' if validator == 'strong' else '',
                        'total_bytes': len(peer.BODY), 'current_path': f'{peer.DOWNLOAD_PATH}/{name}',
                        'target_path': f'{peer.DOWNLOAD_PATH}/restart.bin', 'received_bytes': peer.PREFIX if durable else 0,
                        'hash_hex': '', 'state': 0, 'interrupt_reason': 0}
            if latest(profile, guid) != expected or partial.read_bytes() != peer.BODY[:peer.PREFIX]:
                raise ValueError(f'checkpoint after SIGKILL differs: {latest(profile, guid)}')
            receipt = latest(profile, guid, include_receipt=True)['receipt']
            if (receipt['start_time'] <= 0 or receipt['tab_url'] != 'about:blank'
                    or receipt['mime_type'] != 'application/octet-stream'
                    or receipt['original_mime_type'] != 'application/octet-stream'):
                raise ValueError(f'checkpoint did not retain the original receipt: {receipt}')
            if history(profile)['downloads']:
                raise ValueError('SIGKILL left a terminal History entry')
        else:
            if list(downloads.iterdir()):
                raise ValueError('orderly shutdown left a partial download')
            check_canceled_history(profile, guid)
    return guid


def check_canceled_history(profile: Path, guid: str) -> None:
    stored = history(profile)
    expected = {'guid': guid, 'current_path': '', 'target_path': f'{peer.DOWNLOAD_PATH}/restart.bin',
                'end_time': 0, 'received_bytes': 0, 'total_bytes': len(peer.BODY),
                'state': 2, 'danger_type': 4, 'interrupt_reason': 41, 'tab_url': 'about:blank',
                'etag': '"download-restart"', 'last_modified': 'Sat, 01 Nov 2025 00:00:00 GMT',
                'mime_type': 'application/octet-stream', 'original_mime_type': 'application/octet-stream'}
    rows = stored['downloads']
    if len(rows) != 1 or rows[0]['start_time'] <= 0:
        raise ValueError(f'orderly shutdown did not record one download: {stored}')
    urls = [{'id': rows[0]['id'], 'chain_index': 0, 'url': 'http://forms.test/attachment'}]
    if {key: rows[0][key] for key in expected} != expected or stored['downloads_url_chains'] != urls:
        raise ValueError(f'shutdown History differs: {stored}')


def wait_for_checkpoint(profile: Path, guid: str, offset: int) -> None:
    deadline = monotonic() + 25
    while monotonic() < deadline:
        try:
            record = latest(profile, guid)
        except (OSError, StopIteration, IndexError, ValueError):
            sleep(0.05)
            continue
        if record['current_path'] and record['received_bytes'] == offset:
            return
        sleep(0.05)
    raise ValueError('candidate did not persist the held prefix')


def kill(process: subprocess.Popen) -> None:
    if os.getpgid(process.pid) != process.pid:
        raise ValueError('candidate does not own its process group')
    os.killpg(process.pid, signal.SIGKILL)


def resume(binary: str, mode: str, source: Path, root: Path, guid: str, case: str) -> None:
    profile, downloads, files = (root / name for name in ('profile', 'downloads', 'fixture'))
    root.mkdir(parents=True)
    shutil.copytree(source / 'profile', profile, symlinks=True)
    shutil.copytree(source / 'downloads', downloads, symlinks=True)
    files.mkdir()
    partial = None
    canceled = None
    if case == 'clean':
        if list(downloads.iterdir()):
            raise ValueError('the orderly shutdown capture contains staging data')
        canceled, = history(profile)['downloads']
    else:
        partial, = downloads.glob('*.crdownload')
    expected = peer.BODY
    if case == 'short':
        with partial.open('r+b') as file:
            file.truncate(peer.PREFIX // 2)
    elif case == 'extra':
        with partial.open('ab') as file:
            file.write(b'bytes beyond the checkpoint')
    elif case == 'alter':
        at = 12345
        expected = expected[:at] + bytes([expected[at] ^ 1]) + expected[at + 1:]
        partial.write_bytes(expected[:peer.PREFIX])
    elif case == 'symlink':
        outside = root / 'outside-share.bin'
        partial.rename(outside)
        partial.symlink_to(outside)
    peer.FILES, peer.HOLD_PREFIX = files, False
    peer.VALIDATOR = 'weak' if case in ('weak', 'validator-mismatch') else 'strong'
    peer.RESTART_LOCATION = (b'http://other.test/asset' if case == 'redirect-cross' else
                             b'/asset' if case in ('redirect-range', 'redirect-full') else None)
    retry_guid = None
    with ExitStack() as cleanup:
        server = cleanup.enter_context(socketserver.ThreadingTCPServer(('127.0.0.1', 0), peer.Peer))
        server.daemon_threads = True
        worker = Thread(target=server.serve_forever)
        worker.start()
        cleanup.callback(worker.join)
        cleanup.callback(server.shutdown)
        relay = f'127.0.0.1:{server.server_address[1]}'
        command = [binary, f'--download-profile-{mode}', relay, profile, downloads, '--manual-resume']
        environment = os.environ.copy()
        if mode == 'process' and case in ('redirect-range', 'redirect-full', 'redirect-cross'):
            environment['MANGANESE_RESUME_TRACE'] = str(root / 'resume-trace.json')
        with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              start_new_session=True, text=True, env=environment) as process:
            try:
                client = connect_candidate(process)
                try:
                    client.send('Browser.setDownloadBehavior', {'behavior': 'allow', 'downloadPath': peer.DOWNLOAD_PATH, 'eventsEnabled': True})
                    if (files / 'requests.jsonl').exists():
                        raise ValueError('browser restart sent a request before explicit Resume')
                    result = submit_resume(process, guid)
                    if case == 'clean':
                        retry_guid = retry_canceled_download(client, guid, result, files)
                    elif case == 'symlink':
                        if not result.startswith('resume rejected: opening the partial download:'):
                            raise ValueError(f'the browser accepted a symlink as a staged download: {result}')
                    elif case in ('validator-mismatch', 'redirect-range'):
                        if result != 'resume rejected: the resumed transfer did not publish a complete file':
                            raise ValueError(f'the browser accepted the mismatched entity: {result}')
                    elif case == 'redirect-cross':
                        if result != 'resume rejected: document redirect failed with net::ERR_UNSAFE_REDIRECT':
                            raise ValueError(f'the browser accepted the cross-origin redirect: {result}')
                    elif result != 'resumed':
                        raise ValueError(f'browser did not complete {case} Resume: {result}')
                    client.send('Browser.getVersion')
                    if case != 'clean' and any(str(event.get('method', '')).startswith('Browser.download') for event in client.events):
                        raise ValueError('Resume issued unexpected DevTools download events')
                    client.send('Browser.close', timeout=10)
                    if process.wait(timeout=15) != 0:
                        raise ValueError('the resumed browser failed to exit cleanly')
                finally:
                    client.close()
            finally:
                if process.poll() is None:
                    kill(process)
    log = files / 'requests.jsonl'
    requests = [json.loads(line).lower() for line in log.read_text().splitlines()] if log.exists() else []
    if mode == 'process' and case in ('redirect-range', 'redirect-full', 'redirect-cross'):
        trace = json.loads((root / 'resume-trace.json').read_text())
        submitted = [event['request'] for event in trace['events'] if event['name'] == 'browser.request_submitted']
        started = [event['request'] for event in trace['events'] if event['name'] == 'network.factory_started']
        expected_starts = submitted if case == 'redirect-range' else []
        if trace['dropped'] or len(submitted) != len(requests) or started != expected_starts:
            raise ValueError(f'unexpected redirect Resume trace: {trace}')
    rows = history(profile)['downloads']
    if case == 'clean':
        assert canceled is not None and retry_guid is not None
        verify_retry(downloads, canceled, retry_guid, requests, rows)
        return
    if case == 'symlink':
        if requests or rows or outside.read_bytes() != peer.BODY[:peer.PREFIX] or not partial.is_symlink():
            raise ValueError('rejecting the symlink changed the file or issued a request')
        return
    ranges = [] if case in ('early', 'weak', 'redirect-full', 'redirect-cross') else ['range']
    if case in ('early', 'weak', 'short'):
        ranges.append('full')
    if case == 'redirect-full':
        if len(requests) != 2 or not requests[0].startswith('get /attachment ') or not requests[1].startswith('get /asset '):
            raise ValueError(f'full Resume did not follow the saved URL redirect: {requests}')
        ranges.extend(['full', 'full'])
    if case == 'redirect-cross':
        ranges.append('full')
    if len(requests) != len(ranges):
        raise ValueError(f'unexpected request sequence after Resume: {requests}')
    for request, kind in zip(requests, ranges, strict=True):
        if ('\r\naccept-encoding: identity\r\n' not in request
            or '\r\nauthorization:' in request or '\r\nproxy-authorization:' in request
            or ('\r\nrange:' in request) != (kind == 'range')
            or ('\r\nif-range:' in request) != (kind == 'range')):
            raise ValueError(f'incorrect Resume headers: {request}')
        if kind == 'range' and (f'\r\nrange: bytes={peer.PREFIX}-\r\n' not in request
                                or '\r\nif-range: "download-restart"\r\n' not in request):
            raise ValueError(f'incorrect saved Resume offset or validator: {request}')
    if case in ('validator-mismatch', 'redirect-range'):
        if rows or list(downloads.iterdir()) != [partial] or partial.read_bytes() != expected[:peer.PREFIX]:
            raise ValueError('a rejected range response changed the saved transfer')
        return
    if case == 'redirect-cross':
        if rows or list(downloads.iterdir()) != [partial] or partial.read_bytes() != peer.BODY[:peer.PREFIX]:
            raise ValueError('a cross-origin redirect changed the saved transfer')
        return
    published = downloads / 'restart.bin'
    if list(downloads.iterdir()) != [published] or published.read_bytes() != expected:
        raise ValueError(f'published Resume bytes or paths differ for {case}')
    if len(rows) != 1 or (rows[0]['guid'], rows[0]['state'], rows[0]['interrupt_reason'], rows[0]['received_bytes'],
                          rows[0]['total_bytes'], rows[0]['current_path'], rows[0]['target_path']) != (
        guid, 1, 13 if case == 'short' else 50, len(expected), len(expected), f'{peer.DOWNLOAD_PATH}/restart.bin', f'{peer.DOWNLOAD_PATH}/restart.bin'
    ):
        raise ValueError(f'completed Resume History differs: {rows}')
    receipt = latest(source / 'profile', guid, include_receipt=True)['receipt']
    if not receipt['start_time'] or {key: rows[0][key] for key in receipt} != receipt:
        raise ValueError(f'Resume did not preserve the checkpoint receipt: {receipt}, {rows[0]}')
    urls = [item['url'] for item in history(profile)['downloads_url_chains']]
    expected_urls = ['http://forms.test/attachment']
    if case == 'redirect-full':
        expected_urls.append('http://forms.test/asset')
    if urls != expected_urls:
        raise ValueError(f'completed Resume URL chain differs: {urls}')


def retry_canceled_download(client: peer.Cdp, old_guid: str, resume_result: str, fixture: Path) -> str:
    if resume_result != 'resume rejected: there is no interrupted download with this GUID':
        raise ValueError(f'orderly shutdown was treated as resumable: {resume_result}')
    if (fixture / 'requests.jsonl').exists():
        raise ValueError('the rejected Resume contacted the origin')
    url = 'http://forms.test/attachment'
    navigation = client.send('Page.navigate', {'url': url}, session=client.page())
    if (navigation.get('errorText'), navigation.get('isDownload')) != ('net::ERR_ABORTED', True):
        raise ValueError(f'new download navigation differs: {navigation}')
    begin = client.wait_event('Browser.downloadWillBegin', timeout=15)
    guid = begin['guid']
    if not isinstance(guid, str) or guid == old_guid:
        raise ValueError(f'new download reused the canceled GUID: {begin}')
    while True:
        event = client.wait_event('Browser.downloadProgress', timeout=15)
        if event['guid'] != guid:
            raise ValueError(f'new download progress has the wrong GUID: {event}')
        if event['state'] != 'inProgress':
            if (event['state'], event['receivedBytes']) != ('completed', len(peer.BODY)):
                raise ValueError(f'new download did not complete: {event}')
            return guid


def verify_retry(downloads: Path, canceled: dict, guid: str, requests: list[str], rows: list[dict]) -> None:
    if (len(requests) != 1 or not requests[0].startswith('get /attachment http/1.1\r\n')
            or '\r\nrange:' in requests[0] or '\r\nif-range:' in requests[0]):
        raise ValueError(f'new download did not use a full GET: {requests}')
    published = downloads / 'restart.bin'
    if list(downloads.iterdir()) != [published] or published.read_bytes() != peer.BODY:
        raise ValueError('new download did not publish the exact file')
    recorded = {row['guid']: row for row in rows}
    if len(recorded) != 2 or recorded.get(canceled['guid']) != canceled or guid not in recorded:
        raise ValueError(f'new download changed the canceled History record: {rows}')
    complete = recorded[guid]
    if (complete['state'], complete['received_bytes'], complete['total_bytes']) != (1, len(peer.BODY), len(peer.BODY)):
        raise ValueError(f'new download History differs: {complete}')


def connect_candidate(process: subprocess.Popen[str]) -> peer.Cdp:
    return peer.Cdp.connect_when_ready(witness_line(process, expected='endpoint', timeout=STARTUP_TIMEOUT))


def submit_resume(process: subprocess.Popen[str], guid: str) -> str:
    assert process.stdin is not None
    process.stdin.write(guid + '\n')
    process.stdin.flush()
    return witness_line(process, expected='Resume result', timeout=RESUME_TIMEOUT)


def witness_line(process: subprocess.Popen[str], *, expected: str, timeout: float) -> str:
    stdout = process.stdout
    assert stdout is not None
    if not select.select([stdout], [], [], timeout)[0]:
        raise ValueError(f'candidate did not report its {expected} within {timeout}s')
    line = stdout.readline()
    if not line:
        raise ValueError(f'candidate closed stdout before reporting its {expected}')
    return line.strip()


def main() -> None:
    binary, mode, directory, *capture = sys.argv[1:]
    root = Path(directory)
    if capture == ['--capture']:
        guid = observe(binary, mode, root, True)
        identity = {'guid': guid, 'record': latest(root / 'profile', guid)}
        (root / 'identity.json').write_text(json.dumps(identity, indent=2) + '\n')
        return
    if capture:
        source = Path(capture[0])
        identity = json.loads((source / 'identity.json').read_text())
        resume(binary, mode, source, root, identity['guid'], 'native')
        return
    clean = observe(binary, mode, root / 'clean', False)
    resume(binary, mode, root / 'clean', root / 'retry-clean', clean, 'clean')
    abrupt = observe(binary, mode, root / 'abrupt', True)
    early = observe(binary, mode, root / 'early', True, durable=False)
    weak = observe(binary, mode, root / 'weak', True, validator='weak')
    for case in ('exact', 'short', 'extra', 'alter', 'symlink', 'validator-mismatch', 'redirect-range'):
        resume(binary, mode, root / 'abrupt', root / f'resume-{case}', abrupt, case)
    resume(binary, mode, root / 'early', root / 'resume-early', early, 'early')
    resume(binary, mode, root / 'early', root / 'resume-redirect-full', early, 'redirect-full')
    resume(binary, mode, root / 'early', root / 'resume-redirect-cross', early, 'redirect-cross')
    resume(binary, mode, root / 'weak', root / 'resume-weak', weak, 'weak')
    print(clean)
    print(abrupt)


if __name__ == '__main__':
    run_interruptible(main)
