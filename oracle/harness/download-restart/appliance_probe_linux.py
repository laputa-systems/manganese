"""Inspect and stop the isolated appliance browser used by the download witness."""

import json
import os
import re
import socketserver
import struct
from pathlib import Path
import signal
import shlex
import sys

import peer


class ResumePeer(peer.Peer):
    def handle(self) -> None:
        version, count = self.exact(2)
        methods = self.exact(count)
        if version != 5 or 0 not in methods:
            raise ValueError('invalid SOCKS greeting')
        self.request.sendall(b'\x05\x00')
        version, command, reserved, kind = self.exact(4)
        if (version, command, reserved, kind) != (5, 1, 0, 3):
            raise ValueError('invalid SOCKS request')
        host = self.exact(self.exact(1)[0]).decode('ascii')
        port = struct.unpack('!H', self.exact(2))[0]
        if (host, port) != ('forms.test', 80):
            self.request.sendall(b'\x05\x02\x00\x01\x00\x00\x00\x00\x00\x00')
            return
        self.request.sendall(b'\x05\x00\x00\x01\x7f\x00\x00\x01\x00\x00')
        request = b''
        while b'\r\n\r\n' not in request:
            data = self.request.recv(4096)
            if not data:
                raise ConnectionError('request ended')
            request += data
        if not request.startswith(b'GET /attachment HTTP/1.1\r\n'):
            raise ValueError(f'unexpected request: {request!r}')
        headers = {key.lower(): value.strip() for key, value in
                   (line.split(b':', 1) for line in request.split(b'\r\n')[1:] if b':' in line)}
        match = re.fullmatch(rb'bytes=(\d+)-', headers.get(b'range', b''))
        if match is None or headers.get(b'if-range') != b'"download-restart"':
            raise ValueError(f'unexpected resume request: {request!r}')
        offset = int(match[1])
        if not 0 <= offset < len(peer.BODY):
            raise ValueError('invalid resume offset')
        payload = peer.BODY[offset:]
        with (peer.FILES / 'requests.jsonl').open('a') as log:
            log.write(json.dumps(request.decode('latin-1')) + '\n')
        with (peer.FILES / 'served.jsonl').open('a') as log:
            log.write(json.dumps({'status': '206 Partial Content', 'declared': len(payload), 'sent': len(payload)}) + '\n')
        self.request.sendall(b'HTTP/1.1 206 Partial Content\r\nContent-Type: application/octet-stream\r\n'
                             b'Content-Disposition: attachment; filename=restart.bin\r\nAccept-Ranges: bytes\r\n'
                             b'ETag: "download-restart"\r\nLast-Modified: Sat, 01 Nov 2025 00:00:00 GMT\r\n'
                             + f'Content-Range: bytes {offset}-{len(peer.BODY) - 1}/{len(peer.BODY)}\r\n'
                               f'Content-Length: {len(payload)}\r\nConnection: close\r\n\r\n'.encode() + payload)


def identify() -> dict:
    expected = os.stat('/browser/chrome')
    matches = []
    for path in Path('/proc').iterdir():
        if not path.name.isdigit():
            continue
        try:
            raw = (path / 'cmdline').read_bytes().split(b'\0')
            command = [arg.decode('utf-8') for arg in raw if arg]
            if len(command) == 1:
                command = shlex.split(command[0])
            executable = os.readlink(path / 'exe')
            actual = os.stat(path / 'exe')
            status = (path / 'status').read_text()
        except (FileNotFoundError, ProcessLookupError, PermissionError):
            continue
        if (actual.st_dev, actual.st_ino) != (expected.st_dev, expected.st_ino):
            continue
        if any(arg.startswith('--type=') for arg in command):
            continue
        if not command[0].endswith('/chrome') or '--no-sandbox' in command:
            raise ValueError(f'unexpected browser command: {command!r}')
        info = {line.split(':', 1)[0]: line.split(':', 1)[1].strip()
                for line in status.splitlines() if ':' in line}
        if info.get('Uid', '').split()[0] != '1000':
            raise ValueError(f'unexpected browser UID: {info.get("Uid")}')
        root = path / 'root'
        mounts = {}
        for label, target in (('profile', 'profile'), ('downloads', 'home/browser/Downloads'), ('browser', 'opt/browser')):
            stat = (root / target).stat()
            mounts[label] = {'device': stat.st_dev, 'inode': stat.st_ino}
        for label, target in (('profile', '/profile-check'), ('downloads', '/downloads'), ('browser', '/browser')):
            stat = os.stat(target)
            if mounts[label] != {'device': stat.st_dev, 'inode': stat.st_ino}:
                raise ValueError(f'browser {label} mount differs from the sidecar mount')
        if os.readlink(path / 'ns/net') != os.readlink('/proc/self/ns/net'):
            raise ValueError('browser and peer do not share a network namespace')
        matches.append({'pid': int(path.name), 'executable': executable, 'device': actual.st_dev,
                        'inode': actual.st_ino, 'argv': command,
                        'uid': info['Uid'], 'seccomp': info.get('Seccomp'),
                        'network_namespace': os.readlink(path / 'ns/net'), 'mounts': mounts})
    if len(matches) != 1:
        raise ValueError(f'expected one browser main process, found {matches}')
    return matches[0]


if __name__ == '__main__':
    if sys.argv[1] == 'serve-resume':
        with socketserver.ThreadingTCPServer(('127.0.0.1', 1080), ResumePeer) as server:
            (peer.FILES / 'ready').touch()
            server.serve_forever()
    elif sys.argv[1] == 'start':
        peer.start(abrupt=True, hold_seconds=12)
    elif sys.argv[1] == 'resume':
        peer.restart(resume=True)
    elif sys.argv[1] == 'identity':
        print(json.dumps(identify()), flush=True)
    elif sys.argv[1] == 'kill':
        identity = identify()
        (peer.FILES / 'browser-identity.json').write_text(json.dumps(identity, indent=2))
        os.kill(identity['pid'], signal.SIGKILL)
        print(json.dumps(identity), flush=True)
    else:
        raise ValueError('unknown probe operation')
