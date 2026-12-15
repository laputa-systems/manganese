use super::Texture;
use super::essl::diagnostics::{Diagnostics, Loc};
use super::essl::preprocess::{Kind, Preprocessor, Token, integer_value};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Precision {
    Low,
    Medium,
    High,
}

impl Precision {
    fn parse(token: &str) -> Option<Self> {
        Some(match token {
            "lowp" => Self::Low,
            "mediump" => Self::Medium,
            "highp" => Self::High,
            _ => return None,
        })
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Low => "lowp",
            Self::Medium => "mediump",
            Self::High => "highp",
        }
    }

    fn max(a: Option<Self>, b: Option<Self>) -> Option<Self> {
        match (a, b) {
            (Some(Self::High), _) | (_, Some(Self::High)) => Some(Self::High),
            (Some(Self::Medium), _) | (_, Some(Self::Medium)) => Some(Self::Medium),
            (Some(Self::Low), _) | (_, Some(Self::Low)) => Some(Self::Low),
            (None, None) => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Type {
    Void,
    Bool,
    Int,
    Vector(usize),
    Matrix(usize),
    Sampler,
    SamplerCube,
    Struct(usize),
}

use Type::{Bool, Int, Matrix, Sampler, SamplerCube, Struct, Vector, Void};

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
            "samplerCube" => SamplerCube,
            _ => return None,
        })
    }

    fn is_sampler(self) -> bool {
        matches!(self, Sampler | SamplerCube)
    }

    fn len(self) -> usize {
        match self {
            Vector(n) => n,
            Matrix(n) => n*n,
            Void | Sampler | SamplerCube | Bool | Int | Struct(_) => 1,
        }
    }

    fn angle_name(self) -> &'static str {
        match self {
            Void => "void",
            Bool => "bool",
            Int => "int",
            Vector(1) => "float",
            Vector(2) => "2-component vector of float",
            Vector(3) => "3-component vector of float",
            Vector(4) => "4-component vector of float",
            Matrix(2) => "2X2 matrix of float",
            Matrix(3) => "3X3 matrix of float",
            Matrix(4) => "4X4 matrix of float",
            Sampler => "sampler2D",
            SamplerCube => "samplerCube",
            Struct(_) => "structure",
            Vector(_) | Matrix(_) => unreachable!(),
        }
    }

    fn attribute_slots(self) -> usize {
        match self {
            Matrix(n) => n,
            _ => 1,
        }
    }

    fn uniform_vectors(self) -> usize {
        match self {
            Matrix(n) => n,
            _ => 1,
        }
    }

    fn varying_footprint(self, array_len: Option<usize>) -> (usize, usize) {
        let count = array_len.unwrap_or(1);
        match self {
            Matrix(n) => (n * count, 4),
            Vector(n) => (count, n),
            _ => (count, 1),
        }
    }
}

#[derive(Clone, Debug)]
struct StructField {
    name: String,
    ty: Type,
    precision: Option<Precision>,
    array_len: Option<usize>,
}

#[derive(Clone, Debug)]
struct StructDef {
    name: String,
    fields: Vec<StructField>,
}

type Value = [f32; 16];
type Units = [Option<Texture>; 2];
type Eval = Box<dyn Fn(&[Value], &Units) -> Value + Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>;

#[derive(Clone, Copy, PartialEq)]
enum Storage { Attribute, Uniform, Varying, Local, Index, Output, FragCoord }

#[derive(Clone)]
struct Variable {
    elements: Vec<Option<usize>>,
    array_len: Option<usize>,
    storage: Storage,
    ty: Type,
    precision: Option<Precision>,
    slot: Option<usize>,
    order: usize,
    scope_depth: usize,
}

