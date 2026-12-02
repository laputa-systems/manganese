"""Interrupt the candidate between final rename and durable History."""

from contextlib import ExitStack, closing, contextmanager
from pathlib import Path
import shutil
import signal
import socketserver
import sqlite3
import subprocess
import sys
from threading import Thread

import candidate_checkpoint as checkpoint
import peer
from witness import history
from witness_signals import run_interruptible


@contextmanager
def browser(binary: str, mode: str, relay: str, profile: Path, downloads: Path):
    command = [binary, f'--download-profile-{mode}', relay, profile, downloads, '--manual-resume']
    with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, start_new_session=True, text=True) as process:
        try:
            client = peer.Cdp.connect_when_ready(checkpoint.witness_line(process))
            try:
                yield process, client
            finally:
                client.close()
        finally:
            if process.poll() is None:
                checkpoint.kill(process)


def submit(process: subprocess.Popen[str], guid: str) -> str:
    process.stdin.write(guid + '\n')
    process.stdin.flush()
    return checkpoint.witness_line(process)


def check_publication(binary: str, mode: str, source: Path, root: Path, guid: str, variation: str) -> None:
    profile, downloads, files = (root / name for name in ('profile', 'downloads', 'fixture'))
    root.mkdir(parents=True)
    shutil.copytree(source / 'profile', profile)
    shutil.copytree(source / 'downloads', downloads)
    files.mkdir()
    peer.FILES, peer.VALIDATOR, peer.HOLD_PREFIX = files, 'strong', False
    published = downloads / 'restart.bin'
    database = profile / 'Default/History'
    with closing(sqlite3.connect(database)) as fixture, fixture:
        fixture.execute('CREATE UNIQUE INDEX publication_failure ON downloads(guid)')
        fixture.execute("INSERT INTO downloads VALUES(1,?,'','',1,0,0,0,4,0,X'',0,0,0,0,'','','','','','','','','','','','','')", (guid,))
    with ExitStack() as cleanup:
        server = cleanup.enter_context(socketserver.ThreadingTCPServer(('127.0.0.1', 0), peer.Peer))
        server.daemon_threads = True
        worker = Thread(target=server.serve_forever)
        worker.start()
        cleanup.callback(worker.join)
        cleanup.callback(server.shutdown)
        relay = f'127.0.0.1:{server.server_address[1]}'
        with browser(binary, mode, relay, profile, downloads) as (process, _):
            result = submit(process, guid)
            if not result.startswith('resume rejected:') or published.read_bytes() != peer.BODY:
                raise ValueError(f'could not stop after rename and before History: {result}')
            checkpoint.kill(process)
            if process.wait(timeout=15) != -signal.SIGKILL:
                raise ValueError('candidate did not stop by SIGKILL')
        with closing(sqlite3.connect(database)) as fixture, fixture:
            if fixture.execute('SELECT guid,state FROM downloads').fetchall() != [(guid, 0)]:
                raise ValueError('History was committed before the crash')
            fixture.execute('DELETE FROM downloads WHERE id=1 AND state=0')
            fixture.execute('DROP INDEX publication_failure')
        log = files / 'requests.jsonl'
        before = log.read_text().splitlines()
        if len(before) != 1:
            raise ValueError(f'initial restore issued {len(before)} requests')
        if variation == 'staged':
            saved = checkpoint.latest(profile, guid)
            published.rename(downloads / Path(saved['current_path']).name)
        elif variation == 'changed':
            damaged = bytes([peer.BODY[0] ^ 1]) + peer.BODY[1:]
            published.write_bytes(damaged)
        with browser(binary, mode, relay, profile, downloads) as (process, client):
            result = submit(process, guid)
            if variation == 'changed':
                if 'the complete download no longer matches its saved digest' not in result:
                    raise ValueError(f'browser accepted a mismatched published file: {result}')
            elif result != 'resumed':
                raise ValueError(f'browser did not reconcile publication: {result}')
            client.send('Browser.close', timeout=10)
            if process.wait(timeout=15) != 0:
                raise ValueError('the reopened browser failed to exit cleanly')
        if log.read_text().splitlines() != before:
            raise ValueError('publication recovery issued another network request')
    rows = history(profile)['downloads']
    if variation == 'changed':
        if rows or published.read_bytes() != damaged:
            raise ValueError('rejecting the published file changed it or committed a History row')
    else:
        if len(rows) != 1 or (rows[0]['guid'], rows[0]['state'], rows[0]['interrupt_reason'], rows[0]['received_bytes']) != (guid, 1, 50, len(peer.BODY)):
            raise ValueError(f'reconciled History differs: {rows}')
        if list(downloads.iterdir()) != [published] or published.read_bytes() != peer.BODY:
            raise ValueError('reconciling publication did not preserve the exact file')


def main() -> None:
    binary, mode, directory = sys.argv[1:]
    root = Path(directory)
    source = root / 'saved'
    guid = checkpoint.observe(binary, mode, source, True)
    for variation in ('published', 'staged', 'changed'):
        check_publication(binary, mode, source, root / variation, guid, variation)
    print(guid)


if __name__ == '__main__':
    run_interruptible(main)
