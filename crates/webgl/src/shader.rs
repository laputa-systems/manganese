use super::Texture;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Type {
    Bool,
    Int,
    Vector(usize),
    Matrix(usize),
    Sampler,
}

use Type::{Bool, Int, Matrix, Sampler, Vector};

impl Type {
    fn parse(token: &str) -> Option<Self> {
        Some(match token {
            "bool" => Bool,
            "int" => Int,
            "float" => Vector(1),
            "vec2" => Vector(2),
            "vec3" => Vector(3),
            "vec4" => Vector(4),
            "mat2" => Matrix(2),
            "mat3" => Matrix(3),
            "mat4" => Matrix(4),
            "sampler2D" => Sampler,
            _ => return None,
        })
    }

    fn len(self) -> usize {
        match self {
            Vector(n) => n,
            Matrix(n) => n*n,
            Sampler | Bool | Int => 1,
        }
    }
}

type Value = [f32; 16];
type Units = [Option<Texture>; 2];
type Eval = Box<dyn Fn(&[Value], &Units) -> Value + Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>;

#[derive(Clone, Copy, PartialEq)]
enum Storage { Attribute, Uniform, Varying, Local, Index, Output }

#[derive(Clone)]
struct Variable {
    elements: Vec<Option<usize>>,
    storage: Storage,
    ty: Type,
    slot: Option<usize>,
}

enum Op {
    Set(usize, Eval),
    Branch(usize, Vec<Op>, Vec<Op>),
    Call(std::sync::Arc<[Op]>),
    Discard,
}

fn execute(code: &[Op], values: &mut [Value], texture: &Units) -> Option<()> {
    for op in code {
        match op {
            Op::Set(slot, eval) => values[*slot] = eval(values, texture),
            Op::Branch(test, yes, no) =>
                execute(if values[*test][0] != 0. { yes } else { no }, values, texture)?,
            Op::Call(body) => execute(body, values, texture)?,
            Op::Discard => return None,
        }
    }
    Some(())
}

struct Stage {
    vars: HashMap<String, Variable>,
    code: Vec<Op>,
    values: Vec<Value>,
    output: usize,
}

impl Stage {
    fn run(&mut self, texture: &Units) -> Option<[f32; 4]> {
        execute(&self.code, &mut self.values, texture)?;
        Some(*self.values[self.output].first_chunk().unwrap())
    }
}

/// A linked pair of ESSL 1.00 shaders. Samplers initially use unit zero.
pub struct Program {
    vertex: Stage,
    fragment: Stage,
    varyings: Vec<(usize, usize, usize)>,
}

impl std::fmt::Debug for Program {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Program")
            .field("vertex_operations", &self.vertex.code.len())
            .field("fragment_operations", &self.fragment.code.len())
            .finish_non_exhaustive()
    }
}

impl Program {
    /// Reject unsupported syntax, uninitialized reads and inconsistent interfaces.
    pub fn link(vertex: &str, fragment: &str) -> Option<Self> {
        let vertex = Parser::compile(vertex, true)?;
        let fragment = Parser::compile(fragment, false)?;
        let mut varyings = Vec::new();
        for (name, input) in &fragment.vars {
            if input.storage == Storage::Varying {
                let output = vertex.vars.get(name)?;
                if output.storage != Storage::Varying || output.ty != input.ty { return None; }
                varyings.push((output.slot?, input.slot?, input.ty.len()));
            }
            if let Some(other) = vertex.vars.get(name) {
                if (input.storage == Storage::Uniform || other.storage == Storage::Uniform)
                    && (input.storage != other.storage || input.ty != other.ty) { return None; }
            }
        }
        Some(Self { vertex, fragment, varyings })
    }

    /// Compile and link status paired with error-log presence for the bounded dialect.
    pub fn status(vertex: &str, fragment: &str) -> [(bool, bool); 3] {
        let vs = Parser::compile(vertex, true).is_some();
        let fs = Parser::compile(fragment, false).is_some();
        let linked = vs && fs && Self::link(vertex, fragment).is_some();
        [vs, fs, linked].map(|ok| (ok, !ok))
    }

