#![forbid(unsafe_code)]

//! WebGL2 slice 1 adapter: ESSL 3.00 shader subset, VAO layouts, and instanced draws
//! translated onto the qualified WebGL1 CPU backend.

use webgl::{Context, Primitive, Program, Texture};

pub const MAX_RECORD: usize = 4096;
const SIDE: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Ident,
    Number,
    Punct,
}

#[derive(Clone, Debug)]
struct Token {
    kind: Kind,
    text: String,
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn tokenize(source: &str) -> Option<Vec<Token>> {
    let bytes = source.as_bytes();
    if !source.is_ascii() {
        return None;
    }
    let mut tokens = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            let mut closed = false;
            while i + 1 < bytes.len() {
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return None;
            }
            continue;
        }
        if b == b'#' {
            return None;
        }
        if is_ident_start(b) {
            let start = i;
            i += 1;
            while i < bytes.len() && is_ident_continue(bytes[i]) {
                i += 1;
            }
            tokens.push(Token { kind: Kind::Ident, text: source[start..i].to_owned() });
            continue;
        }
        if b.is_ascii_digit() || (b == b'.' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            let start = i;
            if b == b'0' && matches!(bytes.get(i + 1), Some(b'x' | b'X')) {
                i += 2;
                while i < bytes.len() && bytes[i].is_ascii_hexdigit() {
                    i += 1;
                }
            } else {
                while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                    i += 1;
                }
                if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
                    let save = i;
                    i += 1;
                    if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
                        i += 1;
                    }
                    let digits = i;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    if i == digits {
                        i = save;
                    }
                }
            }
            tokens.push(Token { kind: Kind::Number, text: source[start..i].to_owned() });
            continue;
        }
        const OPS3: [&str; 2] = ["<<=", ">>="];
        const OPS2: [&str; 16] = [
            "<=", ">=", "==", "!=", "&&", "||", "^^", "++", "--", "+=", "-=", "*=", "/=", "%=", "<<", ">>",
        ];
        if let Some(op) = OPS3.iter().find(|op| bytes[i..].starts_with(op.as_bytes())) {
            tokens.push(Token { kind: Kind::Punct, text: (*op).to_owned() });
            i += 3;
            continue;
        }
        if let Some(op) = OPS2.iter().find(|op| bytes[i..].starts_with(op.as_bytes())) {
            tokens.push(Token { kind: Kind::Punct, text: (*op).to_owned() });
            i += 2;
            continue;
        }
        if b"+-*/%<>=!&|^~?:;,.()[]{}".contains(&b) {
            tokens.push(Token { kind: Kind::Punct, text: (b as char).to_string() });
            i += 1;
            continue;
        }
        return None;
    }
    Some(tokens)
}

struct Translated {
    source: String,
    layout: Vec<(u8, String)>,
    instance_id: bool,
}

