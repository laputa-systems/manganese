//! The two ends of the live `CertificateVerify` comparison with the frozen browser.
//!
//! `serve ADDRESS LEAF.pem KEY.pem signed|corrupted` answers one TLS 1.3 connection with an ML-DSA
//! key. `forge ADDRESS LEAF.pem SCHEME tls12|tls13` answers one with arbitrary bytes labelled
//! SCHEME. Both report on stderr when they listen and any TLS alert from the client.
//! `connect ADDRESS HOST ROOT.pem...` runs `BrowserTls` and prints its net error code, followed by
//! the SHA-256 of each verified certificate.

#[path = "../tests/support/handshake_origin.rs"]
mod handshake_origin;

use std::future::Future;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use futures_io::{AsyncRead, AsyncWrite};
use handshake_origin::{CertificateVerify, ForgedSignature, OriginKey, OriginVersion, server_config};
use rustls::crypto::SignatureScheme;
use rustls::crypto::cipher::OutboundPlain;
use rustls::error::Error;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{Connection, ServerConfig, ServerSide, Tcp, VecInput};
use tls_client::{BrowserTls, CertificatePolicy, TrustEntry, TrustKind};

const RESPONSE: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 20\r\nConnection: close\r\n\r\n<!doctype html>ok!!!";

struct Blocking(TcpStream);

impl AsyncRead for Blocking {
    fn poll_read(mut self: Pin<&mut Self>, _: &mut Context<'_>, buffer: &mut [u8]) -> Poll<io::Result<usize>> {
        Poll::Ready(self.0.read(buffer))
    }
}

impl AsyncWrite for Blocking {
    fn poll_write(mut self: Pin<&mut Self>, _: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        Poll::Ready(self.0.write(bytes))
    }

    fn poll_flush(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(self.0.flush())
    }

    fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

fn run<F: Future>(future: F) -> F::Output {
    let mut context = Context::from_waker(Waker::noop());
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
    }
}

fn certificate(path: &str) -> CertificateDer<'static> {
    CertificateDer::from_pem_file(path).expect("a PEM certificate")
}

fn serve(address: &str, config: Arc<ServerConfig>) -> io::Result<()> {
    let mut connection: Connection<ServerSide, Tcp> = Connection::new(config).expect("an origin connection");
    let listener = TcpListener::bind(address)?;
    eprintln!("listening");
    let (mut stream, _) = listener.accept()?;
    let (mut input, mut output, mut plaintext) = (VecInput::default(), Vec::new(), Vec::new());
    let mut buffer = [0u8; 4096];
    loop {
        let count = stream.read(&mut buffer)?;
        if count == 0 {
            return Ok(());
        }
        let mut bytes = &buffer[..count];
        while !bytes.is_empty() {
            input.read(&mut bytes)?;
        }
        let processed = connection.read_tls(&mut input, &mut output).handle_all(&mut plaintext).map(|_| ());
        let answered = plaintext.windows(4).any(|window| window == b"\r\n\r\n");
        if answered {
            connection.write(OutboundPlain::from(RESPONSE), &mut output).map_err(io::Error::other)?;
            connection.send_close_notify(&mut output).map_err(io::Error::other)?;
        }
        stream.write_all(&output)?;
        output.clear();
        if let Err(Error::AlertReceived(alert)) = &processed {
            eprintln!("alert {alert:?}");
        }
        if answered || processed.is_err() {
            return Ok(());
        }
    }
}

fn connect(address: &str, host: &str, roots: &[String]) -> io::Result<()> {
    let trust = roots
        .iter()
        .map(|root| TrustEntry { kind: TrustKind::AnchorWithEnforcedConstraints, der: certificate(root).to_vec(), dns_names: Vec::new(), cidrs: Vec::new() })
        .collect();
    let browser = BrowserTls::new(CertificatePolicy::new(trust));
    match run(browser.connect(Blocking(TcpStream::connect(address)?), host, &[])) {
        Ok(stream) => {
            let chain = stream.verified_chain().expect("a verified chain");
            let hashes: Vec<String> = chain.iter().map(|der| cert_verify::sha256(der).iter().map(|byte| format!("{byte:02x}")).collect()).collect();
            println!("0 {}", hashes.join(" "));
        }
        Err(failure) => println!("{}", failure.net_error().expect("a TLS net error")),
    }
    Ok(())
}

fn ml_dsa_origin(leaf: &str, key: &str, certificate_verify: CertificateVerify) -> Arc<ServerConfig> {
    let key = PrivateKeyDer::from_pem_file(key).expect("a PEM key");
    server_config(certificate(leaf), OriginKey::from_pkcs8(key.secret_der(), certificate_verify), OriginVersion::Tls13)
}

fn forging_origin(leaf: &str, scheme: &str, version: OriginVersion) -> Arc<ServerConfig> {
    let scheme = u16::from_str_radix(scheme.trim_start_matches("0x"), 16).expect("a hexadecimal signature scheme");
    server_config(certificate(leaf), ForgedSignature(SignatureScheme::from(scheme)), version)
}

fn main() -> io::Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match arguments.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["serve", address, leaf, key, "signed"] => serve(address, ml_dsa_origin(leaf, key, CertificateVerify::Signed)),
        ["serve", address, leaf, key, "corrupted"] => serve(address, ml_dsa_origin(leaf, key, CertificateVerify::Corrupted)),
        ["forge", address, leaf, scheme, "tls12"] => serve(address, forging_origin(leaf, scheme, OriginVersion::Tls12)),
        ["forge", address, leaf, scheme, "tls13"] => serve(address, forging_origin(leaf, scheme, OriginVersion::Tls13)),
        ["connect", address, host, ..] => connect(address, host, &arguments[3..]),
        _ => Err(io::Error::other(
            "usage: handshake_peer serve ADDRESS LEAF KEY signed|corrupted | forge ADDRESS LEAF SCHEME tls12|tls13 | connect ADDRESS HOST ROOT...",
        )),
    }
}
