"""Drive the candidate download worker through held-body shutdown and SIGKILL."""

from contextlib import ExitStack
import os
from pathlib import Path
import select
import signal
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


def latest(profile: Path, guid: str) -> dict:
    log = next((profile / 'Default/shared_proto_db').glob('*.log'))
    return download_records(log, guid)[-1]


def observe(binary: str, mode: str, root: Path, abrupt: bool) -> str:
    profile, downloads, files = (root / name for name in ('profile', 'downloads', 'fixture'))
    for directory in (profile, downloads, files):
        directory.mkdir(parents=True)
    peer.FILES = files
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
                if not select.select([process.stdout], [], [], 15)[0]:
                    raise ValueError('candidate did not publish its endpoint')
                client = peer.Cdp.connect_when_ready(process.stdout.readline().strip())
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
                        wait_for_checkpoint(profile, guid)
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
                        'etag': '"download-restart"', 'last_modified': 'Sat, 01 Nov 2025 00:00:00 GMT',
                        'total_bytes': len(peer.BODY), 'current_path': f'{peer.DOWNLOAD_PATH}/{name}',
                        'target_path': f'{peer.DOWNLOAD_PATH}/restart.bin', 'received_bytes': peer.PREFIX,
                        'hash_hex': '', 'state': 0, 'interrupt_reason': 0}
            if latest(profile, guid) != expected or partial.read_bytes() != peer.BODY[:peer.PREFIX]:
                raise ValueError(f'checkpoint after SIGKILL differs: {latest(profile, guid)}')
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


def wait_for_checkpoint(profile: Path, guid: str) -> None:
    deadline = monotonic() + 25
    while monotonic() < deadline:
        try:
            record = latest(profile, guid)
        except (OSError, StopIteration, IndexError, ValueError):
            sleep(0.05)
            continue
        if record['received_bytes'] == peer.PREFIX:
            return
        sleep(0.05)
    raise ValueError('candidate did not persist the held prefix')


def kill(process: subprocess.Popen) -> None:
    if os.getpgid(process.pid) != process.pid:
        raise ValueError('candidate does not own its process group')
    os.killpg(process.pid, signal.SIGKILL)


def main() -> None:
    binary, mode, directory = sys.argv[1:]
    root = Path(directory)
    clean = observe(binary, mode, root / 'clean', False)
    abrupt = observe(binary, mode, root / 'abrupt', True)
    print(clean)
    print(abrupt)


if __name__ == '__main__':
    run_interruptible(main)
