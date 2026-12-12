// Copyright (c) 2018 Google Inc. All rights reserved.
// Use of this source is governed by the BSD-style license in ../LICENSE.

use crate::curve::Curve;
use crate::lut::Lut;
use crate::math::IDENTITY;
use crate::{Error, Matrix, TransferFunction};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RenderingIntent {
    Perceptual,
    RelativeColorimetric,
    Saturation,
}

/// The HDR transfer characteristics interpreted by skcms from CICP.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HdrTransfer {
    Pq,
    Hlg,
}

impl RenderingIntent {
    const fn index(self) -> u8 {
        match self {
            Self::Perceptual => b'0',
            Self::RelativeColorimetric => b'1',
            Self::Saturation => b'2',
        }
    }
}

#[derive(Debug)]
pub struct Profile<'a> {
    pub(crate) matrix: Option<Matrix>,
    pub(crate) curves: Option<[Curve<'a>; 3]>,
    pub(crate) a2b: Option<Lut<'a>>,
    pub(crate) b2a: Option<Lut<'a>>,
    pub(crate) lab: bool,
    pub(crate) cmyk: bool,
    hdr: Option<HdrTransfer>,
}

impl Profile<'static> {
    pub const SRGB: Self = Self::rgb([
        [0.436_065_67, 0.385_147_1, 0.143_066_4],
        [0.222_488_4, 0.716_873_17, 0.060_607_91],
        [0.013_916_016, 0.097_076_416, 0.714_096_07],
    ], [TransferFunction::SRGB; 3]);

    pub const XYZ_D50: Self = Self::rgb(IDENTITY, [TransferFunction::LINEAR; 3]);

    const fn rgb(matrix: Matrix, [r, g, b]: [TransferFunction; 3]) -> Self {
        Self {
            matrix: Some(matrix),
            curves: Some([Curve::Parametric(r), Curve::Parametric(g), Curve::Parametric(b)]),
            a2b: None,
            b2a: None,
            lab: false,
            cmyk: false,
            hdr: None,
        }
    }

    /// Builds a profile from the RGB-to-XYZ D50 matrix and per-channel decoding curves.
    ///
    /// # Errors
    /// Returns [Error::InvalidProfile] for non-finite matrices or invalid curves.
    pub fn from_rgb(matrix: Matrix, curves: [TransferFunction; 3]) -> Result<Self, Error> {
        if !matrix.iter().flatten().all(|v| v.is_finite()) || !curves.iter().all(|v| v.valid()) {
            return Err(Error::InvalidProfile);
        }
        Ok(Self::rgb(matrix, curves))
    }

    /// Builds a profile for decoded RGB samples tagged with a CICP HDR transfer.
    ///
    /// # Errors
    /// Returns [Error::InvalidProfile] for a non-finite matrix.
    pub fn from_rgb_hdr(matrix: Matrix, transfer: HdrTransfer) -> Result<Self, Error> {
        let mut profile = Self::from_rgb(matrix, [TransferFunction::LINEAR; 3])?;
        profile.hdr = Some(transfer);
        Ok(profile)
    }
}

impl<'a> Profile<'a> {
    /// Parses an ICC profile, preferring perceptual tables, then relative colorimetric tables.
    ///
    /// # Errors
    /// Returns [Error::InvalidProfile] for malformed or unsupported ICC data.
    pub fn parse(icc: &'a [u8]) -> Result<Self, Error> {
        Self::parse_with_intents(icc, &[RenderingIntent::Perceptual, RenderingIntent::RelativeColorimetric])
    }

    /// Uses the first available table in the requested order for each conversion direction.
    ///
    /// # Errors
    /// Returns [Error::InvalidProfile] for malformed or unsupported ICC data.
    pub fn parse_with_intents(icc: &'a [u8], intents: &[RenderingIntent]) -> Result<Self, Error> {
        parse(icc, intents).ok_or(Error::InvalidProfile)
    }

    /// Returns the RGB-to-XYZ D50 matrix, when present.
    pub fn to_xyz_d50(&self) -> Option<Matrix> {
        self.matrix
    }

    pub(crate) fn hdr_curve(&self) -> Option<Curve<'a>> {
        self.matrix?;
        match self.hdr? {
            HdrTransfer::Pq => Some(Curve::Pq { inverse: false }),
            HdrTransfer::Hlg => Some(Curve::Hlg { inverse: false }),
        }
    }
}

