#![forbid(unsafe_code)]

//! Single-sample WebGL1 RGBA8 context with bounded ESSL 1.00 shaders.
//!
//! Each draw runs under a per-draw budget of 6,000,000 weighted work units;
//! V15's cached full-screen quad costs 1,342,668 units. A draw that exhausts
//! the budget is rolled back atomically. A shader whose uncached per-fragment
//! work exceeds the budget fails atomically with status only, a deliberate
//! divergence from Hydrogen, whose SwiftShader backend has no such budget.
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

mod essl;
mod output;
mod shader;
#[doc(inline)]
pub use output::{Blend, DepthFunc, Equation, Factor};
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
    operations: [Blend;2],
    constant: [f32;4],
    comparison: DepthFunc,
    write_depth: bool,
    channels: [bool;4],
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

    pub(crate) fn filter_taps(&self) -> usize {
        match self.filter {
            Filter::Nearest => 1,
            Filter::Linear => 4,
        }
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
        if self.filter == Filter::Nearest {
            let index = |coord, mode, size: usize| {
                let fixed = (coordinate(coord, mode) * 65536.).min(65535.) as usize;
                ((fixed * size) >> 16) as i32
            };
            return self.texel(index(u, self.wrap[0], self.width), index(v, self.wrap[1], self.height))
                .map(|c| f32::from(c) * (1./255.));
        }
        let x = coordinate(u, self.wrap[0]) * self.width as f32;
        let y = coordinate(v, self.wrap[1]) * self.height as f32;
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

fn reciprocal(w: f32) -> f32 {
    if w == 0. { 1. } else { w.recip() }
}

const SUBPIXELS: i32 = 16;
const INDEX_FETCH_WORK: usize = 1;
const INDEX_TABLE_WORK: usize = 1;
const VERTEX_STORE_WORK: usize = 4;
const LOCATION_TABLE_WORK: usize = 16;
const LOCATION_ENTRY_WORK: usize = 5;
const PRIMITIVE_WORK: usize = 8;
const CLIP_BASE_WORK: usize = 16;
const CLIP_VERTEX_WORK: usize = 2;
const PLANE_SETUP_WORK: usize = 16;
const PLANE_VARYING_WORK: usize = 4;
const COVERAGE_WORK: usize = 2;

fn project([x,y,_,w]: [f32; 4]) -> [i32; 2] {
    [x,y].map(|v| ((7.5 + v*reciprocal(w)*8.)*SUBPIXELS as f32).round_ties_even() as i32)
}

fn clip(mut polygon: Vec<[f32; 4]>) -> Vec<[i32; 2]> {
    for (axis, sign) in [(2,1.), (2,-1.), (0,1.), (0,-1.), (1,-1.), (1,1.)] {
        let distance = |v: [f32; 4]| v[3] + sign*v[axis];
        if polygon.iter().all(|&v| distance(v) >= 0.) { continue; }
        let mut next = Vec::with_capacity(polygon.len()+1);
        for (&a,&b) in polygon.iter().zip(polygon.iter().cycle().skip(1)) {
            let (da,db) = (distance(a),distance(b));
            if da >= 0. { next.push(a); }
            if da < 0. && db > 0. || da > 0. && db < 0. {
                let inv = (db-da).recip();
                next.push(std::array::from_fn(|k| (db*a[k]-da*b[k])*inv));
            }
        }
        polygon = next;
    }
    polygon.into_iter().map(project).collect()
}

fn covers(polygon: &[[i32; 2]], [x,y]: [i32; 2]) -> bool {
    let mut inside = false;
    for (&[ax,ay], &[bx,by]) in polygon.iter().zip(polygon.iter().cycle().skip(1)) {
        if (ay > y) != (by > y) {
            let side = (bx-ax)*(y-ay) - (by-ay)*(x-ax);
            if (side > 0 && by > ay) || (side < 0 && by < ay) { inside = !inside; }
        }
    }
    inside
}

/// Primitive assembly order for indexed draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Primitive { Points, Lines, LineStrip, LineLoop, Triangles, TriangleStrip, TriangleFan }

/// WebGL1 element array data in native component order.
#[derive(Clone, Copy, Debug)]
pub enum Elements<'a> { Bytes(&'a [u8]), Shorts(&'a [u16]) }

struct Vertex {
    size: f32,
    clip: [f32; 4],
    varyings: Vec<f32>,
}

struct Plane {
    origin: [i32; 2],
    depth: [f32; 3],
    coefficients: Vec<[f32; 3]>,
}

impl Plane {
    fn setup(vertices: [&Vertex; 3], [near,far]: [f32; 2], mode: Primitive) -> Self {
        let mut p = vertices.map(|v| project(v.clip));
        let w = vertices.map(|v| v.clip[3]);
        let values = vertices.map(|v| v.varyings.as_slice());
        let y = vertices.map(|v| v.clip[1]);
        let min = y[0].min(y[1]).min(y[2]);
        let first = (2 + usize::from(min == y[0]) + 2*usize::from(min == y[1])) % 3;
        let max = w[0].max(w[1]).max(w[2]);
        let a = match mode {
            Primitive::Lines => {
                let [x,y] = p[1];
                p[2] = [x.wrapping_add(y.wrapping_sub(p[0][1])), y.wrapping_add(p[0][0].wrapping_sub(x))];
                0
            }
            Primitive::Points => 0,
            _ => (first + usize::from(max == w[(first+1)%3]) + 2*usize::from(max == w[(first+2)%3])) % 3,
        };
        let b = (a+1)%3;
        let c = (a+2)%3;
        let delta = |i: usize| std::array::from_fn(|j| p[i][j].wrapping_sub(p[a][j]) as f32 / SUBPIXELS as f32);
        let [u,v] = delta(b);
        let [s,t] = delta(c);
        let (x1,y1,x2,y2) = (w[b]*u,w[b]*v,w[c]*s,w[c]*t);
        let area = x1*y2-x2*y1;
        let inv = if area == 0. { 0. } else { area.recip() };
        let r = reciprocal(w[a]);
        let dx = [(y1*w[c]-y2*w[b])*(inv*r), y2*inv, -y1*inv];
        let dy = [(x2*w[b]-x1*w[c])*(inv*r), -x2*inv, x1*inv];
        let mut coefficients = vec![[dx[0]+dx[1]+dx[2],dy[0]+dy[1]+dy[2],r]];
        for i in 0..values[a].len() {
            let sum = |v: [f32; 3]| values[a][i]*v[0] + values[b][i]*v[1] + values[c][i]*v[2];
            coefficients.push([sum(dx), sum(dy), values[a][i]*r]);
        }
        let z = vertices.map(|v| (v.clip[2]+v.clip[3])*0.5*reciprocal(v.clip[3]));
        let d = if mode == Primitive::Points { 0. } else { (far-near)/(u*t-s*v) };
        let (z1,z2) = (z[b]-z[a],z[c]-z[a]);
        let depth = [(t*z1-v*z2)*d, (u*z2-s*z1)*d, z[a]*(far-near)+near];
        Self { origin: p[a], coefficients, depth }
    }

    fn at(&self, center: [i32; 2]) -> (f32, f32, impl Iterator<Item=f32> + '_) {
        let x = center[0].wrapping_sub(self.origin[0]) as f32 / SUBPIXELS as f32;
        let y = center[1].wrapping_sub(self.origin[1]) as f32 / SUBPIXELS as f32;
        let eval = move |&[a,b,c]: &[f32;3]| x*a + (c+y*b);
        let rhw_inv = eval(&self.coefficients[0]);
        let rhw = rhw_inv.recip();
        (eval(&self.depth), rhw_inv, self.coefficients[1..].iter().map(move |v| eval(v)*rhw))
    }
}

impl Context {
    /// Initialize to transparent black, with depth, blending and dithering disabled.
    pub fn new(texture: Texture) -> Self {
        let program = Program::link(include_str!("triangle.vert"), include_str!("nearest.frag")).unwrap();
        Self {
            textures: [Some(texture), None], program, pixels: [[[0; 4]; SIDE]; SIDE],
            depth: [[1.; SIDE]; SIDE], depth_range: [0., 1.],
            operations: [Blend::SOURCE_ALPHA;2], constant: [0.;4],
            comparison: DepthFunc::Less, write_depth: true, channels: [true;4],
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

    /// Toggle blending, initially SRC_ALPHA and ONE_MINUS_SRC_ALPHA.
    pub fn blend(&mut self, enabled: bool) { self.blend = enabled; }

    /// Toggle depth testing, initially LESS with writes enabled.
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
            for x in xs.clone() { self.write_color(x, y, color); }
        }
    }

    /// Clear depth to one inside the current scissor.
    pub fn clear_depth(&mut self) {
        if !self.write_depth { return; }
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

    /// Draw three attribute sets with finite homogeneous positions.
    pub fn draw_arrays(&mut self, attributes: [&[(&str, &[f32])]; 3]) -> Option<()> {
        self.draw_primitives(Primitive::Triangles, &attributes)
    }

    fn atomic_draw(&mut self, draw: impl FnOnce(&mut Self) -> Option<()>) -> Option<()> {
        let pixels = self.pixels;
        let depth = self.depth;
        let result = draw(self);
        if result.is_none() {
            self.pixels = pixels;
            self.depth = depth;
        }
        result
    }

    /// Validate all vertices before assembling non-indexed primitives in input order.
    pub fn draw_primitives(&mut self, mode: Primitive, attributes: &[&[(&str, &[f32])]]) -> Option<()> {
        self.atomic_draw(|gl| {
            gl.program.begin_draw();
            let mut vertices = Vec::new();
            for inputs in attributes {
                if !gl.program.charge_draw_work(VERTEX_STORE_WORK) {
                    return None;
                }
                vertices.push(gl.vertex(inputs)?);
            }
            gl.assemble(mode, vertices.len(), |i| i, |i| &vertices[i]);
            (!gl.program.draw_exhausted()).then_some(())
        })
    }

    /// Draw indexed primitives with the same position and texcoord mapping as
    /// draw_triangle. Validate the entire element array before writing pixels.
    pub fn draw_elements(&mut self, mode: Primitive, points: &[[u8; 2]], flip: [bool; 2],
                         elements: Elements<'_>) -> Option<()> {
        self.atomic_draw(|gl| {
            gl.program.begin_draw();
            let count = match elements {
                Elements::Bytes(bytes) => bytes.len(),
                Elements::Shorts(words) => words.len(),
            };
            if count > 0 && !gl.program.charge_draw_work(count.saturating_mul(INDEX_FETCH_WORK)) {
                return None;
            }
            let indices: Vec<usize> = match elements {
                Elements::Bytes(bytes) => bytes.iter().copied().map(usize::from).collect(),
                Elements::Shorts(words) => words.iter().copied().map(usize::from).collect(),
            };
            let Some(&last) = indices.iter().max() else { return Some(()) };
            if last >= points.len() { return None; }
            if !gl.program.charge_draw_work(last.saturating_add(1).saturating_mul(INDEX_TABLE_WORK)) {
                return None;
            }
            let mut vertices: Vec<Option<Vertex>> = Vec::with_capacity(last + 1);
            vertices.resize_with(last + 1, || None);
            for &index in &indices {
                if vertices[index].is_some() { continue; }
                let point = points[index];
                let (position, uv) = attributes(point, flip)?;
                vertices[index] = Some(gl.vertex(&[("position", &position), ("texcoord", &uv)])?);
            }
            gl.assemble(mode, indices.len(), |i| indices[i], |i| vertices[i].as_ref().expect("validated element"));
            (!gl.program.draw_exhausted()).then_some(())
        })
    }

    fn assemble<'a>(
        &mut self,
        mode: Primitive,
        count: usize,
        index: impl Fn(usize) -> usize + Copy,
        get: impl Fn(usize) -> &'a Vertex + Copy,
    ) {
        let mut draw = |order: [usize; 3]| {
            if self.program.charge_draw_work(PRIMITIVE_WORK) {
                self.rasterize(order.map(get));
                true
            } else {
                false
            }
        };
        match mode {
            Primitive::Points => {
                for i in 0..count {
                    if !self.program.charge_draw_work(PRIMITIVE_WORK) { break; }
                    self.point(get(index(i)));
                }
            }
            Primitive::Lines => {
                for start in (0..count).step_by(2) {
                    if start + 1 >= count { break; }
                    if !self.program.charge_draw_work(PRIMITIVE_WORK) { break; }
                    self.line(get(index(start)), get(index(start+1)));
                }
            }
            Primitive::LineStrip | Primitive::LineLoop => {
                for start in 0..count.saturating_sub(1) {
                    if !self.program.charge_draw_work(PRIMITIVE_WORK) { break; }
                    self.line(get(index(start)), get(index(start+1)));
                }
                if mode == Primitive::LineLoop && count > 1 {
                    if self.program.charge_draw_work(PRIMITIVE_WORK) {
                        self.line(get(index(count-1)), get(index(0)));
                    }
                }
            }
            Primitive::Triangles => {
                for start in (0..count).step_by(3) {
                    if start + 2 >= count { break; }
                    if !draw([index(start), index(start+1), index(start+2)]) { break; }
                }
            }
            Primitive::TriangleStrip => {
                for i in 0..count.saturating_sub(2) {
                    let triple = [index(i), index(i+1), index(i+2)];
                    if !draw([triple[i%2], triple[1-i%2], triple[2]]) { break; }
                }
            }
            Primitive::TriangleFan => {
                if count > 0 {
                    let first = index(0);
                    for start in 1..count.saturating_sub(1) {
                        if !draw([first, index(start), index(start+1)]) { break; }
                    }
                }
            }
        }
    }

    /// Validate all vertices before assembling location-indexed non-indexed primitives.
    pub fn draw_primitives_by_location(&mut self, mode: Primitive, attributes: &[&[(usize, &[f32])]]) -> Option<()> {
        self.atomic_draw(|gl| {
            gl.program.begin_draw();
            let mut vertices = Vec::new();
            for inputs in attributes {
                if !gl.program.charge_draw_work(LOCATION_TABLE_WORK) {
                    return None;
                }
                let mut locations = [[0., 0., 0., 1.]; 16];
                let mut seen = 0u16;
                for &(location, values) in *inputs {
                    if !gl.program.charge_draw_work(LOCATION_ENTRY_WORK) {
                        return None;
                    }
                    if location >= 16 || values.len() > 4 || seen & (1 << location) != 0 {
                        return None;
                    }
                    seen |= 1 << location;
                    locations[location] = [0., 0., 0., 1.];
                    locations[location][..values.len()].copy_from_slice(values);
                }
                let (clip, varyings, size) = gl.program.vertex_by_location(&gl.textures, gl.depth_range, &locations)?;
                if !clip.iter().all(|v| v.is_finite()) {
                    return None;
                }
                vertices.push(Vertex { clip, varyings, size });
            }
            gl.assemble(mode, vertices.len(), |i| i, |i| &vertices[i]);
            (!gl.program.draw_exhausted()).then_some(())
        })
    }

    fn vertex(&mut self, inputs: &[(&str, &[f32])]) -> Option<Vertex> {
        let (clip, varyings, size) = self.program.vertex(&self.textures, self.depth_range, inputs)?;
        clip.iter().all(|v| v.is_finite()).then_some(Vertex { clip, varyings, size })
    }

    fn rasterize(&mut self, vertices: [&Vertex; 3]) {
        self.fill(vertices, Primitive::Triangles, vertices.map(|v| v.clip).to_vec());
    }

    fn point(&mut self, vertex: &Vertex) {
        let [x,y,z,w] = vertex.clip;
        let radius = vertex.size.clamp(1.,1023.)*w/16.;
        let corners = [[-1.,1.], [1.,1.], [1.,-1.], [-1.,-1.]];
        self.fill([vertex;3], Primitive::Points, corners.map(|[u,v]| [x+u*radius,y+v*radius,z,w]).to_vec());
    }

    fn line(&mut self, start: &Vertex, end: &Vertex) {
        let (a,b) = (end.clip,start.clip);
        if a[3] <= 0. && b[3] <= 0. { return; }
        let dx = b[0]/b[3]-a[0]/a[3];
        let dy = b[1]/b[3]-a[1]/a[3];
        if dx == 0. && dy == 0. { return; }
        let axis = usize::from((dx > -dy) == (dx > dy));
        let offset = |mut p: [f32;4], side: f32| {
            p[axis] += side*p[3]/16.;
            p
        };
        let corners = vec![offset(a,1.), offset(b,1.), offset(b,-1.), offset(a,-1.)];
        self.fill([end,start,start], Primitive::Lines, corners);
    }

    fn fill(&mut self, vertices: [&Vertex; 3], mode: Primitive, corners: Vec<[f32;4]>) {
        let clip_work = CLIP_BASE_WORK.saturating_add(corners.len().saturating_mul(CLIP_VERTEX_WORK));
        if !self.program.charge_draw_work(clip_work) { return; }
        let polygon = clip(corners);
        if polygon.len() < 3 { return; }
        let plane_work = PLANE_SETUP_WORK.saturating_add(
            vertices[0].varyings.len().saturating_mul(PLANE_VARYING_WORK),
        );
        if !self.program.charge_draw_work(plane_work) { return; }
        let plane = Plane::setup(vertices, self.depth_range, mode);
        let front_facing = match mode {
            Primitive::Points | Primitive::Lines => true,
            _ => {
                let p = vertices.map(|v| project(v.clip));
                let dx = i128::from(p[1][0]) - i128::from(p[0][0]);
                let dy = i128::from(p[1][1]) - i128::from(p[0][1]);
                let ex = i128::from(p[2][0]) - i128::from(p[0][0]);
                let ey = i128::from(p[2][1]) - i128::from(p[0][1]);
                dx * ey - dy * ex >= 0
            }
        };
        let point_info = if mode == Primitive::Points {
            let v = vertices[0];
            let [cx, cy] = [
                7.5 + v.clip[0] * reciprocal(v.clip[3]) * 8.,
                7.5 + v.clip[1] * reciprocal(v.clip[3]) * 8.,
            ];
            let size = v.size.clamp(1., 1023.);
            Some((cx, cy, size))
        } else {
            None
        };
        let (xs, ys) = self.bounds();
        let tested_pixels = xs.len().saturating_mul(ys.len());
        if tested_pixels > 0
            && !self.program.charge_draw_work(tested_pixels.saturating_mul(COVERAGE_WORK))
        {
            return;
        }
        for y in ys {
            for x in xs.clone() {
                let center = [SUBPIXELS*x as i32, SUBPIXELS*y as i32];
                if !covers(&polygon, center) { continue; }
                let (z, inv_w, inputs) = plane.at(center);
                let frag_coord = [x as f32 + 0.5, y as f32 + 0.5, z, inv_w];
                let point_coord = if let Some((cx, cy, size)) = point_info {
                    let s = (0.5 + (x as f32 - cx) / size).clamp(0., 1.);
                    let t = (0.5 - (y as f32 - cy) / size).clamp(0., 1.);
                    [s, t]
                } else {
                    [0., 0.]
                };
                let Some(color) = self.program.fragment(
                    &self.textures,
                    self.depth_range,
                    frag_coord,
                    front_facing,
                    point_coord,
                    inputs,
                ) else {
                    if self.program.draw_exhausted() { return; }
                    continue;
                };
                self.fragment_output(x, y, z, color);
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
    fn masked_clears_and_invalid_blend_preserve_state() {
        let mut gl = Context::new(Texture::rgba8(1,1,&[255;4]).unwrap());
        gl.clear([1,2,3,4]);
        gl.color_mask([false,true,false,true]);
        gl.clear([5,6,7,8]);
        assert_eq!(gl.pixels[0][0], [1,6,3,8]);
        gl.depth_test(true);
        gl.fragment_output(0,0,0.25,[0.;4]);
        gl.depth_mask(false);
        gl.clear_depth();
        assert_eq!(gl.depth[0][0], 0.25);
        gl.depth_mask(true);
        gl.clear_depth();
        assert_eq!(gl.depth[0][0], 1.);
        let bad = Blend { equation: Equation::Add, source: Factor::ConstantColor, destination: Factor::ConstantAlpha };
        assert!(gl.blend_separate(bad, Blend::SOURCE_ALPHA, [1.;4]).is_none());
        assert_eq!(gl.constant, [0.;4]);
        assert_eq!(gl.operations[0].source, Factor::SrcAlpha);
    }

    #[test]
    fn nonindexed_line_loop_closes_and_points_use_shader_size() {
        let mut gl = Context::new(Texture::rgba8(1,1,&[255;4]).unwrap());
        let data = [[4,4],[12,4],[12,12],[4,12]].map(|p| attributes(p, [false;2]).unwrap());
        let attrs = data.each_ref().map(|(p,t)| [("position", &p[..]), ("texcoord", &t[..])]);
        let inputs = attrs.each_ref().map(|a| &a[..]);
        gl.draw_primitives(Primitive::LineStrip, &inputs).unwrap();
        assert_eq!(gl.pixels[8][3], [0;4]);
        gl.draw_primitives(Primitive::LineLoop, &inputs).unwrap();
        assert_eq!(gl.pixels[8][3], [255;4]);
        gl.clear([0;4]);
        gl.draw_primitives(Primitive::Points, &inputs).unwrap();
        assert_eq!(gl.pixels.iter().flatten().filter(|&&p| p == [255;4]).count(), 40);
    }

    #[test]
    fn projection_snaps_to_sixteenths_and_clips_all_planes() {
        assert_eq!(project([1.,-1.,0.,3.]), [163,77]);
        for axis in 0..3 {
            for sign in [-1.,1.] {
                let mut outside = [0.,0.,0.,1.];
                outside[axis] = sign*2.;
                assert!(clip(vec![outside; 3]).is_empty());
                let polygon = clip(vec![outside, [-0.5,0.,0.,1.], [0.,0.5,0.,1.]]);
                assert_eq!(polygon.len(), 4);
                assert!(polygon.iter().flatten().all(|v| (-8..=248).contains(v)));
            }
        }
    }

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
    fn exhausted_draw_leaves_color_and_depth_unchanged() {
        let vs = "attribute vec4 position;void main(){gl_Position=position;}";
        let fs = "precision highp float;void main(){float s=0.;for(int i=0;i<4;i++)s+=1.;gl_FragColor=vec4(1.,gl_FragCoord.x*.001,0.,1.);}";
        let mut program = Program::link(vs, fs).unwrap();
        program.bind_attrib_location(0, "position").unwrap();
        program.set_draw_budget_cap(20_000);
        let mut gl = Context::new(Texture::rgba8(1, 1, &[255; 4]).unwrap());
        gl.use_program(program);
        gl.clear([11, 22, 33, 44]);
        gl.depth_range(0.25, 0.75).unwrap();
        gl.depth_test(true);
        let before_color = gl.read_pixels([0, 0, 16, 16]).unwrap();
        let before_depth = gl.depth;
        let triangle = [
            [-1., -1., 0.5, 1.],
            [1., -1., 0.5, 1.],
            [-1., 1., 0.5, 1.],
        ];
        let clip: Vec<[f32; 4]> = (0..20).flat_map(|_| triangle).collect();
        let vertices: Vec<[(usize, &[f32]); 1]> = clip.iter().map(|clip| [(0, &clip[..])]).collect();
        let inputs: Vec<&[(usize, &[f32])]> = vertices.iter().map(|v| &v[..]).collect();
        assert!(gl.draw_primitives_by_location(Primitive::Triangles, &inputs).is_none());
        assert_eq!(gl.read_pixels([0, 0, 16, 16]).unwrap(), before_color);
        assert_eq!(gl.depth, before_depth);
    }

    #[test]
    fn named_draws_ignore_inactive_attributes() {
        let vs = "attribute vec4 used;attribute vec4 unused;void main(){gl_Position=used;}";
        let fs = "precision highp float;void main(){gl_FragColor=vec4(1.,0.,0.,1.);}";
        let mut gl = Context::new(Texture::rgba8(1, 1, &[0; 4]).unwrap());
        gl.use_program(Program::link(vs, fs).unwrap());
        gl.clear([0; 4]);
        let used = [[-1., -1., 0., 1.], [3., -1., 0., 1.], [-1., 3., 0., 1.]];
        let named = used.each_ref().map(|p| [("used", &p[..])]);
        let inputs = named.each_ref().map(|a| &a[..]);
        assert!(gl.draw_primitives(Primitive::Triangles, &inputs).is_some());
        assert_eq!(gl.read_pixels([8, 8, 1, 1]).unwrap(), [255, 0, 0, 255]);
    }

    #[test]
    fn invalid_location_entries_roll_back_the_draw() {
        let vs = "attribute vec4 position;void main(){gl_Position=position;}";
        let fs = "precision highp float;void main(){gl_FragColor=vec4(1.,0.,0.,1.);}";
        let mut program = Program::link(vs, fs).unwrap();
        program.bind_attrib_location(0, "position").unwrap();
        let mut gl = Context::new(Texture::rgba8(1, 1, &[0; 4]).unwrap());
        gl.use_program(program);
        gl.clear([11, 22, 33, 44]);
        let before = gl.read_pixels([0, 0, 16, 16]).unwrap();
        let value = [-1., -1., 0., 1.];
        let too_long = [0.; 5];
        let too_high = [(16usize, &value[..])];
        let duplicate = [(0usize, &value[..]), (0, &value[..])];
        let long = [(0usize, &too_long[..])];
        let bad: [&[(usize, &[f32])]; 3] = [&too_high, &duplicate, &long];
        for entries in bad {
            let draw = [entries];
            assert!(gl.draw_primitives_by_location(Primitive::Triangles, &draw).is_none());
            assert_eq!(gl.read_pixels([0, 0, 16, 16]).unwrap(), before);
        }
    }

    #[test]
    fn short_primitive_counts_draw_like_webgl_without_error() {
        let vs = "attribute vec2 position;void main(){gl_Position=vec4(position,0.,1.);}";
        let fs = "precision highp float;void main(){gl_FragColor=vec4(1.,0.,0.,1.);}";
        let positions = [[0., 0.], [0.5, 0.5], [-0.5, 0.5]];
        let named = positions.each_ref().map(|p| [("position", &p[..])]);
        let named_slices: Vec<&[(&str, &[f32])]> = named.iter().map(|v| &v[..]).collect();
        let located = positions.each_ref().map(|p| [(0usize, &p[..])]);
        let located_slices: Vec<&[(usize, &[f32])]> = located.iter().map(|v| &v[..]).collect();
        let points = [[8, 8], [12, 12], [4, 12]];
        let byte_indices = [0u8, 1, 2];
        let short_indices = [0u16, 1, 2];
        let modes = [
            (Primitive::Points, [false, true, true]),
            (Primitive::Lines, [false, false, true]),
            (Primitive::LineStrip, [false, false, true]),
            (Primitive::LineLoop, [false, false, true]),
            (Primitive::Triangles, [false, false, false]),
            (Primitive::TriangleStrip, [false, false, false]),
            (Primitive::TriangleFan, [false, false, false]),
        ];
        #[derive(Clone, Copy, Debug)]
        enum Entry { Primitives, Locations, Bytes, Shorts }
        for (mode, expected) in modes {
            for count in 0..=2 {
                for entry in [Entry::Primitives, Entry::Locations, Entry::Bytes, Entry::Shorts] {
                    let mut gl = Context::new(Texture::rgba8(1, 1, &[0; 4]).unwrap());
                    gl.use_program(Program::link(vs, fs).unwrap());
                    gl.clear([0; 4]);
                    let result = match entry {
                        Entry::Primitives => gl.draw_primitives(mode, &named_slices[..count]),
                        Entry::Locations => gl.draw_primitives_by_location(mode, &located_slices[..count]),
                        Entry::Bytes => gl.draw_elements(mode, &points, [false; 2], Elements::Bytes(&byte_indices[..count])),
                        Entry::Shorts => gl.draw_elements(mode, &points, [false; 2], Elements::Shorts(&short_indices[..count])),
                    };
                    assert!(result.is_some(), "{mode:?} count {count} via {entry:?} failed");
                    let drew = gl.read_pixels([0, 0, 16, 16]).unwrap().iter().any(|&pixel| pixel != 0);
                    assert_eq!(drew, expected[count], "{mode:?} count {count} via {entry:?}");
                }
            }
        }
    }

    #[test]
    fn extreme_finite_positions_draw_without_overflow() {
        let vs = "attribute vec4 position;void main(){gl_Position=position;}";
        let fs = "precision highp float;void main(){gl_FragColor=vec4(1.);}";
        let mut gl = Context::new(Texture::rgba8(1, 1, &[0; 4]).unwrap());
        gl.use_program(Program::link(vs, fs).unwrap());
        let extreme = [3.0e38f32, -3.0e38, 0., 1.];
        let inside = [[-0.5, -0.5, 0., 1.], [0.5, -0.5, 0., 1.], [0., 0.5, 0., 1.]];
        let attributes = [
            [("position", &extreme[..])],
            [("position", &inside[0][..])],
            [("position", &inside[1][..])],
        ];
        let inputs: Vec<&[(&str, &[f32])]> = attributes.iter().map(|v| &v[..]).collect();
        assert!(gl.draw_primitives(Primitive::Triangles, &inputs).is_some());
        let located = [
            [(0usize, &extreme[..])],
            [(0usize, &inside[0][..])],
            [(0usize, &inside[1][..])],
        ];
        let locations: Vec<&[(usize, &[f32])]> = located.iter().map(|v| &v[..]).collect();
        assert!(gl.draw_primitives_by_location(Primitive::Triangles, &locations).is_some());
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
