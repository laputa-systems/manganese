"""Compare typed Web Crypto operations with the frozen browser."""

import json
import os
from pathlib import Path
import random
import subprocess
import sys
import tempfile
from collections.abc import Sequence
from typing import TypedDict

from compare import ROOT, frozen, origin
from ec_cases import cases_for as ec_cases
from okp_cases import cases_for as okp_cases
from pkcs8_cases import cases_for as pkcs8_cases
from post_quantum_cases import Exchange, cases_for as post_quantum_cases, exchanges as post_quantum_exchanges
from rsa_cases import cases_for as rsa_cases
from script_cases import cases_for as script_cases
from spki_cases import cases_for as spki_cases
from symmetric_cases import cases_for as symmetric_cases


class AesCase(TypedDict):
    mode: str
    operation: str
    key: list[int]
    input: list[int]
    counter: list[int]
    bits: int
    uses: list[str]
    extractable: bool


def aes_case(mode: str, operation: str, key: bytes, data: bytes = b'', counter: bytes = bytes(16),
             bits: int = 128, uses: list[str] | None = None, extractable: bool = True) -> AesCase:
    return {
        'mode': mode, 'operation': operation, 'key': list(key), 'input': list(data),
        'counter': list(counter), 'bits': bits, 'uses': uses if uses is not None else [operation],
        'extractable': extractable,
    }


def cases_for(lane: str) -> list[AesCase]:
    ctr, kw = 'AES-CTR', 'AES-KW'
    key = bytes(range(16))
    source = bytes.fromhex('00112233445566778899aabbccddeeff')
    wrapped = bytes.fromhex('1fa68b0a8112b447aef34bd8fb5a7b829d3e862371d2cfe5')
    if lane == 'seen':
        cases = [
            aes_case(ctr, 'encrypt', key, source),
            aes_case(ctr, 'decrypt', key, source),
            aes_case(ctr, 'encrypt', key, source * 2, b'\xff' * 16, bits=1),
            aes_case(ctr, 'encrypt', key, source * 3, bits=1),
            aes_case(ctr, 'encrypt', key, source, bits=0),
            aes_case(ctr, 'encrypt', key, source, bits=129),
            aes_case(ctr, 'encrypt', key, source, counter=b''),
            aes_case(ctr, 'encrypt', key, source, uses=['decrypt']),
            aes_case(kw, 'wrapKey', key, source),
            aes_case(kw, 'unwrapKey', key, wrapped),
            aes_case(kw, 'unwrapKey', key, wrapped[:-1]),
            aes_case(kw, 'unwrapKey', key, wrapped[:-1] + b'\x00'),
            aes_case(kw, 'wrapKey', key, source[:8]),
        ]
        for mode, usage in [(ctr, 'encrypt'), (kw, 'wrapKey')]:
            for length in [16, 24, 32, 15]:
                cases.append(aes_case(mode, 'jwk', bytes(length), uses=[usage]))
                cases.append(aes_case(mode, 'generate', b'', bits=length * 8, uses=[usage]))
            cases.append(aes_case(mode, 'jwk', key, uses=[usage], extractable=False))
        return cases

    count, seed = (80, 4718) if lane == 'holdout' else (fuzz_count(), int(os.environ.get('SEED') or '7295'))
    rng = random.Random(seed)
    cases = []
    for _ in range(count):
        key = rng.randbytes(rng.choice([16, 16, 32, 32, 24, 31]))
        if rng.randrange(2):
            operation = rng.choice(['encrypt', 'decrypt', 'wrapKey', 'unwrapKey'])
            length = rng.choice([16, 16, 16, 15, 17])
            bits = rng.choice([1, 2, 7, 8, 31, 64, 127, 128, 0, 129, rng.randrange(1, 129)])
            cases.append(aes_case(ctr, operation, key, rng.randbytes(rng.randrange(81)), rng.randbytes(length), bits))
        else:
            operation = rng.choice(['wrapKey', 'unwrapKey'])
            size = rng.choice([8, 16, 17, 24, 32, 40, 64])
            cases.append(aes_case(kw, operation, key, rng.randbytes(size)))
    return cases