fn parse<'a>(icc: &'a [u8], intents: &[RenderingIntent]) -> Option<Profile<'a>> {
    let size = number(icc, 0)? as usize;
    let data = icc.get(..size)?;
    if data.get(36..40)? != b"acsp" || data[8] > 4 {
        return None;
    }
    let white = [fixed(data, 68)?, fixed(data, 72)?, fixed(data, 76)?];
    if white.into_iter().zip([0.9642, 1., 0.8249]).any(|(actual, expected)| (actual - expected).abs() > 0.01) {
        return None;
    }
    let lab = match data.get(20..24)? {
        b"XYZ " => false,
        b"Lab " => true,
        _ => return None,
    };
    let count = number(data, 128)? as usize;
    let (tags, _) = data.get(132..)?.split_at_checked(count.checked_mul(12)?)?;
    let tags = tags.as_chunks::<12>().0;
    let extent = |tag: &[u8; 12]| {
        let offset = number(tag, 4)? as usize;
        let size = number(tag, 8)? as usize;
        let tail = data.get(offset..)?;
        (size >= 4).then_some((tail.get(..size)?, icc.len() - offset))
    };
    for tag in tags {
        extent(tag)?;
    }
    let tag = |name: &[u8; 4]| tags.iter().find(|entry| &entry[..4] == name).and_then(extent);
    let rgb_curves = || {
        Some([tag(b"rTRC")?.0, tag(b"gTRC")?.0, tag(b"bTRC")?.0])
    };
    let xyz_columns = || {
        Some([tag(b"rXYZ")?.0, tag(b"gXYZ")?.0, tag(b"bXYZ")?.0])
    };
    let (curves, matrix) = if let Some((gray, _)) = tag(b"kTRC").filter(|_| &data[16..20] == b"GRAY") {
        let [x, y, z] = white;
        (Some([curve(gray)?.0; 3]), (!lab).then_some([[x, 0., 0.], [0., y, 0.], [0., 0., z]]))
    } else {
        let curves = match rgb_curves() {
            Some([r, g, b]) => Some([curve(r)?.0, curve(g)?.0, curve(b)?.0]),
            None => None,
        };
        let matrix = match xyz_columns() {
            Some([r, g, b]) => {
                let [r, g, b] = [xyz(r)?, xyz(g)?, xyz(b)?];
                Some(std::array::from_fn(|i| [r[i], g[i], b[i]]))
            }
            None => None,
        };
        (curves, matrix)
    };
    let a2b = match intents.iter().find_map(|intent| tag(&[b'A', b'2', b'B', intent.index()])) {
        Some((bytes, available)) => Some(Lut::parse(bytes, available, false, lab)?),
        None => None,
    };
    let b2a = match intents.iter().find_map(|intent| tag(&[b'B', b'2', b'A', intent.index()])) {
        Some((bytes, available)) => Some(Lut::parse(bytes, available, true, lab)?),
        None => None,
    };
    let hdr = match tag(b"cicp") {
        Some((bytes, _)) => {
            if bytes.len() < 12 || &bytes[..4] != b"cicp" {
                return None;
            }
            match bytes[9] {
                16 => Some(HdrTransfer::Pq),
                18 => Some(HdrTransfer::Hlg),
                _ => None,
            }
        }
        None => None,
    };
    if let Some((bytes, _)) = tag(b"hagc")
        && (&bytes[..4] != b"hagc" || number(bytes, 8)? as usize > bytes.len() - 12)
    {
        return None;
    }
    (a2b.is_some() || (matrix.is_some() && curves.is_some())).then_some(Profile {
        matrix, curves, a2b, b2a, lab, cmyk: &data[16..20] == b"CMYK", hdr,
    })
}

fn xyz(data: &[u8]) -> Option<[f32; 3]> {
    if data.get(..4)? != b"XYZ " {
        return None;
    }
    Some([fixed(data, 8)?, fixed(data, 12)?, fixed(data, 16)?])
}

pub(crate) fn number(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_be_bytes(*data.get(offset..)?.first_chunk()?))
}

pub(crate) fn short(data: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_be_bytes(*data.get(offset..)?.first_chunk()?))
}

pub(crate) fn fixed(data: &[u8], offset: usize) -> Option<f32> {
    Some((number(data, offset)? as i32) as f32 * (1. / 65_536.))
}

pub(crate) fn curve(data: &[u8]) -> Option<(Curve<'_>, usize)> {
    match data.get(..4)? {
        b"curv" => {
            let count = number(data, 8)? as usize;
            if count > 1 << 24 {
                return None;
            }
            let end = 12 + count * 2;
            let table = data.get(12..end)?;
            let curve = match count {
                0 => Curve::LINEAR,
                1 => Curve::Parametric(TransferFunction::gamma(f32::from(short(table, 0)?) * (1. / 256.))),
                _ => Curve::Table16(table),
            };
            Some((curve, end))
        }
        b"para" => {
            let kind = usize::from(short(data, 8)?);
            let end = 12 + [4, 12, 16, 20, 28].get(kind)?;
            let mut tf = TransferFunction::gamma(fixed(data, 12)?);
            if kind > 0 {
                tf.a = fixed(data, 16)?;
                tf.b = fixed(data, 20)?;
                if kind < 3 {
                    if tf.a == 0. {
                        return None;
                    }
                    tf.d = -tf.b / tf.a;
                    if kind == 2 {
                        tf.e = fixed(data, 24)?;
                        tf.f = tf.e;
                    }
                } else {
                    tf.c = fixed(data, 24)?;
                    tf.d = fixed(data, 28)?;
                    if kind == 4 {
                        tf.e = fixed(data, 32)?;
                        tf.f = fixed(data, 36)?;
                    }
                }
            }
            tf.valid().then_some((Curve::Parametric(tf), end))
        }
        _ => None,
    }
}
