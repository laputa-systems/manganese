"""Own a single test session with the local Ladybird driver."""

from collections.abc import Iterator
from contextlib import contextmanager
from http.client import HTTPConnection, HTTPException
import json
import os
from pathlib import Path
import select
import signal
import subprocess
import sys
import time
from urllib.parse import quote


def reap() -> None:
    deadline = time.monotonic() + 3
    forced = False
    while True:
        try:
            pid, _ = os.waitpid(-1, os.WNOHANG)
        except ChildProcessError:
            if forced:
                raise TimeoutError('driver descendants required SIGKILL') from None
            return
        if pid:
            continue
        now = time.monotonic()
        if now >= deadline:
            if forced:
                raise TimeoutError('driver descendants did not exit after SIGKILL')
            forced = True
            deadline = now + 3
        if forced:
            for child in Path('/proc/thread-self/children').read_text().split():
                try:
                    os.kill(int(child), signal.SIGKILL)
                except ProcessLookupError:
                    pass
        time.sleep(0.01)


def request(port: int, method: str, path: str, body: dict | None = None) -> object:
    connection = HTTPConnection('127.0.0.1', port, timeout=8)
    try:
        connection.request(method, path, json.dumps(body) if body is not None else None,
                           {'Content-Type': 'application/json'})
        response = connection.getresponse()
        encoded = response.read(65537)
        if response.status != 200 or len(encoded) > 65536:
            raise ValueError(f'{method} {path} returned {response.status}: {encoded[:256]!r}')
        data = json.loads(encoded)
        if not isinstance(data, dict) or 'value' not in data:
            raise ValueError('invalid WebDriver response')
        return data['value']
    finally:
        connection.close()


@contextmanager
def session(proc: subprocess.Popen) -> Iterator[tuple[str, str, str]]:
    if not select.select([proc.stdout], [], [], 5)[0]:
        raise TimeoutError('no driver endpoint')
    line = proc.stdout.readline(256)
    prefix = b'Listening on 127.0.0.1:'
    if not line.startswith(prefix) or not line.endswith(b'\n'):
        raise ValueError(f'expected driver address, got {line!r}')
    port = int(line[len(prefix):])
    response = request(port, 'POST', '/session', {'capabilities': {'alwaysMatch': {'webSocketUrl': True}}})
    if not isinstance(response, dict):
        raise ValueError('driver did not create a session')
    key = response.get('sessionId')
    if not isinstance(key, str) or not key or key in ('.', '..'):
        raise ValueError('invalid driver session ID')
    path = '/session/' + quote(key, safe='')
    try:
        capabilities = response.get('capabilities')
        if not isinstance(capabilities, dict):
            raise ValueError('missing driver capabilities')
        url = capabilities.get('webSocketUrl')
        if not isinstance(url, str) or not url.endswith(path):
            raise ValueError('missing BiDi session URL')
        agent = capabilities.get('userAgent')
        version = capabilities.get('browserVersion')
        if not all(isinstance(field, str) and field for field in (agent, version)):
            raise ValueError('missing browser identity')
        yield url, agent, version
    except BaseException:
        try:
            request(port, 'DELETE', path)
        except (HTTPException, OSError, ValueError, RuntimeError) as error:
            print(f'launch.py: also failed to delete the driver session: {error}', file=sys.stderr)
        raise
    else:
        request(port, 'DELETE', path)
