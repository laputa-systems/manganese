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

/// One 16 by 16 drawing buffer with two texture units.
#[derive(Debug)]
pub struct Context {
    pixels: [[Pixel; SIDE]; SIDE],
    textures: [Option<Texture>; 2],
    program: Program,
    depth: [[f32; SIDE]; SIDE],
    depth_range: [f32; 2],
    depth_test: bool,
    blend: bool,
    scissor: Option<[u8; 4]>,
}

/// Base level filtering for both minification and magnification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter { Nearest, Linear }

/// Texture addressing for a normalized coordinate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wrap { Clamp, Repeat, MirroredRepeat }

impl Wrap {
    fn index(self, i: i32, size: usize) -> usize {
        let n = size as i32;
        match self {
            Self::Clamp => i.clamp(0, n-1) as usize,
            Self::Repeat => i.rem_euclid(n) as usize,
            Self::MirroredRepeat => {
                let j = i.rem_euclid(2*n);
                j.min(2*n-1-j) as usize
            }
        }
    }
}

/// A tightly packed RGBA8 level, initially NEAREST and CLAMP_TO_EDGE.
#[derive(Debug)]
pub struct Texture {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
    filter: Filter,
    wrap: [Wrap; 2],
}

impl Texture {
    /// Both dimensions must be in 1..=8 and the upload must fill the level exactly.
    pub fn rgba8(width: u8, height: u8, bytes: &[u8]) -> Option<Self> {
        let (width, height) = (usize::from(width), usize::from(height));
        if !(1..=8).contains(&width) || !(1..=8).contains(&height) || bytes.len() != width * height * 4 {
            return None;
        }
        Some(Self { width, height, rgba: bytes.to_vec(), filter: Filter::Nearest, wrap: [Wrap::Clamp; 2] })
    }

    /// WebGL1 restricts non-power-of-two levels to clamp on both axes.
    pub fn sampling(&mut self, filter: Filter, wrap: [Wrap; 2]) -> Option<()> {
        if wrap != [Wrap::Clamp; 2] && !(self.width.is_power_of_two() && self.height.is_power_of_two()) {
            return None;
        }
        self.filter = filter;
        self.wrap = wrap;
        Some(())
    }

    fn texel(&self, x: i32, y: i32) -> Pixel {
        let x = self.wrap[0].index(x, self.width);
        let y = self.wrap[1].index(y, self.height);
        let offset = 4 * (y * self.width + x);
        *self.rgba[offset..].first_chunk().expect("validated complete RGBA8 level")
    }

    fn sample(&self, [u,v]: [f32; 2]) -> [f32; 4] {
        let coordinate = |coord: f32, mode| match mode {
            Wrap::Repeat => coord - coord.floor(),
            Wrap::Clamp => coord.clamp(0., 1.),
            Wrap::MirroredRepeat => (coord - 2.*(coord*0.5).round_ties_even()).abs(),
        };
        let x = coordinate(u, self.wrap[0]) * self.width as f32;
        let y = coordinate(v, self.wrap[1]) * self.height as f32;
        if self.filter == Filter::Nearest {
            return self.texel(x.floor() as i32, y.floor() as i32).map(|c| f32::from(c) * (1./255.));
        }
        let x = x - 0.5;
        let y = y - 0.5;
        let i = x.floor() as i32;
        let j = y.floor() as i32;
        let row = |line| {
            let left = self.texel(i, line);
            let right = self.texel(i.saturating_add(1), line);
            std::array::from_fn::<_, 4, _>(|k| {
                let a = f32::from(left[k]);
                a + (x-x.floor()) * (f32::from(right[k])-a)
            })
        };
        let low = row(j);
        let high = row(j.saturating_add(1));
        std::array::from_fn(|k| (low[k] + (y-y.floor()) * (high[k]-low[k])) * (1./255.))
    }
}

fn attributes(point: [u8; 2], flip: [bool; 2]) -> Option<([f32; 2], [f32; 2])> {
    if point.iter().any(|&v| v > 16) { return None; }
    let position = point.map(|v| f32::from(v)/8. - 1.);
    let uv = std::array::from_fn(|i| f32::from(if flip[i] { 16-point[i] } else { point[i] })/16.);
    Some((position, uv))
}

fn edge([ax, ay]: [i32; 2], [bx, by]: [i32; 2], [x, y]: [i32; 2]) -> i32 {
    (bx - ax) * (y - ay) - (by - ay) * (x - ax)
}

fn inclusive([ax, ay]: [i32; 2], [bx, by]: [i32; 2]) -> bool {
    by < ay || (by == ay && bx > ax)
}

/// Triangle assembly order for indexed draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Primitive { Triangles, TriangleStrip, TriangleFan }

