use super::super::essl::diagnostics::{Diagnostics, Loc};
use super::types::{BaseType, ConstVal, Precision};
use super::{Eval, Units, Value, lanes};

pub(super) fn is_builtin_signature(name: &str, params: &[BaseType], essl3: bool) -> bool {
    let name = if essl3 && name == "texture" {
        match params.first() {
            Some(BaseType::SamplerCube) => "textureCube",
            _ => "texture2D",
        }
    } else {
        name
    };
    match (name, params) {
        (
            "radians" | "degrees" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan"
            | "exp" | "log" | "exp2" | "log2" | "sqrt" | "inversesqrt"
            | "abs" | "sign" | "floor" | "ceil" | "fract" | "length" | "normalize"
            | "dFdx" | "dFdy" | "fwidth",
            &[a],
        ) => a.is_float_gen().is_some(),
        ("pow" | "atan" | "distance" | "dot" | "reflect", &[a, b]) => a.is_float_gen().is_some() && a == b,
        ("mod" | "min" | "max", &[a, b]) => a.is_float_gen().is_some() && (b == a || b == BaseType::Float),
        ("step", &[a, b]) => b.is_float_gen().is_some() && (a == b || a == BaseType::Float),
        ("cross", &[BaseType::Vec(3), BaseType::Vec(3)]) => true,
        ("matrixCompMult", &[BaseType::Mat(n), BaseType::Mat(m)]) => n == m,
        ("clamp", &[a, b, c]) => a.is_float_gen().is_some() && b == c && (b == a || b == BaseType::Float),
        ("mix", &[a, b, c]) => a.is_float_gen().is_some() && a == b && (c == a || c == BaseType::Float),
        ("smoothstep", &[a, b, c]) => c.is_float_gen().is_some() && a == b && (a == c || a == BaseType::Float),
        ("faceforward", &[a, b, c]) => a.is_float_gen().is_some() && a == b && b == c,
        ("refract", &[a, b, BaseType::Float]) => a.is_float_gen().is_some() && a == b,
        ("lessThan" | "lessThanEqual" | "greaterThan" | "greaterThanEqual", &[a, b]) => {
            a == b && matches!(a, BaseType::Vec(_) | BaseType::IVec(_))
        }
        ("equal" | "notEqual", &[a, b]) => {
            a == b && matches!(a, BaseType::Vec(_) | BaseType::IVec(_) | BaseType::BVec(_))
        }
        ("any" | "all" | "not", &[BaseType::BVec(_)]) => true,
        ("texture2D", &[BaseType::Sampler2D, BaseType::Vec(2)])
        | ("texture2D", &[BaseType::Sampler2D, BaseType::Vec(2), BaseType::Float]) => true,
        ("texture2DProj", &[BaseType::Sampler2D, BaseType::Vec(3 | 4)])
        | ("texture2DProj", &[BaseType::Sampler2D, BaseType::Vec(3 | 4), BaseType::Float]) => true,
        ("texture2DLod", &[BaseType::Sampler2D, BaseType::Vec(2), BaseType::Float]) => true,
        ("texture2DProjLod", &[BaseType::Sampler2D, BaseType::Vec(3 | 4), BaseType::Float]) => true,
        ("textureCube", &[BaseType::SamplerCube, BaseType::Vec(3)])
        | ("textureCube", &[BaseType::SamplerCube, BaseType::Vec(3), BaseType::Float]) => true,
        ("textureCubeLod", &[BaseType::SamplerCube, BaseType::Vec(3), BaseType::Float]) => true,
        _ => false,
    }
}

pub(super) struct BuiltinResult {
    pub ty: BaseType,
    pub precision: Option<Precision>,
    pub eval: Eval,
    pub const_val: Option<ConstVal>,
}

fn component(slot: usize, ty: BaseType, values: &[Value], i: usize) -> f32 {
    values[slot][if ty.components() == 1 { 0 } else { i }]
}

pub(super) fn dot(n: usize, pair: impl Fn(usize) -> (f32, f32)) -> f32 {
    let (x, y) = pair(0);
    (1..n).fold(x * y, |sum, i| {
        let (x, y) = pair(i);
        x * y + sum
    })
}

const PI: f32 = std::f32::consts::PI;
const DEG_TO_RAD: f32 = PI / 180.0;
const RAD_TO_DEG: f32 = 180.0 / PI;
const PI2: f32 = 0.15915494;
const SIN5_A: f32 = 74.43889;
const SIN5_B: f32 = -41.16937;
const SIN5_C: f32 = 6.2823086;

fn min_sw(x: f32, y: f32) -> f32 {
    if x < y { x } else { y }
}

fn max_sw(x: f32, y: f32) -> f32 {
    if x > y { x } else { y }
}

fn sin5(x: f32) -> f32 {
    let x2 = x * x;
    ((SIN5_A * x2 + SIN5_B) * x2 + SIN5_C) * x
}

fn sw_sin(x: f32) -> f32 {
    let x2 = x * -PI2 + 0.25;
    let z = 0.25 - (x2 - x2.round_ties_even()).abs();
    sin5(z)
}

fn sw_cos(x: f32) -> f32 {
    let x2 = x * PI2;
    let z = 0.25 - (x2 - x2.round_ties_even()).abs();
    sin5(z)
}

