#![forbid(unsafe_code)]

use std::io::{self, Read, Write};
use webgl::{Context, Filter, Program, Texture, Wrap};

const MAX_RECORD: usize = 512;

fn render(request: &[u8]) -> Option<Vec<u8>> {
    let (&[w,h,x,y,rw,rh,r,g,b,a], body) = request.split_first_chunk()?;
    let transformed = w & 128 != 0;
    let state = w & 64 != 0;
    let dual = w & 32 != 0;
    if transformed && dual { return None; }
    let w = w & 31;
    let (rgba, draws) = body.split_at_checked(4 * usize::from(w) * usize::from(h))?;
    let mut context = Context::new(Texture::rgba8(w, h, rgba)?);
    if dual {
        let mut program = Program::link(include_str!("triangle.vert"), include_str!("dual.frag"))?;
        program.sampler("detail", 1)?;
        let pixels: Vec<_> = rgba.iter().rev().copied().cycle().take(64).collect();
        let mut detail = Texture::rgba8(4, 4, &pixels)?;
        detail.sampling(Filter::Linear, [Wrap::Repeat, Wrap::MirroredRepeat])?;
        context.bind_texture(1, detail)?;
        context.use_program(program);
    }
    if transformed {
        let mut program = Program::link(include_str!("transform.vert"), include_str!("modulate.frag"))?;
        program.uniform("transform", &[0.,1.,0.,0., -1.,0.,0.,0., 0.,0.,1.,0., 0.,0.,0.,1.])?;
        program.uniform("tint", &[r,g,b,a].map(|v| f32::from(v)/256.))?;
        program.uniform("probe", &[-1., 1.0001220703125, 1., 0.9998779296875])?;
        context.use_program(program);
    }
    context.clear([r,g,b,a]);
    let (triangles, tail) = draws.as_chunks::<7>();
    if !tail.is_empty() { return None; }
    for &[flags, ax, ay, bx, by, cx, cy] in triangles {
        if flags > if state { 127 } else { 3 } { return None; }
        if state {
            context.blend(flags & 4 != 0);
            context.depth_test(flags & 8 != 0);
            context.scissor((flags & 16 != 0).then_some([r%16,g%16,b%17,a%17]));
            let z = f32::from(flags >> 5) / 4.;
            context.depth_range(z, z)?;
        }
        context.draw_triangle([[ax,ay], [bx,by], [cx,cy]], [flags & 1 != 0, flags & 2 != 0])?;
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
