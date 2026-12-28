"""Compare the integrated Ladybird host and the embedded browser with the same Shadowdriver client."""

from contextlib import nullcontext
from enum import StrEnum
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
PAGE = HERE.parent / 'engine-page'
sys.path.insert(0, str(PAGE))
import crawler
import pool
import renderer_pool


class Host(StrEnum):
    EMBEDDED = 'embedded'
    DIRECT = 'direct'
    CRABC = 'crabc'


class HostTest(crawler.TestCase):
    PASSIVE = 'hosts::passive'
    INSTRUMENTED = 'hosts::instrumented'
    ORIGINS = 'hosts::origins'


def main() -> None:
    parser = crawler.options(__doc__,
        'Pass --host direct for launch.py, --host embedded (default) for the musl browser, or '
        '--host crabc for the paired Crabc link. Use cpu-slot outside agent-admit and a 384 MiB leaf.',
        Path(__file__), HERE / 'hosts.rs', HERE / 'launch.py', PAGE / 'pool.py', PAGE / 'renderer_pool.py')
    parser.add_argument('--host', choices=[host.value for host in Host], default=Host.EMBEDDED.value)
    parser.add_argument('--case', choices=[case.name.lower() for case in HostTest])
    args = crawler.parse(parser)
    cases = (HostTest[args.case.upper()],) if args.case else tuple(HostTest)
    host = Host(args.host)
    direct = host is Host.DIRECT
    browser = pool.CRABC if host is Host.CRABC else pool.EMBEDDED
    with (nullcontext() if direct else renderer_pool.delegated()) as pages:
        for case in cases:
            with tempfile.TemporaryDirectory(dir=crawler.SCRATCH) as profile:
                env = dict(os.environ, MANGANESE=str(HERE / 'launch.py'), MANGANESE_TEST_PROFILE=profile)
                command = ([args.crawler, *case.arguments()] if direct else
                           pool.standalone(pages, browser, args.crawler, case))
                with subprocess.Popen(command, env=env, start_new_session=True, stdout=subprocess.PIPE,
                                      stderr=subprocess.STDOUT, text=True) as process:
                    try:
                        output, _ = process.communicate(timeout=90)
                    except BaseException:
                        try:
                            os.killpg(process.pid, signal.SIGKILL)
                        except ProcessLookupError:
                            pass
                        raise
                    crawler.verify(subprocess.CompletedProcess(command, process.returncode, output), case)
            if pages is not None:
                renderer_pool.wait_empty(pages)
                if renderer_pool.counters(pages / 'memory.events')['max']:
                    raise ValueError('renderer reached memory limit')
        root = Path('/sys/fs/cgroup') / Path('/proc/self/cgroup').read_text().strip().split('::/', 1)[1]
        group = pages.parent if pages is not None else root
        print('trial peak bytes', renderer_pool.value(group / 'memory.peak'), flush=True)
        if renderer_pool.counters(group / 'memory.events.local')['max']:
            raise ValueError('trial reached the outer memory limit')


if __name__ == '__main__':
    try:
        crawler.capture.run_interruptible(main, force_on_second=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f'compare.py: {error}')