def fuzz_count() -> int:
    count = int(os.environ.get('CASES') or '1000')
    if not 1 <= count <= 20_000:
        raise SystemExit('Web Crypto requires between 1 and 20,000 cases')
    return count


def hydrogen_results(browser: Path, short: Path, fixture: str,
                     cases: Sequence[object], extra: object = None) -> list[object]:
    actual: list[object] = []
    with origin() as url:
        for start in range(0, len(cases), 1000):
            with tempfile.TemporaryDirectory(prefix='wc-', dir=short) as profile:
                arguments = json.dumps(cases[start:start + 1000])
                if extra is not None:
                    arguments += ',' + json.dumps(extra)
                batch = frozen(browser, Path(profile), url, fixture, arguments=arguments, tmpdir=short)
            if not isinstance(batch, list):
                raise TypeError('Hydrogen returned an invalid observation list')
            actual.extend(batch)
    return actual


def rust_results(example: str, cases: Sequence[object]) -> list[object]:
    candidate = subprocess.run(
        ['cargo', 'run', '--quiet', '--locked', '--offline', '--target', 'x86_64-unknown-linux-musl',
         '-p', 'web-crypto', '--example', example],
        cwd=ROOT, input=json.dumps(cases), check=True, stdout=subprocess.PIPE, text=True, timeout=120,
    )
    result = json.loads(candidate.stdout)
    if not isinstance(result, list):
        raise TypeError('Rust returned an invalid observation list')
    return result


def compare_results(lane: str, label: str, cases: Sequence[object],
                    expected: list[object], actual: list[object]) -> None:
    differences = [f'{index} {cases[index]}: Rust={rust}, Hydrogen={hydrogen}'
                   for index, (rust, hydrogen) in enumerate(zip(expected, actual, strict=True)) if rust != hydrogen]
    if differences:
        raise AssertionError(f'{lane} {label}: {len(differences)} differences, first cases:\n' + '\n'.join(differences[:5]))
    print(f'web-crypto {lane}: matched {len(cases)} {label} Hydrogen observations')


def compare_suite(lane: str, label: str, browser: Path, short: Path, fixture: str, example: str,
                  cases: Sequence[object]) -> None:
    compare_results(lane, label, cases, rust_results(example, cases), hydrogen_results(browser, short, fixture, cases))


def compare_cross(lane: str, label: str, browser: Path, short: Path, fixture: str, example: str,
                  cases: list[dict[str, object]], extra: object = None) -> None:
    expected = rust_results(example, cases)
    cross = [index for index, case in enumerate(cases) if case['operation'] in ('cross_sign', 'cross_encrypt', 'cross_wrap')]
    for index in cross:
        result = expected[index]
        if not isinstance(result, dict) or not isinstance(result.get('ok'), list):
            raise AssertionError(f'{lane} Rust {label} exchange failed in case {index}: {result}')
        cases[index]['artifact'] = result['ok']
    actual = hydrogen_results(browser, short, fixture, cases, extra)
    from_hydrogen = []
    for index in cross:
        result = actual[index]
        if not isinstance(result, dict) or not isinstance(result.get('ok'), dict):
            raise AssertionError(f'{lane} Hydrogen {label} exchange failed in case {index}: {result}')
        observed = result['ok']
        from_hydrogen.append({**cases[index], 'artifact': observed['artifact']})
        actual[index] = {'ok': {'valid': observed['valid'], 'tampered': observed['tampered']}}
    for index, result in zip(cross, rust_results(example, from_hydrogen), strict=True):
        if result != {'ok': {'valid': True, 'tampered': False}}:
            raise AssertionError(f'{lane} Rust rejected valid Hydrogen {label} evidence in case {index}: {result}')
        expected[index] = result
    compare_results(lane, label, cases, expected, actual)


