"""Capture content-coding document and Network behavior from the frozen browser."""

import gzip
import json
import zlib

import fixture

HTML = b'<!doctype html><title>decoded</title><p>body marker</p>'
BROTLI = bytes.fromhex('1f36000014a1d23d65310ac5b482ec3b38e4480fc46d81a46554615e0b53e579e24cea2d04e5e904e9e9a704')
COMPRESSED = bytes.fromhex('28b52ffd0458ed010024033c21646f63747970652068746d6c3e3c7469746c653e6465636f6465643c2f3c703e626f6479206d61726b6572203c2f703e0200d1ee85d7059b797a822fe2')
MULTIBLOCK = bytes.fromhex('28b52ffd0458d40100e4023c21646f63747970652068746d6c3e3c7469746c653e6465636f6465643c2f3c703e626f6479206d61726b6572200200c9ff2fb92ed8cc036d000028203c2f703e0100a4a93910027fa88e63')
SKIP = bytes.fromhex('502a4d180300000078797a')
ZSTD = bytes.fromhex('28b52ffd0458b901003c21646f63747970652068746d6c3e3c7469746c653e6465636f6465643c2f7469746c653e3c703e626f6479206d61726b65723c2f703e99ac5d10')


def main() -> None:
    cases, policy, trust, moment = fixture.sample()
    template = cases[0]
    gzip_body = gzip.compress(HTML, mtime=0)
    raw = zlib.compressobj(wbits=-15)
    encodings = {
        'gzip': ('gzip', gzip_body),
        'gzip-bad': ('gzip', b'not gzip'),
        'gzip-truncated': ('gzip', gzip_body[:-5]),
        'gzip-checksum': ('gzip', gzip_body[:-8] + bytes(8)),
        'gzip-concatenated': ('gzip', gzip_body + gzip_body),
        'gzip-empty': ('gzip', b''),
        'deflate': ('deflate', zlib.compress(HTML)),
        'deflate-raw': ('deflate', raw.compress(HTML) + raw.flush()),
        'deflate-bad': ('deflate', b'not deflate'),
        'deflate-truncated': ('deflate', zlib.compress(HTML)[:-5]),
        'br': ('br', BROTLI),
        'br-bad': ('br', b'not brotli'),
        'br-truncated': ('br', BROTLI[:-4]),
        'zstd': ('zstd', ZSTD),
        'zstd-compressed': ('zstd', COMPRESSED),
        'zstd-multiblock-truncated-header': ('zstd', MULTIBLOCK[:68]),
        'zstd-multiblock-truncated-body': ('zstd', MULTIBLOCK[:75]),
        'zstd-compressed-truncated-40': ('zstd', COMPRESSED[:40]),
        'zstd-compressed-truncated-60': ('zstd', COMPRESSED[:60]),
        'zstd-compressed-truncated-69': ('zstd', COMPRESSED[:69]),
        'zstd-skip-before': ('zstd', SKIP + ZSTD),
        'zstd-skip-after': ('zstd', ZSTD + SKIP),
        'zstd-skip-partial': ('zstd', SKIP[:-1]),
        'zstd-bad': ('zstd', b'not zstd'),
        'zstd-truncated': ('zstd', ZSTD[:-5]),
        'zstd-concatenated': ('zstd', ZSTD + ZSTD),
        'stacked': ('gzip, deflate', zlib.compress(gzip_body)),
        'unknown': ('unknown', gzip_body),
        'identity': ('identity', gzip_body),
        'mixed-unknown': ('gzip, unknown', gzip_body),
    }
    hosts = [f'{name}.https.test' for name in encodings]
    intermediate = template['chain'][1]
    leaf = fixture.issue(hosts[0], template['key'], intermediate, names=[('dns', host) for host in hosts],
                         nb=moment - fixture.DAY, na=moment + fixture.DAY)
    for (name, (encoding, body)), host in zip(encodings.items(), hosts, strict=True):
        response = (f'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Encoding: {encoding}\r\n'
                    f'Content-Length: {len(body)}\r\nConnection: close\r\n\r\n').encode() + body
        cases.append({**template, 'name': name, 'host': host, 'chain': [leaf, intermediate], 'http1_response': response})
    cases = cases[1:]
    result = fixture.run(cases, policy, trust, label='https-content-coding', pinned_time=moment,
                         capture_network=True, capture_document=True)
    raw_result = json.loads(result['output'])
    observed = {name: {'error': raw_result['observed'][name].get('error'),
                       'title': raw_result['observed'][name].get('title'),
                       'text': raw_result['observed'][name].get('text'),
                       'body': raw_result['observed'][name].get('body')}
                for name in encodings}
    print(json.dumps(observed, sort_keys=True))


if __name__ == '__main__':
    main()
