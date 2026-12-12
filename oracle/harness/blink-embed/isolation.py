"""Run the static-Expat Blink witness without host font or timezone files."""

import argparse
from pathlib import Path
import re

from reference import MUSL_LOADER, run, run_interruptible


HOST_DATA = re.compile(r'"(?:/etc/(?:fonts|localtime|timezone|zoneinfo)|'
                       r'/usr/share/(?:fonts|zoneinfo)|/var/cache/fontconfig)(?=[/"])')


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output', type=Path, help='directory containing the linked blink-host')
    args = parser.parse_args()
    output = args.output.resolve()
    binary = (output / 'blink-host').resolve(strict=True)
    sandbox = ['bwrap', '--unshare-user', '--unshare-pid', '--die-with-parent', '--clearenv',
               '--ro-bind', str(binary), '/blink-host',
               '--ro-bind', MUSL_LOADER, MUSL_LOADER,
               '--ro-bind', '/bin/busybox', '/env',
               '--proc', '/proc', '--dev', '/dev', '--chdir', '/', '--', '/env', '-i']
    for name, launcher in (('direct', ['/blink-host']), ('loader', [MUSL_LOADER, '/blink-host'])):
        for document, flags, expected in (('plain', [], 'Blink document'), ('script', ['--script'], 'JS mutation λ')):
            trace = output / f'host-data-{name}-{document}.trace'
            text = run(['strace', '-f', '-e', 'trace=%file', '-o', str(trace), *sandbox, *launcher, *flags],
                       output, capture=True, timeout=30)
            if text != expected.encode():
                raise ValueError(f'{name} {document}: unexpected Blink document text {text!r}')
            calls = trace.read_text()
            if match := HOST_DATA.search(calls):
                raise ValueError(f'{name} {document}: accessed host data {match[0]} in {trace}')
            if not any(f'execve("{launcher[0]}"' in line and line.endswith((', NULL) = 0', '/* 0 vars */) = 0'))
                       for line in calls.splitlines()):
                raise ValueError(f'{name} {document}: trace did not capture an empty-environment renderer exec')
            print(f'{name} {document}: {expected}, no host font or timezone access', flush=True)


if __name__ == '__main__':
    run_interruptible(main)
