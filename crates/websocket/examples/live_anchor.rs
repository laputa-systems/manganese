use std::error::Error;
use std::sync::Arc;

use futures_lite::future::block_on;
use h12tiny_core::runtime::AsyncIoTimer;
use socks_egress::{SocksConnector, TcpRelay};
use tls_client::{BrowserTls, CertificatePolicy, TrustEntry, TrustKind};
use websocket::{Message, OpenRequest, open};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 6 {
        return Err("expected scheme, origin, user agent, language and root certificate".into());
    }
    let root = std::fs::read(&args[5])?;
    let tls = BrowserTls::new(CertificatePolicy::new(vec![TrustEntry {
        kind: TrustKind::Anchor, der: root, dns_names: Vec::new(), cidrs: Vec::new(),
    }]));
    let relay = SocksConnector::new("127.0.0.1:1080".parse()?, TcpRelay, Arc::new(AsyncIoTimer));
    let url = format!("{}://verified.https.test/ws", args[1]);
    let request = OpenRequest::new(url, &args[2], &args[3]).accept_language(&args[4]).subprotocol("chat");
    block_on(async {
        let (mut channel, negotiated) = open(&relay, &tls, &request).await?;
        println!("protocol {}", negotiated.subprotocol().ok_or("no selected protocol")?);
        println!("extensions {}", negotiated.extensions());
        channel.send_text("hello").await?;
        channel.send_binary(&[1, 2, 3]).await?;
        match channel.receive().await? {
            Message::Text(text) => println!("text {text}"),
            other => return Err(format!("expected text message, got {other:?}").into()),
        }
        match channel.receive().await? {
            Message::Binary(bytes) => println!("binary {}", bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>()),
            other => return Err(format!("expected binary message, got {other:?}").into()),
        }
        channel.close(3000, "bye").await?;
        match channel.receive().await? {
            Message::Close(bytes) => println!("close {}", bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>()),
            other => return Err(format!("expected close, got {other:?}").into()),
        }
        Ok::<(), Box<dyn Error>>(())
    })
}
