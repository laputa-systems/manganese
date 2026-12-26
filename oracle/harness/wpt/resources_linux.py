"""Linux file access, loopback setup and local browser dependencies for WPT replay."""

from collections.abc import Iterator
from contextlib import contextmanager
import errno
from http.client import HTTPException, parse_headers
from io import BytesIO
import os
from pathlib import Path
import socket
import stat
import subprocess
import sys

TYPES = {'.js': 'text/javascript', '.mjs': 'text/javascript', '.html': 'text/html', '.css': 'text/css',
         '.ttf': 'font/ttf', '.woff': 'font/woff', '.woff2': 'font/woff2',
         '.png': 'image/png', '.jpg': 'image/jpeg', '.jpeg': 'image/jpeg', '.gif': 'image/gif',
         '.xml': 'application/xml', '.xhtml': 'application/xhtml+xml', '.svg': 'image/svg+xml',
         '.mp3': 'audio/mpeg', '.mp4': 'video/mp4', '.webm': 'video/webm'}


class InvalidPath(ValueError):
    pass


def require_host() -> None:
    if sys.platform != 'linux' or not Path('/proc/self/fd').is_dir():
        raise RuntimeError('WPT replay requires Linux with /proc/self/fd')


def prepare_loopback() -> None:
    require_host()
    if socket.gethostname() != 'threadripper' or {name for _, name in socket.if_nameindex()} != {'lo'}:
        raise ValueError('use a loopback-only network namespace on Threadripper')
    subprocess.run(['ip', 'link', 'set', 'lo', 'up'], check=True, timeout=5)


def ladybird_environment(source: Path) -> dict[str, str]:
    lib = source / 'Build/release-deps/x64-linux-dynamic/lib'
    return {**os.environ, 'LADYBIRD_SOURCE_DIR': str(source),
            'LD_LIBRARY_PATH': f'{source}/Build/release/lib:{lib}'}


def open_directory(name: Path | str, parent: int | None = None) -> int:
    try:
        return os.open(name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=parent)
    except OSError as error:
        if error.errno == errno.ELOOP:
            raise InvalidPath(f'linked WPT directory: {name}') from error
        raise


@contextmanager
def directory(tree: Path, parts: list[str]) -> Iterator[int]:
    if any(part in ('', '.', '..') or '/' in part or '\x00' in part for part in parts):
        raise InvalidPath('noncanonical WPT path')
    fd = open_directory(tree)
    try:
        for part in parts:
            child = open_directory(part, fd)
            os.close(fd)
            fd = child
        yield fd
    finally:
        os.close(fd)


def read_at(parent: int, name: str) -> bytes:
    if not name or '/' in name or '\x00' in name or name in ('.', '..'):
        raise InvalidPath('invalid WPT file name')
    fd = os.open(name, os.O_PATH | os.O_NOFOLLOW, dir_fd=parent)
    try:
        if not stat.S_ISREG(os.fstat(fd).st_mode):
            raise InvalidPath(f'expected a regular WPT file: {name}')
        with open(f'/proc/self/fd/{fd}', 'rb') as source:
            return source.read()
    finally:
        os.close(fd)


def html_files(tree: Path, entry: str) -> Iterator[str]:
    def failed(error: OSError) -> None:
        raise error

    with directory(tree, entry.split('/')) as root:
        for path, _, files, _ in os.fwalk('.', dir_fd=root, follow_symlinks=False, onerror=failed):
            for name in files:
                if name.endswith('.html'):
                    yield (Path(entry) / path / name).as_posix()


def headers(parent: int, name: str) -> dict[str, str] | None:
    suffix = Path(name).suffix
    if suffix not in TYPES or '.sub.' in name:
        return None
    result = {'content-type': TYPES[suffix]}
    for base in ('__dir__', name):
        try:
            os.stat(base + '.sub.headers', dir_fd=parent, follow_symlinks=False)
        except FileNotFoundError:
            pass
        else:
            return None
        try:
            stream = BytesIO(read_at(parent, base + '.headers'))
        except FileNotFoundError:
            continue
        try:
            fields = parse_headers(stream)
        except HTTPException:
            return None
        if fields.defects or stream.read(1):
            return None
        for key, value in fields.items():
            field = key.lower()
            if len(fields.get_all(key)) != 1:
                return None
            if field in ('access-control-allow-origin', 'timing-allow-origin'):
                if value != '*':
                    return None
            elif (field not in ('cache-control', 'content-type', 'content-security-policy')
                  or not value.isprintable() or '{{' in value):
                return None
            result[field] = value
    return result


def resource(tree: Path, path: str) -> tuple[dict[str, str], bytes] | None:
    *parts, name = path.split('/')
    try:
        with directory(tree, parts) as fd:
            fields = headers(fd, name)
            if fields is None:
                return None
            return fields, read_at(fd, name)
    except (FileNotFoundError, NotADirectoryError, InvalidPath):
        return None
