#![forbid(unsafe_code)]

use std::io::{self, Read, Write};
use webgl::{Blend, DepthFunc, Equation, Factor, Context, Elements, Filter, Primitive, Program, Texture, Wrap};

const MAX_RECORD: usize = 512;

fn configure(context: &mut Context, bytes: &[u8], constant: [u8;4]) -> Option<()> {
    use Factor::{Zero, One, SrcColor, OneMinusSrcColor, DstColor, OneMinusDstColor,
        SrcAlpha, OneMinusSrcAlpha, DstAlpha, OneMinusDstAlpha, ConstantColor,
        OneMinusConstantColor, ConstantAlpha, OneMinusConstantAlpha, SrcAlphaSaturate};
    let factors = [Zero, One, SrcColor, OneMinusSrcColor, DstColor, OneMinusDstColor,
        SrcAlpha, OneMinusSrcAlpha, DstAlpha, OneMinusDstAlpha, ConstantColor,
        OneMinusConstantColor, ConstantAlpha, OneMinusConstantAlpha, SrcAlphaSaturate];
    let equations = [Equation::Add, Equation::Subtract, Equation::ReverseSubtract];
    let operation = |data: &[u8]| Some(Blend {
        equation: *equations.get(data[0] as usize)?,
        source: *factors.get(data[1] as usize)?,
        destination: *factors.get(data[2] as usize)?,
    });
    context.blend_separate(operation(bytes)?, operation(&bytes[3..])?, constant.map(|v| f32::from(v)/256.))?;
    let mask = bytes[6];
    context.color_mask(std::array::from_fn(|i| mask & (1<<i) != 0));
    context.depth_mask(mask & 16 != 0);
    context.depth_func([DepthFunc::Never, DepthFunc::Less, DepthFunc::Equal, DepthFunc::LessEqual,
        DepthFunc::Greater, DepthFunc::NotEqual, DepthFunc::GreaterEqual, DepthFunc::Always][usize::from(mask >> 5)]);
    Some(())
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

fn draw_harness_quad(context: &mut Context) -> Option<()> {
    let quad = [
        ([-1., -1., 0., 1.], [0., 0., 0., 1.]),
        ([1., -1., 0., 1.], [1., 0., 0., 1.]),
        ([-1., 1., 0., 1.], [0., 1., 0., 1.]),
        ([1., 1., 0., 1.], [1., 1., 0., 1.]),
        ([-1., 1., 0., 1.], [0., 1., 0., 1.]),
        ([1., -1., 0., 1.], [1., 0., 0., 1.]),
    ];
    let attributes: Vec<[(usize, &[f32]); 2]> = quad
        .iter()
        .map(|(clip, uv)| [(0, &clip[..]), (1, &uv[..])])
        .collect();
    let vertices: Vec<&[(usize, &[f32])]> = attributes.iter().map(|vertex| &vertex[..]).collect();
    context.draw_primitives_by_location(Primitive::Triangles, &vertices)
}

fn render(request: &[u8]) -> Option<Vec<u8>> {
    if let Some((&251, source)) = request.split_first() {
        if !source.is_ascii() { return None; }
        let text = std::str::from_utf8(source).ok()?;
        let parts: Vec<&str> = text.split('\0').collect();
        if parts.len() != 2 && parts.len() != 3 { return None; }
        let (vs, fs) = (parts[0], parts[1]);
        let uni_spec = parts.get(2).copied().unwrap_or("");
        let diag = Program::diagnostics(vs, fs);
        let statuses = [u8::from(diag[0].0), u8::from(diag[1].0), u8::from(diag[2].0)];
        if statuses == [1, 1, 1] {
            let mut program = Program::link(vs, fs)?;
            program.bind_attrib_location(0, "position")?;
            program.bind_attrib_location(1, "texcoord")?;
            apply_uniforms(&mut program, uni_spec)?;
            let mut context = Context::new(Texture::rgba8(1, 1, &[255, 128, 64, 255])?);
            context.use_program(program);
            context.clear([0, 0, 0, 0]);
            draw_harness_quad(&mut context)?;
            let mut response = Vec::with_capacity(3 + 1024);
            response.extend(statuses);
            response.extend(context.read_pixels([0, 0, 16, 16])?);
            return Some(response);
        }
        return Some(statuses.to_vec());
    }
    if let Some((&mode @ (252 | 255), source)) = request.split_first() {
        if !source.is_ascii() { return None; }
        let (vs, fs) = std::str::from_utf8(source).ok()?.split_once('\0')?;
        if fs.contains('\0') { return None; }
        if mode == 255 {
            return Some(Program::status(vs, fs).into_iter()
                .flat_map(|(ok, log)| [u8::from(ok), u8::from(log)]).collect());
        }
        let mut response = Vec::new();
        for (ok, log) in Program::diagnostics(vs, fs) {
            response.extend([u8::from(ok), 0, 0]);
            response.extend(log.into_bytes());
            response.push(0);
        }
        return Some(response);
    }
    let extended = request.first() == Some(&253);
    let request = if extended { &request[1..] } else { request };
    let perspective = request.first() == Some(&254);
    let request = if perspective { &request[1..] } else { request };
    let (&[w,h,x,y,rw,rh,r,g,b,a], body) = request.split_first_chunk()?;
    let transformed = w & 128 != 0;
    let state = w & 64 != 0;
    let dual = w & 32 != 0;
    let control = transformed && dual;
    let indexed = w & 16 != 0;
    let w = w & 15;
    let (rgba, draws) = body.split_at_checked(4 * usize::from(w) * usize::from(h))?;
    let mut context = Context::new(Texture::rgba8(w, h, rgba)?);
    if perspective {
        if transformed || dual { return None; }
        context.use_program(Program::link(include_str!("perspective.vert"), include_str!("nearest.frag"))?);
    } else if control {
        context.use_program(Program::link(include_str!("triangle.vert"), include_str!("control.frag"))?);
    } else if dual {
        let mut program = Program::link(include_str!("triangle.vert"), include_str!("dual.frag"))?;
        program.sampler("detail", 1)?;
        let pixels: Vec<_> = rgba.iter().rev().copied().cycle().take(64).collect();
        let mut detail = Texture::rgba8(4, 4, &pixels)?;
        detail.sampling(Filter::Linear, [Wrap::Repeat, Wrap::MirroredRepeat])?;
        context.bind_texture(1, detail)?;
        context.use_program(program);
    }
    if transformed && !control {
        let mut program = Program::link(include_str!("transform.vert"), include_str!("modulate.frag"))?;
        program.uniform("transform", &[0.,1.,0.,0., -1.,0.,0.,0., 0.,0.,1.,0., 0.,0.,0.,1.])?;
        program.uniform("tint", &[r,g,b,a].map(|v| f32::from(v)/256.))?;
        program.uniform("probe", &[-1., 1.0001221, 1., 0.9998779])?;
        context.use_program(program);
    }
    context.clear([r,g,b,a]);
    let stride = if indexed { 16 } else { 7 };
    let groups = draws.chunks_exact(stride + if extended { 7 } else { 0 });
    if !groups.remainder().is_empty() { return None; }
    for draw in groups {
        let draw = if extended {
            configure(&mut context, &draw[stride..], [r,g,b,a])?;
            &draw[..stride]
        } else { draw };
        let flags = draw[0];
        if flags > if state { 127 } else { 3 } { return None; }
        if state {
            context.blend(flags & 4 != 0);
            context.depth_test(flags & 8 != 0);
            context.scissor((flags & 16 != 0).then_some([r%16,g%16,b%17,a%17]));
            let z = f32::from(flags >> 5) / 4.;
            context.depth_range(z, z)?;
        }
        let flip = [flags & 1 != 0, flags & 2 != 0];
        if indexed {
            let mode = match draw[1] {
                6 | 10 => Primitive::Points,
                7 | 11 => Primitive::Lines,
                8 | 12 => Primitive::LineStrip,
                9 | 13 => Primitive::LineLoop,
                0 | 3 => Primitive::Triangles,
                1 | 4 => Primitive::TriangleStrip,
                2 | 5 => Primitive::TriangleFan,
                _ => return None,
            };
            let points = draw[2..10].as_chunks::<2>().0;
            if points.iter().flatten().any(|&v| v > 16) { return None; }
            let indices = &draw[10..];
            if matches!(draw[1], 0..=2 | 6..=9) {
                context.draw_elements(mode, points, flip, Elements::Bytes(indices))?;
            } else {
                let words = indices.first_chunk::<6>()?.map(u16::from);
                context.draw_elements(mode, points, flip, Elements::Shorts(&words))?;
            }
        } else {
            context.draw_triangle(*draw[1..].as_chunks::<2>().0.first_chunk()?, flip)?;
        }
    }
    let mut output = vec![1];
    output.extend(context.read_pixels([x,y,rw,rh])?);
    Some(output)
}

fn main() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut header = [0; 4];
    input.read_exact(&mut header)?;
    if &header != b"MGB1" {
        return Err(io::Error::other("invalid MGB1 header"));
    }
    output.write_all(&header)?;
    output.flush()?;
    while input.read(&mut header[..1])? != 0 {
        input.read_exact(&mut header[1..])?;
        let length = u32::from_be_bytes(header) as usize;
        if length > MAX_RECORD {
            return Err(io::Error::other("oversize webgl request"));
        }
        let mut request = vec![0; length];
        input.read_exact(&mut request)?;
        let response = render(&request).unwrap_or_else(|| vec![0]);
        let length = u32::try_from(response.len()).map_err(io::Error::other)?;
        output.write_all(&length.to_be_bytes())?;
        output.write_all(&response)?;
        output.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uniform_spec_uses_kind_prefix() {
        let mut program = Program::link(
            "attribute vec4 position;uniform float x;void main(){gl_Position=vec4(position.xy*(x+.5),position.z,position.w);}",
            "precision highp float;uniform int i;uniform bool b;void main(){gl_FragColor=vec4(float(i)/4.,b?1.:0.,0.,1.);}",
        ).unwrap();
        apply_uniforms(&mut program, "f1:x=0.5;i1:i=3;i1:b=-2").unwrap();
        let mut context = Context::new(Texture::rgba8(1, 1, &[0; 4]).unwrap());
        context.use_program(program);
        context.clear([0; 4]);
        draw_harness_quad(&mut context).unwrap();
        assert_eq!(context.read_pixels([0, 0, 1, 1]).unwrap(), [191, 255, 0, 255]);

        let mut program = Program::link(
            "attribute vec4 position;void main(){gl_Position=position;}",
            "precision highp float;uniform int i;void main(){gl_FragColor=vec4(float(i)/4.,0.,0.,1.);}",
        ).unwrap();
        apply_uniforms(&mut program, "i9:i=3").unwrap();
        let mut context = Context::new(Texture::rgba8(1, 1, &[0; 4]).unwrap());
        context.use_program(program);
        context.clear([0; 4]);
        draw_harness_quad(&mut context).unwrap();
        assert_eq!(context.read_pixels([0, 0, 1, 1]).unwrap(), [0, 0, 0, 255]);
    }


    #[test]
    fn uniform_numbers_and_pairings_follow_javascript_and_webgl() {
        assert_eq!(js_number("1.5e-1"), 0.15);
        assert_eq!(js_number("+.5"), 0.5);
        assert_eq!(js_number(".5"), 0.5);
        assert_eq!(js_number("1."), 1.0);
        assert_eq!(js_number(" 0x2 "), 2.0);
        assert_eq!(js_number("0b10"), 2.0);
        assert_eq!(js_number("0o10"), 8.0);
        assert_eq!(js_number(""), 0.0);
        assert!(js_number("abc").is_nan());
        assert!(js_number("0x1.8p0").is_nan());
        assert!(js_number("--1").is_nan());
        assert!(js_number("1e").is_nan());
        assert!(js_number("1e999").is_infinite());
        assert_eq!(js_to_i32(js_number("3.9")), 3);
        assert_eq!(js_to_i32(js_number("-1.5")), -1);
        assert_eq!(js_to_i32(js_number("2e0")), 2);
        assert_eq!(js_to_i32(js_number("NaN")), 0);
        assert_eq!(js_to_i32(js_number("Infinity")), 0);
        assert_eq!(js_to_i32(js_number("4294967297")), 1);
        assert_eq!(js_to_i32(js_number("-4294967297")), -1);
        assert_eq!(js_to_i32(js_number("0x10")), 16);
        for spelling in ["32", "32.", "0x20", "0X20", "0b100000", "0O40", "0o40", "032", "3.2e1", "3.2E+1"] {
            assert_eq!(js_number(spelling), 32.0, "{spelling}");
            assert_eq!(js_to_i32(js_number(spelling)), 32, "{spelling}");
        }
        assert_eq!(js_number("0x200000000000011"), js_number("144115188075855889"));
        assert_eq!(js_to_i32(js_number("0x200000000000011")), 32);
        assert_eq!(js_to_i32(js_number("144115188075855889")), 32);
        assert_eq!(js_to_i32(js_number("0x1000000000000011")), 0);
        assert_eq!(js_to_i32(js_number("0xFFFFFFFF")), -1);
        assert_eq!(js_to_i32(js_number("4294967295")), -1);
        assert_eq!(js_to_i32(js_number("0x200000000000011 ")), 32);
        assert!(js_number("0x").is_nan());
        assert!(js_number("0xG").is_nan());
        assert!(js_number("0b2").is_nan());
        assert!(js_number("0o8").is_nan());
        assert!(js_number("+0x10").is_nan());

        let link = |decl: &str, body: &str| Program::link(
            "attribute vec2 position;void main(){gl_Position=vec4(position,0.,1.);}",
            &format!("precision highp float;uniform {decl}void main(){{{body}}}"),
        ).unwrap();
        let render = |program: &mut Program| {
            let mut context = Context::new(Texture::rgba8(1, 1, &[255, 128, 64, 255]).unwrap());
            context.use_program(std::mem::replace(program, link("int i;", "gl_FragColor=vec4(1.);")));
            context.clear([0; 4]);
            draw_harness_quad(&mut context).unwrap();
            context.read_pixels([0, 0, 1, 1]).unwrap()
        };

        let mut program = link("int i;", "gl_FragColor=vec4(float(i)*.25,0.,0.,1.);");
        assert!(apply_uniforms(&mut program, "f1:i=1.0").is_none());
        assert_eq!(render(&mut program), [0, 0, 0, 255]);
        let mut program = link("int i;", "gl_FragColor=vec4(float(i)*.25,0.,0.,1.);");
        apply_uniforms(&mut program, "i1:i=1.0").unwrap();
        assert_eq!(render(&mut program), [64, 0, 0, 255]);
        let mut program = link("int i;", "gl_FragColor=vec4(float(i+4)*.125,0.,0.,1.);");
        apply_uniforms(&mut program, "i1:i=-1.5").unwrap();
        assert_eq!(render(&mut program), [96, 0, 0, 255]);
        let mut program = link("int i;", "gl_FragColor=vec4(float(i)*.25,0.,0.,1.);");
        apply_uniforms(&mut program, "i1:i=4294967297").unwrap();
        assert_eq!(render(&mut program), [64, 0, 0, 255]);
        let mut program = link("int i;", "gl_FragColor=vec4(float(i)*.25,0.,0.,1.);");
        apply_uniforms(&mut program, "i1:i=NaN").unwrap();
        assert_eq!(render(&mut program), [0, 0, 0, 255]);
        for spelling in ["32", "0x20", "0o40", "3.2e1", "032", "0x200000000000011", "144115188075855889"] {
            let mut program = link("int i;", "gl_FragColor=vec4(float(i)/64.,0.,0.,1.);");
            apply_uniforms(&mut program, &format!("i1:i={spelling}")).unwrap();
            assert_eq!(render(&mut program), [128, 0, 0, 255], "{spelling}");
        }
        let mut program = link("float u;", "gl_FragColor=vec4(u*.5,0.,0.,1.);");
        assert!(apply_uniforms(&mut program, "i1:u=1").is_none());
        let mut program = link("float u;", "gl_FragColor=vec4(u*.5,0.,0.,1.);");
        apply_uniforms(&mut program, "f1:u=1.5e-1").unwrap();
        assert_eq!(render(&mut program), [19, 0, 0, 255]);
        let mut program = link("bool b;", "gl_FragColor=vec4(b?1.:0.,0.,0.,1.);");
        apply_uniforms(&mut program, "f1:b=NaN").unwrap();
        assert_eq!(render(&mut program), [255, 0, 0, 255]);
        let mut program = link("bool b;", "gl_FragColor=vec4(b?1.:0.,0.,0.,1.);");
        apply_uniforms(&mut program, "i1:b=0.9").unwrap();
        assert_eq!(render(&mut program), [0, 0, 0, 255]);
        let mut program = link("vec2 u;", "gl_FragColor=vec4(u,0.,1.);");
        assert!(apply_uniforms(&mut program, "f2:u=0.5,0.5,0.5").is_some());
        let mut program = link("vec2 u;", "gl_FragColor=vec4(u,0.,1.);");
        apply_uniforms(&mut program, "f2:u=0.5").unwrap();
        assert_eq!(render(&mut program), [128, 0, 0, 255]);
        let mut program = link("mat2 m;", "gl_FragColor=vec4(m[0],m[1]);");
        assert!(apply_uniforms(&mut program, "f2:m=0.25,0.5").is_none());
        let mut program = link("mat2 m;", "gl_FragColor=vec4(m[0],m[1]);");
        apply_uniforms(&mut program, "m2:m=0.25,0.5,0.75,1.0").unwrap();
        assert_eq!(render(&mut program), [64, 128, 191, 255]);
        let mut program = link("vec2 u;", "gl_FragColor=vec4(u,0.,1.);");
        assert!(apply_uniforms(&mut program, "m2:u=0.25,0.5,0.75,1.0").is_none());
        let mut program = link("mat2 m;", "gl_FragColor=vec4(m[0],m[1]);");
        assert!(apply_uniforms(&mut program, "m2:m=0.25,0.5,0.75").is_none());
        let mut program = link("mat2 m;", "gl_FragColor=vec4(m[0],m[1]);");
        assert!(apply_uniforms(&mut program, "m2:m=0.25,0.5,0.75,1.0,0.5").is_none());
        let mut program = link("float u;", "gl_FragColor=vec4(u,0.,0.,1.);");
        assert!(apply_uniforms(&mut program, "i1:u=1").is_none());
    }

    fn hex_request(hex: &str) -> Vec<u8> {
        hex.as_bytes()
            .chunks_exact(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).expect("ascii"), 16).expect("hex"))
            .collect()
    }

    fn pixel(response: &[u8], [x, y]: [usize; 2]) -> [u8; 4] {
        let start = 1 + 4 * (y * 16 + x);
        response[start..start + 4].try_into().expect("rgba pixel")
    }

    #[test]
    fn reduced_modulated_blend_rounds_reciprocal_quotient_like_swiftshader() {
        let request = hex_request(
            "fdd10100001010463c6280e62c71981e0900090d0f0f000906010200030002010c02010e0c37",
        );
        let response = render(&request).expect("valid request");
        for [x, y] in [[14, 12], [15, 13], [12, 14], [13, 14], [14, 14], [15, 14]] {
            assert_eq!(pixel(&response, [x, y]), [12, 9, 10, 128], "pixel ({x}, {y})");
        }
        assert_eq!(pixel(&response, [0, 0]), [70, 60, 98, 128]);
        assert_eq!(pixel(&response, [15, 15]), [70, 60, 98, 128]);
    }

    #[test]
    fn reduced_extended_blend_rounds_reciprocal_quotient_like_swiftshader() {
        let request = hex_request(
            "fdd70700001010a3f9a7e0b17e146a029fa162b130aa78d0d726da98d8f80df8732cb5e9e6029fc349cd83f41cf725f014c3c1f42eac9280d0ed0493b406e1aabc5675b3d7f30cf80fdceb47d6a4cc3c389337089c284cf63413d32e8cd638f1a5034fb8357a16e258bbe579008500abe63652a819f7c7f042e7420579147822c40aaf2d6679392768d40d3e03b064fbc27785ef48b79bad994d400b1a76ac31d92198c69c431e437ea022b606860d7db36035aca30f6928ceaad67a90f267642ad91aa5a7db68c8e17bde88d83f5c24040f0609060909090e030001020101000c0d02070499",
        );
        let response = render(&request).expect("valid request");
        for [x, y] in [[3, 9], [4, 9], [4, 10]] {
            assert_eq!(pixel(&response, [x, y]), [125, 249, 167, 197], "pixel ({x}, {y})");
        }
        assert_eq!(pixel(&response, [0, 0]), [163, 249, 167, 224]);
        assert_eq!(pixel(&response, [15, 15]), [163, 249, 167, 224]);
    }
}