    /// Select unit zero or one for a declared sampler.
    pub fn sampler(&mut self, name: &str, unit: usize) -> Option<()> {
        if unit > 1 { return None; }
        let mut found = false;
        for stage in [&mut self.vertex, &mut self.fragment] {
            if let Some(var) = stage.vars.get(name) {
                if var.ty != Sampler { return None; }
                stage.values[var.slot?][0] = unit as f32;
                found = true;
            }
        }
        found.then_some(())
    }

    /// Upload one float, vector or column-major matrix to all declaring stages.
    pub fn uniform(&mut self, name: &str, data: &[f32]) -> Option<()> {
        let mut found = false;
        for stage in [&mut self.vertex, &mut self.fragment] {
            if let Some(var) = stage.vars.get(name) {
                if var.storage != Storage::Uniform || var.ty == Sampler || data.len() != var.ty.len() {
                    return None;
                }
                stage.values[var.slot?][..data.len()].copy_from_slice(data);
                found = true;
            }
        }
        found.then_some(())
    }

    pub(super) fn vertex(&mut self, texture: &Units, attributes: &[(&str, &[f32])])
        -> Option<([f32; 4], Vec<f32>, f32)>
    {
        let stage = &mut self.vertex;
        for (name, var) in &stage.vars {
            if var.storage != Storage::Attribute { continue; }
            let mut matches = attributes.iter().filter(|(key, _)| *key == name);
            let (_, values) = matches.next()?;
            if matches.next().is_some() || values.len() != var.ty.len() { return None; }
            stage.values[var.slot?][..values.len()].copy_from_slice(values);
        }
        let position = stage.run(texture)?;
        let mut data = Vec::new();
        for &(src, _, len) in &self.varyings {
            data.extend_from_slice(&stage.values[src][..len]);
        }
        let size = stage.vars["gl_PointSize"].slot.map_or(1., |slot| stage.values[slot][0]);
        Some((position, data, size))
    }

    pub(super) fn fragment(&mut self, texture: &Units, mut inputs: impl Iterator<Item=f32>)
        -> Option<[f32; 4]>
    {
        for &(_, dst, len) in &self.varyings {
            for value in &mut self.fragment.values[dst][..len] {
                *value = inputs.next().expect("linked varying component");
            }
        }
        self.fragment.run(texture)
    }
}

fn tokens(mut text: &str) -> Option<Vec<&str>> {
    if text.len() > 16384 || !text.is_ascii() { return None; }
    let mut result = Vec::new();
    while !text.trim_start().is_empty() {
        text = text.trim_start();
        if let Some(comment) = text.strip_prefix("//") {
            text = comment.split_once('\n').map_or("", |(_, tail)| tail);
            continue;
        }
        if let Some(comment) = text.strip_prefix("/*") {
            text = comment.split_once("*/")?.1;
            continue;
        }
        let bytes = text.as_bytes();
        let mut n = 1;
        if bytes[0].is_ascii_alphabetic() || bytes[0] == b'_' {
            while n < bytes.len() && (bytes[n].is_ascii_alphanumeric() || bytes[n] == b'_') { n += 1; }
        } else if bytes[0].is_ascii_digit() || (bytes[0] == b'.' && bytes.get(1).is_some_and(u8::is_ascii_digit)) {
            while n < bytes.len() && bytes[n].is_ascii_digit() { n += 1; }
            if bytes[0] != b'.' && bytes.get(n) == Some(&b'.') {
                n += 1;
                while n < bytes.len() && bytes[n].is_ascii_digit() { n += 1; }
            }
            if matches!(bytes.get(n), Some(b'e' | b'E')) {
                n += 1;
                if matches!(bytes.get(n), Some(b'+' | b'-')) { n += 1; }
                while n < bytes.len() && bytes[n].is_ascii_digit() { n += 1; }
            }
        }
        if matches!(text.get(..2), Some("<=" | ">=" | "!=" | "==" | "++" | "--" | "+=" | "-=" | "*=" | "/=" | "&&" | "||")) {
            n = 2;
        }
        result.push(&text[..n]);
        text = &text[n..];
    }
    Some(result)
}

mod control;

struct Parser<'a> {
    functions: HashMap<&'a str, control::Function>,
    budget: usize,
    rest: &'a [&'a str],
    stage: Stage,
    vertex: bool,
}

