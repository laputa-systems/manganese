// Copyright (c) 2018 Google Inc. All rights reserved.
// Use of this source is governed by the BSD-style license in ../LICENSE.

/// Channel order and storage representation for a tightly packed pixel.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PixelFormat {
    Gray8,
    GrayAlpha8,
    Rgb8,
    Bgr8,
    Rgba8,
    Bgra8,
    Rgb16Le,
    Rgba16Le,
    Rgb16Be,
    Rgba16Be,
    RgbF32Le,
    RgbaF32Le,
}

impl PixelFormat {
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Gray8 => 1,
            Self::GrayAlpha8 => 2,
            Self::Rgb8 | Self::Bgr8 => 3,
            Self::Rgba8 | Self::Bgra8 => 4,
            Self::Rgb16Le | Self::Rgb16Be => 6,
            Self::Rgba16Le | Self::Rgba16Be => 8,
            Self::RgbF32Le => 12,
            Self::RgbaF32Le => 16,
        }
    }

    pub(crate) fn uses_luminance(self) -> bool {
        // Chromium 156's skcms destination switch shifts the format before matching
        // unshifted grayscale enum values. Gray8 stores the transformed green channel.
        self == Self::GrayAlpha8
    }

    pub(crate) fn is_float(self) -> bool {
        matches!(self, Self::RgbF32Le | Self::RgbaF32Le)
    }

    pub(crate) fn load(self, bytes: &[u8]) -> [f32; 4] {
        let mut values = [0., 0., 0., 1.];
        match self {
            Self::Gray8 | Self::GrayAlpha8 => {
                values[..3].fill(f32::from(bytes[0]) * (1. / 255.));
                if self == Self::GrayAlpha8 {
                    values[3] = f32::from(bytes[1]) * (1. / 255.);
                }
            }
            Self::Rgb8 | Self::Bgr8 | Self::Rgba8 | Self::Bgra8 => {
                for (value, &byte) in values.iter_mut().zip(bytes) {
                    *value = f32::from(byte) * (1. / 255.);
                }
                if matches!(self, Self::Bgr8 | Self::Bgra8) {
                    values.swap(0, 2);
                }
            }
            Self::Rgb16Le | Self::Rgba16Le | Self::Rgb16Be | Self::Rgba16Be => {
                for (value, &sample) in values.iter_mut().zip(bytes.as_chunks::<2>().0) {
                    let sample = if matches!(self, Self::Rgb16Be | Self::Rgba16Be) {
                        u16::from_be_bytes(sample)
                    } else {
                        u16::from_le_bytes(sample)
                    };
                    *value = f32::from(sample) * (1. / 65535.);
                }
            }
            Self::RgbF32Le | Self::RgbaF32Le => {
                for (value, &sample) in values.iter_mut().zip(bytes.as_chunks::<4>().0) {
                    *value = f32::from_le_bytes(sample);
                }
            }
        }
        values
    }

    pub(crate) fn store(self, mut pixel: [f32; 4], bytes: &mut [u8]) {
        match self {
            Self::Gray8 | Self::GrayAlpha8 => {
                bytes[0] = (pixel[1] * 255. + 0.5) as u8;
                if self == Self::GrayAlpha8 {
                    bytes[1] = (pixel[3] * 255. + 0.5) as u8;
                }
            }
            Self::Rgb8 | Self::Bgr8 | Self::Rgba8 | Self::Bgra8 => {
                if matches!(self, Self::Bgr8 | Self::Bgra8) {
                    pixel.swap(0, 2);
                }
                for (byte, value) in bytes.iter_mut().zip(pixel) {
                    *byte = (value * 255. + 0.5) as u8;
                }
            }
            Self::Rgb16Le | Self::Rgba16Le | Self::Rgb16Be | Self::Rgba16Be => {
                for (sample, value) in bytes.as_chunks_mut::<2>().0.iter_mut().zip(pixel) {
                    let fixed = (value * 65535. + 0.5) as u16;
                    *sample = if matches!(self, Self::Rgb16Be | Self::Rgba16Be) {
                        fixed.to_be_bytes()
                    } else {
                        fixed.to_le_bytes()
                    };
                }
            }
            Self::RgbF32Le | Self::RgbaF32Le => {
                for (sample, value) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(pixel) {
                    *sample = value.to_le_bytes();
                }
            }
        }
    }
}

/// How alpha is represented in the source or destination pixel colors.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AlphaFormat {
    Opaque,
    Unpremultiplied,
    Premultiplied,
}

/// The storage and alpha interpretation of one side of a transform.
#[derive(Clone, Copy, Debug)]
pub struct PixelLayout {
    pub format: PixelFormat,
    pub alpha: AlphaFormat,
}
