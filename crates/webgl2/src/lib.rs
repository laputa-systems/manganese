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
    line: usize,
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn tokenize(source: &str, start_line: usize) -> Option<Vec<Token>> {
    let bytes = source.as_bytes();
    if !source.is_ascii() {
        return None;
    }
    let mut tokens = Vec::new();
    let mut i = 0usize;
    let mut line = start_line;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            if b == b'\n' {
                line += 1;
            }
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
                if bytes[i] == b'\n' {
                    line += 1;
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
        let token_line = line;
        if is_ident_start(b) {
            let start = i;
            i += 1;
            while i < bytes.len() && is_ident_continue(bytes[i]) {
                i += 1;
            }
            tokens.push(Token { kind: Kind::Ident, text: source[start..i].to_owned(), line: token_line });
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
            tokens.push(Token { kind: Kind::Number, text: source[start..i].to_owned(), line: token_line });
            continue;
        }
        const OPS3: [&str; 2] = ["<<=", ">>="];
        const OPS2: [&str; 19] = [
            "<=", ">=", "==", "!=", "&&", "||", "^^", "++", "--", "+=", "-=", "*=", "/=", "%=", "&=", "^=", "|=", "<<", ">>",
        ];
        if let Some(op) = OPS3.iter().find(|op| bytes[i..].starts_with(op.as_bytes())) {
            tokens.push(Token { kind: Kind::Punct, text: (*op).to_owned(), line: token_line });
            i += 3;
            continue;
        }
        if let Some(op) = OPS2.iter().find(|op| bytes[i..].starts_with(op.as_bytes())) {
            tokens.push(Token { kind: Kind::Punct, text: (*op).to_owned(), line: token_line });
            i += 2;
            continue;
        }
        if b"+-*/%<>=!&|^~?:;,.()[]{}".contains(&b) {
            tokens.push(Token { kind: Kind::Punct, text: (b as char).to_string(), line: token_line });
            i += 1;
            continue;
        }
        return None;
    }
    Some(tokens)
}

fn is_essl3_keyword(word: &str) -> bool {
    matches!(
        word,
        "const" | "uniform" | "layout" | "centroid" | "flat" | "smooth"
        | "break" | "continue" | "do" | "for" | "while" | "switch" | "case" | "default"
        | "if" | "else" | "in" | "out" | "inout"
        | "float" | "int" | "void" | "bool" | "true" | "false"
        | "invariant" | "discard" | "return"
        | "mat2" | "mat3" | "mat4"
        | "mat2x2" | "mat2x3" | "mat2x4"
        | "mat3x2" | "mat3x3" | "mat3x4"
        | "mat4x2" | "mat4x3" | "mat4x4"
        | "vec2" | "vec3" | "vec4"
        | "ivec2" | "ivec3" | "ivec4"
        | "bvec2" | "bvec3" | "bvec4"
        | "uint" | "uvec2" | "uvec3" | "uvec4"
        | "lowp" | "mediump" | "highp" | "precision"
        | "sampler2D" | "sampler3D" | "samplerCube"
        | "sampler2DShadow" | "samplerCubeShadow"
        | "sampler2DArray" | "sampler2DArrayShadow"
        | "isampler2D" | "isampler3D" | "isamplerCube" | "isampler2DArray"
        | "usampler2D" | "usampler3D" | "usamplerCube" | "usampler2DArray"
        | "struct"
    )
}

fn is_essl3_reserved(word: &str) -> bool {
    matches!(
        word,
        "attribute" | "varying" | "coherent" | "volatile" | "restrict" | "readonly"
        | "writeonly" | "resource" | "atomic_uint" | "noperspective" | "patch" | "sample"
        | "subroutine" | "common" | "partition" | "active" | "asm" | "class" | "union"
        | "enum" | "typedef" | "template" | "this" | "goto" | "inline" | "noinline"
        | "public" | "static" | "extern" | "external" | "interface" | "long" | "short"
        | "double" | "half" | "fixed" | "unsigned" | "superp" | "input" | "output"
        | "hvec2" | "hvec3" | "hvec4" | "dvec2" | "dvec3" | "dvec4"
        | "fvec2" | "fvec3" | "fvec4" | "sampler3DRect" | "filter"
        | "image1D" | "image2D" | "image3D" | "imageCube"
        | "iimage1D" | "iimage2D" | "iimage3D" | "iimageCube"
        | "uimage1D" | "uimage2D" | "uimage3D" | "uimageCube"
        | "image1DArray" | "image2DArray" | "iimage1DArray" | "iimage2DArray"
        | "uimage1DArray" | "uimage2DArray"
        | "image1DShadow" | "image2DShadow" | "image1DArrayShadow" | "image2DArrayShadow"
        | "imageBuffer" | "iimageBuffer" | "uimageBuffer"
        | "sampler1D" | "sampler1DShadow" | "sampler1DArray" | "sampler1DArrayShadow"
        | "isampler1D" | "isampler1DArray" | "usampler1D" | "usampler1DArray"
        | "sampler2DRect" | "sampler2DRectShadow" | "isampler2DRect" | "usampler2DRect"
        | "samplerBuffer" | "isamplerBuffer" | "usamplerBuffer"
        | "sampler2DMS" | "isampler2DMS" | "usampler2DMS"
        | "sampler2DMSArray" | "isampler2DMSArray" | "usampler2DMSArray"
        | "sizeof" | "cast" | "namespace" | "using"
    )
}

