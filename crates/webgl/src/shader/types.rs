#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub(super) enum Precision {
    Low,
    Medium,
    High,
}

impl Precision {
    pub(super) fn parse(token: &str) -> Option<Self> {
        Some(match token {
            "lowp" => Self::Low,
            "mediump" => Self::Medium,
            "highp" => Self::High,
            _ => return None,
        })
    }

    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Low => "lowp",
            Self::Medium => "mediump",
            Self::High => "highp",
        }
    }

    pub(super) fn max(a: Option<Self>, b: Option<Self>) -> Option<Self> {
        match (a, b) {
            (Some(Self::High), _) | (_, Some(Self::High)) => Some(Self::High),
            (Some(Self::Medium), _) | (_, Some(Self::Medium)) => Some(Self::Medium),
            (Some(Self::Low), _) | (_, Some(Self::Low)) => Some(Self::Low),
            (None, None) => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub(super) enum BaseType {
    Void,
    Bool,
    Int,
    Float,
    Vec(usize),
    IVec(usize),
    BVec(usize),
    Mat(usize),
    Sampler2D,
    SamplerCube,
    Struct(usize),
}

impl BaseType {
    pub(super) fn parse_builtin(token: &str) -> Option<Self> {
        Some(match token {
            "void" => Self::Void,
            "bool" => Self::Bool,
            "int" => Self::Int,
            "float" => Self::Float,
            "vec2" => Self::Vec(2),
            "vec3" => Self::Vec(3),
            "vec4" => Self::Vec(4),
            "ivec2" => Self::IVec(2),
            "ivec3" => Self::IVec(3),
            "ivec4" => Self::IVec(4),
            "bvec2" => Self::BVec(2),
            "bvec3" => Self::BVec(3),
            "bvec4" => Self::BVec(4),
            "mat2" => Self::Mat(2),
            "mat3" => Self::Mat(3),
            "mat4" => Self::Mat(4),
            "sampler2D" => Self::Sampler2D,
            "samplerCube" => Self::SamplerCube,
            _ => return None,
        })
    }

    pub(super) fn is_sampler(self) -> bool {
        matches!(self, Self::Sampler2D | Self::SamplerCube)
    }

    pub(super) fn is_float_gen(self) -> Option<usize> {
        match self {
            Self::Float => Some(1),
            Self::Vec(n) => Some(n),
            _ => None,
        }
    }

    pub(super) fn vector_len(self) -> Option<usize> {
        match self {
            Self::Vec(n) | Self::IVec(n) | Self::BVec(n) => Some(n),
            _ => None,
        }
    }

    pub(super) fn scalar_base(self) -> Option<Self> {
        match self {
            Self::Float | Self::Vec(_) | Self::Mat(_) => Some(Self::Float),
            Self::Int | Self::IVec(_) => Some(Self::Int),
            Self::Bool | Self::BVec(_) => Some(Self::Bool),
            _ => None,
        }
    }

    pub(super) fn make_vec(scalar: Self, len: usize) -> Self {
        match (scalar, len) {
            (Self::Float, 1) => Self::Float,
            (Self::Float, n) => Self::Vec(n),
            (Self::Int, 1) => Self::Int,
            (Self::Int, n) => Self::IVec(n),
            (Self::Bool, 1) => Self::Bool,
            (Self::Bool, n) => Self::BVec(n),
            _ => unreachable!(),
        }
    }

    pub(super) fn components(self) -> usize {
        match self {
            Self::Vec(n) | Self::IVec(n) | Self::BVec(n) => n,
            Self::Mat(n) => n * n,
            Self::Void | Self::Bool | Self::Int | Self::Float | Self::Sampler2D | Self::SamplerCube | Self::Struct(_) => 1,
        }
    }

    pub(super) fn attribute_slots(self) -> usize {
        match self {
            Self::Mat(n) => n,
            _ => 1,
        }
    }

    pub(super) fn angle_name(self, structs: &[StructDef]) -> String {
        match self {
            Self::Void => "void".to_owned(),
            Self::Bool => "bool".to_owned(),
            Self::Int => "int".to_owned(),
            Self::Float => "float".to_owned(),
            Self::Vec(n) => format!("{n}-component vector of float"),
            Self::IVec(n) => format!("{n}-component vector of int"),
            Self::BVec(n) => format!("{n}-component vector of bool"),
            Self::Mat(n) => format!("{n}X{n} matrix of float"),
            Self::Sampler2D => "sampler2D".to_owned(),
            Self::SamplerCube => "samplerCube".to_owned(),
            Self::Struct(id) => {
                let s = &structs[id];
                format!("structure '{}' (symbol id {})", s.name, s.symbol_id)
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct StructField {
    pub name: String,
    pub ty: BaseType,
    pub precision: Option<Precision>,
    pub array_len: Option<usize>,
}

#[derive(Clone, Debug)]
pub(super) struct StructDef {
    pub name: String,
    pub symbol_id: usize,
    pub fields: Vec<StructField>,
    pub contains_sampler: bool,
    pub contains_array: bool,
    pub nesting_depth: usize,
    pub private_bytes: Option<u64>,
    pub uniform_bytes: Option<u64>,
    pub uniform_vectors: Option<u64>,
    pub sampler_count: Option<u64>,
    pub slot_count: Option<usize>,
}

impl StructDef {
    pub(super) fn new(
        name: String,
        symbol_id: usize,
        fields: Vec<StructField>,
        contains_sampler: bool,
        contains_array: bool,
        nesting_depth: usize,
        existing: &[StructDef],
    ) -> Self {
        let mut private_bytes = Some(0u64);
        let mut uniform_bytes = Some(0u64);
        let mut uniform_vectors = Some(0u64);
        let mut sampler_count = Some(0u64);
        let mut slot_count = Some(0usize);
        for f in &fields {
            private_bytes = private_bytes.and_then(|s| {
                s.checked_add(checked_private_bytes(f.ty, f.array_len, existing)?)
            });
            uniform_bytes = uniform_bytes.and_then(|s| {
                s.checked_add(checked_uniform_bytes(f.ty, f.array_len, existing)?)
            });
            uniform_vectors = uniform_vectors.and_then(|s| {
                s.checked_add(checked_uniform_vectors(f.ty, f.array_len, existing)?)
            });
            sampler_count = sampler_count.and_then(|s| {
                s.checked_add(checked_sampler_count(f.ty, f.array_len, existing)?)
            });
            slot_count = slot_count.and_then(|s| {
                s.checked_add(checked_slot_count(f.ty, f.array_len, existing)?)
            });
        }
        Self {
            name,
            symbol_id,
            fields,
            contains_sampler,
            contains_array,
            nesting_depth,
            private_bytes,
            uniform_bytes,
            uniform_vectors,
            sampler_count,
            slot_count,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Storage {
    Attribute,
    Uniform,
    Varying,
    Global,
    Local,
    Const,
    Index,
    Output,
    FragColor,
    FragData,
    FragCoord,
    FrontFacing,
    PointCoord,
    PointSize,
}

pub(super) fn format_angle_type(
    ty: BaseType,
    precision: Option<Precision>,
    is_const: bool,
    storage: Option<Storage>,
    structs: &[StructDef],
) -> String {
    let name = ty.angle_name(structs);
    if is_const {
        return match (ty, precision) {
            (BaseType::Bool | BaseType::BVec(_) | BaseType::Void | BaseType::Struct(_), _) | (_, None) => {
                format!("const {name}")
            }
            (_, Some(p)) => format!("const {} {name}", p.as_str()),
        };
    }
    let base = match (ty, precision) {
        (BaseType::Bool | BaseType::BVec(_) | BaseType::Void | BaseType::Struct(_), _) | (_, None) => name,
        (_, Some(p)) => format!("{} {name}", p.as_str()),
    };
    match storage {
        Some(Storage::Attribute) => format!("attribute {base}"),
        Some(Storage::Uniform) => format!("uniform {base}"),
        Some(Storage::Varying) => format!("varying {base}"),
        Some(Storage::Output | Storage::PointSize) => format!("out {base}"),
        Some(Storage::FragColor) => format!("FragColor {base}"),
        Some(Storage::FragData) => format!("FragData {base}"),
        Some(Storage::FragCoord) => format!("FragCoord {base}"),
        Some(Storage::FrontFacing) => format!("FrontFacing {base}"),
        Some(Storage::PointCoord) => format!("PointCoord {base}"),
        Some(Storage::Local | Storage::Global | Storage::Index | Storage::Const) | None => base,
    }
}

pub(super) const MAX_VARIABLE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub(super) const MAX_PRIVATE_BYTES: u64 = 64 * 1024;
pub(super) const MAX_TOTAL_PRIVATE_BYTES: u64 = 16 * 1024 * 1024;

pub(super) fn checked_private_bytes(ty: BaseType, array_len: Option<usize>, structs: &[StructDef]) -> Option<u64> {
    let base: u64 = match ty {
        BaseType::Struct(id) => structs[id].private_bytes?,
        BaseType::Mat(n) => (n as u64).checked_mul(n as u64)?.checked_mul(4)?,
        BaseType::Vec(n) | BaseType::IVec(n) | BaseType::BVec(n) => (n as u64).checked_mul(4)?,
        BaseType::Void | BaseType::Bool | BaseType::Int | BaseType::Float
        | BaseType::Sampler2D | BaseType::SamplerCube => 4,
    };
    let count = array_len.unwrap_or(1) as u64;
    base.checked_mul(count)
}

pub(super) fn checked_uniform_bytes(ty: BaseType, array_len: Option<usize>, structs: &[StructDef]) -> Option<u64> {
    let base: u64 = match ty {
        BaseType::Struct(id) => structs[id].uniform_bytes?,
        BaseType::Mat(n) => (n as u64).checked_mul(16)?,
        _ => 16,
    };
    let count = array_len.unwrap_or(1) as u64;
    base.checked_mul(count)
}

pub(super) fn checked_uniform_vectors(ty: BaseType, array_len: Option<usize>, structs: &[StructDef]) -> Option<u64> {
    let base: u64 = match ty {
        BaseType::Struct(id) => structs[id].uniform_vectors?,
        t if t.is_sampler() => 0,
        BaseType::Mat(n) => n as u64,
        _ => 1,
    };
    let count = array_len.unwrap_or(1) as u64;
    base.checked_mul(count)
}

pub(super) fn checked_sampler_count(ty: BaseType, array_len: Option<usize>, structs: &[StructDef]) -> Option<u64> {
    let base: u64 = match ty {
        BaseType::Struct(id) => structs[id].sampler_count?,
        t if t.is_sampler() => 1,
        _ => 0,
    };
    let count = array_len.unwrap_or(1) as u64;
    base.checked_mul(count)
}

pub(super) fn checked_slot_count(ty: BaseType, array_len: Option<usize>, structs: &[StructDef]) -> Option<usize> {
    let base: usize = match ty {
        BaseType::Struct(id) => structs[id].slot_count?,
        BaseType::Void => 0,
        _ => 1,
    };
    let count = array_len.unwrap_or(1);
    base.checked_mul(count)
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum ConstVal {
    Bool([bool; 4], usize),
    Int([i32; 4], usize),
    Float([f32; 16], usize),
}

impl ConstVal {
    pub(super) fn scalar_bool(b: bool) -> Self {
        Self::Bool([b, false, false, false], 1)
    }
    pub(super) fn scalar_int(i: i32) -> Self {
        Self::Int([i, 0, 0, 0], 1)
    }
    pub(super) fn scalar_float(f: f32) -> Self {
        let mut a = [0.; 16];
        a[0] = f;
        Self::Float(a, 1)
    }
    pub(super) fn as_bool(self) -> Option<bool> {
        match self { Self::Bool(a, 1) => Some(a[0]), _ => None }
    }
    pub(super) fn as_int(self) -> Option<i32> {
        match self { Self::Int(a, 1) => Some(a[0]), _ => None }
    }
    pub(super) fn to_value(self) -> [f32; 16] {
        let mut out = [0.; 16];
        match self {
            Self::Bool(a, n) => {
                for i in 0..n { out[i] = if a[i] { 1. } else { 0. }; }
            }
            Self::Int(a, n) => {
                for i in 0..n { out[i] = f32::from_bits(a[i].cast_unsigned()); }
            }
            Self::Float(a, n) => {
                out[..n].copy_from_slice(&a[..n]);
            }
        }
        out
    }
}