/// WebGL1 element array data in native component order.
#[derive(Clone, Copy, Debug)]
pub enum Elements<'a> { Bytes(&'a [u8]), Shorts(&'a [u16]) }

struct Vertex {
    position: [i32; 2],
    depth: f32,
    varyings: Vec<f32>,
}

struct Plane {
    origin: [i32; 2],
    coefficients: Vec<[f32; 3]>,
}

impl Plane {
    fn setup(p: [[i32; 2]; 3], values: [&[f32]; 3]) -> Self {
        let y = p.map(|xy| xy[1]);
        let min = y[0].min(y[1]).min(y[2]);
        let a = (2 + usize::from(min == y[0]) + 2*usize::from(min == y[1])) % 3;
        let b = (a+1)%3;
        let c = (a+2)%3;
        let delta = |i: usize| [(p[i][0]-p[a][0]) as f32, (p[i][1]-p[a][1]) as f32];
        let [x1,y1] = delta(b);
        let [x2,y2] = delta(c);
        let inv = (x1*y2-x2*y1).recip();
        let dx = [(y1-y2)*inv, y2*inv, -y1*inv];
        let dy = [(x2-x1)*inv, -x2*inv, x1*inv];
        let mut coefficients = vec![[dx[0]+dx[1]+dx[2],dy[0]+dy[1]+dy[2],1.]];
        for i in 0..values[a].len() {
            let sum = |v: [f32; 3]| values[a][i]*v[0] + values[b][i]*v[1] + values[c][i]*v[2];
            coefficients.push([sum(dx), sum(dy), values[a][i]]);
        }
        Self { origin: p[a], coefficients }
    }

    fn at(&self, center: [i32; 2]) -> impl Iterator<Item=f32> + '_ {
        let x = (center[0] - self.origin[0]) as f32;
        let y = (center[1] - self.origin[1]) as f32;
        let eval = move |&[a,b,c]: &[f32;3]| x*a + (c+y*b);
        let rhw = eval(&self.coefficients[0]).recip();
        self.coefficients[1..].iter().map(move |v| eval(v)*rhw)
    }
}

impl Context {
    /// Initialize to transparent black, with depth, blending and dithering disabled.
    pub fn new(texture: Texture) -> Self {
        let program = Program::link(include_str!("triangle.vert"), include_str!("nearest.frag")).unwrap();
        Self {
            textures: [Some(texture), None], program, pixels: [[[0; 4]; SIDE]; SIDE],
            depth: [[1.; SIDE]; SIDE], depth_range: [0., 1.],
            depth_test: false, blend: false, scissor: None,
        }
    }

    /// Bind a linked program with its uploaded uniforms.
    pub fn use_program(&mut self, program: Program) {
        self.program = program;
    }

    /// Replace the level bound to unit zero or one.
    pub fn bind_texture(&mut self, unit: usize, texture: Texture) -> Option<()> {
        *self.textures.get_mut(unit)? = Some(texture);
        Some(())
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
        let [a,b,c] = points.map(|point| attributes(point, flip));
        let data = [a?,b?,c?];
        let attributes = data.each_ref().map(|(pos,uv)| [("position", &pos[..]), ("texcoord", &uv[..])]);
        self.draw_arrays(attributes.each_ref().map(|a| &a[..]))
    }

    /// Draw three attribute sets. Clip w must be one, z in range, and projected
    /// positions integral and inside the viewport. Invalid draws write no pixels.
    pub fn draw_arrays(&mut self, attributes: [&[(&str, &[f32])]; 3]) -> Option<()> {
        let [a,b,c] = attributes;
        let vertices = [self.vertex(a)?, self.vertex(b)?, self.vertex(c)?];
        self.rasterize(vertices.each_ref());
        Some(())
    }

    /// Draw indexed triangles with the same position and texcoord mapping as
    /// draw_triangle. Validate the entire element array before writing pixels.
    pub fn draw_elements(&mut self, mode: Primitive, points: &[[u8; 2]], flip: [bool; 2],
                         elements: Elements<'_>) -> Option<()> {
        let indices: Vec<usize> = match elements {
            Elements::Bytes(bytes) => bytes.iter().copied().map(usize::from).collect(),
            Elements::Shorts(words) => words.iter().copied().map(usize::from).collect(),
        };
        let Some(&last) = indices.iter().max() else { return Some(()) };
        if last >= points.len() { return None; }
        let mut vertices = Vec::with_capacity(last+1);
        vertices.resize_with(last+1, || None);
        for &index in &indices {
            if vertices[index].is_some() { continue; }
            let point = points[index];
            let (position, uv) = attributes(point, flip)?;
            vertices[index] = Some(self.vertex(&[("position", &position), ("texcoord", &uv)])?);
        }
        let mut draw = |order: [usize; 3]| {
            self.rasterize(order.map(|i| vertices[i].as_ref().expect("validated element")));
        };
        match mode {
            Primitive::Triangles => {
                for &triangle in indices.as_chunks::<3>().0 { draw(triangle); }
            }
            Primitive::TriangleStrip => {
                for (i, triple) in indices.array_windows::<3>().enumerate() {
                    draw([triple[i%2], triple[1-i%2], triple[2]]);
                }
            }
            Primitive::TriangleFan => {
                for &[a,b] in indices[1..].array_windows::<2>() { draw([indices[0],a,b]); }
            }
        }
        Some(())
    }

