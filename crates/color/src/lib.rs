// Copyright (c) 2018 Google Inc. All rights reserved.
// Use of this source is governed by the BSD-style license in ../LICENSE.

//! ICC profile parsing and pixel conversion with Chromium 156 skcms arithmetic.
//!
//! ```
//! use color::{AlphaFormat, PixelFormat, PixelLayout, Profile, Transform};
//!
//! let rgba = PixelLayout { format: PixelFormat::Rgba8, alpha: AlphaFormat::Unpremultiplied };
//! let bgra = PixelLayout { format: PixelFormat::Bgra8, alpha: AlphaFormat::Unpremultiplied };
//! let srgb = Profile::SRGB;
//! let transform = Transform::new(rgba, &srgb, bgra, &srgb)?;
//! let mut pixel = [12, 34, 56, 200];
//! transform.convert_in_place(&mut pixel)?;
//! assert_eq!(pixel, [56, 34, 12, 200]);
//! # Ok::<(), color::Error>(())
//! ```

#![forbid(unsafe_code)]

mod curve;
mod icc;
mod lut;
mod math;
mod pixel;
mod transform;

#[doc(inline)]
pub use curve::TransferFunction;
#[doc(inline)]
pub use icc::{HdrTransfer, Profile, RenderingIntent};
#[doc(inline)]
pub use math::{Matrix, primaries_to_xyz_d50};

#[doc(inline)]
pub use pixel::{AlphaFormat, PixelFormat, PixelLayout};
#[doc(inline)]
pub use transform::Transform;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidProfile,
    UnsupportedDestination,
    InvalidBuffer,
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::InvalidProfile => "invalid ICC or RGB profile",
            Self::UnsupportedDestination => "destination has neither a usable lookup table nor invertible RGB curves",
            Self::InvalidBuffer => "pixel buffers must contain the same number of complete pixels",
        })
    }
}

impl std::error::Error for Error {}