#[derive(Clone, Copy)]
struct Expr { ty: Type, slot: usize }

impl<'a> Parser<'a> {
    fn compile(source: &str, vertex: bool) -> Option<Stage> {
        let tokens = tokens(source)?;
        let mut p = Parser {
            rest: &tokens,
            functions: HashMap::new(),
            budget: 8192,
            vertex,
            stage: Stage { vars: HashMap::new(), code: Vec::new(), values: Vec::new(), output: 0 },
        };
        if p.eat("#") { p.expect("version")?; p.expect("100")?; }
        let output = if vertex { "gl_Position" } else { "gl_FragColor" };
        if vertex { p.declare("gl_PointSize", Storage::Output, Vector(1))?; }
        p.declare(output, Storage::Output, Vector(4))?;
        while !p.eat("void") {
            if Type::parse(p.rest.first()?).is_some() {
                p.function()?;
                continue;
            }
            if p.eat("precision") {
                p.precision()?;
                p.expect("float")?;
            } else {
                let storage = match p.next()? {
                    "attribute" if vertex => Storage::Attribute,
                    "uniform" => Storage::Uniform,
                    "varying" => Storage::Varying,
                    _ => return None,
                };
                p.precision();
                let ty = Type::parse(p.next()?)?;
                if ty == Sampler && storage != Storage::Uniform { return None; }
                loop {
                    let name = p.next()?;
                    p.declare(name, storage, ty)?;
                    if !p.eat(",") { break; }
                }
            }
            p.expect(";")?;
        }
        p.expect("main")?;
        p.expect("(")?;
        p.eat("void");
        p.expect(")")?;
        p.expect("{")?;
        while !p.eat("}") { p.statement(0)?; }
        p.stage.output = p.stage.vars[output].slot?;
        p.rest.is_empty().then_some(p.stage)
    }

    fn next(&mut self) -> Option<&'a str> { self.rest.split_off_first().copied() }
    fn eat(&mut self, token: &str) -> bool {
        if self.rest.first() != Some(&token) { return false; }
        self.rest = &self.rest[1..];
        true
    }
    fn expect(&mut self, token: &str) -> Option<()> { self.eat(token).then_some(()) }
    fn precision(&mut self) -> Option<()> {
        (self.eat("highp") || self.eat("mediump") || self.eat("lowp")).then_some(())
    }

    fn declare(&mut self, name: &str, storage: Storage, ty: Type) -> Option<()> {
        if storage != Storage::Output && (name.starts_with("gl_") || Type::parse(name).is_some()
            || !matches!(name.as_bytes()[0], b'a'..=b'z' | b'A'..=b'Z' | b'_')) { return None; }
        let slot = match storage {
            Storage::Attribute | Storage::Uniform => Some(self.alloc()),
            Storage::Varying if !self.vertex => Some(self.alloc()),
            _ => None,
        };
        self.stage.vars.insert(name.to_owned(), Variable { storage, ty, slot, elements: Vec::new() }).is_none().then_some(())
    }

    fn alloc(&mut self) -> usize {
        let slot = self.stage.values.len();
        self.stage.values.push([0.; 16]);
        slot
    }

    fn emit(&mut self, ty: Type, eval: impl Fn(&[Value], &Units) -> Value
        + Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe + 'static) -> Expr {
        let slot = self.alloc();
        self.stage.code.push(Op::Set(slot, Box::new(eval)));
        Expr { ty, slot }
    }

