#![forbid(unsafe_code)]

//! Single-sample WebGL1 RGBA8 context with straight-line ESSL 1.00 shaders.
//!
//! ```
//! use webgl::{Context, Texture};
//! # fn example() -> Option<()> {
//! let texel = [23, 42, 51, 255];
//! let mut gl = Context::new(Texture::rgba8(1, 1, &texel)?);
//! gl.draw_triangle([[0, 0], [16, 0], [0, 16]], [false; 2])?;
//! assert_eq!(gl.read_pixels([0, 0, 1, 1])?, texel);
//! # Some(())
//! # }
//! # assert!(example().is_some());
//! ```

mod shader;
pub use shader::Program;

const SIDE: usize = 16;
type Pixel = [u8; 4];

/// One 16 by 16 drawing buffer with a single bound texture.
#[derive(Debug)]
pub struct Context {
    pixels: [[Pixel; SIDE]; SIDE],
    texture: Texture,
    program: Program,
    depth: [[f32; SIDE]; SIDE],
    depth_range: [f32; 2],
    depth_test: bool,
    blend: bool,
    scissor: Option<[u8; 4]>,
}

/// A tightly packed RGBA8 level with NEAREST minification and magnification.
#[derive(Debug)]
pub struct Texture {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
}

impl Texture {
    /// Both dimensions must be in 1..=8 and the upload must fill the level exactly.
    pub fn rgba8(width: u8, height: u8, bytes: &[u8]) -> Option<Self> {
        let (width, height) = (usize::from(width), usize::from(height));
        if !(1..=8).contains(&width) || !(1..=8).contains(&height) || bytes.len() != width * height * 4 {
            return None;
        }
        Some(Self { width, height, rgba: bytes.to_vec() })
    }

    fn nearest(&self, [u, v]: [f32; 2]) -> Pixel {
        let x = ((u * self.width as f32) as usize).min(self.width - 1);
        let y = ((v * self.height as f32) as usize).min(self.height - 1);
        let offset = 4 * (y * self.width + x);
        *self.rgba[offset..].first_chunk().expect("validated complete RGBA8 level")
    }
}

fn edge([ax, ay]: [i32; 2], [bx, by]: [i32; 2], [x, y]: [i32; 2]) -> i32 {
    (bx - ax) * (y - ay) - (by - ay) * (x - ax)
}

fn inclusive([ax, ay]: [i32; 2], [bx, by]: [i32; 2]) -> bool {
    by < ay || (by == ay && bx > ax)
}

impl Context {
    /// Initialize to transparent black, with depth, blending and dithering disabled.
    pub fn new(texture: Texture) -> Self {
        let program = Program::link(include_str!("triangle.vert"), include_str!("nearest.frag")).unwrap();
        Self {
            texture, program, pixels: [[[0; 4]; SIDE]; SIDE],
            depth: [[1.; SIDE]; SIDE], depth_range: [0., 1.],
            depth_test: false, blend: false, scissor: None,
        }
    }

    /// Bind a linked program with its uploaded uniforms.
    pub fn use_program(&mut self, program: Program) {
        self.program = program;
    }

    /// Enable SRC_ALPHA, ONE_MINUS_SRC_ALPHA for both RGB and alpha.
    pub fn blend(&mut self, enabled: bool) { self.blend = enabled; }

    /// Enable LESS testing and depth writes together.
    pub fn depth_test(&mut self, enabled: bool) { self.depth_test = enabled; }

    /// Map normalized depth into a finite ordered interval in [0,1].
    pub fn depth_range(&mut self, near: f32, far: f32) -> Option<()> {
        if !(0.0..=far).contains(&near) || far > 1. { return None; }
        self.depth_range = [near, far];
        Some(())
    }

    /// Restrict draws and clears to [x,y,width,height] or disable scissoring.
    pub fn scissor(&mut self, rect: Option<[u8; 4]>) { self.scissor = rect; }

    fn bounds(&self) -> (std::ops::Range<usize>, std::ops::Range<usize>) {
        let [x,y,w,h] = self.scissor.unwrap_or([0,0,16,16]).map(usize::from);
        (x..(x+w).min(SIDE), y..(y+h).min(SIDE))
    }

    /// Clear color inside the current scissor.
    pub fn clear(&mut self, color: Pixel) {
        let (xs, ys) = self.bounds();
        for y in ys {
            for x in xs.clone() { self.pixels[y][x] = color; }
        }
    }

    /// Clear depth to one inside the current scissor.
    pub fn clear_depth(&mut self) {
        let (xs, ys) = self.bounds();
        for y in ys {
            for x in xs.clone() { self.depth[y][x] = 1.; }
        }
    }

    /// Draw in lower-left window coordinates. The vertex buffer maps the viewport
    /// to the unit texture square, optionally reflecting either texture axis.
    /// Reject coordinates outside 0..=16 without changing the buffer.
    pub fn draw_triangle(&mut self, points: [[u8; 2]; 3], flip: [bool; 2]) -> Option<()> {
        if points.iter().flatten().any(|&v| usize::from(v) > SIDE) {
            return None;
        }
        let positions = points.map(|p| p.map(|v| f32::from(v)/8. - 1.));
        let uv = points.map(|p| std::array::from_fn::<_, 2, _>(|i| {
            f32::from(if flip[i] { 16-p[i] } else { p[i] })/16.
        }));
        let attributes = [0,1,2].map(|i| [("position", &positions[i][..]), ("texcoord", &uv[i][..])]);
        self.draw_arrays(attributes.each_ref().map(|a| &a[..]))
    }