fn is_supported_essl3_keyword(word: &str) -> bool {
    matches!(
        word,
        "const" | "uniform" | "break" | "continue" | "do" | "for" | "while"
        | "if" | "else" | "in" | "out" | "inout"
        | "float" | "int" | "void" | "bool" | "true" | "false"
        | "invariant" | "discard" | "return"
        | "mat2" | "mat3" | "mat4"
        | "mat2x2" | "mat3x3" | "mat4x4"
        | "vec2" | "vec3" | "vec4"
        | "ivec2" | "ivec3" | "ivec4"
        | "bvec2" | "bvec3" | "bvec4"
        | "lowp" | "mediump" | "highp" | "precision"
        | "sampler2D" | "samplerCube" | "struct"
    )
}

fn reserved_source_identifier(word: &str) -> bool {
    word.starts_with("gl_")
        || word.starts_with("webgl_")
        || word.starts_with("_webgl_")
        || word.contains("__")
}

fn builtin_constant(word: &str) -> Option<&'static str> {
    Some(match word {
        "gl_MaxVertexAttribs" => "16",
        "gl_MaxVertexUniformVectors" => "4096",
        "gl_MaxVertexOutputVectors" => "32",
        "gl_MaxVertexTextureImageUnits" => "32",
        "gl_MaxCombinedTextureImageUnits" => "64",
        "gl_MaxTextureImageUnits" => "32",
        "gl_MaxFragmentUniformVectors" => "4096",
        "gl_MaxFragmentInputVectors" => "32",
        "gl_MaxDrawBuffers" => "8",
        "gl_MinProgramTexelOffset" => "(-8)",
        "gl_MaxProgramTexelOffset" => "7",
        _ => return None,
    })
}

struct Translated {
    source: String,
    layout: Vec<(u8, String)>,
    instance_id: bool,
}

fn parse_version_number(token: &str) -> Option<u32> {
    if let Some(hex) = token.strip_prefix("0x").or_else(|| token.strip_prefix("0X")) {
        return u32::from_str_radix(hex, 16).ok();
    }
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    token.parse().ok()
}

fn valid_version_line(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut tokens: Vec<&str> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if matches!(b, b' ' | b'\t' | b'\r' | 0x0b | 0x0c) {
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            break;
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
                return false;
            }
            continue;
        }
        if b == b'#' {
            tokens.push("#");
            i += 1;
            continue;
        }
        if is_ident_start(b) {
            let start = i;
            i += 1;
            while i < bytes.len() && is_ident_continue(bytes[i]) {
                i += 1;
            }
            tokens.push(&line[start..i]);
            continue;
        }
        if b.is_ascii_digit() {
            let start = i;
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'.')
            {
                i += 1;
            }
            tokens.push(&line[start..i]);
            continue;
        }
        return false;
    }
    tokens.len() == 4
        && tokens[0] == "#"
        && tokens[1] == "version"
        && parse_version_number(tokens[2]) == Some(300)
        && tokens[3] == "es"
}

fn has_line_continuation(source: &str) -> bool {
    let bytes = source.as_bytes();
    bytes.windows(2).any(|pair| pair == b"\\\n")
        || bytes.windows(3).any(|triple| triple == b"\\\r\n")
}

