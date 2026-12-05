import argparse
import base64
import socket
import ssl
import tempfile
import threading
from pathlib import Path

RESPONSE_HEAD = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nConnection: close\r\nContent-Length: "
VERSIONS = {"1.2": ssl.TLSVersion.TLSv1_2, "1.3": ssl.TLSVersion.TLSv1_3}


def require_rustls() -> None:
    if not ssl.OPENSSL_VERSION.startswith("Rustls "):
        raise RuntimeError(f"the owned Rustls Python is required, got {ssl.OPENSSL_VERSION}")


def pem(der: bytes, label: str) -> str:
    body = base64.b64encode(der).decode("ascii")
    lines = "\n".join(body[start:start + 64] for start in range(0, len(body), 64))
    return f"-----BEGIN {label}-----\n{lines}\n-----END {label}-----\n"


def context(certificate: Path, key: Path, version: ssl.TLSVersion) -> ssl.SSLContext:
    result = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    result.minimum_version = version
    result.maximum_version = version
    result.set_alpn_protocols(["http/1.1"])
    with tempfile.TemporaryDirectory() as directory:
        staged = Path(directory)
        (staged / "chain.pem").write_text(pem(certificate.read_bytes(), "CERTIFICATE"))
        (staged / "key.pem").write_text(pem(key.read_bytes(), "PRIVATE KEY"))
        result.load_cert_chain(staged / "chain.pem", staged / "key.pem")
    return result


def serve(connection: socket.socket, tls: ssl.SSLContext) -> None:
    connection.settimeout(10)
    with connection:
        try:
            with tls.wrap_socket(connection, server_side=True) as peer:
                if not peer.recv(4096).startswith(b"GET "):
                    return
                body = f"{'Reused' if peer.session_reused else 'New'}, {peer.version()}\n".encode("ascii")
                peer.sendall(RESPONSE_HEAD + str(len(body)).encode("ascii") + b"\r\n\r\n" + body)
        except (ssl.SSLError, OSError):
            return


def main() -> None:
    parser = argparse.ArgumentParser(description="A Rustls TLS peer that reports whether each session was resumed.")
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--cert", type=Path, required=True)
    parser.add_argument("--key", type=Path, required=True)
    parser.add_argument("--tls-version", choices=sorted(VERSIONS), required=True)
    args = parser.parse_args()
    require_rustls()
    tls = context(args.cert, args.key, VERSIONS[args.tls_version])
    with socket.create_server((args.host, args.port)) as listener:
        while True:
            connection, _ = listener.accept()
            threading.Thread(target=serve, args=(connection, tls), daemon=True).start()


if __name__ == "__main__":
    main()
