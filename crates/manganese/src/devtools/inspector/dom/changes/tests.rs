use super::*;
use web_protocol::{decode_changes, decode_snapshot, encode_changes, encode_snapshot};

fn key(raw: u32) -> NonZeroU32 { NonZeroU32::new(raw).unwrap() }

fn document() -> Document {
    let element = |name: &str| NodeKind::Element { tag: name.into(), attributes: vec![] };
    let nodes = [
        (1, 0, NodeKind::Document),
        (6, 0, NodeKind::Doctype),
        (7, 0, element("html")),
        (2, 2, element("p")),
        (4, 3, NodeKind::Text("hello".into())),
        (5, 3, element("em")),
        (8, 2, element("div")),
        (11, 6, NodeKind::Comment("test".into())),
    ].map(|(raw, parent, kind)| Node { key: key(raw), parent, kind });
    let bytes = encode_snapshot(&nodes).unwrap();
    Document::new(decode_snapshot(&bytes).unwrap(), (1..=8).collect())
}

fn replay(document: &mut Document, edits: Vec<Change>) -> Result<Events> {
    let bytes = encode_changes(&Changes::Batch(edits)).unwrap();
    let Changes::Batch(batch) = decode_changes(&bytes).unwrap() else { panic!() };
    document.apply(batch, &mut [], "frame", "about:blank")
}

fn moved(node: u32, parent: u32, before: Option<u32>) -> Change {
    Change::Move { node: key(node), parent: key(parent), before: before.map(key) }
}

#[test]
fn well_formed_changes_still_require_membership_kind_and_ancestry() {
    for edit in [
        Change::CharacterData { node: key(3), data: "unknown".into() },
        Change::CharacterData { node: key(8), data: "not text".into() },
        Change::Attribute { node: key(4), name: "id".into(), value: Some("text".into()) },
        Change::Attribute { node: key(2), name: "missing".into(), value: None },
        moved(3, 8, None),
        moved(4, 3, None),
        moved(4, 5, Some(3)),
        moved(2, 5, None),
        moved(6, 8, None),
        moved(2, 4, None),
        moved(4, 11, None),
        moved(4, 1, None),
        moved(5, 8, Some(4)),
    ] {
        let result = replay(&mut document(), vec![edit.clone()]);
        assert!(matches!(result, Err(Error::Page(e)) if e.kind() == io::ErrorKind::InvalidData), "{edit:?}");
    }
}

#[test]
fn malformed_baselines_and_late_invalid_edits_reject_the_whole_batch() {
    let edits = vec![Change::CharacterData { node: key(4), data: "edited".into() }];
    for invalid_key in [key(5), key(MAX_NODES as u32 + 1)] {
        let mut doc = document();
        doc.nodes[4].key = invalid_key;
        assert!(matches!(replay(&mut doc, edits.clone()), Err(Error::Page(e)) if e.kind() == io::ErrorKind::InvalidData));
    }
    let mut batch = edits;
    batch.push(moved(4, 5, Some(11)));
    let result = replay(&mut document(), batch);
    assert!(matches!(result, Err(Error::Page(e)) if e.kind() == io::ErrorKind::InvalidData));
}

#[test]
fn later_moves_use_the_current_parent_and_preserve_backend_identity() {
    let mut doc = document();
    let result = replay(&mut doc, vec![moved(5, 8, Some(11)), moved(4, 8, Some(5))]);
    assert!(result.is_ok());
    assert_eq!(doc.children[6], [4, 5, 7]);
    assert!(doc.children[3].is_empty());
    assert_eq!(doc.nodes[4].parent, 6);
    assert_eq!(doc.nodes[5].key, key(5));
    assert_eq!(doc.backend[5], 6);

    let cycle = replay(&mut doc, vec![moved(8, 5, None)]);
    assert!(matches!(cycle, Err(Error::Page(e)) if e.kind() == io::ErrorKind::InvalidData));
    let stale = replay(&mut doc, vec![moved(4, 2, Some(5))]);
    assert!(matches!(stale, Err(Error::Page(e)) if e.kind() == io::ErrorKind::InvalidData));
}

#[test]
fn repeated_batches_cannot_grow_the_baseline_past_the_snapshot_limit() {
    let mut doc = document();
    let mut batch = |index: usize| {
        let change = Change::Attribute {
            node: key(5), name: format!("data-{index}"), value: Some("x".repeat(web_protocol::MAX_CHANGE_BYTES - 8)),
        };
        replay(&mut doc, vec![change])
    };
    for i in 0..7 { assert!(batch(i).is_ok()); }
    assert!(matches!(batch(7), Err(Error::Unavailable(_))));
}
