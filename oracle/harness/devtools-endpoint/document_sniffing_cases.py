"""Responses whose reported MIME type, delivery or filename depends on Chromium's content sniffing.

No case states an expected value: the frozen browser is observed first and the candidate is
compared with that observation. The seen and holdout sets cover the same rules with different inputs.
"""

from dataclasses import dataclass
import gzip
import zlib


@dataclass(frozen=True)
class Case:
    name: str
    body: bytes
    types: tuple[str, ...] = ()
    """The values of the `Content-Type` fields, in order."""
    headers: tuple[tuple[str, str], ...] = ()
    leaf: str = 'report'
    status: int = 200
    held_after: int | None = None
    """How many body bytes the origin sends before it waits, to show when the head is published."""
    later: tuple[tuple[str, str], ...] = ()
    """Fields a `304 Not Modified` adds when the case is revalidated."""


def brotli_stored(data: bytes) -> bytes:
    """A Brotli stream of uncompressed meta-blocks (RFC 7932 section 9.2)."""
    if not data:
        return b'\x06'
    out = bytearray()
    for at in range(0, len(data), 1 << 16):
        chunk = data[at:at + (1 << 16)]
        window = at == 0
        header = (len(chunk) - 1) << (3 + window) | 1 << (19 + window)
        out += header.to_bytes(3, 'little') + chunk
    return bytes(out + b'\x03')


def zstd_stored(data: bytes) -> bytes:
    """A Zstandard frame of raw blocks (RFC 8878 section 3.1.1)."""
    out = bytearray(b'\x28\xb5\x2f\xfd\x00\x58')
    blocks = [data[at:at + (1 << 17)] for at in range(0, len(data), 1 << 17)] or [b'']
    for index, block in enumerate(blocks):
        out += (len(block) << 3 | (index == len(blocks) - 1)).to_bytes(3, 'little') + block
    return bytes(out)


def raw_deflate(data: bytes) -> bytes:
    compressor = zlib.compressobj(wbits=-15)
    return compressor.compress(data) + compressor.flush()


ENCODERS = {
    'gzip': lambda data: gzip.compress(data, mtime=0),
    'x-gzip': lambda data: gzip.compress(data, mtime=0),
    'deflate': zlib.compress,
    'br': brotli_stored,
    'zstd': zstd_stored,
}


def encoded(name: str, coding: str, body: bytes, types: tuple[str, ...] = (), leaf: str = 'report') -> Case:
    data = body
    for layer in coding.split(', '):
        data = ENCODERS[layer](data)
    return Case(name, data, types, (('Content-Encoding', coding),), leaf)


OOXML = 'application/vnd.openxmlformats-officedocument.'
WORD = OOXML + 'wordprocessingml.document'
SHEET = OOXML + 'spreadsheetml.sheet'
SLIDES = OOXML + 'presentationml.presentation'
CFB = b'\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1' + bytes(8)
ZIP = b'PK\x03\x04\x14\x00\x00\x00'
NOSNIFF = (('X-Content-Type-Options', 'nosniff'),)
BINARY = b'data\x00data'


def untyped(names: str, *bodies: bytes) -> list[Case]:
    return [Case(f'{names} {index}', body) for index, body in enumerate(bodies)]