fn sw_tan(x: f32) -> f32 {
    sw_sin(x) / sw_cos(x)
}

fn asin_4_terms(x: f32) -> f32 {
    let absx = x.abs();
    let poly = 1.5707288 + absx * (-0.2121144 + absx * (0.0742610 + absx * -0.0187293));
    let r = 1.5707964 - (1.0 - absx).sqrt() * poly;
    f32::from_bits(r.to_bits() | (x.to_bits() & 0x80000000))
}

fn asin_8_terms(x: f32) -> f32 {
    let absx = x.abs();
    let poly = std::f32::consts::FRAC_PI_2
        + absx
            * (-0.2145988
                + absx
                    * (0.08897899
                        + absx
                            * (-0.050174305
                                + absx
                                    * (0.03089188
                                        + absx
                                            * (-0.017088126
                                                + absx * (0.006700901 + absx * -0.0012624911))))));
    let r = 1.5707964 - (1.0 - absx).sqrt() * poly;
    f32::from_bits(r.to_bits() | (x.to_bits() & 0x80000000))
}

fn sw_asin_highp(x: f32) -> f32 {
    x.asin()
}

fn sw_asin_relaxed(x: f32) -> f32 {
    asin_8_terms(x)
}

fn sw_acos(x: f32) -> f32 {
    1.5707964 - asin_4_terms(x)
}

fn atan_01(x: f32) -> f32 {
    let x2 = x * x;
    x + x
        * (x2
            * (-0.33333147
                + x2
                    * (0.19993551
                        + x2
                            * (-0.142089
                                + x2
                                    * (0.10656264
                                        + x2
                                            * (-0.07528964
                                                + x2
                                                    * (0.042909614
                                                        + x2
                                                            * (-0.016165737
                                                                + x2 * 0.0028662257))))))))
}

fn sw_atan(x: f32) -> f32 {
    let absx = x.abs();
    let o = absx >= 1.0;
    let y = if o { 1.0 / absx } else { absx };
    let theta = atan_01(y);
    let r = if o { 1.5707964 - theta } else { theta };
    f32::from_bits(r.to_bits() | (x.to_bits() & 0x80000000))
}

fn sw_atan2(y: f32, x: f32) -> f32 {
    let pi = std::f32::consts::PI;
    let half_pi = 1.5707964_f32;
    let quarter_pi = std::f32::consts::FRAC_PI_4;
    let s = y < 0.0;
    let mut theta = if s { -pi } else { 0.0 };
    let x0 = f32::from_bits((y.to_bits() & 0x80000000) ^ x.to_bits());
    let y0 = y.abs();
    let q = x0 < 0.0;
    if q {
        theta += half_pi;
    }
    let (x1, y1) = if q { (y0, -x0) } else { (x0, y0) };
    let o = y1 >= x1;
    let (x2, y2) = if o { (y1, x1) } else { (x1, y1) };
    let zero_x = x2 == 0.0;
    let inf_y = y2.to_bits() & 0x7fffffff == 0x7f800000;
    let atan2_theta = atan_01(y2 / x2);
    let add = if !zero_x && !inf_y {
        if o { half_pi - atan2_theta } else { atan2_theta }
    } else if inf_y {
        quarter_pi
    } else {
        0.0
    };
    theta += add;
    let precision_loss = s && q && o && !inf_y;
    if precision_loss { -atan2_theta } else { theta }
}

fn sw_exp2(x: f32) -> f32 {
    let x0 = max_sw(min_sw(x, 128.0), f32::from_bits(0xC2FDFFFF));
    let i = (x0 - 0.5).round_ties_even() as i32;
    let ii = f32::from_bits((i.wrapping_add(127) << 23).cast_unsigned());
    let f = x0 - i as f32;
    let mut ff = f32::from_bits(0x3AF61905);
    ff = ff * f + f32::from_bits(0x3C134806);
    ff = ff * f + f32::from_bits(0x3D64AA23);
    ff = ff * f + f32::from_bits(0x3E75EAD4);
    ff = ff * f + f32::from_bits(0x3F31727B);
    ff = ff * f + 1.0;
    ii * ff
}

fn sw_log2(x: f32) -> f32 {
    let bits = x.to_bits();
    let x1bits = ((bits & 0x7F800000) >> 8) | 1.0_f32.to_bits();
    let mut x1 = (f32::from_bits(x1bits) - 1.4960938) * 256.0;
    let x0 = f32::from_bits((bits & 0x007FFFFF) | 1.0_f32.to_bits());
    let x2 = (9.5428179e-2 * x0 + 4.7779095e-1) * x0 + 1.9782813e-1;
    let x3 = ((1.6618466e-2 * x0 + 2.0350508e-1) * x0 + 0.273829) * x0 + 0.04049669;
    x1 += (x0 - 1.0) * (x2 / x3);
    if bits == 0x7F800000 { x } else { x1 }
}

fn sw_exp(x: f32) -> f32 {
    sw_exp2(std::f32::consts::LOG2_E * x)
}

fn sw_log(x: f32) -> f32 {
    std::f32::consts::LN_2 * sw_log2(x)
}