fn translate(source: &str, vertex: bool) -> Option<Translated> {
    if !source.is_ascii() || source.len() > MAX_RECORD {
        return None;
    }
    let (first, rest) = match source.find('\n') {
        Some(end) => (&source[..end], &source[end + 1..]),
        None => (source, ""),
    };
    if first.trim_end_matches('\r').trim() != "#version 300 es" {
        return None;
    }
    for line in rest.lines() {
        if line.trim_start().starts_with('#') {
            return None;
        }
    }
    let tokens = tokenize(rest)?;
    let mut out: Vec<String> = Vec::new();
    let mut layout: Vec<(u8, String)> = Vec::new();
    let mut out_name: Option<String> = None;
    let mut used_instance = false;
    let mut pending_location: Option<u8> = None;
    let mut brace = 0i32;
    let mut paren = 0i32;
    let mut i = 0usize;
    while i < tokens.len() {
        let token = &tokens[i];
        let global = brace == 0 && paren == 0;
        if global && token.text == "layout" {
            if pending_location.is_some() {
                return None;
            }
            if tokens.get(i + 1).map(|t| t.text.as_str()) != Some("(")
                || tokens.get(i + 2).map(|t| t.text.as_str()) != Some("location")
                || tokens.get(i + 3).map(|t| t.text.as_str()) != Some("=")
                || tokens.get(i + 5).map(|t| t.text.as_str()) != Some(")")
            {
                return None;
            }
            let number = tokens.get(i + 4)?;
            if number.kind != Kind::Number {
                return None;
            }
            let value: u8 = number.text.parse().ok().filter(|&n: &u8| n < 16)?;
            pending_location = Some(value);
            i += 6;
            continue;
        }
        if global && token.text == "in" {
            if vertex {
                let location = pending_location.take()?;
                let mut j = i + 1;
                if tokens.get(j).is_some_and(|t| matches!(t.text.as_str(), "lowp" | "mediump" | "highp")) {
                    j += 1;
                }
                let ty = tokens.get(j)?;
                if !matches!(ty.text.as_str(), "float" | "vec2" | "vec3" | "vec4") {
                    return None;
                }
                let name = tokens.get(j + 1)?;
                if name.kind != Kind::Ident || tokens.get(j + 2).map(|t| t.text.as_str()) != Some(";") {
                    return None;
                }
                if layout.iter().any(|(loc, _)| *loc == location) {
                    return None;
                }
                layout.push((location, name.text.clone()));
                out.push("attribute".to_owned());
                i += 1;
                continue;
            }
            if pending_location.take().is_some() {
                return None;
            }
            out.push("varying".to_owned());
            i += 1;
            continue;
        }
        if global && token.text == "out" {
            if vertex {
                if pending_location.take().is_some() {
                    return None;
                }
                out.push("varying".to_owned());
                i += 1;
                continue;
            }
            if out_name.is_some() {
                return None;
            }
            if let Some(location) = pending_location.take()
                && location != 0
            {
                return None;
            }
            let mut j = i + 1;
            if tokens.get(j).is_some_and(|t| matches!(t.text.as_str(), "lowp" | "mediump" | "highp")) {
                j += 1;
            }
            if tokens.get(j).map(|t| t.text.as_str()) != Some("vec4") {
                return None;
            }
            let name = tokens.get(j + 1)?;
            if name.kind != Kind::Ident || tokens.get(j + 2).map(|t| t.text.as_str()) != Some(";") {
                return None;
            }
            out_name = Some(name.text.clone());
            i = j + 3;
            continue;
        }
        if global && matches!(token.text.as_str(), "attribute" | "varying") {
            return None;
        }
        if pending_location.is_some() {
            return None;
        }
        if token.kind == Kind::Ident && token.text == "gl_InstanceID" {
            if !vertex {
                return None;
            }
            used_instance = true;
            out.push("int".to_owned());
            out.push("(".to_owned());
            out.push("mn_instance_id".to_owned());
            out.push(")".to_owned());
            i += 1;
            continue;
        }
        if token.kind == Kind::Ident {
            if token.text == "mn_instance_id" {
                return None;
            }
            if !vertex && out_name.as_deref() == Some(token.text.as_str()) {
                out.push("gl_FragColor".to_owned());
                i += 1;
                continue;
            }
        }
        match token.text.as_str() {
            "{" => brace += 1,
            "}" => brace -= 1,
            "(" => paren += 1,
            ")" => paren -= 1,
            _ => {}
        }
        if brace < 0 || paren < 0 {
            return None;
        }
        out.push(token.text.clone());
        i += 1;
    }
    if brace != 0 || paren != 0 || pending_location.is_some() {
        return None;
    }
    if !vertex && out_name.is_none() {
        return None;
    }
    let mut translated = String::from("#version 100\n");
    if used_instance {
        translated.push_str("attribute float mn_instance_id ; ");
    }
    translated.push_str(&out.join(" "));
    Some(Translated { source: translated, layout, instance_id: used_instance })
}

#[derive(Clone, Copy, Debug)]
struct AttributeLayout {
    location: u8,
    size: u8,
    stride: u8,
    offset: u8,
    divisor: u8,
}

