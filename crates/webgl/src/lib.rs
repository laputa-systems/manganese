#![forbid(unsafe_code)]

//! Single-sample WebGL1 RGBA8 context specialized to triangle.vert and nearest.frag.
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

const SIDE: usize = 16;
type Pixel = [u8; 4];

/// One 16 by 16 drawing buffer with a single bound texture and fixed program.
#[derive(Debug)]
pub struct Context {
    pixels: [[Pixel; SIDE]; SIDE],
    texture: Texture,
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

    fn nearest(&self, [u, v]: [i32; 2], denominator: i32) -> Pixel {
        let x = (u as usize * self.width / denominator as usize).min(self.width - 1);
        let y = (v as usize * self.height / denominator as usize).min(self.height - 1);
        let offset = 4 * (y * self.width + x);
        *self.rgba[offset..].first_chunk().expect("validated complete RGBA8 level")
    }
}

#[derive(Clone, Copy)]
struct Vertex {
    position: [i32; 2],
    uv: [i32; 2],
}

impl Vertex {
    fn new(point: [u8; 2], flip: [bool; 2]) -> Self {
        let position = point.map(|v| 2 * i32::from(v));
        let uv = std::array::from_fn(|i| if flip[i] { SIDE as i32 * 2 - position[i] } else { position[i] });
        Self { position, uv }
    }
}

fn edge(a: Vertex, b: Vertex, [x, y]: [i32; 2]) -> i32 {
    let [ax, ay] = a.position;
    let [bx, by] = b.position;
    (bx - ax) * (y - ay) - (by - ay) * (x - ax)
}

fn inclusive(a: Vertex, b: Vertex) -> bool {
    let [ax, ay] = a.position;
    let [bx, by] = b.position;
    by < ay || (by == ay && bx > ax)
}

impl Context {
    /// Initialize to transparent black, with depth, blending and dithering disabled.
    pub fn new(texture: Texture) -> Self {
        Self { texture, pixels: [[[0; 4]; SIDE]; SIDE] }
    }

    /// Replace the entire drawing buffer.
    pub fn clear(&mut self, color: Pixel) {
        self.pixels.fill([color; SIDE]);
    }

    /// Draw in lower-left window coordinates. The vertex buffer maps the viewport
    /// to the unit texture square, optionally reflecting either texture axis.
    /// Reject coordinates outside 0..=16 without changing the buffer.
    pub fn draw_triangle(&mut self, points: [[u8; 2]; 3], flip: [bool; 2]) -> Option<()> {
        if points.iter().flatten().any(|&v| usize::from(v) > SIDE) {
            return None;
        }
        let [a, mut b, mut c] = points.map(|point| Vertex::new(point, flip));
        let area = edge(a, b, c.position);
        if area == 0 { return Some(()); }
        if area < 0 { std::mem::swap(&mut b, &mut c); }
        let edges = [(b,c), (c,a), (a,b)];
        let threshold = edges.map(|(p,q)| i32::from(!inclusive(p,q)));
        for (y, row) in self.pixels.iter_mut().enumerate() {
            for (x, pixel) in row.iter_mut().enumerate() {
                let center = [2*x as i32 + 1, 2*y as i32 + 1];
                let weights = edges.map(|(p,q)| edge(p,q,center));
                if weights.iter().zip(threshold).any(|(&w, min)| w < min) { continue; }
                let [wa, wb, wc] = weights;
                let uv = std::array::from_fn(|i| wa*a.uv[i] + wb*b.uv[i] + wc*c.uv[i]);
                *pixel = self.texture.nearest(uv, area.abs() * 2 * SIDE as i32);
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