    fn expression(&mut self, min: u8, depth: usize) -> Option<Expr> {
        self.budget = self.budget.checked_sub(1)?;
        if depth > 48 { return None; }
        let token = self.next()?;
        let mut lhs = match token {
            "(" => {
                let value = self.expression(0, depth+1)?;
                self.expect(")")?;
                value
            }
            "-" | "+" => {
                let arg = self.expression(7, depth+1)?;
                if matches!(arg.ty, Bool | Sampler) { return None; }
                if token == "-" { self.emit(arg.ty, move |v, _| v[arg.slot].map(|x| -x)) } else { arg }
            }
            name if self.eat("(") => {
                let mut args = Vec::new();
                if !self.eat(")") { loop {
                    args.push(self.expression(0, depth+1)?);
                    if self.eat(")") { break; }
                    self.expect(",")?;
                }}
                self.call(name, &args)?
            }
            name if self.stage.vars.contains_key(name) => {
                let element = self.element(name)?;
                let var = &self.stage.vars[name];
                Expr { ty: var.ty, slot: match element {
                    Some(i) => var.elements[i]?,
                    None => var.slot?,
                } }
            }
            "true" | "false" => {
                let slot = self.alloc();
                self.stage.values[slot][0] = if token == "true" { 1. } else { 0. };
                Expr { ty: Bool, slot }
            }
            literal => {
                let value = literal.parse::<f32>().ok()?;
                if !value.is_finite() { return None; }
                let slot = self.alloc();
                self.stage.values[slot][0] = value;
                let ty = if literal.contains(['.', 'e', 'E']) { Vector(1) } else {
                    literal.parse::<i32>().ok()?;
                    Int
                };
                Expr { ty, slot }
            }
        };
        while self.eat(".") {
            let Vector(n @ 2..=4) = lhs.ty else { return None };
            let mask = self.next()?;
            if mask.len() > 4 { return None; }
            let alphabet = ["xyzw", "rgba", "stpq"].into_iter().find(|s| mask.chars().all(|c| s[..n].contains(c)))?;
            let indices: Vec<_> = mask.chars().map(|c| alphabet.find(c).unwrap()).collect();
            lhs = self.emit(Vector(mask.len()), move |v, _| lanes(indices.len(), |i| v[lhs.slot][indices[i]]));
        }
        loop {
            let op = *self.rest.first()?;
            let precedence = match op {
                "||" => 1, "&&" => 2, "==" | "!=" => 3,
                "<" | "<=" | ">" | ">=" => 4,
                "+" | "-" => 5, "*" | "/" => 6,
                _ => break,
            };
            if precedence < min { break; }
            self.next()?;
            let start = self.stage.code.len();
            let rhs = self.expression(precedence+1, depth+1)?;
            if matches!(op, "&&" | "||") {
                let code = self.stage.code.split_off(start);
                let (yes, no) = if op == "&&" { (code, Vec::new()) } else { (Vec::new(), code) };
                self.stage.code.push(Op::Branch(lhs.slot, yes, no));
            }
            lhs = if precedence <= 4 { self.compare(op, lhs, rhs)? }
                else { self.binary(op.chars().next()?, lhs, rhs)? };
        }
        Some(lhs)
    }

    fn binary(&mut self, op: char, a: Expr, b: Expr) -> Option<Expr> {
        if matches!(a.ty, Bool | Sampler) || matches!(b.ty, Bool | Sampler)
            || (a.ty == Int) != (b.ty == Int) { return None; }
        if op == '*' {
            let product = match (a.ty, b.ty) {
                (Matrix(n), Vector(m)) | (Vector(n), Matrix(m)) if n == m => Some((Vector(n), n)),
                (Matrix(n), Matrix(m)) if n == m => Some((Matrix(n), n)),
                _ => None,
            };
            if let Some((ty, n)) = product {
                return Some(self.emit(ty, move |v, _| lanes(ty.len(), |i| {
                    dot(n, |k| {
                        let row = if a.ty == Matrix(n) { k*n + i%n } else { k };
                        let col = if b.ty == Vector(n) { k } else if a.ty == Vector(n) { i*n + k } else { i/n*n + k };
                        (v[a.slot][row], v[b.slot][col])
                    })
                })));
            }
        }
        let ty = match (a.ty, b.ty) {
            (Vector(1), ty) | (ty, Vector(1)) => ty,
            (x, y) if x == y => x,
            _ => return None,
        };
        Some(self.emit(ty, move |v, _| lanes(ty.len(), |i| {
            let x = a.component(v, i);
            let y = b.component(v, i);
            match op { '+' => x+y, '-' => x-y, '*' => x*y, '/' if ty == Int => (x/y).trunc(), '/' => x/y, _ => unreachable!() }
        })))
    }