fn sw_pow(x: f32, y: f32) -> f32 {
    let l = sw_log2(x);
    sw_exp2(l * y)
}

fn sw_sqrt(x: f32) -> f32 {
    x.sqrt()
}

fn sw_inversesqrt(x: f32) -> f32 {
    1.0 / sw_sqrt(x)
}

fn sw_abs(x: f32) -> f32 {
    x.abs()
}

fn sw_sign(x: f32) -> f32 {
    if x < 0.0 {
        -1.0
    } else if x > 0.0 {
        1.0
    } else {
        0.0
    }
}

fn sw_floor(x: f32) -> f32 {
    x.floor()
}

fn sw_ceil(x: f32) -> f32 {
    x.ceil()
}

fn sw_fract(x: f32) -> f32 {
    min_sw(x - sw_floor(x), f32::from_bits(0x3F7FFFFF))
}

fn sw_radians(d: f32) -> f32 {
    d * DEG_TO_RAD
}

fn sw_degrees(r: f32) -> f32 {
    r * RAD_TO_DEG
}

fn eval_unary_float(name: &str, relaxed: bool) -> Option<fn(f32) -> f32> {
    Some(match name {
        "radians" => sw_radians,
        "degrees" => sw_degrees,
        "sin" => sw_sin,
        "cos" => sw_cos,
        "tan" => sw_tan,
        "asin" => if relaxed { sw_asin_relaxed } else { sw_asin_highp },
        "acos" => sw_acos,
        "atan" => sw_atan,
        "exp" => sw_exp,
        "log" => sw_log,
        "exp2" => sw_exp2,
        "log2" => sw_log2,
        "sqrt" => sw_sqrt,
        "inversesqrt" => sw_inversesqrt,
        "abs" => sw_abs,
        "sign" => sw_sign,
        "floor" => sw_floor,
        "ceil" => sw_ceil,
        "fract" => sw_fract,
        _ => return None,
    })
}

fn angle_min(a: f32, b: f32) -> f32 {
    if b < a { b } else { a }
}

fn angle_max(a: f32, b: f32) -> f32 {
    if a < b { b } else { a }
}

fn angle_clamp(x: f32, min: f32, max: f32) -> f32 {
    if x > min { if x > max { max } else { x } } else { min }
}

fn angle_vector_length(values: &[f32]) -> f32 {
    let mut result = 0.0f32;
    for &value in values {
        result += value * value;
    }
    result.sqrt()
}

fn angle_vector_dot(a: &[f32], b: &[f32]) -> f32 {
    let mut result = 0.0f32;
    for i in 0..a.len() {
        result += a[i] * b[i];
    }
    result
}

fn fold_unary_float(name: &str) -> Option<fn(f32) -> f32> {
    Some(match name {
        "radians" => |d| DEG_TO_RAD * d,
        "degrees" => |r| RAD_TO_DEG * r,
        "sin" => f32::sin,
        "cos" => f32::cos,
        "tan" => f32::tan,
        "asin" => |x| if x.abs() > 1.0 { 0.0 } else { x.asin() },
        "acos" => |x| if x.abs() > 1.0 { 0.0 } else { x.acos() },
        "atan" => f32::atan,
        "exp" => f32::exp,
        "log" => |x| if x <= 0.0 { 0.0 } else { x.ln() },
        "exp2" => f32::exp2,
        "log2" => |x| if x <= 0.0 { 0.0 } else { x.ln() / 2.0f32.ln() },
        "sqrt" => |x| if x < 0.0 { 0.0 } else { x.sqrt() },
        "inversesqrt" => |x| if x <= 0.0 { 0.0 } else { 1.0 / x.sqrt() },
        "abs" => f32::abs,
        "sign" => sw_sign,
        "floor" => f32::floor,
        "ceil" => f32::ceil,
        "fract" => |a| a - a.floor(),
        _ => return None,
    })
}