def compare_exchanges(lane: str, browser: Path, short: Path, exchanges: list[Exchange]) -> None:
    """Requires each implementation to accept what the other made with fresh randomness."""
    def rust(cases: list[object]) -> list[object]:
        return rust_results('script_parity', cases)

    def hydrogen(cases: list[object]) -> list[object]:
        return hydrogen_results(browser, short, 'script.js', cases)

    for producer, consumer, direction in [(rust, hydrogen, 'Rust to Hydrogen'), (hydrogen, rust, 'Hydrogen to Rust')]:
        consumed = []
        for exchange, observed in zip(exchanges, producer([exchange.produce for exchange in exchanges]), strict=True):
            if len(observed) != len(exchange.produce) or 'ok' not in observed[-1]:
                raise AssertionError(f'{lane} {direction} could not produce {exchange.produce}: {observed}')
            consumed.append(exchange.consume(observed[-1]['ok']))
        for (steps, expected), observed in zip(consumed, consumer([steps for steps, _ in consumed]), strict=True):
            if observed[-len(expected):] != expected:
                raise AssertionError(f'{lane} {direction} exchange differs for {steps[0]}: {observed}')
        print(f'web-crypto {lane}: exchanged {len(exchanges)} encapsulations and signatures, {direction}')


def main() -> None:
    lane, = sys.argv[1:]
    if lane not in {'seen', 'holdout', 'fuzz', 'record-rsa-anchors'}:
        raise SystemExit(f'unsupported Web Crypto lane {lane}')
    browser = Path(os.environ['MANGANESE_FROZEN_CHROME']).resolve(strict=True)
    scratch = ROOT / '.work' / 'tmp'
    runtime = Path.home() / '.s'
    runtime.mkdir(exist_ok=True)
    short = runtime / f'mn-wc-{os.getpid()}'
    short.symlink_to(scratch, target_is_directory=True)
    try:
        if lane == 'record-rsa-anchors':
            with tempfile.TemporaryDirectory(prefix='wc-', dir=short) as profile, origin() as url:
                anchors = frozen(browser, Path(profile), url, 'rsa-anchors.js', tmpdir=short)
            print(json.dumps(anchors, indent=2, sort_keys=True))
            return
        compare_suite(lane, 'AES-CTR and AES-KW', browser, short, 'aes-modes.js', 'aes_modes_parity', cases_for(lane))
        count = fuzz_count() if lane == 'fuzz' else 80
        compare_suite(lane, 'Ed25519 and X25519', browser, short, 'okp.js', 'okp_parity', okp_cases(lane, count))
        compare_cross(lane, 'ECDSA and ECDH', browser, short, 'ec.js', 'ec_parity', ec_cases(lane, count))
        anchors = json.loads((ROOT / 'crates/web-crypto/tests/data/rsa-hydrogen.json').read_text())
        compare_cross(lane, 'RSA-PSS, RSASSA-PKCS1-v1_5 and RSA-OAEP', browser, short, 'rsa.js', 'rsa_parity',
                      rsa_cases(lane, count), anchors)
        compare_suite(lane, 'symmetric parameter and UUID', browser, short, 'symmetric-parameters.js',
                      'symmetric_parameters_parity', symmetric_cases(lane, count))
        compare_suite(lane, 'parameter, format, usage and rejection', browser, short, 'script.js',
                      'script_parity', script_cases(lane, count))
        compare_suite(lane, 'post-quantum, supports() and foreign-curve', browser, short, 'script.js',
                      'script_parity', post_quantum_cases(lane, count))
        compare_suite(lane, 'PKCS#8 envelope', browser, short, 'script.js', 'script_parity',
                      pkcs8_cases(lane, count))
        compare_suite(lane, 'SPKI envelope', browser, short, 'script.js', 'script_parity',
                      spki_cases(lane, count))
        compare_exchanges(lane, browser, short, post_quantum_exchanges(lane, count))
    finally:
        short.unlink()


if __name__ == '__main__':
    main()
