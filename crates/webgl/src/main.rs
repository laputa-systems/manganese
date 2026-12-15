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
            "f1" | "f2" | "f3" | "f4" | "m2" => {
                let values: Vec<f32> = rhs.split(',').map(|s| s.parse::<f32>().ok()).collect::<Option<_>>()?;
                program.uniform(name, &values)?;
            }
            "i1" | "i2" | "i3" | "i4" => {
                let values: Vec<i32> = rhs.split(',').map(|s| s.parse::<i32>().ok()).collect::<Option<_>>()?;
                program.uniform_i(name, &values)?;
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

}
