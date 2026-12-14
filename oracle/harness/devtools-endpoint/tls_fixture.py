"""The test CA and leaf that let both browsers reach a `*.example.io` origin over verified TLS."""

from pathlib import Path
import ssl

DIRECTORY = Path(__file__).parent
# The frozen browser accepts the leaf by the SHA-256 of its public key; the candidate is given the CA.
TRUST_SWITCH = '--ignore-certificate-errors-spki-list=geeF/c03lwKaJoM6I41Vmhphmtx7YWKQFNEAvG6wr7c='


def server_context(*protocols: str) -> ssl.SSLContext:
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(DIRECTORY / 'tls-fixture-leaf.pem', DIRECTORY / 'tls-fixture-leaf.key')
    if protocols:
        context.set_alpn_protocols(list(protocols))
    return context