fn translate(source: &str, vertex: bool) -> Option<Translated> {
    if !source.is_ascii() || source.len() > MAX_RECORD || has_line_continuation(source) {
        return None;
    }
    let (first, rest) = match source.find('\n') {
        Some(end) => (&source[..end], &source[end + 1..]),
        None => (source, ""),
    };
    if !valid_version_line(first) {
        return None;
    }
    let tokens = tokenize(rest, 2)?;
    let mut out: Vec<(usize, String)> = Vec::new();
    let mut layout: Vec<(u8, String)> = Vec::new();
    let mut out_name: Option<String> = None;
    let mut used_instance = false;
    let mut pending_location: Option<u8> = None;
    let mut default_float_precision = false;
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
        if token.kind == Kind::Ident
            && (is_essl3_reserved(&token.text)
                || (is_essl3_keyword(&token.text) && !is_supported_essl3_keyword(&token.text)))
        {
            return None;
        }
        if token.kind == Kind::Ident {
            if matches!(token.text.as_str(), "gl_FragColor" | "gl_FragData" | "gl_MaxVaryingVectors") {
                return None;
            }
            if matches!(
                token.text.as_str(),
                "texture2D" | "texture2DProj" | "texture2DLod" | "texture2DProjLod" | "textureCube" | "textureCubeLod"
            ) && tokens.get(i + 1).is_some_and(|t| t.text == "(")
            {
                return None;
            }
        }
        if global && token.text == "precision"
            && tokens.get(i + 1).is_some_and(|t| matches!(t.text.as_str(), "lowp" | "mediump" | "highp"))
            && tokens.get(i + 2).is_some_and(|t| t.text == "float")
            && tokens.get(i + 3).is_some_and(|t| t.text == ";")
        {
            default_float_precision = true;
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
                out.push((token.line, "attribute".to_owned()));
                i += 1;
                continue;
            }
            if pending_location.take().is_some() {
                return None;
            }
            out.push((token.line, "varying".to_owned()));
            i += 1;
            continue;
        }
        if global && token.text == "out" {
            if vertex {
                if pending_location.take().is_some() {
                    return None;
                }
                out.push((token.line, "varying".to_owned()));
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
            let explicit_precision = tokens.get(j).is_some_and(|t| matches!(t.text.as_str(), "lowp" | "mediump" | "highp"));
            if explicit_precision {
                j += 1;
            }
            if tokens.get(j).map(|t| t.text.as_str()) != Some("vec4") {
                return None;
            }
            let name = tokens.get(j + 1)?;
            if name.kind != Kind::Ident || tokens.get(j + 2).map(|t| t.text.as_str()) != Some(";") {
                return None;
            }
            if is_essl3_keyword(&name.text)
                || is_essl3_reserved(&name.text)
                || reserved_source_identifier(&name.text)
            {
                return None;
            }
            if !explicit_precision && !default_float_precision {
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
            out.push((token.line, "int".to_owned()));
            out.push((token.line, "(".to_owned()));
            out.push((token.line, "mn_instance_id".to_owned()));
            out.push((token.line, ")".to_owned()));
            i += 1;
            continue;
        }
        if token.kind == Kind::Ident {
            if token.text == "mn_instance_id" {
                return None;
            }
            if let Some(alias) = match token.text.as_str() {
                "mat2x2" => Some("mat2"),
                "mat3x3" => Some("mat3"),
                "mat4x4" => Some("mat4"),
                _ => None,
            } {
                out.push((token.line, alias.to_owned()));
                i += 1;
                continue;
            }
            if token.text == "__VERSION__" {
                out.push((token.line, "300".to_owned()));
                i += 1;
                continue;
            }
            if let Some(value) = builtin_constant(&token.text) {
                out.push((token.line, value.to_owned()));
                i += 1;
                continue;
            }
            if !vertex && out_name.as_deref() == Some(token.text.as_str()) {
                out.push((token.line, "gl_FragColor".to_owned()));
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
        out.push((token.line, token.text.clone()));
        i += 1;
    }
    if brace != 0 || paren != 0 || pending_location.is_some() {
        return None;
    }
    if !vertex && out_name.is_none() {
        return None;
    }
    let mut translated = String::from("#version 100\n");
    let mut line = 2usize;
    if used_instance {
        translated.push_str("attribute float mn_instance_id ;");
    }
    for (token_line, text) in out {
        while line < token_line {
            translated.push('\n');
            line += 1;
        }
        if !translated.ends_with('\n') {
            translated.push(' ');
        }
        translated.push_str(&text);
    }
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
    restart: Option<usize>,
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
        indices.push(index);
    }
    if !reader.done() {
        return None;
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
        restart: (index_count > 0).then_some(if index_type == 0 { 255 } else { 65535 }),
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

fn float_values(parts: &[&str]) -> Vec<f32> {
    parts.iter().map(|text| js_number(text) as f32).collect()
}

fn int_values(parts: &[&str]) -> Vec<i32> {
    parts.iter().map(|text| js_to_i32(js_number(text))).collect()
}

fn apply_uniforms(program: &mut Program, spec: &str) -> Option<()> {
    for entry in spec.split(';') {
        if entry.is_empty() {
            continue;
        }
        let mut equal = entry.split('=');
        let lhs = equal.next()?;
        let rhs = equal.next()?;
        if equal.next().is_some() {
            return None;
        }
        let mut colon = lhs.split(':');
        let kind = colon.next()?;
        let name = colon.next()?;
        if colon.next().is_some() || name.is_empty() {
            return None;
        }
        let expected = match kind {
            "f1" | "i1" => 1,
            "f2" | "i2" => 2,
            "f3" | "i3" => 3,
            "f4" | "i4" | "m2" => 4,
            _ => return None,
        };
        let parts: Vec<&str> = rhs.split(',').collect();
        if parts.len() != expected {
            return None;
        }
        if matches!(kind, "f1" | "f2" | "f3" | "f4" | "m2") {
            let values = float_values(&parts);
            if values.iter().any(|value| value.is_subnormal()) {
                return None;
            }
            if !program.has_active_uniform(name) {
                continue;
            }
            match kind {
                "f1" | "f2" | "f3" | "f4" => program.uniform_f(name, &values)?,
                "m2" => program.uniform_matrix2(name, &values)?,
                _ => unreachable!(),
            }
        } else {
            let values = int_values(&parts);
            if !program.has_active_uniform(name) {
                continue;
            }
            program.uniform_i(name, &values)?;
        }
    }
    Some(())
}

fn fetch_attribute(buffer: &[u8], attr: &AttributeLayout, row: usize) -> Option<[f32; 4]> {
    let stride = effective_stride(attr);
    let start = row.checked_mul(stride).and_then(|base| base.checked_add(usize::from(attr.offset)));
    let mut values = [0f32, 0., 0., 1.];
    for (component, value) in values.iter_mut().take(usize::from(attr.size)).enumerate() {
        let mut bytes = [0u8; 4];
        if let Some(offset) = start
            .and_then(|base| base.checked_add(component * 4))
            .filter(|&offset| offset < buffer.len())
        {
            let available = (buffer.len() - offset).min(4);
            bytes[..available].copy_from_slice(&buffer[offset..offset + available]);
        }
        let value_f32 = f32::from_le_bytes(bytes);
        if value_f32.is_subnormal() {
            return None;
        }
        *value = value_f32;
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
            let row = if attr.divisor > 0 { instance / usize::from(attr.divisor) } else { vertex };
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
    let mut program = Program::link_essl3(&vertex.source, &fragment.source)?;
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
    let segments: Vec<Vec<usize>> = if parsed.indices.is_empty() {
        let sequence: Vec<usize> = (0..parsed.vertex_count).collect();
        if sequence.is_empty() { Vec::new() } else { vec![sequence] }
    } else {
        let restart = parsed.restart.unwrap_or(usize::MAX);
        let mut segments = Vec::new();
        let mut segment = Vec::new();
        for &index in &parsed.indices {
            if index == restart {
                if !segment.is_empty() {
                    segments.push(std::mem::take(&mut segment));
                }
            } else {
                segment.push(index);
            }
        }
        if !segment.is_empty() {
            segments.push(segment);
        }
        segments
    };
    for instance in 0..parsed.instances {
        for segment in &segments {
            draw_instance(&mut context, &parsed, segment, instance, instance_location)?;
        }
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

    fn request_full(
        vs: &str,
        fs: &str,
        attrs: &[(u8, u8, u8, u8, u8)],
        buffer: &[u8],
        instances: u8,
        topology: u8,
        vertex_count: u8,
        index_type: u8,
        indices: &[u16],
        uniform_spec: &str,
    ) -> Vec<u8> {
        let mut data = vec![1, 0, 0, 16, 16, 0, 0, 0, 0, instances, topology, vertex_count,
                            indices.len() as u8, index_type, attrs.len() as u8];
        for &(location, size, stride, offset, divisor) in attrs {
            data.extend([location, size, stride, offset, divisor]);
        }
        data.extend((buffer.len() as u16).to_le_bytes());
        data.extend(buffer);
        data.extend((uniform_spec.len() as u16).to_le_bytes());
        data.extend(uniform_spec.as_bytes());
        data.extend((vs.len() as u16).to_le_bytes());
        data.extend(vs.as_bytes());
        data.extend((fs.len() as u16).to_le_bytes());
        data.extend(fs.as_bytes());
        if !indices.is_empty() {
            if index_type == 0 {
                data.extend(indices.iter().map(|&i| i as u8));
            } else {
                for &index in indices {
                    data.extend(index.to_le_bytes());
                }
            }
        }
        data
    }

    #[test]
    fn translation_rejects_essl3_violations_but_keeps_exact_surface_values() {
        let vs = "#version 300 es\nprecision highp float;\nlayout(location = 0) in vec2 a_pos;\nvoid main() { gl_Position = vec4(a_pos, 0.0, 1.0); }\n";
        let tri = f32s(&[-1., -1., 3., -1., -1., 3.]);
        let attrs = [(0, 2, 8, 0, 0)];
        let fs_ok = "#version 300 es\nprecision highp float;\nout vec4 colorOut;\nvoid main() { int m = 7 % 4; int n = (7 & 4) | (~1 & 3); colorOut = vec4(float(m + n) / 8.0, float(__VERSION__) / 300.0, float(gl_MaxDrawBuffers) / 8.0, 1.0); }\n";
        let response = render(&request_full(vs, fs_ok, &attrs, &tri, 1, 4, 3, 0, &[], "")).expect("valid");
        assert_eq!(&response[..5], &[1, 255, 255, 255, 255]);
        let bad_fragments = [
            "#version 300 es\nprecision highp float;\nout vec4 colorOut;\nvoid main() { gl_FragColor = vec4(1.0); colorOut = vec4(1.0); }",
            "#version 300 es\nprecision highp float;\nuniform sampler2D s;\nout vec4 colorOut;\nvoid main() { colorOut = texture2D(s, vec2(0.5)); }",
            "#version 300 es\nprecision highp float;\nvoid main() { float layout = 0.25; }",
            "#version 300 es\nprecision highp float;\nout vec4 gl_out;\nvoid main() { gl_out = vec4(1.0); }",
            "#version 300 es\nout vec4 colorOut;\nvoid main() { colorOut = vec4(1.0); }",
            "#version 300 es\nprecision highp float;\nout vec4 colorOut;\nvoid main() { colorOut = vec4(float(gl_MaxVaryingVectors)); }",
            "#version 300 es\nprecision highp float;\nout vec4 colorOut;\nvoid main() { float bad = 1.0 % 2.0; colorOut = vec4(bad); }",
        ];
        for bad in bad_fragments {
            assert!(render(&request_full(vs, bad, &attrs, &tri, 1, 4, 3, 0, &[], "")).is_none(), "{bad}");
        }
    }

    #[test]
    fn primitive_restart_and_divisor_defaults_render_exactly() {
        let vs = "#version 300 es\nprecision highp float;\nlayout(location = 0) in vec2 a_pos;\nlayout(location = 1) in vec4 a_color;\nlayout(location = 2) in vec4 a_tint;\nlayout(location = 3) in vec4 a_missing;\nout vec4 v_color;\nvoid main() { v_color = vec4(a_color.r, a_tint.g, a_missing.a, 1.0); gl_Position = vec4(a_pos, 0.0, 1.0); }\n";
        let fs = "#version 300 es\nprecision highp float;\nin vec4 v_color;\nout vec4 colorOut;\nvoid main() { colorOut = v_color; }\n";
        let tri = f32s(&[-1., -1., 3., -1., -1., 3.]);
        let attrs = [(0, 2, 8, 0, 0)];
        let response = render(&request_full(
            vs, fs, &attrs, &tri, 1, 4, 3, 0, &[0, 1, 2, 255, 0, 1, 2], "",
        )).expect("restart");
        assert_eq!(&response[..5], &[1, 0, 0, 255, 255]);
        let mut buffer = vec![0u8; 303 * 8];
        buffer[300 * 8..303 * 8].copy_from_slice(&tri);
        let response = render(&request_full(
            vs, fs, &attrs, &buffer, 1, 4, 3, 1, &[300, 301, 302, 65535, 300, 301, 302], "",
        )).expect("ushort restart");
        assert_eq!(&response[..5], &[1, 0, 0, 255, 255]);

        let mut full = Vec::new();
        full.extend(&tri);
        full.extend(&tri);
        let color_block_offset = full.len() as u8;
        for _ in 0..6 {
            full.extend(f32s(&[0.5, 0.0]));
        }
        let tint_block_offset = color_block_offset + 48;
        for row in [[0.0, 0.25, 0.0, 1.0], [0.0, 0.5, 0.0, 1.0], [0.0, 0.75, 0.0, 1.0]] {
            full.extend(f32s(&row));
        }
        let layouts = [(0, 2, 8, 0, 0), (1, 2, 8, color_block_offset, 0), (2, 4, 16, tint_block_offset, 2)];
        let response = render(&request_full(vs, fs, &layouts, &full, 5, 4, 6, 0, &[], "")).expect("divisor");
        assert_eq!(&response[..5], &[1, 128, 191, 255, 255]);
    }

    #[test]
    fn partial_attribute_fetch_zero_extends_available_bytes() {
        let vs = "#version 300 es\nprecision highp float;\nlayout(location = 0) in vec2 a_pos;\nout vec4 v_color;\nvoid main() {\n  vec2 s = a_pos * 1.0e38;\n  v_color = vec4((s.x > 0.0) ? 1.0 : 0.0, (s.y > 0.0) ? 1.0 : 0.0, 0.0, 1.0);\n  gl_Position = vec4(-0.9375, -0.9375, 0.0, 1.0);\n  gl_PointSize = 1.0;\n}\n";
        let fs = "#version 300 es\nprecision highp float;\nin vec4 v_color;\nout vec4 colorOut;\nvoid main() { colorOut = v_color; }\n";
        let buffer = [0x00, 0x00, 0x80, 0x3f, 0x00, 0x00, 0x80];
        let response = render(&request_full(vs, fs, &[(0, 2, 8, 0, 0)], &buffer, 1, 0, 1, 0, &[], "")).expect("partial fetch");
        assert_eq!(&response[..5], &[1, 255, 255, 0, 255]);
    }

    #[test]
    fn translation_accepts_version_comments_block_comments_and_square_matrix_aliases() {
        let vs = "#version 300 es\nprecision highp float;\nlayout(location = 0) in vec2 a_pos;\nvoid main() { gl_Position = vec4(a_pos, 0.0, 1.0); }\n";
        let tri = f32s(&[-1., -1., 3., -1., -1., 3.]);
        let fs = "#version 300 es /* trailing */\nprecision highp float;\n/*\n#define NOT_A_DIRECTIVE 1\n*/\nmat2x2 m = mat2x2(1.0);\nout vec4 colorOut;\nvoid main() { colorOut = vec4(m[0][0], 0.0, 0.0, 1.0); }\n";
        let response = render(&request_full(vs, fs, &[(0, 2, 8, 0, 0)], &tri, 1, 4, 3, 0, &[], "")).expect("comments and alias");
        assert_eq!(&response[..5], &[1, 255, 0, 0, 255]);
    }

    #[test]
    fn user_texture_redefinition_is_preferred_and_malformed_uniform_specs_are_rejected() {
        let vs = "#version 300 es\nprecision highp float;\nlayout(location = 0) in vec2 a_pos;\nvoid main() { gl_Position = vec4(a_pos, 0.0, 1.0); }\n";
        let tri = f32s(&[-1., -1., 3., -1., -1., 3.]);
        let fs = "#version 300 es\nprecision highp float;\nuniform sampler2D s;\nvec4 texture(sampler2D s2, vec2 uv) { return vec4(0.25); }\nout vec4 colorOut;\nvoid main() { colorOut = texture(s, vec2(0.5)); }\n";
        let response = render(&request_full(vs, fs, &[(0, 2, 8, 0, 0)], &tri, 1, 4, 3, 0, &[], "")).expect("texture redefinition");
        assert_eq!(&response[..5], &[1, 64, 64, 64, 64]);

        let plain = "#version 300 es\nprecision highp float;\nuniform vec4 u;\nout vec4 colorOut;\nvoid main() { colorOut = u; }\n";
        assert!(render(&request_full(vs, plain, &[(0, 2, 8, 0, 0)], &tri, 1, 4, 3, 0, &[], "f4:u=1=2,0,0,1")).is_none());
        let response = render(&request_full(vs, plain, &[(0, 2, 8, 0, 0)], &tri, 1, 4, 3, 0, &[], "f4:u=1,0,0,1")).expect("valid uniform");
        assert_eq!(&response[..5], &[1, 255, 0, 0, 255]);
    }

    #[test]
    fn integer_seam_refuses_edges_and_keeps_defined_forms_exact() {
        let vs = "#version 300 es\nprecision highp float;\nlayout(location = 0) in vec2 a_pos;\nvoid main() { gl_Position = vec4(a_pos, 0.0, 1.0); }\n";
        let tri = f32s(&[-1., -1., 3., -1., -1., 3.]);
        let frag = |pre: &str, body: &str| {
            format!("#version 300 es\nprecision highp float;\n{pre}\nout vec4 colorOut;\nvoid main() {{ {body} }}\n")
        };
        let refuse = |pre: &str, body: &str, spec: &str| {
            let fs = frag(pre, body);
            assert!(
                render(&request_full(vs, &fs, &[(0, 2, 8, 0, 0)], &tri, 1, 4, 3, 0, &[], spec)).is_none(),
                "{body} {spec}"
            );
        };
        for body in [
            "int v = 1 / 0; colorOut = vec4(float(v));",
            "int v = 1 % 0; colorOut = vec4(float(v));",
            "int v = (-2147483647 - 1) / (-1); colorOut = vec4(float(v));",
            "int v = (-2147483647 - 1) % (-1); colorOut = vec4(float(v));",
            "int v = 7 % (-4); colorOut = vec4(float(v));",
            "int v = 1 << 32; colorOut = vec4(float(v));",
            "int v = 1 >> (-1); colorOut = vec4(float(v));",
            "int x = 1; x <<= 32; colorOut = vec4(float(x));",
            "ivec2 t = ivec2(1, 2) / ivec2(0, 1); int v = t.x; colorOut = vec4(float(v));",
            "ivec2 t = ivec2(7, 8) % ivec2(4, -4); int v = t.y; colorOut = vec4(float(v));",
            "ivec2 la = ivec2(1, 8); int v = (la << ivec2(32, 33)).x; colorOut = vec4(float(v));",
            "int la = 8; int la2 = la; int lc = 33; int v = la2 >> lc; colorOut = vec4(float(v));",
        ] {
            refuse("", body, "");
        }
        let ints = "uniform int u_a;\nuniform int u_b;";
        for (body, spec) in [
            ("int v = u_a / u_b; colorOut = vec4(float(v));", "i1:u_a=-2147483648;i1:u_b=-1"),
            ("int v = u_a / u_b; colorOut = vec4(float(v));", "i1:u_a=7;i1:u_b=0"),
            ("int v = u_a % u_b; colorOut = vec4(float(v));", "i1:u_a=7;i1:u_b=-4"),
            ("int v = u_a % u_b; colorOut = vec4(float(v));", "i1:u_a=-2147483648;i1:u_b=-1"),
            ("int v = u_a << u_b; colorOut = vec4(float(v));", "i1:u_a=1;i1:u_b=32"),
            ("int v = u_a >> u_b; colorOut = vec4(float(v));", "i1:u_a=1;i1:u_b=-1"),
        ] {
            refuse(ints, body, spec);
        }
        let response = render(&request_full(
            vs,
            &frag("", "int la = 7; int lb = 4; int v = (la / lb) * 16 + (la % lb); colorOut = vec4(float(v & 255) / 255.0, 0.0, 0.0, 1.0);"),
            &[(0, 2, 8, 0, 0)], &tri, 1, 4, 3, 0, &[], "",
        )).expect("in seam scalar");
        assert_eq!(&response[..5], &[1, 19, 0, 0, 255]);
        let response = render(&request_full(
            vs,
            &frag("", "ivec2 la = ivec2(8, 16); ivec2 lc = ivec2(0, 31); ivec2 t = la << lc; int v = t.x; colorOut = vec4(float(v & 255) / 255.0, 0.0, 0.0, 1.0);"),
            &[(0, 2, 8, 0, 0)], &tri, 1, 4, 3, 0, &[], "",
        )).expect("in seam vector");
        assert_eq!(&response[..5], &[1, 8, 0, 0, 255]);
    }

    #[test]
    fn float_seam_refuses_denormals_and_subnormal_results() {
        let vs = "#version 300 es\nprecision highp float;\nlayout(location = 0) in vec2 a_pos;\nvoid main() { gl_Position = vec4(a_pos, 0.0, 1.0); }\n";
        let tri = f32s(&[-1., -1., 3., -1., -1., 3.]);
        let frag = |body: &str| format!("#version 300 es\nprecision highp float;\nuniform float u;\nout vec4 colorOut;\nvoid main() {{ {body} }}\n");
        for spec in ["f1:u=1.4e-45", "f1:u=-1.4e-45", "f1:u=2.8e-45"] {
            let fs = frag("colorOut = vec4(u, 0.0, 0.0, 1.0);");
            assert!(render(&request_full(vs, &fs, &[(0, 2, 8, 0, 0)], &tri, 1, 4, 3, 0, &[], spec)).is_none(), "{spec}");
        }
        for body in [
            "float x = 1.401298464324817e-45; colorOut = vec4(x, 0.0, 0.0, 1.0);",
            "float x = 1.0 / 3.4028234663852886e38; colorOut = vec4(x, 0.0, 0.0, 1.0);",
            "float x = 1.0 / u; colorOut = vec4(x, 0.0, 0.0, 1.0);",
        ] {
            let fs = frag(body);
            let spec = if body.contains("1.0 / u") { "f1:u=3.4028234663852886e38" } else { "" };
            assert!(render(&request_full(vs, &fs, &[(0, 2, 8, 0, 0)], &tri, 1, 4, 3, 0, &[], spec)).is_none(), "{body}");
        }
        for buffer in [[0x01, 0x00, 0x00, 0x00], [0x01, 0x00, 0x00, 0x80]] {
            let fs = "#version 300 es\nprecision highp float;\nout vec4 colorOut;\nvoid main() { colorOut = vec4(1.0, 0.0, 0.0, 1.0); }\n";
            assert!(render(&request_full(vs, fs, &[(0, 1, 4, 0, 0)], &buffer, 1, 0, 1, 0, &[], "")).is_none());
        }
        let fs_nan = "#version 300 es\nprecision highp float;\nuniform vec4 u;\nout vec4 colorOut;\nvoid main() { colorOut = vec4((u.x == 0.5) ? 1.0 : 0.0, (u.y != u.y) ? 1.0 : 0.0, (u.z > 1.0e30) ? 1.0 : 0.0, 1.0); }\n";
        let response = render(&request_full(vs, fs_nan, &[(0, 2, 8, 0, 0)], &tri, 1, 4, 3, 0, &[], "f4:u=0.5,NaN,Infinity,1.0")).expect("nonfinite uniform");
        assert_eq!(&response[..5], &[1, 255, 255, 255, 255]);
        let vs_clip = "#version 300 es\nprecision highp float;\nlayout(location = 0) in vec2 a_pos;\nuniform vec4 u;\nvoid main() { gl_Position = vec4(a_pos + u.xy, 0.0, 1.0); }\n";
        let fs_green = "#version 300 es\nprecision highp float;\nout vec4 colorOut;\nvoid main() { colorOut = vec4(0.0, 1.0, 0.0, 1.0); }\n";
        for spec in ["f4:u=NaN,0.0,0.0,0.0", "f4:u=0.0,Infinity,0.0,0.0"] {
            assert!(render(&request_full(vs_clip, fs_green, &[(0, 2, 8, 0, 0)], &tri, 1, 4, 3, 0, &[], spec)).is_none(), "{spec}");
        }
        let fs_loop = "#version 300 es\nprecision highp float;\nout vec4 colorOut;\nvoid main() { int n = 0; for (float z = 2.0e-38; z > 0.0; z -= 1.5e-38) { n++; } colorOut = vec4(float(n) / 4.0, 0.0, 0.0, 1.0); }\n";
        assert!(render(&request_full(vs, fs_loop, &[(0, 2, 8, 0, 0)], &tri, 1, 4, 3, 0, &[], "")).is_none());
        let fs_plain = "#version 300 es\nprecision highp float;\nuniform float u;\nout vec4 colorOut;\nvoid main() { colorOut = vec4(u, 0.0, 0.0, 1.0); }\n";
        assert!(render(&request_full(vs, fs_plain, &[(0, 2, 8, 0, 0)], &tri, 1, 4, 3, 0, &[], "i1:u=1")).is_none());
        let vs_vary = "#version 300 es\nprecision highp float;\nlayout(location = 0) in vec2 a_pos;\nlayout(location = 1) in float a_val;\nout float v_val;\nvoid main() { v_val = a_val; gl_Position = vec4(a_pos, 0.0, 1.0); }\n";
        let fs_vary = "#version 300 es\nprecision highp float;\nin float v_val;\nout vec4 colorOut;\nvoid main() { colorOut = vec4((v_val > 0.0) ? 1.0 : 0.0, 0.0, 0.0, 1.0); }\n";
        let min = 1.17549435e-38f32;
        let vary_buffer = f32s(&[-1., -1., min, 3., -1., -min, -1., 3., min]);
        assert!(render(&request_full(vs_vary, fs_vary, &[(0, 2, 12, 0, 0), (1, 1, 12, 8, 0)], &vary_buffer, 1, 4, 3, 0, &[], "")).is_none());
    }

    #[test]
    fn uniform_components_require_exact_counts_and_line_continuations_are_rejected() {
        let vs = "#version 300 es\nprecision highp float;\nlayout(location = 0) in vec2 a_pos;\nvoid main() { gl_Position = vec4(a_pos, 0.0, 1.0); }\n";
        let tri = f32s(&[-1., -1., 3., -1., -1., 3.]);
        let plain = "#version 300 es\nprecision highp float;\nuniform vec4 u;\nout vec4 colorOut;\nvoid main() { colorOut = u; }\n";
        for spec in ["f4:u=1,0,0", "f4:u=1,0,0,1,2", "f4:missing=0.5", "m2:u=1,2,3"] {
            assert!(render(&request_full(vs, plain, &[(0, 2, 8, 0, 0)], &tri, 1, 4, 3, 0, &[], spec)).is_none(), "{spec}");
        }
        let plain2 = "#version 300 es\nprecision highp float;\nuniform vec2 u;\nout vec4 colorOut;\nvoid main() { colorOut = vec4(u, 0.0, 1.0); }\n";
        assert!(render(&request_full(vs, plain2, &[(0, 2, 8, 0, 0)], &tri, 1, 4, 3, 0, &[], "f2:u=1")).is_none());
        let fs_cont = "#version 300 es\nprecision highp float;\nout vec4 colorOut;\n// \\\nvoid main() { colorOut = vec4(1.0, 0.0, 0.0, 1.0); }\n";
        assert!(render(&request_full(vs, fs_cont, &[(0, 2, 8, 0, 0)], &tri, 1, 4, 3, 0, &[], "")).is_none());
        for version in [
            "#version 300 es // trailing",
            "#version 300 es /* trailing */",
            "\u{000c}#version 300 es",
            "\u{000b}#version 300 es",
            "#version 0x12c es",
        ] {
            let fs = format!("{version}\nprecision highp float;\nout vec4 colorOut;\nvoid main() {{ colorOut = vec4(1.0, 0.0, 0.0, 1.0); }}\n");
            let response = render(&request_full(vs, &fs, &[(0, 2, 8, 0, 0)], &tri, 1, 4, 3, 0, &[], "")).expect(version);
            assert_eq!(&response[..5], &[1, 255, 0, 0, 255]);
        }
    }
}