pub(super) fn call_builtin(
    name: &str,
    call_loc: Loc,
    vertex: bool,
    args: &[(BaseType, usize, Option<Precision>, Option<ConstVal>)],
    diagnostics: &mut Diagnostics,
    essl3: bool,
) -> Option<BuiltinResult> {
    let prec = args.iter().fold(None, |acc, a| Precision::max(acc, a.2));
    let name = if essl3 && name == "texture" {
        match args.first().map(|a| a.0) {
            Some(BaseType::SamplerCube) => "textureCube",
            _ => "texture2D",
        }
    } else {
        name
    };

    match (name, args) {
        ("texture2D", &[(BaseType::Sampler2D, s, sp, _), (BaseType::Vec(2), uv, _, _)])
        | ("texture2D", &[(BaseType::Sampler2D, s, sp, _), (BaseType::Vec(2), uv, _, _), (BaseType::Float, _, _, _)]) => {
            if args.len() == 3 && vertex {
                return None;
            }
            return Some(BuiltinResult {
                ty: BaseType::Vec(4),
                precision: sp,
                eval: Box::new(move |v: &[Value], texture: &Units| {
                    let unit = v[s][0];
                    let pixel = match unit { u if u == 0. => texture[0].as_ref(), u if u == 1. => texture[1].as_ref(), _ => None }
                        .map_or([0., 0., 0., 1.], |level| level.sample([v[uv][0], v[uv][1]]));
                    lanes(4, |i| pixel[i])
                }),
                const_val: None,
            });
        }
        ("texture2DProj", &[(BaseType::Sampler2D, s, sp, _), (BaseType::Vec(n @ (3 | 4)), uv, _, _)])
        | ("texture2DProj", &[(BaseType::Sampler2D, s, sp, _), (BaseType::Vec(n @ (3 | 4)), uv, _, _), (BaseType::Float, _, _, _)]) => {
            if args.len() == 3 && vertex {
                return None;
            }
            return Some(BuiltinResult {
                ty: BaseType::Vec(4),
                precision: sp,
                eval: Box::new(move |v: &[Value], texture: &Units| {
                    let unit = v[s][0];
                    let q = v[uv][n - 1];
                    let pixel = match unit { u if u == 0. => texture[0].as_ref(), u if u == 1. => texture[1].as_ref(), _ => None }
                        .map_or([0., 0., 0., 1.], |level| level.sample([v[uv][0] / q, v[uv][1] / q]));
                    lanes(4, |i| pixel[i])
                }),
                const_val: None,
            });
        }
        ("textureCube", &[(BaseType::SamplerCube, _, sp, _), (BaseType::Vec(3), _, _, _)])
        | ("textureCube", &[(BaseType::SamplerCube, _, sp, _), (BaseType::Vec(3), _, _, _), (BaseType::Float, _, _, _)]) => {
            if args.len() == 3 && vertex {
                return None;
            }
            return Some(BuiltinResult {
                ty: BaseType::Vec(4),
                precision: sp,
                eval: Box::new(|_, _| lanes(4, |i| if i == 3 { 1. } else { 0. })),
                const_val: None,
            });
        }
        ("texture2DLod", &[(BaseType::Sampler2D, s, sp, _), (BaseType::Vec(2), uv, _, _), (BaseType::Float, _, _, _)]) if vertex => {
            return Some(BuiltinResult {
                ty: BaseType::Vec(4),
                precision: sp,
                eval: Box::new(move |v: &[Value], texture: &Units| {
                    let unit = v[s][0];
                    let pixel = match unit { u if u == 0. => texture[0].as_ref(), u if u == 1. => texture[1].as_ref(), _ => None }
                        .map_or([0., 0., 0., 1.], |level| level.sample([v[uv][0], v[uv][1]]));
                    lanes(4, |i| pixel[i])
                }),
                const_val: None,
            });
        }
        ("texture2DProjLod", &[(BaseType::Sampler2D, s, sp, _), (BaseType::Vec(n @ (3 | 4)), uv, _, _), (BaseType::Float, _, _, _)]) if vertex => {
            return Some(BuiltinResult {
                ty: BaseType::Vec(4),
                precision: sp,
                eval: Box::new(move |v: &[Value], texture: &Units| {
                    let unit = v[s][0];
                    let q = v[uv][n - 1];
                    let pixel = match unit { u if u == 0. => texture[0].as_ref(), u if u == 1. => texture[1].as_ref(), _ => None }
                        .map_or([0., 0., 0., 1.], |level| level.sample([v[uv][0] / q, v[uv][1] / q]));
                    lanes(4, |i| pixel[i])
                }),
                const_val: None,
            });
        }
        ("textureCubeLod", &[(BaseType::SamplerCube, _, sp, _), (BaseType::Vec(3), _, _, _), (BaseType::Float, _, _, _)]) if vertex => {
            return Some(BuiltinResult {
                ty: BaseType::Vec(4),
                precision: sp,
                eval: Box::new(|_, _| lanes(4, |i| if i == 3 { 1. } else { 0. })),
                const_val: None,
            });
        }
        _ => {}
    }

    match (name, args) {
        ("any", &[(BaseType::BVec(n), s, _, cv)]) => {
            let const_val = match cv {
                Some(ConstVal::Bool(a, _)) => Some(ConstVal::scalar_bool(a[..n].iter().any(|&b| b))),
                _ => None,
            };
            return Some(BuiltinResult {
                ty: BaseType::Bool,
                precision: None,
                eval: Box::new(move |v, _| lanes(1, |_| if (0..n).any(|i| v[s][i] != 0.) { 1. } else { 0. })),
                const_val,
            });
        }
        ("all", &[(BaseType::BVec(n), s, _, cv)]) => {
            let const_val = match cv {
                Some(ConstVal::Bool(a, _)) => Some(ConstVal::scalar_bool(a[..n].iter().all(|&b| b))),
                _ => None,
            };
            return Some(BuiltinResult {
                ty: BaseType::Bool,
                precision: None,
                eval: Box::new(move |v, _| lanes(1, |_| if (0..n).all(|i| v[s][i] != 0.) { 1. } else { 0. })),
                const_val,
            });
        }
        ("not", &[(BaseType::BVec(n), s, _, cv)]) => {
            let const_val = match cv {
                Some(ConstVal::Bool(a, _)) => {
                    let mut out = [false; 4];
                    for i in 0..n { out[i] = !a[i]; }
                    Some(ConstVal::Bool(out, n))
                }
                _ => None,
            };
            return Some(BuiltinResult {
                ty: BaseType::BVec(n),
                precision: None,
                eval: Box::new(move |v, _| lanes(n, |i| if v[s][i] == 0. { 1. } else { 0. })),
                const_val,
            });
        }
        ("lessThan" | "lessThanEqual" | "greaterThan" | "greaterThanEqual" | "equal" | "notEqual", &[(ta, sa, _, ca), (tb, sb, _, cb)])
            if ta == tb =>
        {
            let (n, is_int) = match ta {
                BaseType::Vec(n) => (n, false),
                BaseType::IVec(n) => (n, true),
                BaseType::BVec(n) if matches!(name, "equal" | "notEqual") => (n, false),
                _ => return None,
            };
            if is_int {
                let cmp: fn(i32, i32) -> bool = match name {
                    "lessThan" => |a, b| a < b,
                    "lessThanEqual" => |a, b| a <= b,
                    "greaterThan" => |a, b| a > b,
                    "greaterThanEqual" => |a, b| a >= b,
                    "equal" => |a, b| a == b,
                    "notEqual" => |a, b| a != b,
                    _ => unreachable!(),
                };
                let const_val = match (ca, cb) {
                    (Some(ConstVal::Int(a, _)), Some(ConstVal::Int(b, _))) => {
                        let mut out = [false; 4];
                        for i in 0..n { out[i] = cmp(a[i], b[i]); }
                        Some(ConstVal::Bool(out, n))
                    }
                    _ => None,
                };
                return Some(BuiltinResult {
                    ty: BaseType::BVec(n),
                    precision: None,
                    eval: Box::new(move |v, _| lanes(n, |i| {
                        let a = v[sa][i].to_bits().cast_signed();
                        let b = v[sb][i].to_bits().cast_signed();
                        if cmp(a, b) { 1. } else { 0. }
                    })),
                    const_val,
                });
            }
            let cmp: fn(f32, f32) -> bool = match name {
                "lessThan" => |a, b| a < b,
                "lessThanEqual" => |a, b| a <= b,
                "greaterThan" => |a, b| a > b,
                "greaterThanEqual" => |a, b| a >= b,
                "equal" => |a, b| a == b,
                "notEqual" => |a, b| a != b,
                _ => unreachable!(),
            };
            let const_val = match (ca, cb) {
                (Some(a), Some(b)) => {
                    let av = a.to_value();
                    let bv = b.to_value();
                    let mut out = [false; 4];
                    for i in 0..n { out[i] = cmp(av[i], bv[i]); }
                    Some(ConstVal::Bool(out, n))
                }
                _ => None,
            };
            return Some(BuiltinResult {
                ty: BaseType::BVec(n),
                precision: None,
                eval: Box::new(move |v, _| lanes(n, |i| if cmp(v[sa][i], v[sb][i]) { 1. } else { 0. })),
                const_val,
            });
        }
        _ => {}
    }

    if let ("matrixCompMult", &[(BaseType::Mat(n), sa, _, ca), (BaseType::Mat(m), sb, _, cb)]) = (name, args)
        && n == m
    {
        let len = n * n;
        let const_val = match (ca, cb) {
            (Some(ConstVal::Float(a, _)), Some(ConstVal::Float(b, _))) => {
                let mut out = [0.; 16];
                for i in 0..len { out[i] = a[i] * b[i]; }
                Some(ConstVal::Float(out, len))
            }
            _ => None,
        };
        return Some(BuiltinResult {
            ty: BaseType::Mat(n),
            precision: prec,
            eval: Box::new(move |v, _| lanes(len, |i| v[sa][i] * v[sb][i])),
            const_val,
        });
    }

    let &(tx, sx, _, cx) = args.first()?;
    let n = tx.is_float_gen()?;
    if args.iter().any(|a| a.0.is_float_gen().is_none()) {
        return None;
    }

    if args.len() == 1 {
        let relaxed = matches!(prec, Some(Precision::Low | Precision::Medium));
        if let Some(f) = eval_unary_float(name, relaxed) {
            let fold = fold_unary_float(name)?;
            let const_val = match cx {
                Some(ConstVal::Float(a, _)) => {
                    let mut out = [0.; 16];
                    for i in 0..n {
                        let undef = match name {
                            "log" | "log2" | "inversesqrt" => a[i] <= 0.,
                            "sqrt" => a[i] < 0.,
                            "acos" | "asin" => a[i].abs() > 1.,
                            _ => false,
                        };
                        if undef {
                            diagnostics.warning(call_loc, "operation result is undefined for the values passed in", name);
                        }
                        out[i] = fold(a[i]);
                    }
                    Some(ConstVal::Float(out, n))
                }
                _ => None,
            };
            return Some(BuiltinResult {
                ty: tx,
                precision: prec,
                eval: Box::new(move |v, _| lanes(n, |i| f(v[sx][i]))),
                const_val,
            });
        }
        if matches!(name, "length" | "normalize") {
            let normalize = name == "normalize";
            let const_val = match cx {
                Some(ConstVal::Float(a, _)) => {
                    let len = angle_vector_length(&a[..n]);
                    if normalize {
                        let mut out = [0.; 16];
                        if len != 0. {
                            for i in 0..n { out[i] = a[i] / len; }
                        } else {
                            for _ in 0..n {
                                diagnostics.warning(call_loc, "operation result is undefined for the values passed in", "normalize");
                            }
                        }
                        Some(ConstVal::Float(out, n))
                    } else {
                        Some(ConstVal::scalar_float(len))
                    }
                }
                _ => None,
            };
            return Some(BuiltinResult {
                ty: if normalize { tx } else { BaseType::Float },
                precision: prec,
                eval: Box::new(move |v, _| {
                    let len = dot(n, |i| (v[sx][i], v[sx][i])).sqrt();
                    if normalize { lanes(n, |i| v[sx][i] * len.recip()) } else { lanes(1, |_| len) }
                }),
                const_val,
            });
        }
        return None;
    }

    if args.len() == 2 {
        let (ty, sy, _, cy) = args[1];
        let compatible = ty == tx || ty == BaseType::Float;
        match name {
            "dot" if tx == ty => {
                let const_val = match (cx, cy) {
                    (Some(ConstVal::Float(a, _)), Some(ConstVal::Float(b, _))) => {
                        Some(ConstVal::scalar_float(angle_vector_dot(&a[..n], &b[..n])))
                    }
                    _ => None,
                };
                return Some(BuiltinResult {
                    ty: BaseType::Float,
                    precision: prec,
                    eval: Box::new(move |v, _| lanes(1, |_| dot(n, |i| (v[sx][i], v[sy][i])))),
                    const_val,
                });
            }
            "distance" if tx == ty => {
                let const_val = match (cx, cy) {
                    (Some(ConstVal::Float(a, _)), Some(ConstVal::Float(b, _))) => {
                        let mut diff = [0.; 4];
                        for i in 0..n { diff[i] = a[i] - b[i]; }
                        Some(ConstVal::scalar_float(angle_vector_length(&diff[..n])))
                    }
                    _ => None,
                };
                return Some(BuiltinResult {
                    ty: BaseType::Float,
                    precision: prec,
                    eval: Box::new(move |v, _| lanes(1, |_| dot(n, |i| (v[sx][i] - v[sy][i], v[sx][i] - v[sy][i])).sqrt())),
                    const_val,
                });
            }
            "cross" if tx == BaseType::Vec(3) && ty == BaseType::Vec(3) => {
                let const_val = match (cx, cy) {
                    (Some(ConstVal::Float(a, _)), Some(ConstVal::Float(b, _))) => {
                        let mut out = [0.; 16];
                        out[0] = a[1] * b[2] - a[2] * b[1];
                        out[1] = a[2] * b[0] - a[0] * b[2];
                        out[2] = a[0] * b[1] - a[1] * b[0];
                        Some(ConstVal::Float(out, 3))
                    }
                    _ => None,
                };
                return Some(BuiltinResult {
                    ty: BaseType::Vec(3),
                    precision: prec,
                    eval: Box::new(move |v, _| {
                        let (a, b) = (&v[sx], &v[sy]);
                        let mut out = [0.; 16];
                        out[0] = a[1] * b[2] - a[2] * b[1];
                        out[1] = a[2] * b[0] - a[0] * b[2];
                        out[2] = a[0] * b[1] - a[1] * b[0];
                        out
                    }),
                    const_val,
                });
            }
            "reflect" if tx == ty => {
                let const_val = match (cx, cy) {
                    (Some(ConstVal::Float(i_v, _)), Some(ConstVal::Float(n_v, _))) => {
                        let d = 2.0f32 * angle_vector_dot(&n_v[..n], &i_v[..n]);
                        let mut out = [0.; 16];
                        for k in 0..n { out[k] = i_v[k] - d * n_v[k]; }
                        Some(ConstVal::Float(out, n))
                    }
                    _ => None,
                };
                return Some(BuiltinResult {
                    ty: tx,
                    precision: prec,
                    eval: Box::new(move |v, _| {
                        let d = 2. * dot(n, |k| (v[sy][k], v[sx][k]));
                        lanes(n, |k| v[sx][k] - d * v[sy][k])
                    }),
                    const_val,
                });
            }
            "pow" | "atan" if tx == ty => {
                let is_pow = name == "pow";
                let const_val = match (cx, cy) {
                    (Some(ConstVal::Float(a, _)), Some(ConstVal::Float(b, _))) => {
                        let mut out = [0.; 16];
                        for i in 0..n {
                            let undef = if is_pow {
                                a[i] < 0. || (a[i] == 0. && b[i] <= 0.)
                            } else {
                                a[i] == 0. && b[i] == 0.
                            };
                            if undef {
                                diagnostics.warning(call_loc, "operation result is undefined for the values passed in", name);
                                out[i] = 0.;
                            } else if is_pow {
                                out[i] = a[i].powf(b[i]);
                            } else {
                                out[i] = a[i].atan2(b[i]);
                            }
                        }
                        Some(ConstVal::Float(out, n))
                    }
                    _ => None,
                };
                return Some(BuiltinResult {
                    ty: tx,
                    precision: prec,
                    eval: Box::new(move |v, _| lanes(n, |i| {
                        let a = v[sx][i];
                        let b = v[sy][i];
                        if is_pow { sw_pow(a, b) } else { sw_atan2(a, b) }
                    })),
                    const_val,
                });
            }
            "min" | "max" | "mod" if compatible => {
                let const_val = match (cx, cy) {
                    (Some(ConstVal::Float(a, _)), Some(ConstVal::Float(b, bn))) => {
                        let mut out = [0.; 16];
                        for i in 0..n {
                            let x = a[i];
                            let y = b[if bn == 1 { 0 } else { i }];
                            out[i] = match name {
                                "min" => angle_min(x, y),
                                "max" => angle_max(x, y),
                                _ => x - y * (x / y).floor(),
                            };
                        }
                        Some(ConstVal::Float(out, n))
                    }
                    _ => None,
                };
                let eval: super::Eval = match name {
                    "min" => Box::new(move |v, _| lanes(n, |i| min_sw(v[sx][i], component(sy, ty, v, i)))),
                    "max" => Box::new(move |v, _| lanes(n, |i| max_sw(v[sx][i], component(sy, ty, v, i)))),
                    _ => Box::new(move |v, _| lanes(n, |i| {
                        let a = v[sx][i];
                        let b = component(sy, ty, v, i);
                        let q = a / b;
                        if essl3 && q.is_subnormal() {
                            return f32::from_bits(1);
                        }
                        a - b * q.floor()
                    })),
                };
                return Some(BuiltinResult {
                    ty: tx,
                    precision: prec,
                    eval,
                    const_val,
                });
            }
            "step" if tx == ty || tx == BaseType::Float => {
                let ny = ty.is_float_gen()?;
                let const_val = match (cx, cy) {
                    (Some(ConstVal::Float(a, an)), Some(ConstVal::Float(b, _))) => {
                        let mut out = [0.; 16];
                        for i in 0..ny {
                            let edge = a[if an == 1 { 0 } else { i }];
                            out[i] = if b[i] < edge { 0. } else { 1. };
                        }
                        Some(ConstVal::Float(out, ny))
                    }
                    _ => None,
                };
                return Some(BuiltinResult {
                    ty,
                    precision: prec,
                    eval: Box::new(move |v, _| lanes(ny, |i| if v[sy][i] >= component(sx, tx, v, i) { 1. } else { 0. })),
                    const_val,
                });
            }
            _ => return None,
        }
    }

    if args.len() == 3 {
        let (ty, sy, _, cy) = args[1];
        let (tz, sz, _, cz) = args[2];
        match name {
            "mix" if tx == ty && (tz == tx || tz == BaseType::Float) => {
                let const_val = match (cx, cy, cz) {
                    (Some(ConstVal::Float(a, _)), Some(ConstVal::Float(b, _)), Some(ConstVal::Float(c, cn))) => {
                        let mut out = [0.; 16];
                        for i in 0..n {
                            let t = c[if cn == 1 { 0 } else { i }];
                            out[i] = a[i] * (1.0f32 - t) + b[i] * t;
                        }
                        Some(ConstVal::Float(out, n))
                    }
                    _ => None,
                };
                let t_const = match cz {
                    Some(ConstVal::Float(c, cn)) => {
                        let mut flags = [0u8; 16];
                        for (i, flag) in flags.iter_mut().enumerate().take(n) {
                            let t = c[if cn == 1 { 0 } else { i }];
                            *flag = if t == 1.0 { 1 } else if t == 0.0 { 2 } else { 0 };
                        }
                        Some(flags)
                    }
                    _ => None,
                };
                return Some(BuiltinResult {
                    ty: tx,
                    precision: prec,
                    eval: Box::new(move |v, _| lanes(n, |i| {
                        let start = v[sx][i];
                        let end = v[sy][i];
                        if let Some(flags) = t_const {
                            if flags[i] == 1 {
                                return end;
                            }
                            if flags[i] == 2 {
                                return start;
                            }
                        }
                        component(sz, tz, v, i) * (end - start) + start
                    })),
                    const_val,
                });
            }
            "clamp" if ty == tz && (ty == tx || ty == BaseType::Float) => {
                let const_val = match (cx, cy, cz) {
                    (Some(ConstVal::Float(a, _)), Some(ConstVal::Float(lo, ln)), Some(ConstVal::Float(hi, _))) => {
                        let mut out = [0.; 16];
                        for i in 0..n {
                            let k = if ln == 1 { 0 } else { i };
                            if lo[k] > hi[k] {
                                diagnostics.warning(call_loc, "operation result is undefined for the values passed in", "clamp");
                                out[i] = 0.;
                            } else {
                                out[i] = angle_clamp(a[i], lo[k], hi[k]);
                            }
                        }
                        Some(ConstVal::Float(out, n))
                    }
                    _ => None,
                };
                let x_and_min_const = matches!(
                    (cx, cy),
                    (Some(ConstVal::Float(..)), Some(ConstVal::Float(..)))
                );
                return Some(BuiltinResult {
                    ty: tx,
                    precision: prec,
                    eval: Box::new(move |v, _| lanes(n, |i| {
                        let x = v[sx][i];
                        let lo = component(sy, ty, v, i);
                        let hi = component(sz, tz, v, i);
                        if x_and_min_const {
                            angle_clamp(x, lo, hi)
                        } else {
                            min_sw(max_sw(x, lo), hi)
                        }
                    })),
                    const_val,
                });
            }
            "smoothstep" if tx == ty && (tx == tz || tx == BaseType::Float) => {
                let nz = tz.is_float_gen()?;
                let const_val = match (cx, cy, cz) {
                    (Some(ConstVal::Float(e0, en)), Some(ConstVal::Float(e1, _)), Some(ConstVal::Float(x, _))) => {
                        let mut out = [0.; 16];
                        for i in 0..nz {
                            let k = if en == 1 { 0 } else { i };
                            if e0[k] >= e1[k] {
                                diagnostics.warning(call_loc, "operation result is undefined for the values passed in", "smoothstep");
                                out[i] = 0.;
                            } else {
                                let t = angle_clamp((x[i] - e0[k]) / (e1[k] - e0[k]), 0.0, 1.0);
                                out[i] = t * t * (3.0 - 2.0 * t);
                            }
                        }
                        Some(ConstVal::Float(out, nz))
                    }
                    _ => None,
                };
                return Some(BuiltinResult {
                    ty: tz,
                    precision: prec,
                    eval: Box::new(move |v, _| lanes(nz, |i| {
                        let e0 = component(sx, tx, v, i);
                        let e1 = component(sy, ty, v, i);
                        let t = min_sw(max_sw((v[sz][i] - e0) / (e1 - e0), 0.0), 1.0);
                        t * t * (3. - 2. * t)
                    })),
                    const_val,
                });
            }
            "faceforward" if tx == ty && ty == tz => {
                let const_val = match (cx, cy, cz) {
                    (Some(ConstVal::Float(nv, _)), Some(ConstVal::Float(iv, _)), Some(ConstVal::Float(nref, _))) => {
                        let d = angle_vector_dot(&nref[..n], &iv[..n]);
                        let mut out = [0.; 16];
                        for k in 0..n { out[k] = if d < 0. { nv[k] } else { -nv[k] }; }
                        Some(ConstVal::Float(out, n))
                    }
                    _ => None,
                };
                return Some(BuiltinResult {
                    ty: tx,
                    precision: prec,
                    eval: Box::new(move |v, _| {
                        let d = dot(n, |k| (v[sz][k], v[sy][k]));
                        lanes(n, |k| if d < 0. { v[sx][k] } else { -v[sx][k] })
                    }),
                    const_val,
                });
            }
            "refract" if tx == ty && tz == BaseType::Float => {
                let const_val = match (cx, cy, cz) {
                    (Some(ConstVal::Float(iv, _)), Some(ConstVal::Float(nv, _)), Some(ConstVal::Float(eta_v, _))) => {
                        let eta = eta_v[0];
                        let d = angle_vector_dot(&nv[..n], &iv[..n]);
                        let k = 1.0f32 - eta * eta * (1.0f32 - d * d);
                        let mut out = [0.; 16];
                        if k >= 0.0 {
                            let scale = eta * d + k.sqrt();
                            for j in 0..n { out[j] = eta * iv[j] - scale * nv[j]; }
                        }
                        Some(ConstVal::Float(out, n))
                    }
                    _ => None,
                };
                return Some(BuiltinResult {
                    ty: tx,
                    precision: prec,
                    eval: Box::new(move |v, _| {
                        let eta = v[sz][0];
                        let d = dot(n, |k| (v[sy][k], v[sx][k]));
                        let k = 1. - eta * eta * (1. - d * d);
                        if k < 0. {
                            [0.; 16]
                        } else {
                            let scale = eta * d + k.sqrt();
                            lanes(n, |j| eta * v[sx][j] - scale * v[sy][j])
                        }
                    }),
                    const_val,
                });
            }
            _ => return None,
        }
    }

    None
}