    fn call(&mut self, name: &str, args: &[Expr]) -> Option<Expr> {
        if self.functions.contains_key(name) { return self.invoke(name, args); }
        if let ("float" | "int", &[x]) = (name, args) && matches!(x.ty, Int | Vector(1)) {
            let ty = Type::parse(name)?;
            return Some(self.emit(ty, move |v, _| lanes(1, |_| {
                let value = v[x.slot][0];
                if ty == Int { value.trunc() } else { value }
            })));
        }
        if let ("texture2D", &[sampler, uv]) = (name, args) {
            if sampler.ty != Sampler || uv.ty != Vector(2) { return None; }
            return Some(self.emit(Vector(4), move |v, texture| {
                let pixel = texture[v[sampler.slot][0] as usize].as_ref()
                    .map_or([0.,0.,0.,1.], |level| level.sample([v[uv.slot][0], v[uv.slot][1]]));
                lanes(4, |i| pixel[i])
            }));
        }
        if args.iter().any(|a| !matches!(a.ty, Vector(_))) { return None; }
        if let Some(ty) = Type::parse(name) {
            if ty == Sampler { return None; }
            if let &[scalar] = args && scalar.ty == Vector(1) {
                return Some(self.emit(ty, move |v, _| lanes(ty.len(), |i| match ty {
                    Matrix(n) if i%n != i/n => 0.,
                    _ => v[scalar.slot][0],
                })));
            }
            let mut components = Vec::new();
            for arg in args {
                if components.len() >= ty.len() { return None; }
                components.extend((0..arg.ty.len()).map(|i| (arg.slot, i)));
            }
            if components.len() < ty.len() { return None; }
            return Some(self.emit(ty, move |v, _| lanes(ty.len(), |i| {
                let (slot, index) = components[i];
                v[slot][index]
            })));
        }
        let x = *args.first()?;
        let n = x.ty.len();
        let compatible = |arg: Expr| arg.ty == x.ty || arg.ty == Vector(1);
        match (name, args) {
            ("dot", &[_, y]) if x.ty == y.ty => Some(self.emit(Vector(1), move |v, _| {
                lanes(1, |_| dot(n, |i| (v[x.slot][i], v[y.slot][i])))
            })),
            ("length" | "normalize", [_]) => {
                let normalize = name == "normalize";
                Some(self.emit(if normalize { x.ty } else { Vector(1) }, move |v, _| {
                    let length = dot(n, |i| (v[x.slot][i], v[x.slot][i])).sqrt();
                    if normalize { lanes(n, |i| v[x.slot][i] * length.recip()) } else { lanes(1, |_| length) }
                }))
            }
            (_, [_]) => {
                let f: fn(f32) -> f32 = match name {
                    "abs" => f32::abs, "floor" => f32::floor, "ceil" => f32::ceil,
                    "sqrt" => f32::sqrt, "fract" => |a| a-a.floor(),
                    "sign" => |a| if a == 0. { 0. } else { a.signum() },
                    _ => return None,
                };
                Some(self.emit(x.ty, move |v, _| lanes(n, |i| f(v[x.slot][i]))))
            }
            ("min" | "max" | "mod", &[_, y]) if compatible(y) => {
                let f: fn(f32, f32) -> f32 = match name {
                    "min" => f32::min, "max" => f32::max, _ => |a,b| a-b*(a/b).floor(),
                };
                Some(self.emit(x.ty, move |v, _| lanes(n, |i| f(v[x.slot][i], y.component(v, i)))))
            }
            ("mix", &[_, y, a]) if x.ty == y.ty && compatible(a) =>
                Some(self.emit(x.ty, move |v, _| lanes(n, |i| {
                    let start = v[x.slot][i];
                    a.component(v, i) * (v[y.slot][i] - start) + start
                }))),
            ("clamp", &[_, lo, hi]) if compatible(lo) && lo.ty == hi.ty =>
                Some(self.emit(x.ty, move |v, _| lanes(n, |i| {
                    v[x.slot][i].max(lo.component(v, i)).min(hi.component(v, i))
                }))),
            ("step", &[_, y]) if x.ty == y.ty || x.ty == Vector(1) =>
                Some(self.emit(y.ty, move |v, _| lanes(y.ty.len(), |i| {
                    if v[y.slot][i] < x.component(v, i) { 0. } else { 1. }
                }))),
            _ => None,
        }
    }
}