struct RenderRequest<'a> {
    read: [u8; 4],
    clear: [u8; 4],
    instances: usize,
    topology: Primitive,
    vertex_count: usize,
    attributes: Vec<AttributeLayout>,
    buffer: &'a [u8],
    uniform_spec: &'a str,
    vertex_source: &'a str,
    fragment_source: &'a str,
    indices: Vec<usize>,
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn u8(&mut self) -> Option<u8> {
        let value = *self.bytes.get(self.pos)?;
        self.pos += 1;
        Some(value)
    }

    fn u16(&mut self) -> Option<u16> {
        let bytes = self.bytes.get(self.pos..self.pos + 2)?;
        self.pos += 2;
        Some(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn slice(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(len)?;
        let bytes = self.bytes.get(self.pos..end)?;
        self.pos = end;
        Some(bytes)
    }

    fn ascii(&mut self, len: usize) -> Option<&'a str> {
        let bytes = self.slice(len)?;
        if !bytes.is_ascii() {
            return None;
        }
        std::str::from_utf8(bytes).ok()
    }

    fn done(&self) -> bool {
        self.pos == self.bytes.len()
    }
}

fn effective_stride(attr: &AttributeLayout) -> usize {
    if attr.stride == 0 {
        usize::from(attr.size) * 4
    } else {
        usize::from(attr.stride)
    }
}

fn parse(request: &[u8]) -> Option<RenderRequest<'_>> {
    let mut reader = Reader::new(request);
    if reader.u8()? != 1 {
        return None;
    }
    let read = [reader.u8()?, reader.u8()?, reader.u8()?, reader.u8()?];
    let clear = [reader.u8()?, reader.u8()?, reader.u8()?, reader.u8()?];
    let instances = usize::from(reader.u8()?);
    let topology = match reader.u8()? {
        0 => Primitive::Points,
        1 => Primitive::Lines,
        2 => Primitive::LineStrip,
        3 => Primitive::LineLoop,
        4 => Primitive::Triangles,
        5 => Primitive::TriangleStrip,
        6 => Primitive::TriangleFan,
        _ => return None,
    };
    let vertex_count = usize::from(reader.u8()?);
    let index_count = usize::from(reader.u8()?);
    let index_type = reader.u8()?;
    let attribute_count = usize::from(reader.u8()?);
    if attribute_count > 8 || index_type > 1 {
        return None;
    }
    if index_count == 0 && index_type != 0 {
        return None;
    }
    let [x, y, width, height] = read.map(usize::from);
    if width == 0 || height == 0 || x + width > SIDE || y + height > SIDE {
        return None;
    }
    let mut attributes = Vec::with_capacity(attribute_count);
    let mut seen_locations = 0u16;
    for _ in 0..attribute_count {
        let attr = AttributeLayout {
            location: reader.u8()?,
            size: reader.u8()?,
            stride: reader.u8()?,
            offset: reader.u8()?,
            divisor: reader.u8()?,
        };
        if attr.location >= 16
            || seen_locations & (1u16 << attr.location) != 0
            || !(1..=4).contains(&attr.size)
            || attr.divisor > 1
            || attr.offset % 4 != 0
            || attr.stride > 64
            || (attr.stride != 0 && (attr.stride < 4 || attr.stride % 4 != 0))
        {
            return None;
        }
        seen_locations |= 1 << attr.location;
        attributes.push(attr);
    }
    let buffer_len = usize::from(reader.u16()?);
    let buffer = reader.slice(buffer_len)?;
    let uniform_len = usize::from(reader.u16()?);
    let uniform_spec = reader.ascii(uniform_len)?;
    let vertex_len = usize::from(reader.u16()?);
    let vertex_source = reader.ascii(vertex_len)?;
    let fragment_len = usize::from(reader.u16()?);
    let fragment_source = reader.ascii(fragment_len)?;
    let mut indices = Vec::with_capacity(index_count);
    for _ in 0..index_count {
        let index = if index_type == 0 {
            usize::from(reader.u8()?)
        } else {
            usize::from(reader.u16()?)
        };
        if index >= vertex_count {
            return None;
        }
        indices.push(index);
    }
    if !reader.done() {
        return None;
    }
    if instances > 0 && (index_count > 0 || vertex_count > 0) {
        let max_index = indices.iter().copied().max();
        for attr in &attributes {
            let max_row = if attr.divisor == 1 {
                Some(instances - 1)
            } else if index_count > 0 {
                max_index
            } else if vertex_count > 0 {
                Some(vertex_count - 1)
            } else {
                None
            };
            if let Some(row) = max_row {
                let end = row
                    .checked_mul(effective_stride(attr))?
                    .checked_add(usize::from(attr.offset))?
                    .checked_add(usize::from(attr.size) * 4)?;
                if end > buffer.len() {
                    return None;
                }
            }
        }
    }
    Some(RenderRequest {
        read,
        clear,
        instances,
        topology,
        vertex_count,
        attributes,
        buffer,
        uniform_spec,
        vertex_source,
        fragment_source,
        indices,
    })
}

