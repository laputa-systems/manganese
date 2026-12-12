from contextlib import ExitStack
import sys

from capture import compositor_capture, network_capture
from corpus import CANDIDATE, ORACLE, ROOT, serialize_request

sys.path.insert(0, str(ROOT / 'oracle/harness'))
from fuzzdriver import Peer
from witness_signals import run_interruptible


def agrees(candidate: Peer, oracle: Peer, request: bytes, name: str) -> bytes:
    actual = candidate.ask(request)
    expected = oracle.ask(request)
    if actual != expected:
        raise ValueError(f'{name}: source and candidate disagree')
    return actual


def main() -> None:
    viz = compositor_capture()
    network = network_capture()
    with ExitStack() as peers:
        oracle = Peer('oracle', ORACLE, 30, 2 << 20)
        peers.callback(oracle.stop)
        candidate = Peer('candidate', CANDIDATE, 30, 2 << 20)
        peers.callback(candidate.stop)
        oracle.handshake()
        candidate.handshake()
        for name, wire in viz + network:
            if agrees(candidate, oracle, b'\0' + wire, name)[:1] != b'\1':
                raise ValueError(f'{name}: captured message rejected')
            if agrees(candidate, oracle, serialize_request(wire), name) != b'\1' + wire:
                raise ValueError(f'{name}: reserialization differs from frozen message')
        actual = set()
        for name, wire in viz:
            result = agrees(candidate, oracle, b'\2' + wire, name)
            if result[:1] != b'\1':
                raise ValueError(f'{name}: captured Viz payload rejected')
            actual.add(result[1])
            damaged = bytearray(wire)
            damaged[56:60] = bytes(4)
            if agrees(candidate, oracle, b'\2' + damaged, name) != b'\0':
                raise ValueError(f'{name}: invalid payload passed the negative control')
        if not {4, 6} <= actual:
            raise ValueError('frozen renderer did not dispatch both SetParams and DidNotProduceFrame')
        oracle.finish()
        candidate.finish()
    print(f'anchor passed: {len(viz)} typed renderer/Viz messages, {len(network)} HTTPS messages, '
          'byte-exact serialization and invalid Viz payload controls')


if __name__ == '__main__':
    run_interruptible(main)
