import ast
from collections import defaultdict
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[3]
HERE = Path(__file__).resolve().parent
SCRATCH = ROOT / '.work/tmp/mojo'
sys.path[:0] = [str(ROOT / 'oracle/probes/abi'), str(ROOT / 'oracle/launch')]
import launch
import network_invitation as wire
from witness_signals import run_interruptible

VIZ_METHODS = {
    'CompositorFrameSink': ('SetParams', 'SetNeedsBeginFrame', 'DidNotProduceFrame',
                            'NotifyNewLocalSurfaceIdExpectedWhilePaused'),
    'CompositorFrameSinkClient': ('OnBeginFramePausedChanged',),
}
VIZ_HASHES = {
    (f'viz.mojom.{interface}',
     int.from_bytes(hashlib.sha256(f'viz::mojom::{interface}::{method}'.encode()).digest()[:4], 'big'))
    for interface, methods in VIZ_METHODS.items() for method in methods
}


def inline_message(frame: bytes) -> bytes | None:
    if len(frame) < 120 or frame[16:19] != bytes([24, 0, 20]):
        return None
    if struct.unpack_from('<Q', frame, 72)[0] != 2**64 - 1:
        return None
    offset, = struct.unpack_from('<I', frame, 88)
    start = 16 + offset
    if offset == 0 or start + 8 > len(frame):
        return None
    size, count = struct.unpack_from('<II', frame, start)
    if size < 8 + count or start + size > len(frame) or count < 24:
        return None
    payload = frame[start + 8:start + 8 + count]
    size, version = struct.unpack_from('<II', payload)
    if size < 24 or size > count or version > 3:
        return None
    return payload


def inline_sends(trace: Path) -> dict[tuple[int, int], set[tuple[str, bytes]]]:
    files = sorted(trace.glob('trace.[0-9]*'))
    roles = wire.census.trace_roles(files)
    payloads = defaultdict(set)
    for path in files:
        tid = int(path.suffix[1:])
        role = roles.get(tid)
        if role not in {'browser', 'renderer', 'gpu-process'}:
            continue
        with path.open() as stream:
            for line in stream:
                if not line.startswith(('sendto(', 'sendmsg(')) or not wire.SOCKET.match(line):
                    continue
                match = wire.PAYLOAD.search(line)
                if match is None:
                    continue
                data = ast.literal_eval('b' + match[1])
                if not line.rstrip().endswith(f' = {len(data)}'):
                    continue
                cursor = 0
                while cursor + 16 <= len(data):
                    header_size, _, size = struct.unpack_from('<HHI', data, cursor)
                    end = cursor + size
                    if header_size != 16 or size < 40 or size % 8 or end > len(data):
                        break
                    payload = inline_message(data[cursor:end])
                    if payload is not None:
                        payloads[struct.unpack_from('<I4xI', payload, 12)].add((role, payload))
                    cursor = end
    return payloads


