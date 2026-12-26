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
fn default_roman_face_matches_hydrogen_at_the_normal_line_baseline() {
    let expected = [
        [255, 255, 202, 64, 14, 45, 105, 232, 255],
        [255, 208, 8, 96, 174, 153, 50, 47, 243],
        [255, 79, 81, 255, 255, 255, 239, 14, 130],
        [255, 10, 145, 255, 255, 255, 255, 70, 74],
        [232, 0, 162, 255, 255, 255, 255, 89, 61],
        [248, 0, 140, 255, 255, 255, 255, 64, 89],
        [255, 65, 68, 255, 255, 255, 234, 2, 138],
        [255, 179, 0, 133, 191, 191, 70, 45, 247],
        [255, 255, 177, 41, 0, 31, 93, 240, 255],
    ];
    let output = run("--screenshot", b"<!DOCTYPE html><div>o</div>\n");
    assert!(output.status.success(), "{output:?}");
    let mut png = Decoder::new(4 << 20);
    png.push(&output.stdout).unwrap();
    png.finish();
    assert!(matches!(png.next_event().unwrap(), Event::Header(_)));
    for y in 0..600usize {
        let Event::Row { data, .. } = png.next_event().unwrap() else { panic!("missing row {y}") };
        assert_eq!(data.len(), 800 * 4);
        for (x, pixel) in data.chunks_exact(4).enumerate() {
            let level = if (16..25).contains(&y) && (8..17).contains(&x) {
                expected[y - 16][x - 8]
            } else { 255 };
            assert_eq!(pixel, [level, level, level, 255], "at {x},{y}");
        }
    }
    let non_roman = run("--screenshot", "<div>日</div>".as_bytes());
    assert_eq!(non_roman.status.code(), Some(3));
    assert!(non_roman.stdout.is_empty());
}

#[test]
fn inline_scripts_mutate_the_tree_in_parser_order() {
    let source = concat!(
        "<body><div id=before></div><script>",
        "let first = document.getElementById('before');",
        "if (!document.getElementById('after')) queueMicrotask(() => first.className = 'painted')",
        "</script><div id=after></div><script>",
        "if (first.className === 'painted') document.body.id = 'done'",
        "</script>"
    );
    let output = run("--dump-dom", source.as_bytes());
    assert!(output.status.success(), "{output:?}");
    let dom = String::from_utf8(output.stdout).unwrap();
    assert!(dom.contains(r#"<body id="done"><div id="before" class="painted"></div>"#), "{dom}");
}

#[test]
fn parser_resources_round_trip_in_order_through_the_browser() {
    let source = concat!(
        "<link rel=stylesheet href='data:text/css,%23ready%7Bheight:3px;background:lime%7D'>",
        "<body><div></div>",
        "<script src=\"data:text/javascript,let%20target=document.body.firstElementChild\"></script>",
        "<script>target.id='ready'</script>",
        "<script src='data:application/javascript;base64,dGFyZ2V0LmNsYXNzTmFtZT0nb2sn'></script>"
    );
    let output = run("--dump-dom", source.as_bytes());
    assert!(output.status.success(), "{output:?}");
    let dom = String::from_utf8(output.stdout).unwrap();
    assert!(dom.contains(r#"<div id="ready" class="ok"></div>"#), "{dom}");
    let output = run("--screenshot", source.as_bytes());
    assert!(output.status.success(), "{output:?}");
    let reference = run("--screenshot", b"<div style='height:3px;background:lime'></div>");
    assert!(reference.status.success(), "{reference:?}");
    assert!(output.stdout == reference.stdout, "external sheet or scripts did not affect rendering");
}

#[test]
fn overflowing_documents_produce_only_the_visible_800_by_600_frame() {
    for (html, thumb) in [
        ("<!doctype html><div style='height:610px'></div>", true),
        ("<!doctype html><div style='height:900000px'></div><div style='background:red;height:20px'></div>", false),
    ] {
        let output = run("--screenshot", html.as_bytes());
        assert!(output.status.success(), "{html} {:?}", output.status);
        let mut png = Decoder::new(4 << 20);
        png.push(&output.stdout).unwrap();
        png.finish();
        let Event::Header(info) = png.next_event().unwrap() else { panic!("missing PNG header") };
        assert_eq!((info.width, info.height), (800, 600));
        for y in 0..600 {
            let Event::Row { data, .. } = png.next_event().unwrap() else { panic!("missing row {y}") };
            assert!(data[..785 * 4].iter().all(|byte| *byte == 255), "{html} at row {y}");
            if y == 300 {
                let level = if thumb { 139 } else { 252 };
                assert_eq!(&data[792 * 4..793 * 4], [level, level, level, 255]);
            }
        }
        assert!(matches!(png.next_event().unwrap(), Event::FrameEnd));
        assert!(matches!(png.next_event().unwrap(), Event::Complete));
    }
}

#[test]
fn failed_pages_produce_no_partial_answer() {
    for html in [
        "<!doctype html><script src=missing.js></script>",
        "<!doctype html><script type=module>42</script>",
        "<script src='data:text/css,let%20a=42'></script>",
        "<link rel=stylesheet href='data:text/javascript,body%7B%7D'>",
        "<script src='file:///tmp/a.js'></script>",
        "<!doctype html><link rel=stylesheet href='/assets/main.css'>",
        "<!doctype html><div style='height:610px'></div><div style='position:fixed'></div>",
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

#[test]
fn a_one_shot_dump_does_not_claim_a_pending_request_completed() {
    let output = run("--dump-dom", b"<script>let x=new XMLHttpRequest();x.open('GET','/never');x.send()</script>");
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert!(output.stdout.is_empty());
}