impl Expr {
    fn component(self, values: &[Value], i: usize) -> f32 {
        values[self.slot][if self.ty == Vector(1) { 0 } else { i }]
    }
}

fn lanes(n: usize, f: impl Fn(usize) -> f32) -> Value {
    let mut data = [0.; 16];
    for (i, value) in data[..n].iter_mut().enumerate() { *value = f(i); }
    data
}

fn dot(n: usize, pair: impl Fn(usize) -> (f32, f32)) -> f32 {
    let (x, y) = pair(0);
    (1..n).fold(x*y, |sum, i| {
        let (x, y) = pair(i);
        x*y + sum
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Context;

    const VERTEX: &str = "
        attribute vec2 corner;
        uniform mat2 scale;
        varying vec2 point;
        void main(void) {
            point = corner;
            gl_Position = vec4(scale * corner, 0., 1.);
        }";

    #[test]
    fn user_attributes_interpolate_and_locals_keep_assignment_order() {
        let mut p = Program::link(VERTEX, "
            precision highp float;
            varying vec2 point;
            void main() {
                vec2 v = abs(point.yx);
                vec2 before = v;
                v = v * 0. + vec2(.5);
                gl_FragColor = vec4(before + v / 2., dot(v,v), 1.);
            }").unwrap();
        assert!(p.uniform("scale", &[1.; 3]).is_none());
        p.uniform("scale", &[2.,0.,0.,2.]).unwrap();
        let mut gl = Context::new(Texture::rgba8(1, 1, &[0;4]).unwrap());
        gl.use_program(p);
        gl.draw_arrays([
            &[("corner", &[-0.5,-0.5])],
            &[("corner", &[0.5,-0.5])],
            &[("corner", &[-0.5,0.5])],
        ]).unwrap();
        assert_eq!(gl.read_pixels([0,4,1,1]).unwrap(), [120,183,128,255]);
        assert_eq!(gl.read_pixels([15,15,1,1]).unwrap(), [0;4]);
    }

    #[test]
    fn invalid_programs_fail_before_drawing() {
        for fragment in [
            "varying vec3 point; void main(){gl_FragColor=vec4(point,1.);}",
            "uniform vec2 scale; void main(){gl_FragColor=vec4(scale,0.,1.);}",
            "void main(){vec4 c; gl_FragColor=c;}",
            "void main(){gl_FragColor=vec4(0.).xgra;}",
            "void main(){gl_FragColor=vec4(0.)+vec3(1.);}",
            "void main(){gl_FragColor=texture2D(0.,vec2(1.));}",
            "void main(){gl_FragColor=vec4(1.); } /*",
        ] {
            assert!(Program::link(VERTEX, fragment).is_none(), "{fragment}");
        }
        let nested = format!("void main(){{gl_FragColor={}vec4(0.);}}", "- ".repeat(500));
        assert!(Program::link(VERTEX, &nested).is_none());
    }

    #[test]
    fn calls_preserve_results_and_short_circuit_discard() {
        let mut p = Program::link(VERTEX, "
            precision highp float;
            bool stop() { discard; return true; }
            float sum(float x) {
                float a[2];
                a[0]=x;
                a[1]=x*2.;
                float s=0.;
                for(int i=1;i>=0;i--) s+=a[i];
                return s;
            }
            void main(){
                if(false && stop()) discard;
                gl_FragColor=vec4(sum(.125),sum(.25),0.,1.);
            }").unwrap();
        assert_eq!(p.fragment(&[None,None], std::iter::empty()), Some([0.375,0.75,0.,1.]));
    }

    #[test]
    fn reject_nonconstant_bounds_index_writes_and_unbounded_expansion() {
        for header in ["i<n;i++", "i<2;i=i+1", "i<2;i--", "i<257;i++"] {
            let source = format!("precision highp float;void main(){{int n=2;
                for(int i=0;{header}){{gl_FragColor=vec4(1.);}}}}");
            assert!(Program::link(VERTEX, &source).is_none());
        }
    }

    #[test]
    fn dot_rounds_each_product_before_accumulating() {
        let delta = 1. / 8192.;
        assert_eq!(dot(2, |i| [(-1., 1.), (1.+delta, 1.-delta)][i]), 0.);
    }
}
