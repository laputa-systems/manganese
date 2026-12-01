"""The net-policy corpus: records that drive the oracle's
`network::CookieSettings` through its seam (content settings patterns,
third-party blocking, scheme allowlists, storage access grants, session-only
rules, delete-on-exit, legacy access/scope and the metadata decisions).

Each entry is a wire record in the same MGB1 format the harness and the
candidate speak. Cases are written as named records; `generate` splits them
into seen and holdout lanes by taking every third case as holdout.
"""

import wire

FOO = 'http://foo.com'
FOO_SECURE = 'https://foo.com'
OTHER = 'http://other.com'
OTHER_SECURE = 'https://other.com'
EXAMPLE = 'http://example.com'
EXAMPLE_SECURE = 'https://example.com'
SUBDOMAIN = 'http://www.corp.example.com'
UNRELATED = 'http://unrelated.com'
CHROME = 'chrome://new-tab-page/'
EXTENSION = 'chrome-extension://abc'
WS = 'ws://foo.com/channel'
WSS = 'wss://foo.com/channel'
LOOPBACK = 'http://127.0.0.1'
LOOPBACK_SECURE = 'https://127.0.0.1'
PORT_URL = 'http://foo.com:8080/path'

DOT_EXAMPLE = '.example.com'

CASES = []


def add(name, ops):
    CASES.append((name, ops))


def defaults():
    for url in (FOO, FOO_SECURE, OTHER, EXAMPLE, SUBDOMAIN, LOOPBACK, CHROME, EXTENSION, WS, WSS):
        for site in ('', url, EXAMPLE_SECURE):
            add('default', [wire.setup(), wire.request(url, site, site if site else '', wire.NON_SECURE)])
    for block in (False, True):
        for overrides in (0, wire.FORCE_DISABLE_THIRD_PARTY, wire.FORCE_ENABLE_THIRD_PARTY,
                          wire.FORCE_DISABLE_THIRD_PARTY | wire.FORCE_ENABLE_THIRD_PARTY):
            for url, site, top in ((FOO, '', OTHER), (FOO, EXAMPLE_SECURE, EXAMPLE_SECURE),
                                   (FOO, FOO_SECURE, FOO_SECURE), (OTHER, '', FOO)):
                add('default', [wire.setup(block), wire.request(url, site, top, wire.NON_SECURE, overrides)])


def patterns():
    primaries = ['*', 'foo.com', '[*.]foo.com', 'https://foo.com', 'http://foo.com', 'other.com',
                 'https://[*.]example.com', 'example.com']
    secondaries = ['*', 'foo.com', 'other.com', 'https://other.com', '[*.]example.com']
    settings = (wire.ALLOW, wire.BLOCK, wire.SESSION_ONLY)
    for primary in primaries:
        for secondary in secondaries:
            for setting in settings:
                for url, site, top in ((FOO, '', OTHER), (FOO_SECURE, FOO_SECURE, FOO_SECURE),
                                       (EXAMPLE_SECURE, '', OTHER_SECURE), (OTHER, '', FOO)):
                    add('pattern', [
                        wire.setup(True),
                        wire.settings(wire.COOKIES, [wire.rule(primary, secondary, setting)]),
                        wire.request(url, site, top),
                    ])


def precedence():
    providers = (wire.POLICY, wire.PREF, wire.DEFAULT, wire.WEBUI, wire.TESTS)
    shapes = [
        [('*', '*', wire.BLOCK), ('foo.com', 'foo.com', wire.ALLOW)],
        [('foo.com', '*', wire.ALLOW), ('*', '*', wire.BLOCK)],
        [('[*.]example.com', '*', wire.BLOCK), ('https://example.com', '*', wire.ALLOW)],
        [('foo.com', '*', wire.SESSION_ONLY), ('*', '*', wire.ALLOW)],
        [('*', 'foo.com', wire.BLOCK), ('*', '*', wire.ALLOW)],
        [('*', '*', wire.BLOCK), ('foo.com', 'other.com', wire.ALLOW)],
    ]
    for shape in shapes:
        for first in providers:
            for second in providers:
                rules = []
                for index, (primary, secondary, setting) in enumerate(shape):
                    source = first if index == 0 else second
                    rules.append(wire.rule(primary, secondary, setting, source))
                for url, site, top in ((FOO, '', OTHER), (FOO_SECURE, FOO_SECURE, FOO_SECURE),
                                       (EXAMPLE_SECURE, '', OTHER_SECURE)):
                    add('precedence', [
                        wire.setup(True),
                        wire.settings(wire.COOKIES, rules),
                        wire.request(url, site, top),
                    ])


def third_party():
    for block in (False, True):
        for url, site, top in ((FOO, '', OTHER), (FOO, '', FOO), (FOO, EXAMPLE_SECURE, EXAMPLE_SECURE),
                               (FOO_SECURE, FOO_SECURE, FOO_SECURE), (EXTENSION, '', FOO),
                               (FOO, '', EXTENSION), (CHROME, '', FOO_SECURE)):
            add('third_party', [
                wire.setup(block),
                wire.request(url, site, top),
            ])


