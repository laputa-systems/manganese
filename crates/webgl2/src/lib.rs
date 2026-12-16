#![forbid(unsafe_code)]

//! Bounded WebGL2 instanced draws on the WebGL CPU rasterizer.
//!
//! ```
//! // A single red point over a black clear, sampling the untouched corner.
//! let mut draw = vec![1, 1, 0, 1, 0, 0, 0, 0, 1, 1, 0, 0, 0, 255,
//!                     2, 0, 0, 0, 2, 0, 0, 1, 1, 0, 8, 1];
//! draw.extend([0f32, 0., 1.].into_iter().flat_map(f32::to_le_bytes));
//! assert_eq!(webgl2::render(&draw).unwrap(), [1, 0, 0, 0, 255]);
//! ```

use webgl::{Context, Primitive, Program, Texture};

/// Maximum size in bytes of one MGB1 request payload.
pub const MAX_RECORD: usize = 4096;

struct Attribute {
    size: usize,
    stride: usize,
    offset: usize,
    divisor: usize,
}

impl Attribute {
    fn decode([size, stride, offset, divisor]: [u8; 4]) -> Option<Self> {
        if !(1..=4).contains(&size) || stride > 64 || stride % 4 != 0 || offset % 4 != 0 {
            return None;
        }
        Some(Self {
            size: size.into(),
            stride: if stride == 0 { size.into() } else { (stride / 4).into() },
            offset: (offset / 4).into(),
            divisor: divisor.into(),
        })
    }

    fn fetch<'data>(&self, buffer: &'data [f32], index: usize) -> Option<&'data [f32]> {
        let row = index.checked_div(self.divisor).unwrap_or(index);
        let start = self.offset + self.stride * row;
        buffer.get(start..start + self.size)
    }
}