    fn vertex(&mut self, inputs: &[(&str, &[f32])]) -> Option<Vertex> {
        let ([x,y,z,w], varyings) = self.program.vertex(&self.textures, inputs)?;
        if w != 1. || !(-1.0..=1.0).contains(&z) { return None; }
        let [near, far] = self.depth_range;
        let depth = near + (z+1.)*0.5*(far-near);
        let mut position = [0; 2];
        for (dst, coord) in position.iter_mut().zip([x,y]) {
            let window = (coord+1.)*8.;
            if !(0.0..=16.0).contains(&window) || window.fract() != 0. { return None; }
            *dst = 2 * window as i32;
        }
        Some(Vertex { position, depth, varyings })
    }

    fn rasterize(&mut self, vertices: [&Vertex; 3]) {
        let positions = vertices.map(|v| v.position);
        let mut depths = vertices.map(|v| v.depth);
        let [a, mut b, mut c] = positions;
        let area = edge(a, b, c);
        if area == 0 { return; }
        let plane = Plane::setup(positions, vertices.map(|v| v.varyings.as_slice()));
        if area < 0 {
            std::mem::swap(&mut b, &mut c);
            depths.swap(1, 2);
        }
        let edges = [(b,c), (c,a), (a,b)];
        let threshold = edges.map(|(p,q)| i32::from(!inclusive(p,q)));
        let (xs, ys) = self.bounds();
        for y in ys {
            for x in xs.clone() {
                let center = [2*x as i32 + 1, 2*y as i32 + 1];
                let weights = edges.map(|(p,q)| edge(p,q,center));
                if weights.iter().zip(threshold).any(|(&w, min)| w < min) { continue; }
                let Some(mut color) = self.program.fragment(&self.textures, plane.at(center)) else { continue };
                if self.depth_test {
                    let z = (0..3).map(|i| weights[i] as f32 * depths[i]).sum::<f32>() / area.abs() as f32;
                    if z >= self.depth[y][x] { continue; }
                    self.depth[y][x] = z;
                }
                let pixel = &mut self.pixels[y][x];
                if self.blend {
                    let alpha = color[3].clamp(0., 1.);
                    for (src, dst) in color.iter_mut().zip(*pixel) {
                        let destination = f32::from(u16::from(dst)*257) * (1./65535.);
                        *src = src.clamp(0., 1.) * alpha + destination * (1.-alpha);
                    }
                }
                *pixel = color.map(|v| (v*255.).round_ties_even() as u8);
            }
        }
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
    fn fractional_source_alpha_rounds_blended_red_to_even() {
        let base = Texture::rgba8(1, 1, &[26,93,239,14]).unwrap();
        let mut gl = Context::new(base);
        let mut program = Program::link(include_str!("triangle.vert"), include_str!("dual.frag")).unwrap();
        program.sampler("detail", 1).unwrap();
        gl.use_program(program);
        let mut detail = Texture::rgba8(4,1,&[0,0,0,0, 0,0,0,0, 0,0,0,148, 0,0,0,149]).unwrap();
        detail.sampling(Filter::Linear, [Wrap::Repeat, Wrap::MirroredRepeat]).unwrap();
        gl.bind_texture(1, detail).unwrap();
        gl.clear([8,163,236,39]);
        gl.blend(true);
        gl.draw_triangle([[6,5],[12,16],[0,12]], [false;2]).unwrap();
        assert_eq!(gl.read_pixels([10,14,1,1]).unwrap()[0], 18);
    }

    #[test]
    fn late_bad_index_rejects_the_whole_draw() {
        let mut gl = Context::new(Texture::rgba8(1,1,&[255;4]).unwrap());
        let quad = [[0,0],[16,0],[16,16],[0,16]];
        let indices = Elements::Shorts(&[0,1,2,0,2,259]);
        assert!(gl.draw_elements(Primitive::Triangles, &quad, [false;2], indices).is_none());
        assert_eq!(gl.read_pixels([0,0,16,16]).unwrap(), [0;1024]);
    }

    #[test]
    fn linear_filter_preserves_half_texel_precision_at_repeat_seams() {
        let mut texture = Texture::rgba8(2, 1, &[234,234,234,234, 164,164,164,164]).unwrap();
        texture.sampling(Filter::Linear, [Wrap::Repeat, Wrap::MirroredRepeat]).unwrap();
        for u in [0.375, -0.875, 1.125] {
            assert_eq!(texture.sample([u, -0.5]), [216.5 * (1./255.); 4]);
        }
        let mut npot = Texture::rgba8(1, 3, &[0;12]).unwrap();
        assert!(npot.sampling(Filter::Linear, [Wrap::Repeat; 2]).is_none());
    }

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