def allowlists():
    secure_scheme_sets = ([], ['chrome'], ['chrome', 'devtools'])
    matching_scheme_sets = ([], ['chrome-extension'], ['chrome-extension', 'chrome'])
    third_party_scheme_sets = ([], ['chrome-extension'], ['chrome-extension', 'chrome'])
    pairs = ((FOO_SECURE, '', 'chrome://foo'), (FOO, '', 'chrome://foo'),
             (CHROME, '', FOO_SECURE), (EXTENSION, '', EXTENSION),
             (FOO, '', 'chrome-extension://foo'), (OTHER_SECURE, '', 'chrome://bar'))
    for secure in secure_scheme_sets:
        for matching in matching_scheme_sets:
            for third_party in third_party_scheme_sets:
                for url, site, top in pairs:
                    add('allowlist', [
                        wire.setup(True, secure_schemes=secure, matching_schemes=matching,
                                   third_party_schemes=third_party),
                        wire.request(url, site, top),
                    ])


def secure_origin_exceptions():
    origins = [
        ('chrome://foo', ['https://foo.com', 'https://bar.com']),
        ('chrome://foo', ['https://example.com']),
        ('chrome://bar', []),
    ]
    for entry in origins:
        for url, top in ((FOO_SECURE, 'chrome://foo'), ('https://www.foo.com', 'chrome://foo'),
                         (FOO, 'chrome://foo'), (OTHER_SECURE, 'chrome://foo'),
                         (EXAMPLE_SECURE, 'chrome://foo'), (FOO_SECURE, 'chrome://bar')):
            for site in ('', 'https://other.com'):
                add('secure_origin', [
                    wire.setup(True, secure_origins=[entry]),
                    wire.request(url, site, top),
                ])


def session_only():
    for rules in ([wire.rule('*', '*', wire.SESSION_ONLY)],
                  [wire.rule('foo.com', '*', wire.SESSION_ONLY)],
                  [wire.rule('https://foo.com', '*', wire.SESSION_ONLY)],
                  [wire.rule('*', '*', wire.SESSION_ONLY), wire.rule('foo.com', '*', wire.ALLOW)],
                  [wire.rule('foo.com', '*', wire.ALLOW), wire.rule('*', '*', wire.SESSION_ONLY)],
                  [wire.rule('*', 'other.com', wire.SESSION_ONLY)],
                  [wire.rule('*', '*', wire.BLOCK)],
                  [wire.rule('*', '*', wire.SESSION_ONLY, wire.WEBUI, False, 5_000_000, 5_000_000)]):
        for domain in ('foo.com', DOT_EXAMPLE, 'example.com', 'other.com', 'www.corp.example.com', '127.0.0.1'):
            for scheme in (wire.UNSET, wire.NON_SECURE, wire.SECURE):
                add('session', [
                    wire.setup(),
                    wire.settings(wire.COOKIES, rules),
                    wire.domain(domain, scheme),
                    wire.request(FOO, FOO_SECURE, FOO_SECURE, scheme),
                ])


def expiry():
    for setting in (wire.ALLOW, wire.BLOCK, wire.SESSION_ONLY):
        for offset in (1_000_000, 100_000_000, 0, -1, -100_000_000):
            add('expiry', [
                wire.setup(True),
                wire.settings(wire.STORAGE_ACCESS,
                              [wire.rule('foo.com', 'other.com', setting, wire.PREF, False, offset, 1)]),
                wire.settings(wire.COOKIES,
                              [wire.rule('*', '*', wire.ALLOW, wire.PREF, False, 100_000_000, 1)]),
                wire.request(FOO, '', OTHER, wire.NON_SECURE, wire.STORAGE_ACCESS_GRANT),
                wire.request(FOO, '', OTHER, wire.NON_SECURE, 0),
                wire.domain('foo.com', wire.SECURE),
            ])


def grants():
    urls = ((FOO, '', OTHER), (OTHER, '', FOO), (FOO, '', EXAMPLE), (EXAMPLE, '', FOO),
            (SUBDOMAIN, '', FOO), (FOO, '', SUBDOMAIN), (FOO, FOO, FOO))
    grants = (wire.STORAGE_ACCESS, wire.TOP_LEVEL_STORAGE_ACCESS, wire.FEDERATED_IDENTITY_SHARING)
    overrides = (0, wire.STORAGE_ACCESS_GRANT, wire.STORAGE_ACCESS_GRANT_HEADER,
                 wire.TOP_LEVEL_STORAGE_ACCESS_GRANT,
                 wire.STORAGE_ACCESS_GRANT | wire.TOP_LEVEL_STORAGE_ACCESS_GRANT)
    for content_type in grants:
        for entry in (wire.ALLOW, wire.BLOCK):
            rules = [wire.rule('foo.com', 'other.com', entry, wire.PREF),
                     wire.rule('example.com', 'foo.com', entry, wire.PREF)]
            for override in overrides:
                for url, site, top in urls:
                    add('grant', [
                        wire.setup(True),
                        wire.settings(wire.COOKIES, [wire.rule('*', '*', wire.ALLOW)]),
                        wire.settings(content_type, rules),
                        wire.request(url, site, top, wire.NON_SECURE, override),
                    ])


