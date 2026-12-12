// Copyright (c) 2018 Google Inc. All rights reserved.
// Use of this source is governed by the BSD-style license in ../LICENSE.

use crate::curve::{Curve, indices};
use crate::icc::{curve, fixed, number, short};
use crate::math::{approx_pow, unit};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Lut<'a> {
    input: [Curve<'a>; 4],
    grid: Option<Grid<'a>>,
    matrix: Option<([[f32; 4]; 3], [Curve<'a>; 3])>,
    output: [Curve<'a>; 4],
}

#[derive(Clone, Copy, Debug)]
struct Grid<'a> {
    data: &'a [u8],
    axes: [u8; 4],
    dimensions: usize,
    outputs: usize,
    precision: usize,
}

impl<'a> Lut<'a> {
    pub(crate) fn parse(data: &'a [u8], available: usize, reverse: bool, lab: bool) -> Option<Self> {
        let [inputs, outputs] = *data.get(8..10)?.first_chunk::<2>()?;
        let (inputs, outputs) = (usize::from(inputs), usize::from(outputs));
        if reverse && (inputs != 3 || !(3..=4).contains(&outputs))
            || !reverse && (outputs != 3 || inputs > 4)
        {
            return None;
        }
        match data.get(..4)? {
            b"mft1" | b"mft2" => Self::parse_mft(data, inputs, outputs),
            b"mAB " if !reverse => Self::parse_mab(data, available, inputs, outputs, false, lab),
            b"mBA " if reverse => Self::parse_mab(data, available, inputs, outputs, true, lab),
            _ => None,
        }
    }

    fn parse_mft(data: &'a [u8], inputs: usize, outputs: usize) -> Option<Self> {
        let size = *data.get(10)?;
        if inputs == 0 || size < 2 {
            return None;
        }
        let (precision, in_count, out_count, tables) = if &data[..4] == b"mft1" {
            (1, 256, 256, data.get(48..)?)
        } else {
            let in_count = usize::from(short(data, 48)?);
            let out_count = usize::from(short(data, 50)?);
            if !(2..=4096).contains(&in_count) || !(2..=4096).contains(&out_count) {
                return None;
            }
            (2, in_count, out_count, data.get(52..)?)
        };
        let (before, tables) = tables.split_at_checked(inputs * in_count * precision)?;
        let grid = Grid::parse(tables, &[size; 4][..inputs], outputs, precision)?;
        let after = tables.get(grid.data.len()..)?;
        let (after, _) = after.split_at_checked(outputs * out_count * precision)?;
        let tables = |bytes: &'a [u8], count| {
            let mut result = [Curve::LINEAR; 4];
            for (curve, entries) in result.iter_mut().zip(bytes.chunks_exact(count * precision)) {
                *curve = if precision == 1 { Curve::Table8(entries) } else { Curve::Table16(entries) };
            }
            result
        };
        Some(Self { input: tables(before, in_count), grid: Some(grid), matrix: None, output: tables(after, out_count) })
    }

    fn parse_mab(data: &'a [u8], available: usize, inputs: usize, outputs: usize, reverse: bool, lab: bool) -> Option<Self> {
        let b_offset = number(data, 12)? as usize;
        let matrix_offset = number(data, 16)? as usize;
        let m_offset = number(data, 20)? as usize;
        let grid_offset = number(data, 24)? as usize;
        let a_offset = number(data, 28)? as usize;
        if b_offset == 0 || (matrix_offset == 0) != (m_offset == 0)
            || (a_offset == 0) != (grid_offset == 0)
        {
            return None;
        }
        let b = read_curves::<4>(data.get(b_offset..)?, 3)?;
        let matrix = if matrix_offset == 0 {
            None
        } else {
            let curves = read_curves::<3>(data.get(m_offset..)?, 3)?;
            let entries = data.get(matrix_offset..)?.first_chunk::<48>()?;
            let scale = match (lab, reverse) {
                (true, _) => 1.,
                (false, true) => 32768. / 65535.,
                (false, false) => 65535. / 32768.,
            };
            let mut matrix = [[0.; 4]; 3];
            for (r, row) in matrix.iter_mut().enumerate() {
                for (c, value) in row.iter_mut().enumerate() {
                    let index = if c == 3 { 9 + r } else { 3 * r + c };
                    *value = scale * fixed(entries, 4 * index)?;
                }
            }
            Some((matrix, curves))
        };
        let (a, grid) = if a_offset == 0 {
            if inputs != outputs {
                return None;
            }
            ([Curve::LINEAR; 4], None)
        } else {
            let curves = read_curves::<4>(data.get(a_offset..)?, if reverse { outputs } else { inputs })?;
            let clut = data.get(grid_offset..)?;
            let grid = Grid::parse(clut.get(20..)?, clut.get(..inputs)?, outputs, usize::from(clut[16]))?;
            let slack = if outputs == 3 { grid.precision } else { 0 };
            if grid_offset + 20 + grid.data.len() + slack > available {
                return None;
            }
            (curves, Some(grid))
        };
        let (input, output) = if reverse { (b, a) } else { (a, b) };
        Some(Self { input, grid, matrix, output })
    }

    pub(crate) fn to_connection(self, mut pixel: [f32; 4], lab: bool) -> [f32; 4] {
        self.input.iter().zip(&mut pixel).for_each(|(curve, v)| *v = curve.apply(*v));
        if let Some(grid) = self.grid {
            pixel = grid.apply(pixel.map(unit));
            if grid.dimensions == 4 {
                pixel[3] = 1.;
            }
        }
        if let Some((matrix, curves)) = self.matrix {
            curves.iter().zip(&mut pixel).for_each(|(curve, v)| *v = curve.apply(*v));
            apply_matrix(matrix, &mut pixel);
        }
        self.output.iter().zip(&mut pixel).for_each(|(curve, v)| *v = curve.apply(*v));
        if lab {
            let [r, g, b, a] = pixel;
            let y = (r * 100. + 16.) * (1. / 116.);
            let x = y + (g * 255. - 128.) * (1. / 500.);
            let z = y - (b * 255. - 128.) * (1. / 200.);
            let [x, y, z] = [x, y, z].map(|v| {
                let cube = v * v * v;
                if cube > 0.008856 { cube } else { (v - 16. / 116.) * (1. / 7.787) }
            });
            pixel = [x * 0.9642, y, z * 0.8249, a];
        }
        pixel
    }

    pub(crate) fn apply_from_connection(self, mut pixel: [f32; 4], lab: bool) -> [f32; 4] {
        if lab {
            let [r, g, b, a] = pixel;
            let [x, y, z] = [r * (1. / 0.9642), g, b * (1. / 0.8249)].map(|v| {
                if v > 0.008856 { approx_pow(v, 1. / 3.) } else { v * 7.787 + 16. / 116. }
            });
            pixel = [(y * 116. - 16.) * (1. / 100.), ((x - y) * 500. + 128.) * (1. / 255.),
                ((y - z) * 200. + 128.) * (1. / 255.), a];
        }
        self.input.iter().zip(&mut pixel).for_each(|(curve, v)| *v = curve.apply(*v));
        if let Some((matrix, curves)) = self.matrix {
            apply_matrix(matrix, &mut pixel);
            curves.iter().zip(&mut pixel).for_each(|(curve, v)| *v = curve.apply(*v));
        }
        if let Some(grid) = self.grid {
            pixel = grid.apply(pixel.map(unit));
        }
        self.output.iter().zip(&mut pixel).for_each(|(curve, v)| *v = curve.apply(*v));
        pixel
    }
}

fn apply_matrix(matrix: [[f32; 4]; 3], pixel: &mut [f32; 4]) {
    const IDENTITY: [[f32; 4]; 3] = [[1., 0., 0., 0.], [0., 1., 0., 0.], [0., 0., 1., 0.]];
    if matrix != IDENTITY {
        let [r, g, b, alpha] = *pixel;
        let [r, g, b] = matrix.map(|[x, y, z, t]| x * r + y * g + z * b + t);
        *pixel = [r, g, b, alpha];
    }
}

impl<'a> Grid<'a> {
    fn parse(bytes: &'a [u8], axes: &[u8], outputs: usize, precision: usize) -> Option<Self> {
        if !matches!(precision, 1 | 2) || axes.iter().any(|&v| v < 2) {
            return None;
        }
        let points = axes.iter().map(|&v| usize::from(v)).product::<usize>();
        if points > 350_000_000 {
            return None;
        }
        let data = bytes.get(..points * outputs * precision)?;
        let mut stored = [0; 4];
        stored.get_mut(..axes.len())?.copy_from_slice(axes);
        Some(Self { data, axes: stored, dimensions: axes.len(), outputs, precision })
    }

    fn apply(self, pixel: [f32; 4]) -> [f32; 4] {
        if self.dimensions == 0 {
            return pixel;
        }
        let mut terms = [([0; 2], [0.; 2]); 4];
        let mut stride = 1;
        for i in (0..self.dimensions).rev() {
            let count = usize::from(self.axes[i]);
            let (lo, hi, fraction) = indices(pixel[i], count);
            terms[i] = ([lo * stride, hi * stride], [1. - fraction, fraction]);
            stride *= count;
        }
        let mut result = [0.; 4];
        for corner in 0..(1 << self.dimensions) {
            let mut index = terms[0].0[corner & 1];
            let mut weight = terms[0].1[corner & 1];
            for i in (1..self.dimensions).rev() {
                let side = (corner >> i) & 1;
                index += terms[i].0[side];
                weight *= terms[i].1[side];
            }
            let start = index * self.outputs * self.precision;
            for (channel, value) in result[..self.outputs].iter_mut().enumerate() {
                let offset = start + channel * self.precision;
                let sample = if self.precision == 1 {
                    f32::from(self.data[offset]) * (1. / 255.)
                } else {
                    f32::from(u16::from_be_bytes([self.data[offset], self.data[offset + 1]])) * (1. / 65535.)
                };
                *value += weight * sample;
            }
        }
        if self.outputs == 3 {
            result[3] = pixel[3];
        }
        result
    }
}

fn read_curves<const N: usize>(mut data: &[u8], count: usize) -> Option<[Curve<'_>; N]> {
    let mut curves = [Curve::LINEAR; N];
    for (index, entry) in curves.iter_mut().take(count).enumerate() {
        let (parsed, size) = curve(data)?;
        *entry = parsed;
        if index + 1 < count {
            data = data.get(size.next_multiple_of(4)..)?;
        }
    }
    Some(curves)
}