def compositor_capture() -> list[tuple[str, bytes]]:
    run = launch.new_run_dir('mojo-compositor', 'x86_64')
    os.environ.update(MANGANESE_ABI_TRACE=str(run / 'trace'),
                      MANGANESE_ABI_TRACE_STRING_BYTES='32768')
    archive = launch.resolve_archive(run, 'x86_64', None, None)
    categories = 'mojom,mojom.flow,toplevel,toplevel.flow,ipc,disabled-by-default-mojom,viz'
    with closing(launch.open_session(run, archive)) as session:
        _, browser = session.start_browser('headless', extra=(
            f'--trace-startup={categories}', '--trace-startup-format=json',
            '--trace-startup-duration=0', '--trace-startup-file=/profile/mojo.json'))
        try:
            result = json.loads(session.sidecar(
                ['sh', '-c', 'PYTHONPATH=/launch python3 -B /mojo/compositor_page.py'],
                {HERE: '/mojo:ro'}, timeout=90))
            if not result['screenshot'] or browser.wait(timeout=15):
                raise ValueError('frozen renderer screenshot or shutdown failed')
        finally:
            if browser.poll() is None:
                browser.kill()
                browser.wait()
    trace, = session.trace_dirs
    if (trace / 'status').read_text().strip() != '0':
        raise ValueError('frozen renderer tracer failed')
    wire_messages = inline_sends(trace)
    events = json.loads((run / 'profile/mojo.json').read_bytes())['traceEvents']
    receivers = defaultdict(list)
    senders = {}
    for event in events:
        name = event.get('name')
        if name == 'Receive mojo message':
            receivers[event['pid'], event['tid'], event['ts']].append(event)
        if name == 'mojo::Message::Message' and event['ph'] == 'X':
            args = event['args']
            senders[event['pid'], event['tid'], event['ts']] = args['name'], args['trace_nonce']
    flows = defaultdict(dict)
    for event in events:
        if 'id' in event and event['ph'] in {'s', 'f'}:
            flows[event['name'], event['id']][event['ph']] = event['pid'], event['tid'], event['ts']
    reversal = {name: {flow['f']: flow['s'] for (kind, _), flow in flows.items()
                       if kind == name and 's' in flow and 'f' in flow}
                for name in ('Connector::DispatchMessage', 'Send mojo message', 'mojo::Message::Message')}
    matches = defaultdict(set)
    for key, dispatched in receivers.items():
        origin = key
        for rev in reversal.values():
            origin = rev.get(origin)
            if origin is None:
                break
        if origin is None:
            continue
        identity = senders.get(origin)
        if identity not in wire_messages:
            continue
        for event in dispatched:
            info = event.get('args', {}).get('chrome_mojo_event_info', {})
            tag = info.get('mojo_interface_tag', '')
            if (tag, info.get('ipc_hash')) in VIZ_HASHES:
                size = info.get('data_num_bytes')
                from_renderer = tag.endswith('CompositorFrameSink')
                matching = [payload for role, payload in wire_messages[identity]
                            if len(payload) == size and (role == 'renderer') == from_renderer]
                if matching:
                    matches[tag, info['ipc_hash']].update(matching)
    captures = []
    for (tag, method), messages in sorted(matches.items()):
        for index, payload in enumerate(sorted(messages)):
            captures.append((f'{tag.rsplit(".", 1)[1].lower()}-{method:08x}-{index:02}', payload))
    print(f'{run}: matched {len(captures)} renderer/Viz messages from {len(wire_messages)} inline identities')
    if not captures:
        raise ValueError('frozen renderer supplied no complete inline Viz messages matched to dispatch')
    return captures


def network_capture() -> list[tuple[str, bytes]]:
    probe = ROOT / 'oracle/probes/abi/network_https_document.py'
    result = subprocess.run([sys.executable, '-B', str(probe), '--redirect'], cwd=ROOT,
                            stdout=subprocess.PIPE, text=True, timeout=180, check=True)
    run = Path(result.stdout.strip().splitlines()[-1])
    if not run.is_relative_to(ROOT / '.work/tmp/network-https-document'):
        raise ValueError('unexpected frozen network capture directory')
    print(f'{run}: matched URLLoader FollowRedirect and URLLoaderClient OnReceiveRedirect and OnReceiveResponse')
    return [(f'frozen-https-{name}', (run / f'{name}.bin').read_bytes())
            for name in ('follow-redirect', 'receive-redirect', 'secure-response')]


def main() -> None:
    SCRATCH.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=SCRATCH) as temporary:
        corpus = Path(temporary) / 'corpus'
        for lane in ('seen', 'holdout'):
            destination = corpus / lane
            destination.mkdir(parents=True)
            for name, payload in compositor_capture() + network_capture():
                (destination / f'{name}.bin').write_bytes(payload)
        corpus.rename(SCRATCH / 'corpus')


if __name__ == '__main__':
    run_interruptible(main)
