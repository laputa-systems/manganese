// Copyright (c) 2018 Google Inc. All rights reserved.
// Use of this source is governed by the BSD-style license in ../LICENSE.

use crate::curve::Curve;
use crate::lut::Lut;
use crate::math::{self, Matrix};
use crate::{AlphaFormat, Error, PixelLayout, Profile};

#[derive(Clone, Copy, Debug)]
enum Stage<'a> {
    Curves([Curve<'a>; 3]),
    Matrix(Matrix),
    ToConnection(Lut<'a>, bool),
    FromConnection(Lut<'a>, bool),
    HlgLuminance { inverse: bool },
}

/// A prepared transform for tightly packed pixels. Premultiplication is in encoded color
/// space. An ICC CMYK profile uses R, G, B, A storage for inverted C, M, Y, K, independent of alpha.
#[derive(Debug)]
pub struct Transform<'a> {
    source: PixelLayout,
    destination: PixelLayout,
    source_cmyk: bool,
    destination_cmyk: bool,
    stages: Vec<Stage<'a>>,
}

impl<'a> Transform<'a> {
    /// Prepares a conversion for reuse across pixel buffers.
    ///
    /// Passing the same profile instance by reference skips color conversion for format changes.
    ///
    /// # Errors
    /// Returns [Error::UnsupportedDestination] when the destination has no usable conversion.
    pub fn new(
        source: PixelLayout,
        src: &Profile<'a>,
        destination: PixelLayout,
        dst: &Profile<'a>,
    ) -> Result<Self, Error> {
        let mut stages = Vec::new();
        if !std::ptr::eq(src, dst) || destination.format.uses_luminance() {
            stages = prepare(src, dst, destination.format.uses_luminance()).ok_or(Error::UnsupportedDestination)?;
        }
        Ok(Self { source, destination, source_cmyk: src.cmyk, destination_cmyk: dst.cmyk, stages })
    }

    /// Transforms complete pixels into the destination buffer. Length errors leave it untouched.
    ///
    /// # Errors
    /// Returns [Error::InvalidBuffer] for incomplete pixels or unequal pixel counts.
    pub fn convert(&self, input: &[u8], output: &mut [u8]) -> Result<(), Error> {
        let src = self.source.format.bytes_per_pixel();
        let dst = self.destination.format.bytes_per_pixel();
        if !input.len().is_multiple_of(src)
            || !output.len().is_multiple_of(dst)
            || input.len() / src != output.len() / dst
        {
            return Err(Error::InvalidBuffer);
        }
        for (input, output) in input.chunks_exact(src).zip(output.chunks_exact_mut(dst)) {
            self.destination.format.store(self.convert_pixel(self.source.format.load(input)), output);
        }
        Ok(())
    }

    /// Transforms complete pixels in place when the source and destination pixel sizes agree.
    ///
    /// # Errors
    /// Returns [Error::InvalidBuffer] for incomplete pixels or unequal pixel sizes.
    pub fn convert_in_place(&self, data: &mut [u8]) -> Result<(), Error> {
        let size = self.source.format.bytes_per_pixel();
        if size != self.destination.format.bytes_per_pixel() || !data.len().is_multiple_of(size) {
            return Err(Error::InvalidBuffer);
        }
        for pixel in data.chunks_exact_mut(size) {
            let value = self.convert_pixel(self.source.format.load(pixel));
            self.destination.format.store(value, pixel);
        }
        Ok(())
    }

    fn convert_pixel(&self, mut pixel: [f32; 4]) -> [f32; 4] {
        if self.source_cmyk {
            pixel = pixel.map(|value| 1. - value);
        } else {
            match self.source.alpha {
                AlphaFormat::Opaque => pixel[3] = 1.,
                AlphaFormat::Premultiplied => {
                    let reciprocal = pixel[3].recip();
                    let scale = if reciprocal < f32::INFINITY { reciprocal } else { 0. };
                    pixel[..3].iter_mut().for_each(|value| *value *= scale);
                }
                AlphaFormat::Unpremultiplied => {}
            }
        }
        for stage in &self.stages {
            let [r, g, b, alpha] = pixel;
            pixel = match *stage {
                Stage::Curves([red, green, blue]) => [red.apply(r), green.apply(g), blue.apply(b), alpha],
                Stage::Matrix(matrix) => {
                    let [r, g, b] = math::apply(matrix, [r, g, b]);
                    [r, g, b, alpha]
                }
                Stage::ToConnection(lut, lab) => lut.to_connection(pixel, lab),
                Stage::FromConnection(lut, lab) => lut.apply_from_connection(pixel, lab),
                Stage::HlgLuminance { inverse } => hlg_luminance(pixel, inverse),
            };
        }
        if !self.destination.format.is_float() {
            pixel = pixel.map(math::unit);
        }
        if self.destination_cmyk {
            pixel = pixel.map(|value| 1. - value);
        } else {
            match self.destination.alpha {
                AlphaFormat::Opaque => pixel[3] = 1.,
                AlphaFormat::Premultiplied => {
                    let alpha = pixel[3];
                    pixel[..3].iter_mut().for_each(|value| *value *= alpha);
                }
                AlphaFormat::Unpremultiplied => {}
            }
        }
        pixel
    }
}

fn prepare<'a>(src: &Profile<'a>, dst: &Profile<'a>, gray: bool) -> Option<Vec<Stage<'a>>> {
    let mut stages = Vec::new();
    let src_hdr = src.hdr_curve();
    let dst_hdr = dst.hdr_curve();
    let src_lut = src.a2b.filter(|_| src_hdr.is_none());
    let dst_matrix = if gray { Some(math::IDENTITY) } else { dst.matrix };
    let dst_inverse = dst_matrix.and_then(math::invert);
    let dst_lut = dst.b2a.filter(|_| dst_hdr.is_none() || dst_inverse.is_none());
    let src_hlg = matches!(src_hdr, Some(Curve::Hlg { .. }));
    let dst_hlg = dst_lut.is_none() && matches!(dst_hdr, Some(Curve::Hlg { .. }));
    if let Some(lut) = src_lut {
        stages.push(Stage::ToConnection(lut, src.lab));
    } else {
        stages.push(Stage::Curves(match src_hdr {
            Some(curve) => [curve; 3],
            None => src.curves?,
        }));
    }
    if let Some(lut) = dst_lut {
        if src_lut.is_none() {
            stages.push(Stage::Matrix(src.matrix?));
            if src_hlg {
                stages.push(Stage::HlgLuminance { inverse: false });
            }
        }
        stages.push(Stage::FromConnection(lut, dst.lab));
        return Some(stages);
    }
    let dst_inverse = dst_inverse?;
    if src_hlg != dst_hlg {
        if src_lut.is_none() {
            stages.push(Stage::Matrix(src.matrix?));
        }
        stages.push(Stage::HlgLuminance { inverse: dst_hlg });
        stages.push(Stage::Matrix(dst_inverse));
    } else if src_lut.is_some() {
        stages.push(Stage::Matrix(dst_inverse));
    } else {
        let from = src.matrix?;
        if !from.iter().flatten().zip(dst_matrix?.iter().flatten()).all(|(a, b)| a.to_bits() == b.to_bits()) {
            stages.push(Stage::Matrix(math::concat(dst_inverse, from)));
        }
    }
    let curves = match dst_hdr {
        Some(curve) => [curve; 3],
        None => dst.curves?,
    };
    let [r, g, b] = curves;
    stages.push(Stage::Curves([r.invert()?, g.invert()?, b.invert()?]));
    Some(stages)
}

fn hlg_luminance([r, g, b, alpha]: [f32; 4], inverse: bool) -> [f32; 4] {
    let [r, g, b] = if inverse { [r, g, b].map(|v| v * (203. / 1000.)) } else { [r, g, b] };
    let luminance = -0.028_316_55 * r + 1.009_954_6 * g + 0.021_023_82 * b;
    let exponent = if inverse { 1.0_f32 / 1.2 - 1. } else { 0.2 };
    let power = math::approx_pow(luminance.abs(), exponent).copysign(luminance);
    let [r, g, b] = if inverse {
        [r * power, g * power, b * power]
    } else {
        [r, g, b].map(|v| (v * power) * (1000. / 203.))
    };
    [r, g, b, alpha]
}