fn radix_bits_to_f64(digits: &str, radix: u32) -> f64 {
    let bits_per_digit = match radix { 2 => 1, 8 => 3, 16 => 4, _ => return f64::NAN };
    let mut bits = Vec::with_capacity(digits.len() * bits_per_digit);
    for c in digits.chars() {
        let digit = c.to_digit(radix).unwrap();
        for shift in (0..bits_per_digit).rev() {
            bits.push((digit >> shift) & 1 != 0);
        }
    }
    let Some(first) = bits.iter().position(|&bit| bit) else { return 0.0 };
    let bits = &bits[first..];
    if bits.len() <= 53 {
        let mut mantissa = 0u64;
        for &bit in bits {
            mantissa = (mantissa << 1) | u64::from(bit);
        }
        return mantissa as f64;
    }
    let mut top = 0u64;
    for &bit in &bits[..53] {
        top = (top << 1) | u64::from(bit);
    }
    let round_bit = bits[53];
    let sticky = bits[54..].iter().any(|&bit| bit);
    let mut exponent = (bits.len() - 1) as i64;
    if round_bit && (sticky || top & 1 == 1) {
        top += 1;
        if top == 1u64 << 53 {
            top >>= 1;
            exponent += 1;
        }
    }
    if exponent > 1023 {
        return f64::INFINITY;
    }
    let exponent_field = (exponent + 1023) as u64;
    let mantissa = top & ((1u64 << 52) - 1);
    f64::from_bits((exponent_field << 52) | mantissa)
}

fn js_number(text: &str) -> f64 {
    let s = text.trim_matches(|c: char| c.is_ascii_whitespace());
    if s.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [("0x", 16), ("0X", 16), ("0b", 2), ("0B", 2), ("0o", 8), ("0O", 8)] {
        if let Some(digits) = s.strip_prefix(prefix) {
            if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
                return f64::NAN;
            }
            return radix_bits_to_f64(digits, radix);
        }
    }
    match s {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        "NaN" | "+NaN" | "-NaN" => return f64::NAN,
        _ => {}
    }
    let bytes = s.as_bytes();
    let mut i = 0usize;
    if matches!(bytes.first(), Some(b'+' | b'-')) {
        i += 1;
    }
    let mut digits = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
        digits += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return f64::NAN;
    }
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        i += 1;
        if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
            i += 1;
        }
        let exponent = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == exponent {
            return f64::NAN;
        }
    }
    if i != bytes.len() {
        return f64::NAN;
    }
    s.parse::<f64>().unwrap_or(f64::NAN)
}

fn js_to_i32(value: f64) -> i32 {
    if !value.is_finite() || value == 0.0 {
        return 0;
    }
    let truncated = value.trunc();
    let mut modulo = truncated % 4_294_967_296.0;
    if modulo < 0.0 {
        modulo += 4_294_967_296.0;
    }
    (modulo as u64 as u32) as i32
}

fn float_arguments(rhs: &str, count: usize) -> Vec<f32> {
    let parts: Vec<&str> = rhs.split(',').collect();
    (0..count)
        .map(|i| parts.get(i).map_or(0.0, |text| js_number(text)) as f32)
        .collect()
}

