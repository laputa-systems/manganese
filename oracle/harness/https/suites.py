#!/usr/bin/env python3
"""Observe the frozen Chromium's outcome for each cipher suite it advertises.

The browser navigates through the shared HTTPS fixture's SOCKS5 sidecar; the sidecar forces one
advertised suite per case with OpenSSL s_server (``-tls1_2 -cipher`` or ``-tls1_3 -ciphersuites``)
and records the browser's error and the securityDetails it reports. The fixture PKI is the same one
``witness.py`` uses. This is measurement, not acceptance: a refused suite is recorded, not failed.
"""

import json
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'oracle/harness/https'))
import fixture
from pki import Key

DAY = 86400

# (wire code, rustls suite name, TLS version, OpenSSL cipher name, credential)
SUITES = [
    (0x1301, 'TLS13_AES_128_GCM_SHA256', 'tls1.3', 'TLS_AES_128_GCM_SHA256', 'rsa'),
    (0x1302, 'TLS13_AES_256_GCM_SHA384', 'tls1.3', 'TLS_AES_256_GCM_SHA384', 'rsa'),
    (0x1303, 'TLS13_CHACHA20_POLY1305_SHA256', 'tls1.3', 'TLS_CHACHA20_POLY1305_SHA256', 'rsa'),
    (0xc02b, 'TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256', 'tls1.2', 'ECDHE-ECDSA-AES128-GCM-SHA256', 'ec'),
    (0xc02f, 'TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256', 'tls1.2', 'ECDHE-RSA-AES128-GCM-SHA256', 'rsa'),
    (0xc02c, 'TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384', 'tls1.2', 'ECDHE-ECDSA-AES256-GCM-SHA384', 'ec'),
    (0xc030, 'TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384', 'tls1.2', 'ECDHE-RSA-AES256-GCM-SHA384', 'rsa'),
    (0xcca9, 'TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256', 'tls1.2', 'ECDHE-ECDSA-CHACHA20-POLY1305', 'ec'),
    (0xcca8, 'TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256', 'tls1.2', 'ECDHE-RSA-CHACHA20-POLY1305', 'rsa'),
    (0xc013, 'TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA', 'tls1.2', 'ECDHE-RSA-AES128-SHA', 'rsa'),
    (0xc014, 'TLS_ECDHE_RSA_WITH_AES_256_CBC_SHA', 'tls1.2', 'ECDHE-RSA-AES256-SHA', 'rsa'),
    (0x009c, 'TLS_RSA_WITH_AES_128_GCM_SHA256', 'tls1.2', 'AES128-GCM-SHA256', 'rsa'),
    (0x009d, 'TLS_RSA_WITH_AES_256_GCM_SHA384', 'tls1.2', 'AES256-GCM-SHA384', 'rsa'),
    (0x002f, 'TLS_RSA_WITH_AES_128_CBC_SHA', 'tls1.2', 'AES128-SHA', 'rsa'),
    (0x0035, 'TLS_RSA_WITH_AES_256_CBC_SHA', 'tls1.2', 'AES256-SHA', 'rsa'),
]


def host(code):
    return f'suite-{code:04x}.suites.test'


def cases():
    moment = fixture.now()
    root = fixture.issue('HTTPS Fixture Root', Key('rsa', 'anchor-root-a'), ca=True, nb=moment - 400 * DAY, na=moment + 3650 * DAY)
    intermediate = fixture.issue('HTTPS Fixture Intermediate', Key('rsa', 'anchor-inter-a'), root, ca=True,
                                 nb=moment - 400 * DAY, na=moment + 3650 * DAY)
    names = [('dns', host(code)) for code, *_ in SUITES]
    rsa_leaf = fixture.issue('RSA suite leaf', Key('rsa', 'anchor-leaf'), intermediate, names=names,
                             nb=moment - 30 * DAY, na=moment + 3650 * DAY)
    ec_leaf = fixture.issue('ECDSA suite leaf', Key('ec', 'asm-ec-leaf', curve='P-256'), intermediate, names=names,
                            nb=moment - 30 * DAY, na=moment + 3650 * DAY)
    leaves = {'rsa': (rsa_leaf, Key('rsa', 'anchor-leaf')),
              'ec': (ec_leaf, Key('ec', 'asm-ec-leaf', curve='P-256'))}
    built = []
    for code, name, version, cipher, credential in SUITES:
        leaf, key = leaves[credential]
        built.append({'name': name, 'host': host(code), 'chain': [leaf, intermediate], 'key': key,
                      'force': {'version': version, 'cipher': cipher}})
    return built, fixture.enterprise_policy(root.der), fixture.trust_entries(root.der)


def main():
    built, policy, trust = cases()
    tag = subprocess.run(['sh', str(ROOT / 'oracle/source-oracle'), 'image-tag'], capture_output=True, check=True,
                         text=True).stdout.strip()
    result = fixture.run(built, policy, trust, oracle=None, label='https-suites', sidecar_image=tag)
    raw = json.loads(result['output'])
    codes = {name: code for code, name, *_ in SUITES}
    matrix = []
    for case in built:
        name = case['name']
        observed = raw['observed'].get(name, {})
        security = observed.get('security') or {}
        row = {'suite': name, 'code': f'0x{codes[name]:04x}',
               'host': case['host'], 'forced': case['force'],
               'error': observed.get('error'), 'timeout': observed.get('timeout', False),
               'protocol': security.get('protocol'), 'cipher': security.get('cipher'),
               'key_exchange': security.get('keyExchange'),
               'handshakes': raw['handshakes'].get(name, []),
               'server': raw.get('forced', {}).get(name, [])}
        matrix.append(row)
    (result['run_dir'] / 'matrix.json').write_text(json.dumps(matrix, indent=2) + '\n')
    for row in matrix:
        error = row['error'] or ('timeout' if row['timeout'] else 'no observation')
        print(f"{row['forced']['version']:6} {row['suite']:52} {error:48} "
              f"{row['protocol'] or '-':9} {row['cipher'] or '-':32} {row['key_exchange'] or '-'}")
    print(f"matrix {result['run_dir'] / 'matrix.json'}")
    missing = [row['suite'] for row in matrix if not row['error'] and not row['timeout']]
    if missing:
        print('no browser observation for ' + ', '.join(missing), file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