pub(super) fn fold_float_op(
    op: super::ast::BinaryOp,
    op_loc: Loc,
    a: f32,
    b: f32,
    diagnostics: &mut Diagnostics,
) -> f32 {
    use super::ast::BinaryOp::*;
    match op {
        Add => {
            let r = a + b;
            if a.is_finite() && b.is_finite() && r.is_infinite() {
                diagnostics.warning(op_loc, "Constant folded addition overflowed to infinity", "+");
            }
            r
        }
        Sub => {
            let r = a - b;
            if a.is_finite() && b.is_finite() && r.is_infinite() {
                diagnostics.warning(op_loc, "Constant folded subtraction overflowed to infinity", "-");
            }
            r
        }
        Mul => {
            let r = a * b;
            if a.is_finite() && b.is_finite() && r.is_infinite() {
                diagnostics.warning(op_loc, "Constant folded multiplication overflowed to infinity", "*");
            } else if !a.is_nan() && !b.is_nan() && r.is_nan() {
                diagnostics.warning(op_loc, "Constant folded undefined multiplication generated NaN", "*");
            }
            r
        }
        Div => {
            if b == 0. {
                if a == 0. {
                    diagnostics.warning(op_loc, "Zero divided by zero during constant folding generated NaN", "/");
                } else {
                    diagnostics.warning(op_loc, "Divide by zero during constant folding", "/");
                }
            }
            a / b
        }
        _ => unreachable!(),
    }
}