SEEN: list[Case] = [
    *untyped('markup', b'<!DOCTYPE html><p>x', b'  \r\n\t<html>x', b'<SCRIPT>x', b'<!-- c -->', b'<head>', b'<iframe>',
             b'<h1>x', b'<div>x', b'<font>', b'<?xml version="1.0"?><a/>'),
    *untyped('not markup', b'<?XML version="1.0"?>', b'<span>x', b'text <html>', b'< html>', b'<htm', b''),
    *untyped('magic', b'%PDF-1.7\n', b'%!PS-Adobe-3.0\n', b'GIF87a' + bytes(4), b'\x89PNG\r\n\x1a\n' + bytes(4),
             b'\xff\xd8\xff\xe0' + bytes(4), b'BM' + bytes(10), b'#!/bin/sh\n', b'From here', b'\x1f\x8b\x08' + bytes(8),
             b'.RMF' + bytes(4), b'xRMF', b'\x30\x26\xb2\x75\x8e\x66\xcf\x11\xa6\xd9\x00\xaa\x00\x62\xce\x6c',
             b'I I' + bytes(4), b'MM\x00*' + bytes(4), b'ID3\x03\x00', b'RIFF\x01\x02\x03\x04WEBPVP8 ',
             b'\x1a\x45\xdf\xa3' + bytes(4), ZIP, b'Rar!\x1a\x07\x00', b'\xd7\xcd\xc6\x9a', b'MZ\x90\x00'),
    *untyped('unlisted magic', b'OggS\x00' + bytes(4), b'\x00\x00\x00\x18ftypmp42', b'RIFF\x01\x02\x03\x04WAVEfmt ',
             b'\x00\x00\x01\x00' + bytes(4)),
    *untyped('binary', b'a\x00b', b'a\x0bb', b'a\x1bb', b'a\x0cb', b'a\x7fb', b'\x80\xff', b'\xef\xbb\xbf\x00',
             b'\xfe\xff\x00a', b'\xff\xfea\x00'),
    Case('window markup 511', b' ' * 507 + b'<html>'),
    Case('window markup 512', b' ' * 508 + b'<html>'),
    Case('window binary 1023', b'a' * 1023 + b'\x00'),
    Case('window binary 1024', b'a' * 1024 + b'\x00'),
    Case('window text plain binary late', b'a' * 1024 + b'\x00', ('text/plain',)),
    Case('plain html stays', b'<html>x', ('text/plain',)),
    Case('plain binary', BINARY, ('text/plain',)),
    Case('plain binary pdf', b'%PDF-1.7\n\x00', ('text/plain',)),
    Case('plain text pdf', b'%PDF-1.7\n', ('text/plain',)),
    Case('plain binary markup', b'<html>\x00', ('text/plain',)),
    Case('plain parameters', BINARY, ('TEXT/Plain; charset=iso-8859-1',)),
    Case('octet pdf', b'%PDF-1.7\n', ('application/octet-stream',)),
    Case('octet text', b'plain text\n', ('application/octet-stream',)),
    Case('octet crx', b'Cr24\x03\x00\x00\x00' + bytes(8), ('application/octet-stream',), leaf='pack.crx'),
    Case('untyped crx', b'Cr24\x02\x00\x00\x00' + bytes(8), leaf='pack.crx'),
    Case('untyped crx without extension', b'Cr24\x03\x00\x00\x00' + bytes(8)),
    Case('octet cfb doc', CFB, ('application/octet-stream',), leaf='report.doc'),
    Case('octet zip xlsx', ZIP, ('application/octet-stream',), leaf='report.XLSX'),
    Case('untyped zip pptx', ZIP, leaf='report.pptx'),
    Case('untyped cfb ppt', CFB, leaf='report.ppt'),
    Case('plain cfb xls', CFB, ('text/plain',), leaf='report.xls'),
    Case('claimed word without magic', b'not an office file', ('application/msword',)),
    Case('claimed word with magic', CFB, ('application/msword',)),
    Case('claimed word too short', b'short', ('application/msword',)),
    Case('claimed sheet zip', ZIP, (SHEET,)),
    Case('xml atom', b'<?xml version="1.0"?><feed xmlns="x">', ('text/xml',)),
    Case('xml rss', b'<?xml version="1.0"?>\n<!DOCTYPE rss><rss version="2.0">', ('application/xml',)),
    Case('xml other root', b'<svg/><rss>', ('text/xml',)),
    Case('xml no tag', b'plain words', ('application/xml',)),
    Case('xml feed late', b' ' * 300 + b'<feed>', ('text/xml',)),
    Case('xml five declarations', b'<?xml?><?xml?><?xml?><?xml?><?xml?><rss>', ('text/xml',)),
    Case('html claimed', BINARY, ('text/html',)),
    Case('image claimed', b'<html>', ('image/png',)),
    Case('nosniff untyped binary', BINARY, headers=NOSNIFF),
    Case('nosniff untyped markup', b'<html>', headers=NOSNIFF),
    Case('nosniff plain binary', BINARY, ('text/plain',), NOSNIFF),
    Case('nosniff list', BINARY, ('text/plain',), (('X-Content-Type-Options', 'NoSniff , other'),)),
    Case('nosniff second value', BINARY, ('text/plain',), (('X-Content-Type-Options', 'other, nosniff'),)),
    Case('type unknown', b'<html>', ('unknown/unknown',)),
    Case('type any', b'%PDF-1.7\n', ('*/*',)),
    Case('type without slash', b'<html>', ('nonsense',)),
    Case('type list', b'<html>', ('text/html, text/plain',)),
    Case('type two fields', BINARY, ('text/html', 'text/plain')),
    Case('type without slash nosniff', BINARY, ('nonsense',), NOSNIFF),
    Case('status 404 untyped', b'<html>missing', status=404),
    Case('status 500 plain binary', BINARY, ('text/plain',), status=500),
    Case('status 204', b'', status=204),
    encoded('gzip markup', 'gzip', b'<html>x'),
    encoded('x-gzip pdf', 'x-gzip', b'%PDF-1.7\n'),
    encoded('deflate plain binary', 'deflate', BINARY, types=('text/plain',)),
    encoded('br markup', 'br', b'<!DOCTYPE html>'),
    encoded('zstd png', 'zstd', b'\x89PNG\r\n\x1a\n' + bytes(4)),
    encoded('stacked text', 'gzip, br', b'plain words'),
    encoded('gzip window', 'gzip', b'a' * 1024 + b'\x00'),
    encoded('br xml feed', 'br', b'<rss>', types=('text/xml',)),
    encoded('gzip nosniff', 'gzip', BINARY),
    Case('raw deflate markup', raw_deflate(b'<html>x'), headers=(('Content-Encoding', 'deflate'),)),
    Case('identity coding', b'<html>x', headers=(('Content-Encoding', 'identity'),)),
    Case('unknown coding', b'\x1f\x9d\x90abc', headers=(('Content-Encoding', 'compress'),)),
    Case('corrupt gzip', b'<html>not compressed', headers=(('Content-Encoding', 'gzip'),)),
    Case('empty gzip', gzip.compress(b'', mtime=0), headers=(('Content-Encoding', 'gzip'),)),
    Case('held markup', b'<html>' + b'x' * 64, held_after=6),
    Case('held unknown words', b'hello' + b'x' * 64, held_after=5),
    Case('held unknown 600', b'a' * 700, held_after=600),
    Case('held pdf magic', b'%PDF-' + b'x' * 64, held_after=42),
    Case('held plain 1023', b'a' * 1100, ('text/plain',), held_after=1023),
    Case('held plain 1024', b'a' * 1100, ('text/plain',), held_after=1024),
    Case('held plain one binary', b'\x00' + b'a' * 64, ('text/plain',), held_after=1),
    Case('held octet 7', CFB, ('application/octet-stream',), held_after=7),
    Case('held octet 8', CFB, ('application/octet-stream',), held_after=8),
    Case('held xml root', b'<a>' + b'x' * 64, ('text/xml',), held_after=3),
    Case('held html claimed', b'<html>' + b'x' * 64, ('text/html',), held_after=1),
    Case('held attachment untyped', b'a' * 1100, headers=(('Content-Disposition', 'attachment'),), held_after=600),
]

