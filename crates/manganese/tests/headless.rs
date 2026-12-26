use std::io::Write;
use std::num::NonZeroU64;
use std::process::{Command, Output, Stdio};

use img_png::{Decoder, Event};
use rustix::net::{AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType, recv, send, socketpair};
use web_protocol::{FromPage, ToPage};

const BINARY: &str = env!("CARGO_BIN_EXE_manganese");
const HTML: &str = "<!doctype html><style>body{margin:0} div{width:37px;height:12px;background:#659f42}</style><div></div>";

fn run(flag: &str, html: &[u8]) -> Output {
    let mut child = Command::new(BINARY)
        .args(["--headless", flag, "-"])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(html).unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn native_dom_and_all_pixels_cross_the_process_boundary() {
    let output = run("--dump-dom", HTML.as_bytes());
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap(),
        "<!DOCTYPE html><html><head><style>body{margin:0} div{width:37px;height:12px;background:#659f42}</style></head><body><div></div></body></html>");
    let output = run("--screenshot", HTML.as_bytes());
    assert!(output.status.success(), "{output:?}");
    let mut png = Decoder::new(4 << 20);
    png.push(&output.stdout).unwrap();
    png.finish();
    let Event::Header(info) = png.next_event().unwrap() else { panic!("missing PNG header") };
    assert_eq!((info.width, info.height), (800, 600));
    for y in 0..600 {
        let Event::Row { data, .. } = png.next_event().unwrap() else { panic!("missing PNG row {y}") };
        assert_eq!(data.len(), 800 * 4);
        for (x, pixel) in data.chunks_exact(4).enumerate() {
            let color = if x < 37 && y < 12 { [0x65, 0x9f, 0x42, 255] } else { [255; 4] };
            assert_eq!(pixel, color, "at {x},{y}");
        }
    }
    assert!(matches!(png.next_event().unwrap(), Event::FrameEnd));
    assert!(matches!(png.next_event().unwrap(), Event::Complete));
}

#[test]
fn failed_pages_produce_no_partial_answer() {
    for html in [
        "<!doctype html><script>42</script>",
        "<!doctype html><link rel=stylesheet href='/assets/main.css'>",
        "<!doctype html><div style='height:610px'></div>",
    ] {
        let output = run("--screenshot", html.as_bytes());
        assert_eq!(output.status.code(), Some(3), "{html}: {output:?}");
        assert!(output.stdout.is_empty());
    }
    let oversized = run("--dump-dom", &vec![b' '; web_protocol::MAX_HTML + 1]);
    assert_eq!(oversized.status.code(), Some(1));
    assert!(oversized.stdout.is_empty());
}

#[test]
fn invalid_page_sessions_die_without_affecting_other_pages() {
    let id = NonZeroU64::MIN;
    for packet in [
        ToPage::Render { id, width: 1, height: 1 }.encode().unwrap(),
        ToPage::Commit { id, path: "/".to_owned(), bytes: 0 }.encode().unwrap(),
        FromPage::Stopped { id }.encode().unwrap(),
        vec![1; web_protocol::MAX_PACKET + 1],
    ] {
        let (socket, remote) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
        let mut child = Command::new(BINARY).arg("--page")
            .stdin(Stdio::from(remote)).spawn().unwrap();
        assert_eq!(send(&socket, &packet, SendFlags::NOSIGNAL).unwrap(), packet.len());
        rustix::net::shutdown(&socket, rustix::net::Shutdown::Write).unwrap();
        let (len, _) = recv(&socket, &mut [0; 64], RecvFlags::empty()).unwrap();
        assert_eq!(len, 0);
        assert_eq!(child.wait().unwrap().code(), Some(1));
    }
    let healthy = run("--dump-dom", HTML.as_bytes());
    assert!(healthy.status.success(), "{healthy:?}");
}
