use std::{borrow::Cow, io};

const MAGIC: &[u8; 4] = b"MGT1";

fn invalid() -> io::Error { io::Error::new(io::ErrorKind::InvalidData, "invalid trust bootstrap") }

pub(super) fn encode(anchor: &[u8], managed: &[Vec<u8>]) -> io::Result<Vec<u8>> {
    let count = u32::try_from(managed.len().checked_add(1).ok_or_else(invalid)?).map_err(|_| invalid())?;
    let mut size = 8usize;
    for der in std::iter::once(anchor).chain(managed.iter().map(Vec::as_slice)) {
        if der.is_empty() { return Err(invalid()); }
        size = size.checked_add(4).and_then(|n| n.checked_add(der.len())).filter(|&n| n <= services::MAX_FRAME_SIZE).ok_or_else(invalid)?;
    }
    let mut out = Vec::with_capacity(size);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&count.to_be_bytes());
    for der in std::iter::once(anchor).chain(managed.iter().map(Vec::as_slice)) {
        out.extend_from_slice(&u32::try_from(der.len()).map_err(|_| invalid())?.to_be_bytes());
        out.extend_from_slice(der);
    }
    Ok(out)
}

pub(super) fn decode(bytes: Cow<'_, [u8]>) -> io::Result<(Vec<u8>, Vec<Vec<u8>>)> {
    if !bytes.starts_with(MAGIC) { return Ok((bytes.into_owned(), Vec::new())); }
    let mut rest = &bytes[MAGIC.len()..];
    let count = word(&mut rest)? as usize;
    if count == 0 || count > rest.len() / 5 { return Err(invalid()); }
    let mut anchors = Vec::with_capacity(count);
    for _ in 0..count {
        let size = word(&mut rest)? as usize;
        if size == 0 || size > rest.len() { return Err(invalid()); }
        anchors.push(rest[..size].to_vec());
        rest = &rest[size..];
    }
    if !rest.is_empty() { return Err(invalid()); }
    let anchor = anchors.remove(0);
    Ok((anchor, anchors))
}

fn word(bytes: &mut &[u8]) -> io::Result<u32> {
    let (prefix, rest) = bytes.split_at_checked(4).ok_or_else(invalid)?;
    *bytes = rest;
    Ok(u32::from_be_bytes(prefix.try_into().expect("four bytes checked")))
}

#[cfg(test)]
mod tests {
    use super::{decode, encode};
    use std::borrow::Cow;

    #[test]
    fn bundle_preserves_positional_and_managed_anchors_and_rejects_truncation() {
        let anchor = b"positional";
        let managed = vec![b"first".to_vec(), b"second".to_vec()];
        let bytes = encode(anchor, &managed).unwrap();
        assert_eq!(decode(Cow::Borrowed(&bytes)).unwrap(), (anchor.to_vec(), managed));
        assert_eq!(decode(Cow::Borrowed(anchor)).unwrap(), (anchor.to_vec(), Vec::new()));
        for end in 4..bytes.len() { assert!(decode(Cow::Borrowed(&bytes[..end])).is_err()); }
        assert!(encode(anchor, &[Vec::new()]).is_err());
    }
}
