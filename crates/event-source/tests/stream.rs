use event_source::{Event, EventSource, RecordTooLarge};

fn push(source: &mut EventSource, bytes: &[u8]) -> Vec<Event> {
    source.push(bytes).collect::<Result<_, _>>().unwrap()
}

#[test]
fn boundaries_utf8_dispatch_and_persistent_id() {
    let mut source = EventSource::default();
    let bytes = b"\xef\xbb\xbfid: keep\r\ndata: alpha\rdata:\ndata: \xce\xb2\nevent: custom\n\nid: bad\0id\nevent: odd\ndata: tail\n\nid:uncommitted\ndata:unfinished";
    let mut events = Vec::new();
    for byte in bytes { events.extend(push(&mut source, &[*byte])); }
    assert_eq!(events, [
        Event { event_type: "custom".into(), data: "alpha\n\nβ".into(), last_event_id: "keep".into() },
        Event { event_type: "odd".into(), data: "tail".into(), last_event_id: "keep".into() },
    ]);
    source.end_response();
    assert_eq!(source.last_event_id(), "keep");
    let events = push(&mut source, b"data: second\n\nid:\n\ndata: reset\n\n");
    assert_eq!(events[0].last_event_id, "keep");
    assert_eq!(events[1].last_event_id, "");
}

#[test]
fn retry_only_accepts_digits_and_empty_resets() {
    let mut source = EventSource::default();
    assert_eq!(source.retry_millis(), 3000);
    assert!(push(&mut source, b"retry: 0\nretry:18446744073709551616\nretry: -1\n").is_empty());
    assert_eq!(source.retry_millis(), 0);
    assert!(push(&mut source, b"retry:18446744073709551615\n").is_empty());
    assert_eq!(source.retry_millis(), u64::MAX);
    assert!(push(&mut source, b"retry:\n").is_empty());
    assert_eq!(source.retry_millis(), 3000);
}

#[test]
fn id_only_dispatch_and_eof_does_not_dispatch() {
    let mut source = EventSource::default();
    assert!(push(&mut source, b"id: committed\n\nid: pending\ndata: incomplete").is_empty());
    source.end_response();
    assert_eq!(source.last_event_id(), "committed");
    assert_eq!(push(&mut source, b"data\n\n"), [Event { event_type: "message".into(), data: "".into(), last_event_id: "committed".into() }]);
}

#[test]
fn every_split_preserves_framing_and_invalid_utf8_replacement() {
    let bytes = b"\xef\xbb\xbfdata: \xf0\x9f\n\ndata: \xff\r\n\r\nevent: name\ndata: value\n\n";
    let mut whole = EventSource::default();
    let expected = push(&mut whole, bytes);
    assert_eq!(expected.iter().map(|event| event.data.as_str()).collect::<Vec<_>>(), ["�", "�", "value"]);
    for split in 0..=bytes.len() {
        let mut source = EventSource::default();
        let mut events = push(&mut source, &bytes[..split]);
        events.extend(push(&mut source, &bytes[split..]));
        assert_eq!(events, expected, "split at {split}");
    }
}

#[test]
fn an_unfinished_record_is_limited_across_network_chunks() {
    let mut source = EventSource::default();
    let chunk = vec![b'a'; 1024 * 1024];
    assert!(push(&mut source, &chunk).is_empty());
    assert!(push(&mut source, &chunk).is_empty());
    assert_eq!(source.push(b"a\n\ndata: skipped\n\n").collect::<Vec<_>>(), [Err(RecordTooLarge)]);
    source.end_response();
    assert_eq!(push(&mut source, b"data: valid\n\n")[0].data, "valid");
}