impl Variable {
    fn angle_type(&self) -> String {
        let base = match (self.ty, self.precision) {
            (Bool, _) | (_, None) => self.ty.angle_name().to_owned(),
            (_, Some(p)) => format!("{} {}", p.as_str(), self.ty.angle_name()),
        };
        match self.storage {
            Storage::Attribute => format!("attribute {base}"),
            Storage::Uniform => format!("uniform {base}"),
            Storage::Varying => format!("varying {base}"),
            Storage::Output => format!("out {base}"),
            Storage::FragCoord => format!("FragCoord {base}"),
            Storage::Local | Storage::Index => base,
        }
    }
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
    structs: Vec<StructDef>,
    used_globals: HashSet<String>,
    invariant_position: bool,
    invariant_frag_coord: bool,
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
        let vertex = Parser::compile(vertex, true).0?;
        let fragment = Parser::compile(fragment, false).0?;
        Self::link_stages(vertex, fragment).ok()
    }

    fn link_stages(vertex: Stage, fragment: Stage) -> Result<Self, String> {
        const MAX_VERTEX_ATTRIBS: usize = 16;
        const MAX_VERTEX_UNIFORM_VECTORS: usize = 4096;
        const MAX_FRAGMENT_UNIFORM_VECTORS: usize = 4096;
        const MAX_VERTEX_TEXTURE_IMAGE_UNITS: usize = 32;
        const MAX_TEXTURE_IMAGE_UNITS: usize = 32;
        const MAX_COMBINED_TEXTURE_IMAGE_UNITS: usize = 64;
        const MAX_VARYING_VECTORS: usize = 31;

        let mut varyings = Vec::new();
        let mut names: Vec<_> = fragment.vars.keys().collect();
        names.sort_unstable();
        for name in names {
            let input = &fragment.vars[name];
            if input.storage == Storage::Varying {
                let unmatched = || format!("FRAGMENT varying {name} does not match any VERTEX varying\n");
                let output = vertex.vars.get(name).filter(|var| var.storage == Storage::Varying)
                    .ok_or_else(unmatched)?;
                if output.ty != input.ty || output.array_len != input.array_len {
                    return Err(format!("Types of varying '{name}' differ between VERTEX and FRAGMENT shaders.\n{}", unmatched()));
                }
                varyings.push((output.slot.ok_or_else(unmatched)?, input.slot.ok_or_else(unmatched)?, input.ty.len()));
            }
            if let Some(other) = vertex.vars.get(name) {
                if input.storage == Storage::Uniform || other.storage == Storage::Uniform {
                    if input.storage != other.storage {
                        return Err(format!("Types of uniform '{name}' differ between VERTEX and FRAGMENT shaders.\n"));
                    }
                    if let (Struct(f_id), Struct(v_id)) = (input.ty, other.ty) {
                        let fs_def = &fragment.structs[f_id];
                        let vs_def = &vertex.structs[v_id];
                        if fs_def.fields.len() != vs_def.fields.len()
                            || fs_def.fields.iter().zip(&vs_def.fields).any(|(a, b)| a.name != b.name)
                        {
                            return Err(format!("Field names of uniform '{name}' differ between VERTEX and FRAGMENT shaders.\n"));
                        }
                        for (ff, vf) in fs_def.fields.iter().zip(&vs_def.fields) {
                            if ff.ty != vf.ty {
                                return Err(format!("Types of uniform '{name}' member '{name}.{}' differ between VERTEX and FRAGMENT shaders.\n", ff.name));
                            }
                            if ff.array_len != vf.array_len {
                                return Err(format!("Array sizes of uniform '{name}' member '{name}.{}' differ between VERTEX and FRAGMENT shaders.\n", ff.name));
                            }
                            if ff.precision != vf.precision {
                                return Err(format!("Precisions of uniform '{name}' member '{name}.{}' differ between VERTEX and FRAGMENT shaders.\n", ff.name));
                            }
                        }
                    } else if input.ty != other.ty {
                        return Err(format!("Types of uniform '{name}' differ between VERTEX and FRAGMENT shaders.\n"));
                    } else if input.array_len != other.array_len {
                        return Err(format!("Array sizes of uniform '{name}' differ between VERTEX and FRAGMENT shaders.\n"));
                    } else if input.precision != other.precision {
                        return Err(format!("Precisions of uniform '{name}' differ between VERTEX and FRAGMENT shaders.\n"));
                    }
                }
            }
        }
        let mut attributes: Vec<_> = vertex.vars.iter()
            .filter(|(name, var)| var.storage == Storage::Attribute && vertex.used_globals.contains(name.as_str()))
            .collect();
        attributes.sort_by_key(|(_, var)| var.order);
        let mut attrib_slots = 0;
        for (name, var) in attributes {
            attrib_slots += var.ty.attribute_slots();
            if attrib_slots > MAX_VERTEX_ATTRIBS {
                return Err(format!("Too many attributes ({name})\n"));
            }
        }
        let uniform_size = |stage: &Stage, var: &Variable| -> usize {
            let base = match var.ty {
                Struct(id) => stage.structs[id].fields.iter()
                    .map(|f| f.ty.uniform_vectors() * f.array_len.unwrap_or(1))
                    .sum(),
                t if t.is_sampler() => 0,
                t => t.uniform_vectors(),
            };
            base * var.array_len.unwrap_or(1)
        };
        let vertex_uniforms: usize = vertex.vars.iter()
            .filter(|(name, var)| var.storage == Storage::Uniform && vertex.used_globals.contains(name.as_str()))
            .map(|(_, var)| uniform_size(&vertex, var))
            .sum();
        if vertex_uniforms > MAX_VERTEX_UNIFORM_VECTORS {
            return Err(format!("VERTEX shader uniforms count exceeds MAX_VERTEX_UNIFORM_VECTORS({MAX_VERTEX_UNIFORM_VECTORS})\n"));
        }
        let fragment_uniforms: usize = fragment.vars.iter()
            .filter(|(name, var)| var.storage == Storage::Uniform && fragment.used_globals.contains(name.as_str()))
            .map(|(_, var)| uniform_size(&fragment, var))
            .sum();
        if fragment_uniforms > MAX_FRAGMENT_UNIFORM_VECTORS {
            return Err(format!("FRAGMENT shader uniforms count exceeds MAX_FRAGMENT_UNIFORM_VECTORS({MAX_FRAGMENT_UNIFORM_VECTORS})\n"));
        }
        let vertex_samplers: usize = vertex.vars.iter()
            .filter(|(name, var)| var.storage == Storage::Uniform && var.ty.is_sampler() && vertex.used_globals.contains(name.as_str()))
            .map(|(_, var)| var.array_len.unwrap_or(1))
            .sum();
        if vertex_samplers > MAX_VERTEX_TEXTURE_IMAGE_UNITS {
            return Err(format!("VERTEX shader texture image units count exceeds MAX_VERTEX_TEXTURE_IMAGE_UNITS({MAX_VERTEX_TEXTURE_IMAGE_UNITS})\n"));
        }
        let fragment_samplers: usize = fragment.vars.iter()
            .filter(|(name, var)| var.storage == Storage::Uniform && var.ty.is_sampler() && fragment.used_globals.contains(name.as_str()))
            .map(|(_, var)| var.array_len.unwrap_or(1))
            .sum();
        if fragment_samplers > MAX_TEXTURE_IMAGE_UNITS {
            return Err(format!("FRAGMENT shader texture image units count exceeds MAX_TEXTURE_IMAGE_UNITS({MAX_TEXTURE_IMAGE_UNITS})\n"));
        }
        if vertex_samplers + fragment_samplers > MAX_COMBINED_TEXTURE_IMAGE_UNITS {
            return Err(format!("Program texture image units count exceeds MAX_COMBINED_TEXTURE_IMAGE_UNITS({MAX_COMBINED_TEXTURE_IMAGE_UNITS})\n"));
        }
        if fragment.invariant_frag_coord && !vertex.invariant_position {
            return Err("gl_FragCoord can only be declared invariant if and only if gl_Position is declared invariant.\n".to_owned());
        }
        let mut frag_varyings: Vec<_> = fragment.vars.iter()
            .filter(|(name, var)| {
                matches!(var.storage, Storage::Varying | Storage::FragCoord)
                    && fragment.used_globals.contains(name.as_str())
            })
            .map(|(name, var)| {
                let (rows, cols) = var.ty.varying_footprint(var.array_len);
                let order = if var.storage == Storage::FragCoord { usize::MAX } else { var.order };
                (name.as_str(), rows, cols, order)
            })
            .collect();
        frag_varyings.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| b.1.cmp(&a.1)).then_with(|| a.3.cmp(&b.3)));
        let mut grid = [[false; 4]; MAX_VARYING_VECTORS];
        for (name, rows, cols, _) in frag_varyings {
            let col_starts: &[usize] = match cols {
                4 => &[0],
                3 => &[0],
                2 => &[0, 2],
                1 => &[3, 2, 1, 0],
                _ => &[0],
            };
            let mut placed = false;
            'search: for &col in col_starts {
                if rows > MAX_VARYING_VECTORS { break; }
                for start_row in 0..=(MAX_VARYING_VECTORS - rows) {
                    if (start_row..start_row + rows).all(|r| (col..col + cols).all(|c| !grid[r][c])) {
                        for row in &mut grid[start_row..start_row + rows] {
                            for cell in &mut row[col..col + cols] {
                                *cell = true;
                            }
                        }
                        placed = true;
                        break 'search;
                    }
                }
            }
            if !placed {
                return Err(format!("Could not pack varying {name}\n"));
            }
        }
        Ok(Self { vertex, fragment, varyings })
    }

    /// Compile and link status paired with error-log presence for the bounded dialect.
    pub fn status(vertex: &str, fragment: &str) -> [(bool, bool); 3] {
        Self::diagnostics(vertex, fragment).map(|(ok, log)| (ok, !log.is_empty()))
    }

    /// Status and diagnostic text for the vertex shader, fragment shader and link, in order.
    /// Shader and link rejection do not raise a WebGL error for this compile sequence.
    pub fn diagnostics(vertex: &str, fragment: &str) -> [(bool, String); 3] {
        let (vertex, vertex_log) = Parser::compile(vertex, true);
        let (fragment, fragment_log) = Parser::compile(fragment, false);
        let compiled = [vertex.is_some(), fragment.is_some()];
        let link = match (vertex, fragment) {
            (None, _) => Err("Vertex shader is not compiled.\n".to_owned()),
            (_, None) => Err("Fragment shader is not compiled.\n".to_owned()),
            (Some(vertex), Some(fragment)) => Self::link_stages(vertex, fragment),
        };
        [(compiled[0], vertex_log), (compiled[1], fragment_log), (link.is_ok(), link.err().unwrap_or_default())]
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

mod control;

struct Parser<'a> {
    functions: HashMap<&'a str, Vec<control::Function<'a>>>,
    budget: usize,
    rest: &'a [Token],
    eof: &'a Token,
    diagnostics: &'a mut Diagnostics,
    stage: Stage,
    vertex: bool,
    default_float_precision: Option<Precision>,
    default_int_precision: Precision,
    default_sampler_precision: Precision,
    next_order: usize,
    scope_depth: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum ConstVal {
    Bool(bool),
    Int(i32),
    Float(f32),
}

#[derive(Clone, Copy)]
struct Expr<'a> {
    ty: Type,
    slot: usize,
    precision: Option<Precision>,
    is_const: bool,
    storage: Option<Storage>,
    const_val: Option<ConstVal>,
    loop_val: Option<f32>,
    var: Option<(&'a str, Loc)>,
    non_const_var: Option<(&'a str, Loc)>,
    cmp_lhs: Option<(&'a str, Loc)>,
}

impl<'a> Expr<'a> {
    fn angle_type(self) -> String {
        if self.is_const {
            return format!("const {}", self.ty.angle_name());
        }
        let base = match (self.ty, self.precision) {
            (Bool, _) | (_, None) => self.ty.angle_name().to_owned(),
            (_, Some(p)) => format!("{} {}", p.as_str(), self.ty.angle_name()),
        };
        match self.storage {
            Some(Storage::Attribute) => format!("attribute {base}"),
            Some(Storage::Uniform) => format!("uniform {base}"),
            Some(Storage::Varying) => format!("varying {base}"),
            Some(Storage::Output) => format!("out {base}"),
            Some(Storage::FragCoord) => format!("FragCoord {base}"),
            Some(Storage::Local | Storage::Index) | None => base,
        }
    }
}

impl<'a> Parser<'a> {
    fn compile(source: &str, vertex: bool) -> (Option<Stage>, String) {
        let mut diagnostics = Diagnostics::default();
        let stage = Self::compile_source(source, vertex, &mut diagnostics);
        if stage.is_none() && !diagnostics.failed() {
            diagnostics.global_error("unsupported or invalid shader in the CPU backend");
        }
        (stage.filter(|_| !diagnostics.failed()), diagnostics.into_log())
    }

    fn compile_source(source: &str, vertex: bool, diagnostics: &mut Diagnostics) -> Option<Stage> {
        const MAX_SHADER_BYTES: usize = 16384;
        if source.len() > MAX_SHADER_BYTES || !source.is_ascii() { return None; }
        let mut tokens = Vec::new();
        let mut preprocessor = Preprocessor::new(source);
        let eof = loop {
            let token = preprocessor.next(diagnostics);
            if token.kind == Kind::Eof { break token; }
            if tokens.len() == MAX_SHADER_BYTES { return None; }
            tokens.push(token);
        };
        let parser = Parser {
            rest: &tokens,
            eof: &eof,
            diagnostics,
            functions: HashMap::new(),
            budget: 8192,
            vertex,
            default_float_precision: vertex.then_some(Precision::High),
            default_int_precision: if vertex { Precision::High } else { Precision::Medium },
            default_sampler_precision: Precision::Low,
            next_order: 0,
            scope_depth: 0,
            stage: Stage {
                vars: HashMap::new(),
                structs: Vec::new(),
                used_globals: HashSet::new(),
                invariant_position: false,
                invariant_frag_coord: false,
                code: Vec::new(),
                values: Vec::new(),
                output: 0,
            },
        };
        parser.parse_stage()
    }

    fn parse_type(&self, token: &str) -> Option<Type> {
        Type::parse(token).or_else(|| {
            self.stage.structs.iter().position(|s| s.name == token).map(Struct)
        })
    }

    fn parse_stage(mut self) -> Option<Stage> {
        let output = if self.vertex { "gl_Position" } else { "gl_FragColor" };
        if self.vertex {
            self.declare("gl_PointSize", Storage::Output, Vector(1), Some(Precision::Medium));
        } else {
            self.declare("gl_FragCoord", Storage::FragCoord, Vector(4), Some(Precision::Medium));
        }
        self.declare(output, Storage::Output, Vector(4), Some(if self.vertex { Precision::High } else { Precision::Medium }));
        let mut has_main = false;
        while !self.rest.is_empty() {
            if self.peek().is_some_and(|t| t.text == "void")
                && self.rest.get(1).is_some_and(|t| t.text == "main")
            {
                self.next_token()?;
                self.expect("main")?;
                self.expect("(")?;
                self.eat("void");
                self.expect(")")?;
                self.expect("{")?;
                self.scope_depth = 1;
                while !self.eat("}") { self.statement(0)?; }
                self.scope_depth = 0;
                has_main = true;
                continue;
            }
            if self.eat("struct") {
                let name_tok = self.next_token()?;
                self.check_name(name_tok)?;
                let name = name_tok.text.clone();
                self.expect("{")?;
                let mut fields = Vec::new();
                while !self.eat("}") {
                    let explicit = self.precision();
                    let ty_tok = self.next_token()?;
                    let ty = self.parse_type(&ty_tok.text)?;
                    let prec = self.resolve_precision(ty_tok, ty, explicit)?;
                    let field_tok = self.next_token()?;
                    let array_len = if self.eat("[") {
                        let size_tok = self.next_token()?;
                        let size = integer_value(&size_tok.text).and_then(|v| usize::try_from(v).ok())?;
                        if size == 0 { return None; }
                        self.expect("]")?;
                        Some(size)
                    } else { None };
                    fields.push(StructField { name: field_tok.text.clone(), ty, precision: prec, array_len });
                    self.expect(";")?;
                }
                self.expect(";")?;
                self.stage.structs.push(StructDef { name, fields });
                continue;
            }
            if self.eat("invariant") {
                if self.peek().is_some_and(|t| t.text == "varying") {
                    self.next_token()?;
                    let explicit = self.precision();
                    let token = self.next_token()?;
                    let ty = self.parse_type(&token.text)?;
                    let prec = self.resolve_precision(token, ty, explicit)?;
                    if ty.is_sampler() { return None; }
                    loop {
                        let name = self.declare_named(Storage::Varying, ty, prec)?;
                        if self.eat("[") {
                            let size_token = self.next_token()?;
                            let size = integer_value(&size_token.text).and_then(|v| usize::try_from(v).ok())?;
                            if size == 0 { return None; }
                            self.expect("]")?;
                            if let Some(var) = self.stage.vars.get_mut(name) {
                                var.array_len = Some(size);
                            }
                        }
                        if !self.eat(",") { break; }
                    }
                    self.expect(";")?;
                    continue;
                }
                let target = self.next_token()?;
                if target.text == "gl_Position" && self.vertex {
                    self.stage.invariant_position = true;
                } else if target.text == "gl_FragCoord" && !self.vertex {
                    self.stage.invariant_frag_coord = true;
                } else if !self.stage.vars.contains_key(&target.text) {
                    self.diagnostics.error(target.loc, "undeclared identifier", &target.text);
                    return None;
                }
                self.expect(";")?;
                continue;
            }
            if self.eat("precision") {
                let Some(prec) = self.precision() else { return self.syntax(); };
                let token = self.next_token()?;
                match token.text.as_str() {
                    "float" => self.default_float_precision = Some(prec),
                    "int" => self.default_int_precision = prec,
                    "sampler2D" | "samplerCube" => self.default_sampler_precision = prec,
                    _ => {
                        self.diagnostics.error(token.loc, "illegal type argument for default precision qualifier", &token.text);
                        return None;
                    }
                }
                self.expect(";")?;
                continue;
            }
            if self.peek().is_some_and(|t| t.text == "void")
                || self.peek().is_some_and(|t| Precision::parse(&t.text).is_some())
                || self.peek().is_some_and(|t| self.parse_type(&t.text).is_some())
            {
                self.function()?;
                continue;
            }
            let storage_tok = self.next_token()?;
            let storage = match storage_tok.text.as_str() {
                "attribute" if self.vertex => Storage::Attribute,
                "uniform" => Storage::Uniform,
                "varying" => Storage::Varying,
                _ => {
                    self.diagnostics.error(storage_tok.loc, "syntax error", &storage_tok.text);
                    return None;
                }
            };
            let explicit = self.precision();
            let token = self.next_token()?;
            let ty = self.parse_type(&token.text)?;
            if storage == Storage::Varying && matches!(ty, Bool | Int) {
                self.diagnostics.error(storage_tok.loc, "cannot be bool or int", "varying");
                return None;
            }
            let prec = self.resolve_precision(token, ty, explicit)?;
            if ty.is_sampler() && storage != Storage::Uniform { return None; }
            loop {
                let name = self.declare_named(storage, ty, prec)?;
                if self.eat("[") {
                    let size_token = self.next_token()?;
                    let size = integer_value(&size_token.text).and_then(|v| usize::try_from(v).ok())?;
                    if size == 0 { return None; }
                    self.expect("]")?;
                    if let Some(var) = self.stage.vars.get_mut(name) {
                        var.array_len = Some(size);
                    }
                }
                if !self.eat(",") { break; }
            }
            self.expect(";")?;
        }
        if !has_main { return self.syntax(); }
        self.stage.output = self.stage.vars[output].slot?;
        Some(self.stage)
    }

    fn peek(&self) -> Option<&'a Token> {
        self.rest.first()
    }

    fn next_token(&mut self) -> Option<&'a Token> {
        match self.rest.split_off_first() {
            Some(token) => Some(token),
            None => self.syntax(),
        }
    }

    fn next(&mut self) -> Option<&'a str> {
        Some(&self.next_token()?.text)
    }

    fn eat(&mut self, text: &str) -> bool {
        if !self.peek().is_some_and(|token| token.text == text) { return false; }
        self.rest = &self.rest[1..];
        true
    }

    fn syntax<T>(&mut self) -> Option<T> {
        let token = self.peek().unwrap_or(self.eof);
        self.diagnostics.error(token.loc, "syntax error", &token.text);
        None
    }

    fn expect(&mut self, token: &str) -> Option<()> {
        if self.eat(token) { Some(()) } else { self.syntax() }
    }

    fn precision(&mut self) -> Option<Precision> {
        let prec = Precision::parse(&self.peek()?.text)?;
        self.rest = &self.rest[1..];
        Some(prec)
    }

    fn resolve_precision(&mut self, token: &Token, ty: Type, explicit: Option<Precision>) -> Option<Option<Precision>> {
        match ty {
            Void | Bool | Struct(_) => Some(None),
            Int => Some(Some(explicit.unwrap_or(self.default_int_precision))),
            Sampler | SamplerCube => Some(Some(explicit.unwrap_or(self.default_sampler_precision))),
            Vector(_) | Matrix(_) => match explicit.or(self.default_float_precision) {
                Some(prec) => Some(Some(prec)),
                None => {
                    self.diagnostics.error(token.loc, "No precision specified for (float)", "");
                    None
                }
            },
        }
    }

    fn check_name(&mut self, token: &Token) -> Option<()> {
        let name = token.text.as_str();
        let reason = if token.kind != Kind::Identifier || Type::parse(name).is_some() {
            "syntax error"
        } else if name.starts_with("gl_") || name.starts_with("webgl_") || name.starts_with("_webgl_") {
            "reserved built-in name"
        } else if name.contains("__") {
            "identifiers containing two consecutive underscores (__) are reserved as possible future keywords"
        } else if self.stage.vars.get(name).is_some_and(|v| v.scope_depth == self.scope_depth)
            || (self.scope_depth == 0 && self.functions.contains_key(name))
        {
            "redefinition"
        } else {
            return Some(());
        };
        self.diagnostics.error(token.loc, reason, name);
        None
    }

    fn declare_named(&mut self, storage: Storage, ty: Type, precision: Option<Precision>) -> Option<&'a str> {
        let token = self.next_token()?;
        self.check_name(token)?;
        self.declare(&token.text, storage, ty, precision);
        Some(&token.text)
    }

    fn declare(&mut self, name: &str, storage: Storage, ty: Type, precision: Option<Precision>) {
        let slot = match storage {
            Storage::Attribute | Storage::Uniform | Storage::Varying | Storage::FragCoord => Some(self.alloc()),
            Storage::Output if name != "gl_PointSize" => Some(self.alloc()),
            _ => None,
        };
        let order = self.next_order;
        self.next_order += 1;
        self.stage.vars.insert(
            name.to_owned(),
            Variable {
                storage,
                ty,
                precision,
                slot,
                elements: Vec::new(),
                array_len: None,
                order,
                scope_depth: self.scope_depth,
            },
        );
    }

    pub(super) fn mark_used(&mut self, name: &str) {
        if let Some(var) = self.stage.vars.get(name)
            && matches!(var.storage, Storage::Attribute | Storage::Uniform | Storage::Varying | Storage::FragCoord)
        {
            self.stage.used_globals.insert(name.to_owned());
        }
    }

    fn alloc(&mut self) -> usize {
        let slot = self.stage.values.len();
        self.stage.values.push([0.; 16]);
        slot
    }

    fn emit(&mut self, ty: Type, eval: impl Fn(&[Value], &Units) -> Value
        + Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe + 'static) -> Expr<'a> {
        let slot = self.alloc();
        self.stage.code.push(Op::Set(slot, Box::new(eval)));
        Expr {
            ty,
            slot,
            precision: None,
            is_const: false,
            storage: None,
            const_val: None,
            loop_val: None,
            var: None,
            non_const_var: None,
            cmp_lhs: None,
        }
    }

    fn expression(&mut self, min: u8, depth: usize) -> Option<Expr<'a>> {
        self.budget = self.budget.checked_sub(1)?;
        if depth > 48 { return None; }
        let source = self.next_token()?;
        let token = source.text.as_str();
        let mut lhs = match token {
            "(" => {
                let value = self.expression(0, depth+1)?;
                self.expect(")")?;
                value
            }
            "!" => {
                let arg = self.expression(7, depth+1)?;
                if arg.ty != Bool {
                    self.diagnostics.error(
                        source.loc,
                        &format!(
                            "wrong operand type - no operation '!' exists that takes an operand of type {} (or there is no acceptable conversion)",
                            arg.angle_type(),
                        ),
                        "!",
                    );
                    return None;
                }
                let mut out = self.emit(Bool, move |v, _| lanes(1, |_| if v[arg.slot][0] == 0. { 1. } else { 0. }));
                out.is_const = arg.is_const;
                out.non_const_var = arg.non_const_var;
                if let Some(ConstVal::Bool(b)) = arg.const_val {
                    out.const_val = Some(ConstVal::Bool(!b));
                }
                out
            }
            "++" | "--" => {
                let arg = self.expression(7, depth + 1)?;
                self.check_inc_dec(source, arg)?;
                let delta = if token == "++" { 1. } else { -1. };
                let mut out = self.emit(arg.ty, move |v, _| lanes(arg.ty.len(), |i| v[arg.slot][i] + delta));
                out.precision = arg.precision;
                out.non_const_var = arg.non_const_var;
                out
            }
            "-" | "+" => {
                let arg = self.expression(7, depth+1)?;
                if matches!(arg.ty, Bool | Sampler) {
                    self.diagnostics.error(
                        source.loc,
                        &format!(
                            "wrong operand type - no operation '{token}' exists that takes an operand of type {} (or there is no acceptable conversion)",
                            arg.angle_type(),
                        ),
                        token,
                    );
                    return None;
                }
                if token == "-" {
                    let mut out = self.emit(arg.ty, move |v, _| v[arg.slot].map(|x| -x));
                    out.precision = arg.precision;
                    out.is_const = arg.is_const;
                    out.non_const_var = arg.non_const_var;
                    out.const_val = match arg.const_val {
                        Some(ConstVal::Int(n)) => Some(ConstVal::Int(n.wrapping_neg())),
                        Some(ConstVal::Float(f)) => Some(ConstVal::Float(-f)),
                        _ => None,
                    };
                    out.loop_val = arg.loop_val.map(|v| -v);
                    out
                } else {
                    let mut out = arg;
                    out.var = None;
                    out.cmp_lhs = None;
                    out
                }
            }
            _ if self.eat("(") => {
                let mut args = Vec::new();
                if !self.eat(")") { loop {
                    args.push(self.expression(0, depth+1)?);
                    if self.eat(")") { break; }
                    self.expect(",")?;
                }}
                self.call(source, &args)?
            }
            name if self.stage.vars.contains_key(name) => {
                self.mark_used(name);
                let element = self.element(name)?;
                let var = &self.stage.vars[name];
                if let Matrix(n) = var.ty && var.array_len.is_none() && let Some(col) = element {
                    let slot = var.slot?;
                    let precision = var.precision;
                    let mut out = self.emit(Vector(n), move |v, _| lanes(n, |i| v[slot][col * n + i]));
                    out.precision = precision;
                    out.non_const_var = Some((name, source.loc));
                    out
                } else {
                    let slot = match element {
                        Some(i) if !var.elements.is_empty() => var.elements[i]?,
                        _ => var.slot?,
                    };
                    let (loop_val, non_const_var) = if var.storage == Storage::Index {
                        (Some(self.stage.values[slot][0]), None)
                    } else {
                        (None, Some((name, source.loc)))
                    };
                    Expr {
                        ty: var.ty,
                        slot,
                        precision: var.precision,
                        is_const: false,
                        storage: Some(var.storage),
                        const_val: None,
                        loop_val,
                        var: Some((name, source.loc)),
                        non_const_var,
                        cmp_lhs: None,
                    }
                }
            }
            "true" | "false" => {
                let slot = self.alloc();
                let b = token == "true";
                self.stage.values[slot][0] = if b { 1. } else { 0. };
                Expr {
                    ty: Bool,
                    slot,
                    precision: None,
                    is_const: true,
                    storage: None,
                    const_val: Some(ConstVal::Bool(b)),
                    loop_val: None,
                    var: None,
                    non_const_var: None,
                    cmp_lhs: None,
                }
            }
            literal if matches!(source.kind, Kind::Float | Kind::Int) => {
                let (ty, value, const_val, loop_val) = if source.kind == Kind::Int {
                    if literal.ends_with(['u', 'U']) { return None; }
                    let signed = match integer_value(literal) {
                        Some(raw) => raw.cast_signed(),
                        None => {
                            self.diagnostics.warning(source.loc, "Integer overflow", literal);
                            i32::MAX
                        }
                    };
                    (Int, signed as f32, ConstVal::Int(signed), Some(signed as f32))
                } else {
                    let f = literal.parse::<f32>().ok()?;
                    (Vector(1), f, ConstVal::Float(f), Some(f))
                };
                if !value.is_finite() { return None; }
                let slot = self.alloc();
                self.stage.values[slot][0] = value;
                Expr {
                    ty,
                    slot,
                    precision: None,
                    is_const: true,
                    storage: None,
                    const_val: Some(const_val),
                    loop_val,
                    var: None,
                    non_const_var: None,
                    cmp_lhs: None,
                }
            }
            name => {
                let reason = if source.kind == Kind::Identifier { "undeclared identifier" } else { "syntax error" };
                self.diagnostics.error(source.loc, reason, name);
                return None;
            }
        };
        while let Matrix(n) = lhs.ty && self.peek().is_some_and(|t| t.text == "[") {
            let bracket = self.next_token()?;
            let idx = self.expression(0, depth + 1)?;
            self.expect("]")?;
            if idx.ty != Int {
                self.diagnostics.error(bracket.loc, "integer expression required", "[]");
                return None;
            }
            if let Some((vname, vloc)) = idx.non_const_var {
                self.diagnostics.error(vloc, "Index expression can only contain const or loop symbols", vname);
                return None;
            }
            let col = if let Some(ConstVal::Int(val)) = idx.const_val {
                if val < 0 {
                    self.diagnostics.error(bracket.loc, "index expression is negative", "[]");
                    return None;
                }
                let c = usize::try_from(val).ok()?;
                if c >= n {
                    self.diagnostics.error(bracket.loc, "array index out of range", "[]");
                    return None;
                }
                c
            } else {
                idx.loop_val.map_or(0, |v| v.trunc() as i32).clamp(0, (n - 1) as i32) as usize
            };
            let slot = lhs.slot;
            let mut out = self.emit(Vector(n), move |v, _| lanes(n, |i| v[slot][col * n + i]));
            out.precision = lhs.precision;
            out.is_const = lhs.is_const;
            out.non_const_var = lhs.non_const_var;
            lhs = out;
        }
        while self.eat(".") {
            let mask_token = self.next_token()?;
            let mask = mask_token.text.as_str();
            if let Struct(id) = lhs.ty {
                let Some(field) = self.stage.structs[id].fields.iter().find(|f| f.name == mask).cloned() else {
                    self.diagnostics.error(mask_token.loc, " no such field in structure", mask);
                    return None;
                };
                let slot = self.alloc();
                lhs = Expr {
                    ty: field.ty,
                    slot,
                    precision: field.precision,
                    is_const: false,
                    storage: lhs.storage,
                    const_val: None,
                    loop_val: None,
                    var: None,
                    non_const_var: lhs.non_const_var,
                    cmp_lhs: None,
                };
                continue;
            }
            let Vector(n @ 2..=4) = lhs.ty else {
                self.diagnostics.error(mask_token.loc, "field selection requires structure, vector, or matrix on left hand side", mask);
                return None;
            };
            if mask.is_empty() || mask.len() > 4 {
                self.diagnostics.error(mask_token.loc, "illegal vector field selection", mask);
                return None;
            }
            let sets = ["xyzw", "rgba", "stpq"];
            let Some(alphabet) = sets.into_iter().find(|s| mask.chars().all(|c| s.contains(c))) else {
                let reason = if mask.chars().all(|c| "xyzwrgbastpq".contains(c)) {
                    "illegal - vector component fields not from the same set"
                } else {
                    "illegal vector field selection"
                };
                self.diagnostics.error(mask_token.loc, reason, mask);
                return None;
            };
            if !mask.chars().all(|c| alphabet[..n].contains(c)) {
                self.diagnostics.error(mask_token.loc, "vector field selection out of range", mask);
                return None;
            }
            let indices: Vec<_> = mask.chars().map(|c| alphabet.find(c).unwrap()).collect();
            let mut out = self.emit(Vector(mask.len()), move |v, _| lanes(indices.len(), |i| v[lhs.slot][indices[i]]));
            out.precision = lhs.precision;
            out.is_const = lhs.is_const;
            out.non_const_var = lhs.non_const_var;
            lhs = out;
        }
        if let Some(tok) = self.peek() && matches!(tok.text.as_str(), "++" | "--") {
            let op_tok = self.next_token()?;
            self.check_inc_dec(op_tok, lhs)?;
            lhs.is_const = false;
            lhs.storage = None;
            lhs.var = None;
        }
        while let Some(token) = self.peek() {
            let op = token.text.as_str();
            let precedence = match op {
                "||" => 1, "&&" => 2, "==" | "!=" => 3,
                "<" | "<=" | ">" | ">=" => 4,
                "+" | "-" => 5, "*" | "/" | "%" => 6,
                _ => break,
            };
            if precedence < min { break; }
            let op_token = self.next_token()?;
            let start = self.stage.code.len();
            let rhs = self.expression(precedence+1, depth+1)?;
            if matches!(op, "&&" | "||") {
                let code = self.stage.code.split_off(start);
                let (yes, no) = if op == "&&" { (code, Vec::new()) } else { (Vec::new(), code) };
                self.stage.code.push(Op::Branch(lhs.slot, yes, no));
            }
            lhs = if precedence <= 4 { self.compare(op_token, lhs, rhs)? }
                else { self.binary(op_token, lhs, rhs)? };
        }
        if min == 0 && self.eat("?") {
            if lhs.ty != Bool {
                self.diagnostics.error(self.peek().unwrap_or(self.eof).loc, "boolean expression expected", "?");
                return None;
            }
            let yes = self.expression(0, depth + 1)?;
            self.expect(":")?;
            let no = self.expression(0, depth + 1)?;
            if yes.ty != no.ty { return None; }
            let mut out = self.emit(yes.ty, move |v, _| v[if v[lhs.slot][0] != 0. { yes.slot } else { no.slot }]);
            out.precision = Precision::max(yes.precision, no.precision);
            out.is_const = lhs.is_const && yes.is_const && no.is_const;
            out.non_const_var = lhs.non_const_var.or(yes.non_const_var).or(no.non_const_var);
            lhs = out;
        }
        Some(lhs)
    }

    fn check_inc_dec(&mut self, op_tok: &Token, arg: Expr<'a>) -> Option<()> {
        if let Some((vname, vloc)) = arg.var && let Some(var) = self.stage.vars.get(vname) {
            match var.storage {
                Storage::Index => {
                    self.diagnostics.error(vloc, "Loop index cannot be statically assigned to within the body of the loop", vname);
                    return None;
                }
                Storage::FragCoord => {
                    self.diagnostics.error(op_tok.loc, "l-value required (can't modify gl_FragCoord \"gl_FragCoord\")", &op_tok.text);
                    return None;
                }
                Storage::Uniform => {
                    self.diagnostics.error(op_tok.loc, &format!("l-value required (can't modify a uniform \"{vname}\")"), &op_tok.text);
                    return None;
                }
                Storage::Attribute => {
                    self.diagnostics.error(op_tok.loc, &format!("l-value required (can't modify an attribute \"{vname}\")"), &op_tok.text);
                    return None;
                }
                Storage::Varying if !self.vertex => {
                    self.diagnostics.error(op_tok.loc, &format!("l-value required (can't modify a varying \"{vname}\")"), &op_tok.text);
                    return None;
                }
                Storage::Output | Storage::Local | Storage::Varying => {}
            }
        }
        if !matches!(arg.ty, Int | Vector(_) | Matrix(_)) {
            self.diagnostics.error(
                op_tok.loc,
                &format!(
                    "wrong operand type - no operation '{}' exists that takes an operand of type {} (or there is no acceptable conversion)",
                    op_tok.text, arg.angle_type(),
                ),
                &op_tok.text,
            );
            return None;
        }
        Some(())
    }

    fn binary_type_error(&mut self, op_token: &Token, a: Expr<'a>, b: Expr<'a>) {
        self.diagnostics.error(
            op_token.loc,
            &format!(
                "wrong operand types - no operation '{}' exists that takes a left-hand operand of type '{}' and a right operand of type '{}' (or there is no acceptable conversion)",
                op_token.text, a.angle_type(), b.angle_type(),
            ),
            &op_token.text,
        );
    }

    fn binary(&mut self, op_token: &Token, a: Expr<'a>, b: Expr<'a>) -> Option<Expr<'a>> {
        let op = op_token.text.chars().next()?;
        if op == '%' {
            self.diagnostics.error(op_token.loc, "integer modulus operator supported in GLSL ES 3.00 and above only", "%");
            return None;
        }
        if a.ty.is_sampler() || b.ty.is_sampler() {
            self.diagnostics.error(op_token.loc, "Invalid operation for variables with an opaque type", &op_token.text);
            self.binary_type_error(op_token, a, b);
            return None;
        }
        if matches!(a.ty, Bool | Void | Struct(_)) || matches!(b.ty, Bool | Void | Struct(_))
            || (a.ty == Int) != (b.ty == Int) {
            self.binary_type_error(op_token, a, b);
            return None;
        }
        let precision = Precision::max(a.precision, b.precision);
        let is_const = a.is_const && b.is_const;
        let non_const_var = a.non_const_var.or(b.non_const_var);
        if op == '*' {
            let product = match (a.ty, b.ty) {
                (Matrix(n), Vector(m)) | (Vector(n), Matrix(m)) if n == m => Some((Vector(n), n)),
                (Matrix(n), Matrix(m)) if n == m => Some((Matrix(n), n)),
                _ => None,
            };
            if let Some((ty, n)) = product {
                let mut out = self.emit(ty, move |v, _| lanes(ty.len(), |i| {
                    dot(n, |k| {
                        let row = if a.ty == Matrix(n) { k*n + i%n } else { k };
                        let col = if b.ty == Vector(n) { k } else if a.ty == Vector(n) { i*n + k } else { i/n*n + k };
                        (v[a.slot][row], v[b.slot][col])
                    })
                }));
                out.precision = precision;
                out.is_const = is_const;
                out.non_const_var = non_const_var;
                return Some(out);
            }
        }
        let ty = match (a.ty, b.ty) {
            (Vector(1), ty) | (ty, Vector(1)) => ty,
            (x, y) if x == y => x,
            _ => {
                self.binary_type_error(op_token, a, b);
                return None;
            }
        };
        let (a_slot, a_ty, b_slot, b_ty) = (a.slot, a.ty, b.slot, b.ty);
        let mut out = self.emit(ty, move |v, _| lanes(ty.len(), |i| {
            let x = component(a_slot, a_ty, v, i);
            let y = component(b_slot, b_ty, v, i);
            match op { '+' => x+y, '-' => x-y, '*' => x*y, '/' if ty == Int => (x/y).trunc(), '/' => x/y, _ => unreachable!() }
        }));
        out.precision = precision;
        out.is_const = is_const;
        out.non_const_var = non_const_var;
        out.const_val = match (a.const_val, b.const_val) {
            (Some(ConstVal::Int(x)), Some(ConstVal::Int(y))) => match op {
                '+' => Some(ConstVal::Int(x.wrapping_add(y))),
                '-' => Some(ConstVal::Int(x.wrapping_sub(y))),
                '*' => Some(ConstVal::Int(x.wrapping_mul(y))),
                '/' if y == 0 => {
                    self.diagnostics.warning(op_token.loc, "Divide by zero error during constant folding", "/");
                    Some(ConstVal::Int(i32::MAX))
                }
                '/' => Some(ConstVal::Int(x.wrapping_div(y))),
                _ => None,
            },
            (Some(ConstVal::Float(x)), Some(ConstVal::Float(y))) => match op {
                '+' => Some(ConstVal::Float(x + y)),
                '-' => Some(ConstVal::Float(x - y)),
                '*' => Some(ConstVal::Float(x * y)),
                '/' => Some(ConstVal::Float(x / y)),
                _ => None,
            },
            _ => None,
        };
        out.loop_val = match (a.loop_val, b.loop_val) {
            (Some(x), Some(y)) if matches!(ty, Int | Vector(1)) => match op {
                '+' => Some(x + y),
                '-' => Some(x - y),
                '*' => Some(x * y),
                '/' if y != 0. => Some(if ty == Int { (x / y).trunc() } else { x / y }),
                _ => None,
            },
            _ => None,
        };
        Some(out)
    }

    fn call(&mut self, source: &Token, args: &[Expr<'a>]) -> Option<Expr<'a>> {
        let name = source.text.as_str();
        let failed_before = self.diagnostics.failed();
        let result = self.call_inner(source, name, args);
        if result.is_none() && !self.diagnostics.failed() && !failed_before {
            self.diagnostics.error(source.loc, "no matching overloaded function found", name);
        }
        result
    }

    fn call_inner(&mut self, source: &Token, name: &str, args: &[Expr<'a>]) -> Option<Expr<'a>> {
        if let Some(res) = self.invoke(name, args) { return Some(res); }
        if self.diagnostics.failed() { return None; }
        let precision = args.iter().fold(None, |acc, arg| Precision::max(acc, arg.precision));
        let is_const = args.iter().all(|arg| arg.is_const);
        let non_const_var = args.iter().find_map(|arg| arg.non_const_var);
        if let Some(id) = self.stage.structs.iter().position(|s| s.name == name) {
            let fields = &self.stage.structs[id].fields;
            if fields.len() != args.len() || fields.iter().zip(args).any(|(f, a)| f.ty != a.ty) {
                return None;
            }
            let slot = self.alloc();
            return Some(Expr {
                ty: Struct(id),
                slot,
                precision: None,
                is_const,
                storage: None,
                const_val: None,
                loop_val: None,
                var: None,
                non_const_var,
                cmp_lhs: None,
            });
        }
        if let ("float" | "int", &[x]) = (name, args) && matches!(x.ty, Int | Vector(1)) {
            let ty = Type::parse(name)?;
            let mut out = self.emit(ty, move |v, _| lanes(1, |_| {
                let value = v[x.slot][0];
                if ty == Int { value.trunc() } else { value }
            }));
            out.precision = precision;
            out.is_const = is_const;
            out.non_const_var = non_const_var;
            out.const_val = match (ty, x.const_val) {
                (Int, Some(ConstVal::Float(f))) => Some(ConstVal::Int(f.trunc() as i32)),
                (Int, Some(ConstVal::Int(n))) => Some(ConstVal::Int(n)),
                (Vector(1), Some(ConstVal::Int(n))) => Some(ConstVal::Float(n as f32)),
                (Vector(1), Some(ConstVal::Float(f))) => Some(ConstVal::Float(f)),
                _ => None,
            };
            out.loop_val = match (ty, out.const_val, x.loop_val) {
                (Int, Some(ConstVal::Int(n)), _) => Some(n as f32),
                (Int, None, v) => v.map(f32::trunc),
                (Vector(1), Some(ConstVal::Float(f)), _) => Some(f),
                (Vector(1), None, v) => v,
                _ => None,
            };
            return Some(out);
        }
        match (name, args) {
            ("texture2D", &[sampler, uv]) | ("texture2D", &[sampler, uv, _]) if sampler.ty == Sampler && uv.ty == Vector(2) => {
                if args.len() == 3 && (self.vertex || args[2].ty != Vector(1)) { return None; }
                let mut out = self.emit(Vector(4), move |v, texture| {
                    let pixel = texture[v[sampler.slot][0] as usize].as_ref()
                        .map_or([0.,0.,0.,1.], |level| level.sample([v[uv.slot][0], v[uv.slot][1]]));
                    lanes(4, |i| pixel[i])
                });
                out.precision = sampler.precision;
                out.non_const_var = non_const_var;
                return Some(out);
            }
            ("texture2DProj", &[sampler, uv]) | ("texture2DProj", &[sampler, uv, _])
                if sampler.ty == Sampler && matches!(uv.ty, Vector(3) | Vector(4)) =>
            {
                if args.len() == 3 && (self.vertex || args[2].ty != Vector(1)) { return None; }
                let mut out = self.emit(Vector(4), |_, _| [0.; 16]);
                out.precision = sampler.precision;
                out.non_const_var = non_const_var;
                return Some(out);
            }
            ("textureCube", &[sampler, dir]) | ("textureCube", &[sampler, dir, _])
                if sampler.ty == SamplerCube && dir.ty == Vector(3) =>
            {
                if args.len() == 3 && (self.vertex || args[2].ty != Vector(1)) { return None; }
                let mut out = self.emit(Vector(4), |_, _| [0.; 16]);
                out.precision = sampler.precision;
                out.non_const_var = non_const_var;
                return Some(out);
            }
            ("texture2DLod", &[sampler, uv, lod])
                if self.vertex && sampler.ty == Sampler && uv.ty == Vector(2) && lod.ty == Vector(1) =>
            {
                let mut out = self.emit(Vector(4), |_, _| [0.; 16]);
                out.precision = sampler.precision;
                out.non_const_var = non_const_var;
                return Some(out);
            }
            ("texture2DProjLod", &[sampler, uv, lod])
                if self.vertex && sampler.ty == Sampler && matches!(uv.ty, Vector(3) | Vector(4)) && lod.ty == Vector(1) =>
            {
                let mut out = self.emit(Vector(4), |_, _| [0.; 16]);
                out.precision = sampler.precision;
                out.non_const_var = non_const_var;
                return Some(out);
            }
            ("textureCubeLod", &[sampler, dir, lod])
                if self.vertex && sampler.ty == SamplerCube && dir.ty == Vector(3) && lod.ty == Vector(1) =>
            {
                let mut out = self.emit(Vector(4), |_, _| [0.; 16]);
                out.precision = sampler.precision;
                out.non_const_var = non_const_var;
                return Some(out);
            }
            _ => {}
        }
        if let Some(ty) = Type::parse(name) {
            if ty.is_sampler() { return None; }
            if let (Matrix(n), &[m]) = (ty, args) && let Matrix(src_n) = m.ty {
                let mut out = self.emit(ty, move |v, _| lanes(n * n, |i| {
                    let (col, row) = (i / n, i % n);
                    if col < src_n && row < src_n { v[m.slot][col * src_n + row] }
                    else if col == row { 1. } else { 0. }
                }));
                out.precision = precision;
                out.is_const = is_const;
                out.non_const_var = non_const_var;
                return Some(out);
            }
            if args.iter().any(|a| !matches!(a.ty, Vector(_))) { return None; }
            if let &[scalar] = args && scalar.ty == Vector(1) {
                let mut out = self.emit(ty, move |v, _| lanes(ty.len(), |i| match ty {
                    Matrix(n) if i%n != i/n => 0.,
                    _ => v[scalar.slot][0],
                }));
                out.precision = precision;
                out.is_const = is_const;
                out.non_const_var = non_const_var;
                return Some(out);
            }
            let mut components = Vec::new();
            for arg in args {
                if components.len() >= ty.len() {
                    self.diagnostics.error(source.loc, "too many arguments", "constructor");
                    return None;
                }
                components.extend((0..arg.ty.len()).map(|i| (arg.slot, i)));
            }
            if components.len() < ty.len() {
                self.diagnostics.error(source.loc, "not enough data provided for construction", "constructor");
                return None;
            }
            let mut out = self.emit(ty, move |v, _| lanes(ty.len(), |i| {
                let (slot, index) = components[i];
                v[slot][index]
            }));
            out.precision = precision;
            out.is_const = is_const;
            out.non_const_var = non_const_var;
            return Some(out);
        }
        if args.iter().any(|a| !matches!(a.ty, Vector(_))) { return None; }
        let x = *args.first()?;
        let n = x.ty.len();
        let compatible = |arg: Expr| arg.ty == x.ty || arg.ty == Vector(1);
        let mut out = match (name, args) {
            ("dot", &[_, y]) if x.ty == y.ty => self.emit(Vector(1), move |v, _| {
                lanes(1, |_| dot(n, |i| (v[x.slot][i], v[y.slot][i])))
            }),
            ("length" | "normalize", [_]) => {
                let normalize = name == "normalize";
                self.emit(if normalize { x.ty } else { Vector(1) }, move |v, _| {
                    let length = dot(n, |i| (v[x.slot][i], v[x.slot][i])).sqrt();
                    if normalize { lanes(n, |i| v[x.slot][i] * length.recip()) } else { lanes(1, |_| length) }
                })
            }
            (_, [_]) => {
                let f: fn(f32) -> f32 = match name {
                    "abs" => f32::abs, "floor" => f32::floor, "ceil" => f32::ceil,
                    "sqrt" => f32::sqrt, "fract" => |a| a-a.floor(),
                    "sign" => |a| if a == 0. { 0. } else { a.signum() },
                    _ => return None,
                };
                self.emit(x.ty, move |v, _| lanes(n, |i| f(v[x.slot][i])))
            }
            ("min" | "max" | "mod", &[_, y]) if compatible(y) => {
                let (x_slot, y_slot, y_ty) = (x.slot, y.slot, y.ty);
                let f: fn(f32, f32) -> f32 = match name {
                    "min" => f32::min, "max" => f32::max, _ => |a,b| a-b*(a/b).floor(),
                };
                self.emit(x.ty, move |v, _| lanes(n, |i| f(v[x_slot][i], component(y_slot, y_ty, v, i))))
            }
            ("mix", &[_, y, a]) if x.ty == y.ty && compatible(a) => {
                let (x_slot, y_slot, a_slot, a_ty) = (x.slot, y.slot, a.slot, a.ty);
                self.emit(x.ty, move |v, _| lanes(n, |i| {
                    let start = v[x_slot][i];
                    component(a_slot, a_ty, v, i) * (v[y_slot][i] - start) + start
                }))
            }
            ("clamp", &[_, lo, hi]) if compatible(lo) && lo.ty == hi.ty => {
                let (x_slot, lo_slot, lo_ty, hi_slot, hi_ty) = (x.slot, lo.slot, lo.ty, hi.slot, hi.ty);
                self.emit(x.ty, move |v, _| lanes(n, |i| {
                    v[x_slot][i].max(component(lo_slot, lo_ty, v, i)).min(component(hi_slot, hi_ty, v, i))
                }))
            }
            ("step", &[_, y]) if x.ty == y.ty || x.ty == Vector(1) => {
                let (x_slot, x_ty, y_slot) = (x.slot, x.ty, y.slot);
                self.emit(y.ty, move |v, _| lanes(y.ty.len(), |i| {
                    if v[y_slot][i] < component(x_slot, x_ty, v, i) { 0. } else { 1. }
                }))
            }
            _ => return None,
        };
        out.precision = precision;
        out.is_const = is_const;
        Some(out)
    }
}

fn component(slot: usize, ty: Type, values: &[Value], i: usize) -> f32 {
    values[slot][if ty == Vector(1) { 0 } else { i }]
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

    #[test]
    fn diagnostics_match_angle_messages_for_types_loops_limits_and_warnings() {
        let vs = "void main(){gl_Position=vec4(1.);}";
        let fs = "precision mediump float;void main(){gl_FragColor=vec4(1.);}";

        let [v, _, l] = Program::diagnostics("void main(){float x=1;gl_Position=vec4(1.);}", fs);
        assert!(!v.0 && !l.0);
        assert_eq!(v.1, "ERROR: 0:1: '=' : cannot convert from 'const int' to 'highp float'\n");
        assert_eq!(l.1, "Vertex shader is not compiled.\n");

        let [v, _, _] = Program::diagnostics("void main(){int n=2;for(int i=0;i<n;i++){}gl_Position=vec4(1.);}", fs);
        assert!(!v.0);
        assert_eq!(v.1, "ERROR: 0:1: 'i' : Loop index cannot be compared with non-constant expression\n");

        let [v, f, l] = Program::diagnostics("uniform vec4 u[4097];void main(){gl_Position=u[0];}", fs);
        assert!(v.0 && f.0 && !l.0);
        assert_eq!(l.1, "VERTEX shader uniforms count exceeds MAX_VERTEX_UNIFORM_VECTORS(4096)\n");

        let [v, f, l] = Program::diagnostics(
            "attribute mat4 m0,m1,m2,m3,m4;void main(){gl_Position=m0[0]+m1[0]+m2[0]+m3[0]+m4[0];}",
            fs,
        );
        assert!(v.0 && f.0 && !l.0);
        assert_eq!(l.1, "Too many attributes (m4)\n");

        let [v, f, l] = Program::diagnostics("#define A__B 1.\nvoid main(){gl_Position=vec4(A__B);}", fs);
        assert!(v.0 && f.0 && l.0);
        assert_eq!(
            v.1,
            "WARNING: 0:1: 'A__B' : macro name with a double underscore is reserved - unintented behavior is possible\n"
        );
        assert!(f.1.is_empty() && l.1.is_empty());

        let [_, f, l] = Program::diagnostics(vs, "precision mediump float;uniform vec4 u[4097];void main(){gl_FragColor=u[0];}");
        assert!(f.0 && !l.0);
        assert_eq!(l.1, "FRAGMENT shader uniforms count exceeds MAX_FRAGMENT_UNIFORM_VECTORS(4096)\n");

        let a17 = "attribute vec4 a0,a1,a2,a3,a4,a5,a6,a7,a8,a9,b0,b1,b2,b3,b4,b5,b6;";
        let sum17 = "a0+a1+a2+a3+a4+a5+a6+a7+a8+a9+b0+b1+b2+b3+b4+b5+b6";
        let [v, f, l] = Program::diagnostics(&format!("{a17}void main(){{gl_Position=vec4(1.);if(true){{gl_Position={sum17};}}}}"), fs);
        assert!(v.0 && f.0 && !l.0 && l.1 == "Too many attributes (b6)\n");

        let [v, f, l] = Program::diagnostics(&format!("{a17}vec4 f(){{return {sum17};}}void main(){{gl_Position=f();}}"), fs);
        assert!(v.0 && f.0 && !l.0 && l.1 == "Too many attributes (b6)\n");

        let [v, f, l] = Program::diagnostics(&format!("{a17}vec4 f(){{return {sum17};}}void main(){{gl_Position=vec4(1.);}}"), fs);
        assert!(v.0 && f.0 && l.0 && l.1.is_empty());

        let [v, _, _] = Program::diagnostics("void main(){int i=0;while(i<2){}gl_Position=vec4(1.);}", fs);
        assert!(!v.0);
        assert_eq!(
            v.1,
            "ERROR: 0:1: 'while' : This type of loop is not allowed\nERROR: 0:1: 'for' : Missing init declaration\nERROR: 0:1: 'i' : Expected loop index\n"
        );

        let [v, _, _] = Program::diagnostics("void main(){do{}while(false);gl_Position=vec4(1.);}", fs);
        assert!(!v.0 && v.1 == "ERROR: 0:1: 'do' : This type of loop is not allowed\n");

        let [v, f, l] = Program::diagnostics(&format!("{a17}void main(){{gl_Position=vec4(1.);if(false){{gl_Position={sum17};}}}}"), fs);
        assert!(v.0 && f.0 && l.0 && l.1.is_empty());

        let [v, _, _] = Program::diagnostics("void main(){int i=0;while(i<2&&true){}gl_Position=vec4(1.);}", fs);
        assert!(!v.0);
        assert_eq!(
            v.1,
            "ERROR: 0:1: 'while' : This type of loop is not allowed\nERROR: 0:1: 'for' : Missing init declaration\nERROR: 0:1: 'for' : Invalid condition\n"
        );

        for inf in ["while(1==1){}", "while(!false){}", "while((true)){}"] {
            let [v, _, _] = Program::diagnostics(&format!("void main(){{{inf}gl_Position=vec4(1.);}}"), fs);
            assert!(!v.0);
            assert_eq!(
                v.1,
                "ERROR: 0:1: 'while' : This type of loop is not allowed\nERROR: 0:1: 'for' : Missing init declaration\nERROR: 0:1: 'for' : Invalid condition\nERROR: 0:1: '' : Infinite loop detected in the shader\n"
            );
        }

        for neg in ["a[-1]", "a[-(1)]", "a[-2147483648]", "a[1-3]"] {
            let [v, _, _] = Program::diagnostics(&format!("void main(){{float a[2];float x={neg};gl_Position=vec4(1.);}}"), fs);
            assert!(!v.0 && v.1 == "ERROR: 0:1: '[]' : index expression is negative\n");
        }

        let paren60 = format!("#if {}1{}\n{vs}\n#endif\n", "(".repeat(60), ")".repeat(60));
        let [v, f, l] = Program::diagnostics(&paren60, fs);
        assert!(v.0 && f.0 && l.0 && v.1.is_empty());

        let mut exp_if = String::from("#define M0 1\n");
        for i in 1..=16 {
            exp_if.push_str(&format!("#define M{i} M{}+M{}\n", i - 1, i - 1));
        }
        exp_if.push_str(&format!("#if M16\n{vs}\n#endif\n"));
        let [v, f, l] = Program::diagnostics(&exp_if, fs);
        assert!(v.0 && f.0 && l.0 && v.1.is_empty());

        let mut over_cap = String::from("#define M0 1\n");
        for i in 1..=22 {
            over_cap.push_str(&format!("#define M{i} M{}+M{}\n", i - 1, i - 1));
        }
        over_cap.push_str(&format!("#if M22 + 1 2 3\n{vs}\n#else\n{vs}\n#endif\n"));
        let [v, _, _] = Program::diagnostics(&over_cap, fs);
        assert!(!v.0);
        assert_eq!(v.1, "ERROR: 0:24: '' : preprocessor conditional token limit exceeded\n");
    }
}