fn int_arguments(rhs: &str, count: usize) -> Vec<i32> {
    let parts: Vec<&str> = rhs.split(',').collect();
    (0..count)
        .map(|i| parts.get(i).map_or(0, |text| js_to_i32(js_number(text))))
        .collect()
}

fn apply_uniforms(program: &mut Program, spec: &str) -> Option<()> {
    for entry in spec.split(';') {
        if entry.is_empty() {
            continue;
        }
        let (lhs, rhs) = entry.split_once('=')?;
        let (kind, name) = lhs.split_once(':')?;
        if !program.has_active_uniform(name) {
            continue;
        }
        match kind {
            "f1" | "f2" | "f3" | "f4" => {
                let count = match kind { "f1" => 1, "f2" => 2, "f3" => 3, _ => 4 };
                let values = float_arguments(rhs, count);
                program.uniform_f(name, &values)?;
            }
            "i1" | "i2" | "i3" | "i4" => {
                let count = match kind { "i1" => 1, "i2" => 2, "i3" => 3, _ => 4 };
                let values = int_arguments(rhs, count);
                program.uniform_i(name, &values)?;
            }
            "m2" => {
                let parts: Vec<&str> = rhs.split(',').collect();
                if parts.len() != 4 {
                    return None;
                }
                let values: Vec<f32> = parts.iter().map(|text| js_number(text) as f32).collect();
                program.uniform_matrix2(name, &values)?;
            }
            _ => {}
        }
    }
    Some(())
}

fn fetch_attribute(buffer: &[u8], attr: &AttributeLayout, row: usize) -> Option<[f32; 4]> {
    let stride = effective_stride(attr);
    let start = row.checked_mul(stride)?.checked_add(usize::from(attr.offset))?;
    let end = start.checked_add(usize::from(attr.size) * 4)?;
    let bytes = buffer.get(start..end)?;
    let mut values = [0f32, 0., 0., 1.];
    for (i, chunk) in bytes.chunks_exact(4).enumerate() {
        values[i] = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
    }
    Some(values)
}

fn draw_instance(
    context: &mut Context,
    request: &RenderRequest<'_>,
    sequence: &[usize],
    instance: usize,
    instance_location: Option<usize>,
) -> Option<()> {
    let mut rows: Vec<Vec<(usize, [f32; 4])>> = Vec::with_capacity(sequence.len());
    for &vertex in sequence {
        let mut entries = Vec::with_capacity(request.attributes.len() + 1);
        for attr in &request.attributes {
            let row = if attr.divisor == 1 { instance } else { vertex };
            entries.push((usize::from(attr.location), fetch_attribute(request.buffer, attr, row)?));
        }
        if let Some(location) = instance_location {
            entries.push((location, [instance as f32, 0., 0., 1.]));
        }
        rows.push(entries);
    }
    let vertices: Vec<Vec<(usize, &[f32])>> = rows
        .iter()
        .map(|row| row.iter().map(|(location, values)| (*location, &values[..])).collect())
        .collect();
    let inputs: Vec<&[(usize, &[f32])]> = vertices.iter().map(Vec::as_slice).collect();
    context.draw_primitives_by_location(request.topology, &inputs)?;
    Some(())
}

