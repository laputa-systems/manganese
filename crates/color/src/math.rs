// Copyright (c) 2018 Google Inc. All rights reserved.
// Use of this source is governed by the BSD-style license in ../LICENSE.

pub type Matrix = [[f32; 3]; 3];

pub(crate) const IDENTITY: Matrix = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];

#[expect(clippy::manual_clamp, reason = "x86 skcms maps NaN inputs to zero at pixel clamp stages")]
pub(crate) fn unit(value: f32) -> f32 {
    value.max(0.).min(1.)
}

pub(crate) fn apply(matrix: Matrix, [r, g, b]: [f32; 3]) -> [f32; 3] {
    matrix.map(|[x, y, z]| x * r + y * g + z * b)
}

pub(crate) fn concat(left: Matrix, right: Matrix) -> Matrix {
    left.map(|[x, y, z]| {
        std::array::from_fn(|i| x * right[0][i] + y * right[1][i] + z * right[2][i])
    })
}

pub(crate) fn invert(m: Matrix) -> Option<Matrix> {
    let [[a00, a10, a20], [a01, a11, a21], [a02, a12, a22]] = m.map(|row| row.map(f64::from));
    let b0 = a00 * a11 - a01 * a10;
    let b1 = a00 * a12 - a02 * a10;
    let b2 = a01 * a12 - a02 * a11;
    let reciprocal = (b0 * a22 - b1 * a21 + b2 * a20).recip();
    if !(reciprocal as f32).is_finite() {
        return None;
    }
    let [b0, b1, b2, b3, b4, b5] = [b0, b1, b2, a20, a21, a22].map(|v| v * reciprocal);
    let inverse = [
        [a11 * b5 - a12 * b4, a12 * b3 - a10 * b5, a10 * b4 - a11 * b3],
        [a02 * b4 - a01 * b5, a00 * b5 - a02 * b3, a01 * b3 - a00 * b4],
        [b2, -b1, b0],
    ].map(|row| row.map(|value| value as f32));
    inverse.iter().flatten().all(|v| v.is_finite()).then_some(inverse)
}

fn diagonal([x, y, z]: [f32; 3]) -> Matrix {
    [[x, 0., 0.], [0., y, 0.], [0., 0., z]]
}

/// Computes the Bradford-adapted RGB-to-XYZ D50 matrix from CIE xy coordinates.
pub fn primaries_to_xyz_d50([r, g, b]: [[f32; 2]; 3], [wx, wy]: [f32; 2]) -> Option<Matrix> {
    if ![r, g, b, [wx, wy]].iter().flatten().all(|v| (0.0..=1.0).contains(v)) {
        return None;
    }
    let [rx, ry] = r;
    let [gx, gy] = g;
    let [bx, by] = b;
    let primaries = [[rx, gx, bx], [ry, gy, by], [1. - rx - ry, 1. - gx - gy, 1. - bx - by]];
    let white = [wx / wy, 1., (1. - wx - wy) / wy];
    let to_xyz = concat(primaries, diagonal(apply(invert(primaries)?, white)));
    let xyz_to_lms = [[0.8951, 0.2664, -0.1614], [-0.7502, 1.7135, 0.0367], [0.0389, -0.0685, 1.0296]];
    let lms_to_xyz = [[0.9869929, -0.1470543, 0.1599627], [0.4323053, 0.5183603, 0.0492912], [-0.0085287, 0.0400428, 0.9684867]];
    let from = apply(xyz_to_lms, white);
    let to = apply(xyz_to_lms, [0.96422, 1., 0.82521]);
    let scale = diagonal(std::array::from_fn(|i| to[i] / from[i]));
    let result = concat(concat(lms_to_xyz, concat(scale, xyz_to_lms)), to_xyz);
    result.iter().flatten().all(|v| v.is_finite()).then_some(result)
}

pub(crate) fn approx_log2(x: f32) -> f32 {
    let bits = x.to_bits();
    let e = (bits as i32) as f32 * (1.0 / 8_388_608.0);
    let m = f32::from_bits((bits & 0x007f_ffff) | 0x3f00_0000);
    e - 124.225_52 - 1.498_030_3 * m - 1.725_88 / (0.352_088_72 + m)
}

pub(crate) fn approx_exp2(x: f32) -> f32 {
    let f = x - x.floor();
    let bits = 8_388_608.0 * (x + 121.274_055 - 1.490_129_1 * f + 27.728_024 / (4.842_525_5 - f));
    f32::from_bits(bits.max(0.).min(f32::INFINITY.to_bits() as f32) as u32)
}

pub(crate) fn approx_pow(x: f32, y: f32) -> f32 {
    if x == 0. || x == 1. { x } else { approx_exp2(approx_log2(x) * y) }
}

pub(crate) fn scalar_pow(x: f32, y: f32) -> f32 {
    if x <= 0. {
        return 0.;
    }
    if x == 1. {
        return 1.;
    }
    let exponent = approx_log2(x) * y;
    if exponent > 128. {
        f32::INFINITY
    } else if exponent < -127. {
        0.
    } else {
        let f = exponent - exponent.floor();
        let bits = 8_388_608.0 * (exponent + 121.274_055 - 1.490_129_1 * f + 27.728_024 / (4.842_525_5 - f));
        f32::from_bits(if bits >= i32::MAX as f32 { f32::INFINITY.to_bits() } else { bits as u32 })
    }
}