def grant_settings():
    for cookie_setting in (wire.ALLOW, wire.BLOCK, wire.SESSION_ONLY):
        for storage_setting in (wire.ALLOW, wire.BLOCK):
            for override in (0, wire.STORAGE_ACCESS_GRANT, wire.TOP_LEVEL_STORAGE_ACCESS_GRANT):
                for site in ('', 'http://other.com'):
                    add('grant_setting', [
                        wire.setup(True),
                        wire.settings(wire.COOKIES, [wire.rule('*', '*', cookie_setting)]),
                        wire.settings(wire.STORAGE_ACCESS,
                                      [wire.rule('foo.com', 'other.com', storage_setting, wire.PREF)]),
                        wire.request(FOO, site, OTHER, wire.NON_SECURE, override),
                    ])


def sandbox():
    for url, top in ((FOO, FOO), (SUBDOMAIN, EXAMPLE), (OTHER, FOO), (FOO_SECURE, FOO_SECURE)):
        for override in (0, wire.SANDBOX_SAME_SITE_NONE,
                         wire.SANDBOX_SAME_SITE_NONE | wire.STORAGE_ACCESS_GRANT):
            for block in (False, True):
                add('sandbox', [
                    wire.setup(block),
                    wire.settings(wire.COOKIES, [wire.rule('*', '*', wire.ALLOW)]),
                    wire.request(url, '', top, wire.NON_SECURE, override),
                ])


def legacy():
    access = ['foo.com', '[*.]foo.com', '[*.]example.com', '*']
    for pattern in access:
        for entry in (wire.ALLOW, wire.BLOCK):
            for domain in ('foo.com', '.foo.com', 'www.foo.com', 'bar.com', '') :
                add('legacy', [
                    wire.setup(),
                    wire.settings(wire.LEGACY_COOKIE_ACCESS, [wire.rule(pattern, '*', entry, wire.PREF)]),
                    wire.settings(wire.LEGACY_COOKIE_SCOPE, [wire.rule(pattern, '*', entry, wire.PREF)]),
                    wire.domain(domain, wire.SECURE),
                ])


def ports():
    for primary in ('foo.com', 'http://foo.com:8080', 'https://foo.com:443', 'foo.com:8080'):
        for url in (FOO, PORT_URL, FOO_SECURE):
            add('port', [
                wire.setup(),
                wire.settings(wire.COOKIES, [wire.rule(primary, '*', wire.BLOCK, wire.PREF)]),
                wire.request(url),
            ])


def invalid_patterns():
    for pattern in ('', 'http://', '*foo.com', 'http://*foo.com', 'ftp://foo.com', 'data:text/plain,hi',
                    '[*.]1.2.3.4', '[::1]', 'http://[::1]', 'https://foo.com/', 'foo.com:abc'):
        add('invalid', [
            wire.setup(),
            wire.settings(wire.COOKIES, [wire.rule(pattern, '*', wire.BLOCK, wire.PREF)]),
            wire.request(FOO),
            wire.request(FOO_SECURE),
        ])


def websocket():
    for url in (WS, WSS):
        for pattern in ('*', 'http://foo.com', 'https://foo.com', 'foo.com'):
            for block in (False, True):
                add('websocket', [
                    wire.setup(block),
                    wire.settings(wire.COOKIES, [wire.rule(pattern, '*', wire.BLOCK, wire.PREF)]),
                    wire.request(url, '', FOO_SECURE),
                    wire.request(url, 'https://foo.com', 'https://foo.com'),
                ])


def session_only_request():
    for url, scheme in ((FOO, wire.NON_SECURE), (FOO_SECURE, wire.SECURE), (FOO_SECURE, wire.NON_SECURE),
                        (FOO, wire.UNSET), (LOOPBACK, wire.NON_SECURE)):
        for rules in ([wire.rule('*', '*', wire.SESSION_ONLY)],
                      [wire.rule('foo.com', '*', wire.SESSION_ONLY)],
                      [wire.rule('https://foo.com', '*', wire.SESSION_ONLY), wire.rule('*', '*', wire.ALLOW)]):
            add('session_request', [
                wire.setup(),
                wire.settings(wire.COOKIES, rules),
                wire.request(url, '', '', scheme),
                wire.domain('foo.com', scheme),
            ])


def families():
    defaults()
    patterns()
    precedence()
    third_party()
    allowlists()
    secure_origin_exceptions()
    session_only()
    expiry()
    grants()
    grant_settings()
    sandbox()
    legacy()
    ports()
    invalid_patterns()
    websocket()
    session_only_request()


families()


def generate(lane):
    for index, (name, ops) in enumerate(CASES):
        wanted = 'holdout' if index % 3 == 2 else 'seen'
        if wanted == lane:
            yield f'{name}-{index}', wire.record(ops)
