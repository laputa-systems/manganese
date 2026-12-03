import os
import pathlib
import struct
import subprocess
import sys

from wire import decode, encode

root = pathlib.Path(__file__).resolve().parents[3]
store = pathlib.Path(os.environ.get('MANGANESE_STORE', pathlib.Path.home() / '.local/share/manganese/store')) / 'sha256'
rows = [line.split() for line in (root / 'goldens.lock').read_text().splitlines() if line.startswith('cert-verify ') and 'ct-public-' in line]
if not rows:
    raise SystemExit('missing public SCT cases')


def ask(path, request):
    input_data = b'MGB1' + struct.pack('>I', len(request)) + request
    output = subprocess.run([path], input=input_data, stdout=subprocess.PIPE, check=True, timeout=30,
                            env=dict(os.environ, MANGANESE_SCT_DETAIL='1')).stdout
    if output[:4] != b'MGB1' or len(output) < 8 or len(output) != 8 + struct.unpack('>I', output[4:8])[0]:
        raise SystemExit(f'{path}: invalid framed SCT response')
    return output[8:].decode()


cases = [(row[2], (store / row[3]).read_bytes()) for row in rows]
baseline = next(decode(data) for label, data in cases if label == 'ct-public-tls-sct-list')
unknown = b'\0' + b'\x5a' * 32 + (1234).to_bytes(8, 'big') + b'\0\0\x04\x03\0\x01x'
listing = baseline.scts[2:] + len(unknown).to_bytes(2, 'big') + unknown
baseline.scts = len(listing).to_bytes(2, 'big') + listing
cases.append(('ct-public-unknown-tls-log', encode(baseline)))
saturated = unknown[:33] + (2**63 - 1).to_bytes(8, 'big') + unknown[41:]
listing = len(saturated).to_bytes(2, 'big') + saturated
baseline.scts = len(listing).to_bytes(2, 'big') + listing
cases.append(('ct-public-sct-saturated-time', encode(baseline)))
empty_signature = unknown[:-3] + b'\0\0'
listing = len(empty_signature).to_bytes(2, 'big') + empty_signature
baseline.scts = len(listing).to_bytes(2, 'big') + listing
cases.append(('ct-public-empty-signature', encode(baseline)))
trailing = unknown + b'\xff'
listing = len(trailing).to_bytes(2, 'big') + trailing
baseline.scts = len(listing).to_bytes(2, 'big') + listing
cases.append(('ct-public-sct-trailing-byte', encode(baseline)))
invalid_algorithm = unknown[:-5] + b'\x07\x03\0\x01x'
listing = len(invalid_algorithm).to_bytes(2, 'big') + invalid_algorithm
baseline.scts = len(listing).to_bytes(2, 'big') + listing
cases.append(('ct-public-unsupported-sct-algorithm', encode(baseline)))
def tlv(tag, payload):
    if len(payload) >= 128:
        raise ValueError('test DER element exceeds one-byte length')
    return bytes((tag, len(payload))) + payload

listing = len(unknown).to_bytes(2, 'big') + unknown
listing = len(listing).to_bytes(2, 'big') + listing
sct_oid = bytes.fromhex('2b06010401d679020405')
basic_oid = bytes.fromhex('2b0601050507300101')
extension = tlv(0x30, tlv(0x06, sct_oid) + tlv(0x04, tlv(0x04, listing)))
single = tlv(0x30, tlv(0x02, b'\x01') + tlv(0xa1, extension))
basic = tlv(0x30, single)
baseline.scts = b''
baseline.ocsp = tlv(0x30, tlv(0x30, tlv(0x06, basic_oid) + tlv(0x04, basic)))
cases.append(('ct-public-ignore-ocsp-sct', encode(baseline)))
future = decode(next(data for label, data in cases if label == 'ct-public-complies'))
future.time = 1
cases.append(('ct-public-future-timestamp', encode(future)))
for label, request in cases:
    expected = ask(sys.argv[1], request)
    actual = ask(sys.argv[2], request)
    expected_scts = [line for line in expected.splitlines() if line.startswith('sct ')]
    actual_scts = [line for line in actual.splitlines() if line.startswith('sct ')]
    if len(sys.argv) > 3:
        lines = expected.splitlines()
        for index, line in enumerate(lines):
            if not line.startswith('sct '):
                continue
            environment = dict(os.environ, MANGANESE_SCT_REFERENCE=line)
            result = subprocess.run([sys.argv[3], '--exact',
                'network_role::native_service::document_response::tests::sct_wire_round_trips_chromium_dispositions_and_origins',
                '--nocapture'], env=environment, check=True, text=True, stdout=subprocess.PIPE, timeout=30)
            actual_wire = next(value.removeprefix('reference-') for value in result.stdout.splitlines() if value.startswith('reference-sct-wire '))
            if lines[index + 1] != actual_wire:
                raise SystemExit(f'{label}: native SCT wire mismatch\nexpected: {lines[index + 1]}\nactual: {actual_wire}')
    if expected_scts != actual_scts:
        raise SystemExit(f'{label}: SCT mismatch\nexpected: {expected_scts}\nactual: {actual_scts}')
    print(f'{label}: {len(actual_scts)} SCTs match')