HOLDOUT: list[Case] = [
    *untyped('markup', b'<!doctype HTML>', b'\n\x0b<HtMl>', b'<table>', b'<a href=x>', b'<style>', b'<title>t',
             b'<b>x', b'<body>', b'<br>', b'<pre>', b'<ScRiPt'),
    *untyped('not markup', b'<?Xml?>', b'<!DOCTYPE svg>', b'\x00<html>', b'\xef\xbb\xbf<html>', b'<', b'   '),
    *untyped('magic', b'GIF89a' + bytes(4), b'%!x', b'>From there', b'II*\x00' + bytes(4), b'RIFFabcdWEBPVPL',
             b'\x2eRMF', b'BMP text', b'ID3 words', b'PK\x03\x04words', b'MZ words', b'Fromage', b'%PDF-', b'%PDF'),
    *untyped('unlisted magic', b'FLV\x01' + bytes(4), b'CWS\x0a' + bytes(4), b'fLaC' + bytes(4), b'#define x 1\n'),
    *untyped('binary', b'\x01', b'a\x1fb', b'\t\n\r words', b'\xef\xbb\xbfwords\x02', b'\xfe\xff', b'\xef\xbb\x00'),
    Case('window markup far', b' ' * 600 + b'<html>'),
    Case('window markup 513', b' ' * 510 + b'<p>'),
    Case('window binary 2048', b'a' * 2000 + b'\x00'),
    Case('window magic then binary', b'From' + b'a' * 100 + b'\x00'),
    Case('plain script stays', b'<script>', ('text/plain',)),
    Case('plain gif binary', b'GIF89a\x00', ('text/plain',)),
    Case('plain bom binary', b'\xff\xfe\x00\x00', ('text/plain',)),
    Case('plain escape', b'\x1b[0m', ('text/plain',)),
    Case('plain empty', b'', ('text/plain',)),
    Case('octet png', b'\x89PNG\r\n\x1a\n' + bytes(4), ('application/octet-stream',)),
    Case('octet crx version four', b'Cr24\x04\x00\x00\x00', ('application/octet-stream',), leaf='pack.crx'),
    Case('plain binary crx', b'Cr24\x02\x00\x00\x00', ('text/plain',), leaf='pack.crx'),
    Case('octet crx upper', b'Cr24\x03\x00\x00\x00', ('application/octet-stream',), leaf='pack.CRX'),
    Case('octet zip docx', ZIP, ('application/octet-stream',), leaf='report.docx'),
    Case('octet cfb xls', CFB, ('application/octet-stream',), leaf='report.xls'),
    Case('untyped zip doc', ZIP, leaf='report.doc'),
    Case('untyped cfb docx', CFB, leaf='report.DocX'),
    Case('untyped cfb without extension', CFB),
    Case('untyped zip query extension', ZIP, leaf='report?name=a.xlsx'),
    Case('claimed excel without magic', BINARY, ('application/vnd.ms-excel',)),
    Case('claimed slides without magic', b'words words', (SLIDES,)),
    Case('claimed macro sheet', b'words words', ('application/vnd.ms-excel.sheet.macroenabled.12',)),
    Case('claimed legacy word', CFB, ('application/vnd.msword',)),
    Case('claimed other office', b'words words', ('application/vnd.ms-project',)),
    Case('xml rss upper', b'<RSS>', ('text/xml',)),
    Case('xml feed then words', b'<!DOCTYPE feed><Feed>', ('application/xml',)),
    Case('xml four declarations', b'<?xml?><?xml?><?xml?><?xml?><rss>', ('application/xml',)),
    Case('xml feed at 295', b' ' * 295 + b'<feed>', ('text/xml',)),
    Case('xml with parameters', b'<feed>', ('Text/XML; charset=utf-8',)),
    Case('xhtml claimed', b'<rss>', ('application/xhtml+xml',)),
    Case('json claimed', BINARY, ('application/json',)),
    Case('csv claimed', BINARY, ('text/csv',)),
    Case('nosniff untyped pdf', b'%PDF-1.7\n', headers=NOSNIFF, status=404),
    Case('nosniff xml', b'<feed>', ('text/xml',), NOSNIFF),
    Case('nosniff word', b'words words', ('application/msword',), NOSNIFF),
    Case('nosniff two fields', BINARY, ('text/plain',), (('X-Content-Type-Options', 'other'),
                                                         ('X-Content-Type-Options', 'nosniff'))),
    Case('nosniff quoted', BINARY, ('text/plain',), (('X-Content-Type-Options', '"nosniff"'),)),
    Case('type application unknown', b'words', ('application/unknown',)),
    Case('type unknown upper', b'<html>', ('Unknown/Unknown',)),
    Case('type empty', b'<html>', ('',)),
    Case('type slash only', b'words', ('/',)),
    Case('type then junk', b'<html>', ('text/plain, nonsense, */*',)),
    Case('type quoted comma', BINARY, ('text/plain; a="x, text/html"',)),
    Case('type comment', BINARY, ('text/plain (comment)',)),
    Case('status 403 untyped binary', BINARY, status=403),
    Case('status 201 markup', b'<html>', status=201),
    encoded('gzip words', 'gzip', b'words'),
    encoded('deflate markup', 'deflate', b'<body>'),
    encoded('br binary', 'br', BINARY),
    encoded('zstd markup', 'zstd', b'<div>'),
    encoded('zstd stacked gzip', 'zstd, gzip', b'%!PS-Adobe-3.0\n'),
    encoded('deflate office', 'deflate', CFB, types=('application/msword',)),
    encoded('br crx', 'br', b'Cr24\x02\x00\x00\x00', types=('application/octet-stream',), leaf='pack.crx'),
    encoded('gzip large', 'gzip', b'<html>' + b'x' * 200000),
    Case('truncated gzip', gzip.compress(b'<html>' + b'x' * 64, mtime=0)[:-12], headers=(('Content-Encoding', 'gzip'),)),
    Case('corrupt br', b'\xff\xff\xff\xff', ('text/plain',), (('Content-Encoding', 'br'),)),
    Case('empty br body', b'', headers=(('Content-Encoding', 'br'),)),
    Case('held tag', b'<body>' + b'x' * 64, held_after=6),
    Case('held tag prefix', b'<bod' + b'x' * 64, held_after=3),
    Case('held unknown 1024', b'a' * 1100, held_after=1024),
    Case('held plain 600', b'a' * 700, ('text/plain',), held_after=600),
    Case('held plain binary magic', b'GIF89a\x00' + b'a' * 64, ('text/plain',), held_after=42),
    Case('held claimed word 8', b'word word word', ('application/msword',), held_after=8),
    Case('held xml no tag 300', b'a' * 400, ('text/xml',), held_after=300),
    Case('held xml no tag 299', b'a' * 400, ('text/xml',), held_after=299),
    Case('held crx', b'Cr24\x02\x00\x00\x00' + bytes(64), ('application/octet-stream',), leaf='pack.crx', held_after=8),
    Case('held nosniff', b'words' * 16, ('text/plain',), NOSNIFF, held_after=1),
    Case('held attachment html', b'<html>' + b'x' * 64, ('text/html',), (('Content-Disposition', 'attachment'),),
         held_after=1),
    Case('held gzip stored', gzip.compress(b'<html>' + b'x' * 4096, compresslevel=0, mtime=0),
         headers=(('Content-Encoding', 'gzip'),), held_after=64),
]