pub fn render(request: &[u8]) -> Option<Vec<u8>> {
    if request.len() > MAX_RECORD {
        return None;
    }
    let parsed = parse(request)?;
    let vertex = translate(parsed.vertex_source, true)?;
    let fragment = translate(parsed.fragment_source, false)?;
    let mut program = Program::link(&vertex.source, &fragment.source)?;
    let mut used_locations = 0u16;
    for (location, name) in &vertex.layout {
        program.bind_attrib_location(usize::from(*location), name)?;
        used_locations |= 1u16 << *location;
    }
    for attr in &parsed.attributes {
        used_locations |= 1u16 << attr.location;
    }
    let instance_location = if vertex.instance_id {
        let location = (0..16u8).find(|location| used_locations & (1u16 << location) == 0)?;
        program.bind_attrib_location(usize::from(location), "mn_instance_id")?;
        Some(usize::from(location))
    } else {
        None
    };
    apply_uniforms(&mut program, parsed.uniform_spec)?;
    let mut context = Context::new(Texture::rgba8(1, 1, &[0, 0, 0, 255])?);
    context.use_program(program);
    context.clear(parsed.clear);
    let sequence: Vec<usize> = if parsed.indices.is_empty() {
        (0..parsed.vertex_count).collect()
    } else {
        parsed.indices.clone()
    };
    for instance in 0..parsed.instances {
        draw_instance(&mut context, &parsed, &sequence, instance, instance_location)?;
    }
    let mut output = vec![1];
    output.extend(context.read_pixels(parsed.read)?);
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(vs: &str, fs: &str, attrs: &[(u8, u8, u8, u8, u8)], buffer: &[u8], instances: u8) -> Vec<u8> {
        let mut data = vec![1, 0, 0, 16, 16, 0, 0, 0, 0, instances, 4, 6, 0, 0, attrs.len() as u8];
        for &(location, size, stride, offset, divisor) in attrs {
            data.extend([location, size, stride, offset, divisor]);
        }
        data.extend((buffer.len() as u16).to_le_bytes());
        data.extend(buffer);
        data.extend(0u16.to_le_bytes());
        data.extend((vs.len() as u16).to_le_bytes());
        data.extend(vs.as_bytes());
        data.extend((fs.len() as u16).to_le_bytes());
        data.extend(fs.as_bytes());
        data
    }

    fn f32s(values: &[f32]) -> Vec<u8> {
        values.iter().flat_map(|value| value.to_le_bytes()).collect()
    }

    #[test]
    fn instanced_essl300_quad_offsets_by_instance_id() {
        let vs = "#version 300 es\nprecision highp float;\nlayout(location = 0) in vec2 a_pos;\nlayout(location = 1) in vec4 a_color;\nout vec4 v_color;\nvoid main() {\n  v_color = a_color;\n  gl_Position = vec4(a_pos.x * 0.25 + (float(gl_InstanceID) * 0.5 - 0.75), a_pos.y, 0.0, 1.0);\n}\n";
        let fs = "#version 300 es\nprecision highp float;\nin vec4 v_color;\nout vec4 colorOut;\nvoid main() { colorOut = vec4(v_color.rgb, 1.0); }\n";
        let values = [
            -1., -1., 1., 0., 0., 1.,
            1., -1., 1., 0., 0., 1.,
            -1., 1., 1., 0., 0., 1.,
            1., -1., 1., 0., 0., 1.,
            1., 1., 1., 0., 0., 1.,
            -1., 1., 1., 0., 0., 1.,
        ];
        let buffer = f32s(&values);
        let data = request(vs, fs, &[(0, 2, 24, 0, 0), (1, 4, 24, 8, 0)], &buffer, 4);
        let response = render(&data).expect("valid request");
        assert_eq!(&response[..5], &[1, 255, 0, 0, 255]);
        assert_eq!(&response[1 + 4 * (8 * 16 + 8)..1 + 4 * (8 * 16 + 8) + 4], &[255, 0, 0, 255]);
    }

    #[test]
    fn translation_rejects_missing_version_and_non_vec4_output() {
        assert!(parse(&request(
            "#version 100\nvoid main(){gl_Position=vec4(0.);}",
            "#version 300 es\nprecision highp float;\nout vec4 c;\nvoid main(){c=vec4(1.);}",
            &[], &[], 1,
        )).is_some());
        assert!(render(&request(
            "#version 100\nvoid main(){gl_Position=vec4(0.);}",
            "#version 300 es\nprecision highp float;\nout vec4 c;\nvoid main(){c=vec4(1.);}",
            &[], &[], 1,
        )).is_none());
        assert!(render(&request(
            "#version 300 es\nvoid main(){gl_Position=vec4(0.);}",
            "#version 300 es\nprecision highp float;\nout vec3 c;\nvoid main(){c=vec3(1.);}",
            &[], &[], 1,
        )).is_none());
    }
}
