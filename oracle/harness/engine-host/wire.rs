use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use devtools_endpoint::request::{Parsed, Request};
use devtools_endpoint::websocket::{accept_key, handshake_response};
use fastwebsockets::{FragmentCollectorRead, Frame, OpCode, Role, WebSocketWrite, after_handshake_split};
use smol::io::{AsyncReadExt as _, AsyncWriteExt as _};
use smol::lock::Mutex;
use smol::net::TcpStream;

use crate::Result;

const HEADER_LIMIT: usize = 8192;
const MESSAGE_LIMIT: usize = 32 << 20;

pub struct Wire {
    reader: FragmentCollectorRead<TcpStream>,
    writer: Mutex<WebSocketWrite<TcpStream>>,
}

async fn headers(socket: &mut TcpStream) -> Result<Vec<u8>> {
    let mut head = Vec::new();
    while head.len() < HEADER_LIMIT {
        let mut byte = [0];
        socket.read_exact(&mut byte).await?;
        head.push(byte[0]);
        if head.ends_with(b"\r\n\r\n") {
            return Ok(head);
        }
    }
    Err("WebSocket header too large".into())
}

fn upgrade(head: &[u8], authority: &str, path: &str) -> Result<Vec<u8>> {
    let (state, request) = Request::parse(head);
    if state != (Parsed::Complete { consumed: head.len() })
        || request.path() != path.as_bytes() || request.method() != b"GET"
        || request.has_header("origin") || request.header("host") != authority.as_bytes()
        || !request.has_header_token("connection", "upgrade")
        || !request.has_header_token("upgrade", "websocket")
        || request.header("sec-websocket-version") != b"13"
    {
        return Err("unexpected CDP handshake".into());
    }
    let key = request.header("sec-websocket-key");
    if STANDARD.decode(key)?.len() != 16 {
        return Err("invalid WebSocket key".into());
    }
    Ok(handshake_response(&accept_key(key), None))
}

fn driver_address(url: &str) -> Result<(SocketAddrV4, &str)> {
    let (authority, id) = url.strip_prefix("ws://").and_then(|s| s.split_once("/session/"))
        .ok_or("missing WebDriver session")?;
    let addr: SocketAddrV4 = authority.parse()?;
    if *addr.ip() != Ipv4Addr::LOCALHOST || id.is_empty() || !id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
        return Err("unexpected WebDriver endpoint".into());
    }
    Ok((addr, id))
}

impl Wire {
    fn new(socket: TcpStream, role: Role) -> Result<Self> {
        socket.set_nodelay(true)?;
        let (mut read, write) = after_handshake_split(socket.clone(), socket, role);
        read.set_max_message_size(MESSAGE_LIMIT);
        let mut reader = FragmentCollectorRead::new(read);
        reader.set_max_message_size(MESSAGE_LIMIT);
        Ok(Self { reader, writer: Mutex::new(write) })
    }

    pub async fn driver(url: &str) -> Result<Self> {
        let (addr, id) = driver_address(url)?;
        let mut raw = [0; 16];
        getrandom::fill(&mut raw)?;
        let key = STANDARD.encode(raw);
        let mut socket = TcpStream::connect(addr).await?;
        let request = format!("GET /session/{id} HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n");
        socket.write_all(request.as_bytes()).await?;
        let head = String::from_utf8(headers(&mut socket).await?)?;
        let accepted = accept_key(key.as_bytes());
        if !head.starts_with("HTTP/1.1 101 ") || !head.lines().any(|line| {
            line.split_once(':').is_some_and(|(k, v)| k.eq_ignore_ascii_case("sec-websocket-accept") && v.trim() == accepted)
        }) {
            return Err("WebDriver refused the BiDi socket".into());
        }
        Self::new(socket, Role::Client)
    }

    pub async fn client(mut socket: TcpStream, path: &str) -> Result<Self> {
        let head = headers(&mut socket).await?;
        socket.write_all(&upgrade(&head, &socket.local_addr()?.to_string(), path)?).await?;
        Self::new(socket, Role::Server)
    }

    pub async fn read(&mut self) -> Result<Option<Vec<u8>>> {
        let writer = &self.writer;
        loop {
            let frame = self.reader.read_frame(&mut |frame| async move {
                writer.lock().await.write_frame(frame).await
            }).await?;
            match frame.opcode {
                OpCode::Close => return Ok(None),
                OpCode::Text => return Ok(Some(frame.payload.into())),
                OpCode::Ping | OpCode::Pong => continue,
                _ => return Err(io::Error::other("unexpected binary message").into()),
            }
        }
    }

    pub async fn send(&mut self, message: &serde_json::Value) -> Result<()> {
        let bytes = serde_json::to_vec(message)?;
        if bytes.len() > MESSAGE_LIMIT {
            return Err("oversized reply".into());
        }
        self.writer.get_mut().write_frame(Frame::text(bytes.into())).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driver_only_accepts_local_sessions() {
        assert!(driver_address("ws://127.0.0.1:3132/session/abcd-123").is_ok());
        for url in ["ws://127.0.0.1:42/session/", "ws://192.0.2.1:42/session/a",
                    "ws://127.0.0.1:42/session/a\r\nx:y", "ws://127.0.0.1:42/session/a/b"] {
            assert!(driver_address(url).is_err(), "{url}");
        }
    }

    #[test]
    fn only_the_private_client_can_upgrade() {
        let base = "GET /probe HTTP/1.1\r\nHost: 127.0.0.1:9031\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n";
        let from = |extra| upgrade(format!("{base}{extra}\r\n").as_bytes(), "127.0.0.1:9031", "/probe");
        assert!(from("").is_ok());
        assert!(from("Origin: http://localhost/\r\n").is_err());
        assert!(upgrade(format!("{base}\r\n").as_bytes(), "127.0.0.1:9031", "/other").is_err());
    }
}