    /// Draw three attribute sets. Clip w must be one, z in range, and projected
    /// positions integral and inside the viewport. Invalid draws write no pixels.
    pub fn draw_arrays(&mut self, attributes: [&[(&str, &[f32])]; 3]) -> Option<()> {
        let mut positions = [[0; 2]; 3];
        let mut depths = [0.; 3];
        let mut varyings = [const { Vec::new() }; 3];
        for (i, inputs) in attributes.iter().enumerate() {
            let ([x,y,z,w], values) = self.program.vertex(&self.texture, inputs)?;
            if w != 1. || !(-1.0..=1.0).contains(&z) { return None; }
            let [near, far] = self.depth_range;
            depths[i] = near + (z+1.)*0.5*(far-near);
            for (dst, coord) in positions[i].iter_mut().zip([x,y]) {
                let window = (coord+1.)*8.;
                if !(0.0..=16.0).contains(&window) || window.fract() != 0. { return None; }
                *dst = 2 * window as i32;
            }
            varyings[i] = values;
        }
        let [a, mut b, mut c] = positions;
        let area = edge(a, b, c);
        if area == 0 { return Some(()); }
        if area < 0 {
            std::mem::swap(&mut b, &mut c);
            varyings.swap(1, 2);
            depths.swap(1, 2);
        }
        let inputs = varyings.each_ref().map(Vec::as_slice);
        let edges = [(b,c), (c,a), (a,b)];
        let threshold = edges.map(|(p,q)| i32::from(!inclusive(p,q)));
        let (xs, ys) = self.bounds();
        for y in ys {
            for x in xs.clone() {
                let center = [2*x as i32 + 1, 2*y as i32 + 1];
                let weights = edges.map(|(p,q)| edge(p,q,center));
                if weights.iter().zip(threshold).any(|(&w, min)| w < min) { continue; }
                if self.depth_test {
                    let z = (0..3).map(|i| weights[i] as f32 * depths[i]).sum::<f32>() / area.abs() as f32;
                    if z >= self.depth[y][x] { continue; }
                    self.depth[y][x] = z;
                }
                let pixel = &mut self.pixels[y][x];
                let mut color = self.program.fragment(&self.texture, inputs, weights, area.abs());
                if self.blend {
                    let alpha = color[3].clamp(0., 1.);
                    for (src, dst) in color.iter_mut().zip(*pixel) {
                        *src = src.clamp(0., 1.) * alpha + (f32::from(dst)/255.) * (1.-alpha);
                    }
                }
                *pixel = color.map(|v| (v*255.).round_ties_even() as u8);
            }
        }
        Some(())
    }

    /// Read an in-bounds, nonempty [x, y, width, height] rectangle, lowest row first.
    pub fn read_pixels(&self, [x, y, width, height]: [u8; 4]) -> Option<Vec<u8>> {
        let [x, y, width, height] = [x, y, width, height].map(usize::from);
        if width == 0 || height == 0 || x + width > SIDE || y + height > SIDE {
            return None;
        }
        let mut rgba = Vec::with_capacity(width * height * 4);
        for row in &self.pixels[y..y+height] {
            rgba.extend_from_slice(row[x..x+width].as_flattened());
        }
        Some(rgba)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagonal_ownership_is_independent_of_order_and_winding() {
        let texture = Texture::rgba8(2, 1, &[1,2,3,4, 5,6,7,8]).unwrap();
        let mut gl = Context::new(texture);
        for reverse in [false, true] {
            let mut draws = [
                ([[0,0], [16,0], [0,16]], [false, false]),
                ([[16,16], [0,16], [16,0]], [true, false]),
            ];
            if reverse { draws.reverse(); }
            gl.clear([0; 4]);
            for (mut points, flip) in draws {
                if reverse { points.reverse(); }
                gl.draw_triangle(points, flip).unwrap();
            }
            assert_eq!(gl.read_pixels([0,14,1,2]).unwrap(), [1,2,3,4, 5,6,7,8]);
        }
    }

    #[test]
    fn invalid_and_degenerate_draws_preserve_the_buffer() {
        assert!(Texture::rgba8(2, 1, &[0; 7]).is_none());
        let mut gl = Context::new(Texture::rgba8(1, 1, &[255; 4]).unwrap());
        gl.clear([42; 4]);
        assert!(gl.draw_triangle([[0,0], [17,0], [0,16]], [false; 2]).is_none());
        gl.draw_triangle([[0,0], [2,2], [8,8]], [false; 2]).unwrap();
        assert_eq!(gl.read_pixels([0,0,16,16]).unwrap(), [42; 1024]);
        assert!(gl.read_pixels([15,15,1,2]).is_none());
    }
}