fn program(instance_color: bool) -> Option<Program> {
    let color = if instance_color {
        "color + vec4(instance_id * 0.125, 0., 0., 0.)"
    } else {
        "color"
    };
    let mut program = Program::link(
        &format!("attribute vec2 pos, shift;
                  attribute vec4 color;
                  attribute float instance_id;
                  varying highp vec4 tint;
                  void main() {{
                      gl_Position = vec4(pos + shift, 0., 1.);
                      gl_PointSize = 1.;
                      tint = {color};
                  }}"),
        "precision highp float; varying highp vec4 tint; void main() { gl_FragColor = tint; }",
    )?;
    for (location, name) in ["pos", "shift", "color"].iter().enumerate() {
        program.bind_attrib_location(location, name)?;
    }
    if instance_color {
        program.bind_attrib_location(3, "instance_id")?;
    }
    Some(program)
}

/// Returns a success byte and bottom-up RGBA8 pixels, or None for a refused record.
pub fn render(request: &[u8]) -> Option<Vec<u8>> {
    if request.len() > MAX_RECORD {
        return None;
    }
    let (header, request) = request.split_first_chunk()?;
    let [shader, instances, mode, count, index_count, width] = *header;
    if !matches!(shader, 1 | 2) || !(1..=5).contains(&instances)
        || !matches!((index_count, width), (0, 0) | (1.., 1 | 2))
    {
        return None;
    }
    let topology = match mode {
        0 => Primitive::Points,
        1 => Primitive::Lines,
        2 => Primitive::LineStrip,
        3 => Primitive::LineLoop,
        4 => Primitive::Triangles,
        5 => Primitive::TriangleStrip,
        6 => Primitive::TriangleFan,
        _ => return None,
    };
    let (read, request) = request.split_first_chunk()?;
    let (clear, request) = request.split_first_chunk()?;
    let (pos, request) = request.split_first_chunk()?;
    let (shift, request) = request.split_first_chunk()?;
    let (color, request) = request.split_first_chunk()?;
    let pos = Attribute::decode(*pos)?;
    let shift = Attribute::decode(*shift)?;
    let color = Attribute::decode(*color)?;
    if pos.size != 2 || pos.divisor != 0 || shift.size != 2 || shift.divisor == 0 || color.divisor == 0 {
        return None;
    }
    let index_bytes = usize::from(index_count) * usize::from(width);
    let (data, elements) = request.split_at_checked(request.len().checked_sub(index_bytes)?)?;
    let (words, tail) = data.as_chunks::<4>();
    if words.is_empty() || !tail.is_empty() {
        return None;
    }
    let buffer: Vec<_> = words.iter().copied().map(f32::from_le_bytes).collect();
    if buffer.iter().any(|v| !(-1.0..=1.0).contains(v) || (v * 16.).fract() != 0.) {
        return None;
    }
    let (indices, restart): (Vec<usize>, usize) = match width {
        0 => ((0..usize::from(count)).collect(), usize::MAX),
        1 => (elements.iter().copied().map(usize::from).collect(), 255),
        _ => (elements.as_chunks::<2>().0.iter().map(|pair| usize::from(u16::from_le_bytes(*pair))).collect(), 65535),
    };
    let mut gl = Context::new(Texture::rgba8(1, 1, &[0, 0, 0, 255])?);
    gl.use_program(program(shader == 2)?);
    gl.clear(*clear);
    for instance in 0..usize::from(instances) {
        let offset = shift.fetch(&buffer, instance)?;
        let tint = color.fetch(&buffer, instance)?;
        let id = [instance as f32];
        for segment in indices.split(|&index| index == restart).filter(|s| !s.is_empty()) {
            let mut vertices = Vec::with_capacity(segment.len());
            for &index in segment {
                let point = pos.fetch(&buffer, index)?;
                vertices.push([(0, point), (1, offset), (2, tint), (3, &id[..])]);
            }
            let inputs: Vec<_> = vertices.iter().map(|v| &v[..]).collect();
            gl.draw_primitives_by_location(topology, &inputs)?;
        }
    }
    let mut output = vec![1];
    output.extend(gl.read_pixels(*read)?);
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::render;

    fn quad() -> Vec<u8> {
        let mut data = vec![2, 2, 5, 4, 0, 0, 7, 7, 1, 1, 11, 22, 33, 44,
                            2, 0, 0, 0, 2, 0, 32, 2, 2, 0, 40, 1];
        for f in [-1f32, -1., 1., -1., -1., 1., 1., 1., 0., 0., 1., 0., 0., 1.] {
            data.extend(f.to_le_bytes());
        }
        data
    }

    #[test]
    fn instance_order_id_and_default_components() {
        let mut data = quad();
        assert_eq!(render(&data).unwrap(), [1, 32, 255, 0, 255]);
        data[0] = 1;
        assert_eq!(render(&data).unwrap(), [1, 0, 255, 0, 255]);
        data[1] = 1;
        assert_eq!(render(&data).unwrap(), [1, 255, 0, 0, 255]);
    }

    #[test]
    fn restart_discards_partial_strips_and_large_indices_fail() {
        let mut data = quad();
        data[4..6].copy_from_slice(&[5, 2]);
        for index in [0u16, 1, 65535, 2, 3] {
            data.extend(index.to_le_bytes());
        }
        assert_eq!(render(&data).unwrap(), [1, 11, 22, 33, 44]);
        *data.last_mut().unwrap() = 1;
        assert!(render(&data).is_none());
    }

    #[test]
    fn malformed_buffers_and_layouts_are_refused() {
        let data = quad();
        for n in 0..data.len() {
            assert!(render(&data[..n]).is_none());
        }
        for (at, bad) in [(0, 3), (1, 6), (2, 7), (8, 0), (15, 3), (17, 1), (21, 0)] {
            let mut request = data.clone();
            request[at] = bad;
            assert!(render(&request).is_none());
        }
        for value in [f32::NAN, f32::INFINITY, 0.03, 2.] {
            let mut request = data.clone();
            request[26..30].copy_from_slice(&value.to_le_bytes());
            assert!(render(&request).is_none());
        }
    }
}
