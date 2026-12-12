// Copyright (c) 2018 Google Inc. All rights reserved.
// Use of this source is governed by the BSD-style license in ../LICENSE.

use std::f32::consts::{LN_2, LOG2_E};

use crate::math::{approx_exp2, approx_log2, approx_pow, scalar_pow, unit};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransferFunction {
    pub g: f32,
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl TransferFunction {
    pub const LINEAR: Self = Self::gamma(1.);
    pub const SRGB: Self = Self {
        g: 2.4,
        a: (1.0_f64 / 1.055) as f32,
        b: (0.055_f64 / 1.055) as f32,
        c: (1.0_f64 / 12.92) as f32,
        d: 0.04045,
        e: 0.,
        f: 0.,
    };

    pub const fn gamma(g: f32) -> Self {
        Self { g, a: 1., b: 0., c: 0., d: 0., e: 0., f: 0. }
    }

    pub(crate) fn valid(self) -> bool {
        let Self { g, a, b, c, d, e, f } = self;
        (a + b + c + d + e + f + g).is_finite()
            && a >= 0. && c >= 0. && d >= 0. && g >= 0. && a * d + b >= 0.
    }

    pub(crate) fn invert(self) -> Option<Self> {
        let Self { g, a, b, c, d, e, f } = self;
        let threshold = c * d + f;
        if (threshold - (scalar_pow(a * d + b, g) + e)).abs() > 1. / 512. {
            return None;
        }
        let k = scalar_pow(a, -g);
        let mut inverse = Self {
            g: 1. / g, a: k, b: -k * e, c: 0., d: 0., e: -b / a, f: 0.,
        };
        if threshold > 0. {
            inverse.d = threshold;
            inverse.c = 1. / c;
            inverse.f = -f / c;
        }
        if inverse.a * inverse.d + inverse.b < 0. {
            inverse.b = -inverse.a * inverse.d;
        }
        if !inverse.valid() {
            return None;
        }
        let y = if 1. < d { c + f } else { scalar_pow(a + b, g) + e };
        let sign = if y < 0. { -1. } else { 1. };
        let y = y * sign;
        if y < inverse.d {
            inverse.f = 1. - sign * inverse.c * y;
        } else {
            inverse.e = 1. - sign * scalar_pow(inverse.a * y + inverse.b, inverse.g);
        }
        inverse.valid().then_some(inverse)
    }

    fn apply(self, x: f32) -> f32 {
        if self == Self::LINEAR {
            return x;
        }
        let magnitude = x.abs();
        let result = if magnitude < self.d {
            self.c * magnitude + self.f
        } else {
            approx_pow(self.a * magnitude + self.b, self.g) + self.e
        };
        with_input_sign(result, x)
    }
}

fn with_input_sign(value: f32, input: f32) -> f32 {
    f32::from_bits(value.to_bits() | (input.to_bits() & 0x8000_0000))
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Curve<'a> {
    Parametric(TransferFunction),
    Table8(&'a [u8]),
    Table16(&'a [u8]),
    Pq { inverse: bool },
    Hlg { inverse: bool },
}

impl Curve<'_> {
    pub(crate) const LINEAR: Self = Self::Parametric(TransferFunction::LINEAR);

    pub(crate) fn invert(self) -> Option<Self> {
        match self {
            Self::Parametric(function) => Some(Self::Parametric(function.invert()?)),
            Self::Pq { inverse } => Some(Self::Pq { inverse: !inverse }),
            Self::Hlg { inverse } => Some(Self::Hlg { inverse: !inverse }),
            Self::Table8(_) | Self::Table16(_) => None,
        }
    }

    pub(crate) fn apply(self, x: f32) -> f32 {
        match self {
            Self::Parametric(function) => function.apply(x),
            Self::Table8(entries) => interpolate(x, entries.len(), |i| f32::from(entries[i]) * (1. / 255.)),
            Self::Table16(entries) => interpolate(x, entries.len() / 2, |i| {
                f32::from(u16::from_be_bytes([entries[2 * i], entries[2 * i + 1]])) * (1. / 65535.)
            }),
            Self::Pq { inverse } => {
                let c = 32. / 2523.;
                let f = 8192. / 1305.;
                let scale = scalar_pow(10000. / 203., 1. / f);
                let a = scale * (-107. / 128.);
                let (a, b, c, d, e, f) = if inverse {
                    (-a, 2413. / 128., 1. / f, scale, 2392. / 128., 1. / c)
                } else {
                    (a, scale, c, 2413. / 128., -2392. / 128., f)
                };
                let power = approx_pow(x.abs(), c);
                with_input_sign(approx_pow((a + b * power).max(0.) / (d + e * power), f), x)
            }
            Self::Hlg { inverse } => {
                let scale = (1.0_f32 / 12. - 1.) + 1.;
                let a = 1.0_f32 / 0.178_832_77;
                let b = 0.284_668_92;
                let c = 0.559_910_7;
                let magnitude = x.abs();
                if inverse {
                    let y = magnitude / scale;
                    let v = if y <= 1. { 0.5 * approx_pow(y, 0.5) }
                        else { a.recip() * (LN_2 * approx_log2(y - b)) + c };
                    with_input_sign(v, x)
                } else {
                    let v = if magnitude * 2. <= 1. { approx_pow(magnitude * 2., 2.) }
                        else { approx_exp2(LOG2_E * ((magnitude - c) * a)) + b };
                    scale * with_input_sign(v, x)
                }
            }
        }
    }
}

pub(crate) fn indices(x: f32, count: usize) -> (usize, usize, f32) {
    let coordinate = unit(x) * (count - 1) as f32;
    let lo = coordinate as usize;
    let hi = (f32::from_bits((coordinate + 1.).to_bits() - 1) as usize).min(count - 1);
    (lo, hi, coordinate - lo as f32)
}

fn interpolate(x: f32, count: usize, sample: impl Fn(usize) -> f32) -> f32 {
    let (lo, hi, fraction) = indices(x, count);
    let low = sample(lo);
    low + (sample(hi) - low) * fraction
}
