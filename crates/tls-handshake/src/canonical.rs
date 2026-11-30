const GREASE: u16 = 0xfaca;
const EXTENSION_SIGNATURE_ALGORITHMS: u16 = 0x000d;
const EXTENSION_SUPPORTED_GROUPS: u16 = 0x000a;
const EXTENSION_SUPPORTED_VERSIONS: u16 = 0x002b;
const EXTENSION_KEY_SHARE: u16 = 0x0033;
const EXTENSION_ECH: u16 = 0xfe0d;

fn is_grease(value: u16) -> bool {
    let low = value & 0xff;
    value >> 8 == low && low & 0x0f == 0x0a
}

fn normalized(value: u16) -> u16 {
    if is_grease(value) { GREASE } else { value }
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*data.get(at)?, *data.get(at + 1)?]))
}

fn normalize_body(kind: u16, body: &[u8]) -> Vec<u8> {
    if is_grease(kind) {
        return vec![0; body.len()];
    }
    match kind {
        EXTENSION_ECH => vec![0],
        EXTENSION_KEY_SHARE => {
            let Some(prefix) = body.get(..2) else {
                return body.to_vec();
            };
            let mut out = prefix.to_vec();
            let mut at = 2;
            while let (Some(group), Some(size)) = (u16_at(body, at), u16_at(body, at + 2)) {
                let size = usize::from(size);
                if at + 4 + size > body.len() {
                    break;
                }
                out.extend_from_slice(&normalized(group).to_be_bytes());
                out.extend_from_slice(&body[at + 2..at + 4]);
                out.resize(out.len() + size, 0);
                at += 4 + size;
            }
            out
        }
        EXTENSION_SIGNATURE_ALGORITHMS | EXTENSION_SUPPORTED_GROUPS | EXTENSION_SUPPORTED_VERSIONS => {
            let start = if kind == EXTENSION_SUPPORTED_VERSIONS { 1 } else { 2 };
            let mut out = body.to_vec();
            if let Some(value) = u16_at(body, start) {
                out[start..start + 2].copy_from_slice(&normalized(value).to_be_bytes());
            }
            out
        }
        _ => body.to_vec(),
    }
}

pub fn canonicalize(message: &[u8]) -> Option<Vec<u8>> {
    let (&kind, header) = message.split_first()?;
    let size = usize::from(*header.first()?) << 16 | usize::from(*header.get(1)?) << 8 | usize::from(*header.get(2)?);
    if kind != 1 || size + 4 != message.len() {
        return None;
    }
    let body = &message[4..];
    let mut at = 34;
    at += 1 + usize::from(*body.get(at)?);
    let suites_size = usize::from(u16_at(body, at)?);
    at += 2;
    if suites_size % 2 != 0 || at + suites_size > body.len() {
        return None;
    }
    let suites: Vec<u16> = body[at..at + suites_size].chunks(2).map(|pair| normalized(u16::from_be_bytes([pair[0], pair[1]]))).collect();
    at += suites_size;
    let methods_size = usize::from(*body.get(at)?);
    let methods = body.get(at + 1..at + 1 + methods_size)?;
    at += 1 + methods_size;
    let extensions_size = usize::from(u16_at(body, at)?);
    at += 2;
    if at + extensions_size != body.len() {
        return None;
    }
    let mut extensions = Vec::new();
    while at + 4 <= body.len() {
        let kind = normalized(u16_at(body, at)?);
        let size = usize::from(u16_at(body, at + 2)?);
        let value = body.get(at + 4..at + 4 + size)?;
        extensions.push((kind, normalize_body(kind, value)));
        at += 4 + size;
    }
    if at != body.len() {
        return None;
    }
    extensions.sort();
    let mut out = vec![1];
    out.extend_from_slice(&(suites.len() as u16).to_be_bytes());
    for suite in suites {
        out.extend_from_slice(&suite.to_be_bytes());
    }
    out.push(methods.len() as u8);
    out.extend_from_slice(methods);
    out.extend_from_slice(&(extensions.len() as u16).to_be_bytes());
    for (kind, value) in extensions {
        out.extend_from_slice(&kind.to_be_bytes());
        out.extend_from_slice(&(value.len() as u16).to_be_bytes());
        out.extend_from_slice(&value);
    }
    Some(out)
}
