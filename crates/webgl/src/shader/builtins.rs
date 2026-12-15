use super::super::essl::diagnostics::{Diagnostics, Loc};
use super::types::{BaseType, ConstVal, Precision};
use super::{Eval, Units, Value, lanes};

pub(super) fn is_builtin_signature(name: &str, params: &[BaseType]) -> bool {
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

fn eval_unary_float(name: &str) -> Option<fn(f32) -> f32> {
    Some(match name {
        "radians" => |d| d * (std::f32::consts::PI / 180.),
        "degrees" => |r| r * (180. / std::f32::consts::PI),
        "sin" => f32::sin,
        "cos" => f32::cos,
        "tan" => f32::tan,
        "asin" => f32::asin,
        "acos" => f32::acos,
        "atan" => f32::atan,
        "exp" => f32::exp,
        "log" => f32::ln,
        "exp2" => f32::exp2,
        "log2" => f32::log2,
        "sqrt" => f32::sqrt,
        "inversesqrt" => |x| x.sqrt().recip(),
        "abs" => f32::abs,
        "sign" => |a| if a == 0. { 0. } else { a.signum() },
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
) -> Option<BuiltinResult> {
    let prec = args.iter().fold(None, |acc, a| Precision::max(acc, a.2));

    // Texture built-ins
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
                    let unit = (v[s][0] as usize).min(1);
                    let pixel = texture[unit].as_ref()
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
                    let unit = (v[s][0] as usize).min(1);
                    let q = v[uv][n - 1];
                    let pixel = texture[unit].as_ref()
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
                    let unit = (v[s][0] as usize).min(1);
                    let pixel = texture[unit].as_ref()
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
                    let unit = (v[s][0] as usize).min(1);
                    let q = v[uv][n - 1];
                    let pixel = texture[unit].as_ref()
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

    // Vector relational built-ins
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

    // All remaining built-ins operate on float / vec2 / vec3 / vec4
    let &(tx, sx, _, cx) = args.first()?;
    let n = tx.is_float_gen()?;
    if args.iter().any(|a| a.0.is_float_gen().is_none()) {
        return None;
    }

    if args.len() == 1 {
        if let Some(f) = eval_unary_float(name) {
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
                        out[i] = f(a[i]);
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
                    let len = dot(n, |i| (a[i], a[i])).sqrt();
                    if normalize {
                        let mut out = [0.; 16];
                        if len == 0. {
                            for _ in 0..n {
                                diagnostics.warning(call_loc, "operation result is undefined for the values passed in", "normalize");
                            }
                        }
                        for i in 0..n { out[i] = a[i] * len.recip(); }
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
                        Some(ConstVal::scalar_float(dot(n, |i| (a[i], b[i]))))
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
                        Some(ConstVal::scalar_float(dot(n, |i| (a[i] - b[i], a[i] - b[i])).sqrt()))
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
                        let d = 2. * dot(n, |k| (n_v[k], i_v[k]));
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
                let f: fn(f32, f32) -> f32 = if name == "pow" { f32::powf } else { f32::atan2 };
                let const_val = match (cx, cy) {
                    (Some(ConstVal::Float(a, _)), Some(ConstVal::Float(b, _))) => {
                        let mut out = [0.; 16];
                        for i in 0..n {
                            let undef = if name == "pow" {
                                a[i] < 0. || (a[i] == 0. && b[i] <= 0.)
                            } else {
                                a[i] == 0. && b[i] == 0.
                            };
                            if undef {
                                diagnostics.warning(call_loc, "operation result is undefined for the values passed in", name);
                            }
                            out[i] = f(a[i], b[i]);
                        }
                        Some(ConstVal::Float(out, n))
                    }
                    _ => None,
                };
                return Some(BuiltinResult {
                    ty: tx,
                    precision: prec,
                    eval: Box::new(move |v, _| lanes(n, |i| f(v[sx][i], v[sy][i]))),
                    const_val,
                });
            }
            "min" | "max" | "mod" if compatible => {
                let f: fn(f32, f32) -> f32 = match name {
                    "min" => f32::min,
                    "max" => f32::max,
                    _ => |a, b| a - b * (a / b).floor(),
                };
                let const_val = match (cx, cy) {
                    (Some(ConstVal::Float(a, _)), Some(ConstVal::Float(b, bn))) => {
                        let mut out = [0.; 16];
                        for i in 0..n { out[i] = f(a[i], b[if bn == 1 { 0 } else { i }]); }
                        Some(ConstVal::Float(out, n))
                    }
                    _ => None,
                };
                return Some(BuiltinResult {
                    ty: tx,
                    precision: prec,
                    eval: Box::new(move |v, _| lanes(n, |i| f(v[sx][i], component(sy, ty, v, i)))),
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
                    eval: Box::new(move |v, _| lanes(ny, |i| if v[sy][i] < component(sx, tx, v, i) { 0. } else { 1. })),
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
                            out[i] = t * (b[i] - a[i]) + a[i];
                        }
                        Some(ConstVal::Float(out, n))
                    }
                    _ => None,
                };
                return Some(BuiltinResult {
                    ty: tx,
                    precision: prec,
                    eval: Box::new(move |v, _| lanes(n, |i| {
                        let start = v[sx][i];
                        component(sz, tz, v, i) * (v[sy][i] - start) + start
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
                            }
                            out[i] = a[i].max(lo[k]).min(hi[k]);
                        }
                        Some(ConstVal::Float(out, n))
                    }
                    _ => None,
                };
                return Some(BuiltinResult {
                    ty: tx,
                    precision: prec,
                    eval: Box::new(move |v, _| lanes(n, |i| {
                        v[sx][i].max(component(sy, ty, v, i)).min(component(sz, tz, v, i))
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
                            }
                            let t = ((x[i] - e0[k]) / (e1[k] - e0[k])).clamp(0., 1.);
                            out[i] = t * t * (3. - 2. * t);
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
                        let t = ((v[sz][i] - e0) / (e1 - e0)).clamp(0., 1.);
                        t * t * (3. - 2. * t)
                    })),
                    const_val,
                });
            }
            "faceforward" if tx == ty && ty == tz => {
                let const_val = match (cx, cy, cz) {
                    (Some(ConstVal::Float(nv, _)), Some(ConstVal::Float(iv, _)), Some(ConstVal::Float(nref, _))) => {
                        let d = dot(n, |k| (nref[k], iv[k]));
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
                        let d = dot(n, |k| (nv[k], iv[k]));
                        let k = 1. - eta * eta * (1. - d * d);
                        let mut out = [0.; 16];
                        if k >= 0. {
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