CACHEABLE = (('Cache-Control', 'max-age=3600'),)
STALE = (('Cache-Control', 'max-age=0'), ('ETag', '"one"'))


def stored(name: str, body: bytes, types: tuple[str, ...] = (), leaf: str = 'report', coding: str | None = None,
           policy: tuple[tuple[str, str], ...] = CACHEABLE, later: tuple[tuple[str, str], ...] = ()) -> Case:
    fields = policy
    if coding:
        body = ENCODERS[coding](body)
        fields += (('Content-Encoding', coding),)
    return Case(name, body, types, fields, leaf, later=later)


SEEN_CACHED: list[Case] = [
    stored('cached markup', b'<html>x'),
    stored('cached words', b'words'),
    stored('cached plain html', b'<html>', ('text/plain',)),
    stored('cached feed', b'<?xml?><feed>', ('text/xml',)),
    stored('cached gzip markup', b'<head>', coding='gzip'),
    stored('cached br feed', b'<rss>', ('application/xml',), coding='br'),
    stored('cached type without slash', b'<div>', ('nonsense',)),
    stored('revalidated markup', b'<p>x', policy=STALE),
    stored('revalidated words gzip', b'words', coding='gzip', policy=STALE),
]

HOLDOUT_CACHED: list[Case] = [
    stored('cached tag', b'<table>'),
    stored('cached bom', b'\xef\xbb\xbf<html>'),
    stored('cached unknown', b'<!-- -->', ('unknown/unknown',)),
    stored('cached atom', b'<feed>', ('application/xml',)),
    stored('cached zstd words', b'words', coding='zstd'),
    stored('cached deflate markup', b'<b>', coding='deflate'),
    stored('cached octet words', b'words', ('application/octet-stream',)),
    stored('cached large', b'<body>' + b'x' * 100000),
    stored('revalidated feed', b'<rss>', ('text/xml',), policy=STALE),
    stored('revalidated nosniff', b'<html>', policy=STALE, later=NOSNIFF),
]

LANES = {'seen': (SEEN, SEEN_CACHED), 'holdout': (HOLDOUT, HOLDOUT_CACHED)}
