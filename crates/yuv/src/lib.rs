#![forbid(unsafe_code)]
//! Strided YUV frame conversion and 8-bit plane scaling.
//!
//! ```
//! use yuv::{Alpha, ChromaFilter, Conversion, Format, Frame, Matrix, PixelOrder, Plane,
//!           Rect, Rotation, Size};
//!
//! let size = Size { width: 1, height: 1 };
//! let planes = [
//!     Plane { bytes: &[235], stride: 1 },
//!     Plane { bytes: &[128], stride: 1 },
//!     Plane { bytes: &[128], stride: 1 },
//! ];
//! let frame = Frame::new(Format::I420, size, &planes)?;
//! let pixels = frame.convert(Rect { x: 0, y: 0, size }, Conversion {
//!     matrix: Matrix::Bt601Limited,
//!     order: PixelOrder::Rgba,
//!     alpha: Alpha::Straight,
//!     rotation: Rotation::R0,
//!     chroma: ChromaFilter::Nearest,
//! })?;
//! assert_eq!(pixels, [255, 255, 255, 255]);
//! # Ok::<(), yuv::Error>(())
//! ```

use std::fmt;

mod scale;
#[doc(inline)]
pub use scale::scale_plane_nearest;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Size {
    pub width: usize,
    pub height: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub size: Size,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    I420,
    I422,
    I444,
    I420A,
    I422A,
    I444A,
    Nv12,
    Nv21,
    I010,
    I210,
    I410,
    I012,
    P010,
    P210,
    P410,
    I010A,
    I210A,
    I410A,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Samples {
    Byte,
    Low10,
    Low12,
    High10,
}

impl Samples {
    fn bytes(self) -> usize {
        match self {
            Self::Byte => 1,
            _ => 2,
        }
    }

    fn read(self, row: &[u8], column: usize) -> u32 {
        if self == Self::Byte {
            return row[column].into();
        }
        let start = column * 2;
        let value = u32::from(u16::from_le_bytes([row[start], row[start + 1]]));
        match self {
            Self::Low10 => value & 0x3ff,
            Self::Low12 => value & 0xfff,
            _ => value,
        }
    }

    fn luma(self, value: u32) -> u32 {
        match self {
            Self::Byte => value * 257,
            Self::Low10 => (value << 6) | (value >> 4),
            Self::Low12 => (value << 4) | (value >> 8),
            Self::High10 => value,
        }
    }

    fn chroma(self, value: u32) -> i32 {
        let shift = match self {
            Self::Byte => 0,
            Self::Low10 => 2,
            Self::Low12 => 4,
            Self::High10 => 8,
        };
        (value >> shift) as i32 - 128
    }
}

impl Format {
    fn subsampling(self) -> (usize, usize) {
        match self {
            Self::I444 | Self::I444A | Self::I410 | Self::P410 | Self::I410A => (1, 1),
            Self::I422 | Self::I422A | Self::I210 | Self::P210 | Self::I210A => (2, 1),
            _ => (2, 2),
        }
    }

    fn samples(self) -> Samples {
        match self {
            Self::I010 | Self::I210 | Self::I410 | Self::I010A | Self::I210A | Self::I410A => Samples::Low10,
            Self::I012 => Samples::Low12,
            Self::P010 | Self::P210 | Self::P410 => Samples::High10,
            _ => Samples::Byte,
        }
    }

    fn interleaved(self) -> bool {
        matches!(self, Self::Nv12 | Self::Nv21 | Self::P010 | Self::P210 | Self::P410)
    }

    fn alpha(self) -> bool {
        matches!(self, Self::I420A | Self::I422A | Self::I444A | Self::I010A | Self::I210A | Self::I410A)
    }

    fn supports_bilinear(self) -> bool {
        matches!(
            self,
            Self::I420 | Self::I422 | Self::I420A | Self::I422A | Self::I010 | Self::I210
                | Self::I010A | Self::I210A
        ) || self.subsampling() == (1, 1)
    }

    /// Plane extents in bytes and rows, in Y, U, V, A or Y, UV (VU for NV21) order.
    ///
    /// # Errors
    /// Returns `Error::Dimensions` unless each dimension is between 1 and 32767.
    pub fn plane_sizes(self, size: Size) -> Result<PlaneSizes, Error> {
        size.validate()?;
        let (sub_x, sub_y) = self.subsampling();
        let bytes = self.samples().bytes();
        let luma = Size { width: size.width * bytes, height: size.height };
        let mut chroma = Size {
            width: size.width.div_ceil(sub_x) * bytes,
            height: size.height.div_ceil(sub_y),
        };
        if self.interleaved() {
            chroma.width *= 2;
            Ok(PlaneSizes::Interleaved([luma, chroma]))
        } else if self.alpha() {
            Ok(PlaneSizes::PlanarAlpha([luma, chroma, chroma, luma]))
        } else {
            Ok(PlaneSizes::Planar([luma, chroma, chroma]))
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaneSizes {
    Interleaved([Size; 2]),
    Planar([Size; 3]),
    PlanarAlpha([Size; 4]),
}

impl AsRef<[Size]> for PlaneSizes {
    fn as_ref(&self) -> &[Size] {
        match self {
            Self::Interleaved(sizes) => sizes,
            Self::Planar(sizes) => sizes,
            Self::PlanarAlpha(sizes) => sizes,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Matrix {
    Bt601Limited,
    Bt601Full,
    Bt709Limited,
    Bt709Full,
    Bt2020Limited,
    Bt2020Full,
}

impl Matrix {
    fn coefficients(self) -> (u32, i32, i32, i32, i32, i32) {
        match self {
            Self::Bt601Limited => (18997, -1160, 128, 25, 52, 102),
            Self::Bt601Full => (16320, 32, 113, 22, 46, 90),
            Self::Bt709Limited => (18997, -1160, 128, 14, 34, 115),
            Self::Bt709Full => (16320, 32, 119, 12, 30, 101),
            Self::Bt2020Limited => (19003, -1160, 128, 12, 42, 107),
            Self::Bt2020Full => (16320, 32, 120, 11, 37, 94),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rotation {
    R0,
    R90,
    R180,
    R270,
}

impl Rotation {
    pub fn output_size(self, size: Size) -> Size {
        match self {
            Self::R0 | Self::R180 => size,
            Self::R90 | Self::R270 => Size { width: size.height, height: size.width },
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PixelOrder {
    Rgba,
    Bgra,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Alpha {
    Straight,
    Premultiplied,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChromaFilter {
    Nearest,
    /// Libyuv's quarter-phase upsampling for 8/10-bit planar 4:2:0 and 4:2:2.
    /// For 4:4:4, the existing samples are already full resolution.
    Bilinear,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Dimensions,
    Crop,
    ChromaFilter,
    PlaneCount,
    Buffer,
    Allocation,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Dimensions => "width and height must each be between 1 and 32767",
            Self::Crop => "crop must be nonempty, inside the frame and chroma-aligned",
            Self::ChromaFilter => "chroma filter is unsupported for this frame format",
            Self::PlaneCount => "plane count does not match the frame format",
            Self::Buffer => "stride or buffer length is too small or overflows",
            Self::Allocation => "could not allocate the converted frame",
        })
    }
}

impl std::error::Error for Error {}

impl Size {
    fn validate(self) -> Result<(), Error> {
        if (1..32768).contains(&self.width) && (1..32768).contains(&self.height) {
            Ok(())
        } else {
            Err(Error::Dimensions)
        }
    }
}

#[derive(Clone, Copy)]
pub struct Plane<'a> {
    pub bytes: &'a [u8],
    pub stride: usize,
}

impl fmt::Debug for Plane<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Plane").field("length", &self.bytes.len()).field("stride", &self.stride).finish()
    }
}

impl Plane<'_> {
    fn row(&self, y: usize, width: usize) -> &[u8] {
        let start = y * self.stride;
        &self.bytes[start..start + width]
    }
}

fn validate_buffer(length: usize, stride: usize, size: Size) -> Result<(), Error> {
    let required = (size.height - 1).checked_mul(stride)
        .and_then(|prefix| prefix.checked_add(size.width));
    if stride >= size.width && required.is_some_and(|bytes| bytes <= length) {
        Ok(())
    } else {
        Err(Error::Buffer)
    }
}

#[derive(Debug)]
pub struct Frame<'a> {
    size: Size,
    format: Format,
    planes: &'a [Plane<'a>],
    extents: PlaneSizes,
}

impl<'a> Frame<'a> {
    /// Borrows a top-down frame. Strides are in bytes and the final row may omit padding.
    /// Word formats use little-endian storage. The I010/I012 families store low-aligned samples,
    /// whose unused high bits are ignored. P010-family storage uses high-aligned words.
    ///
    /// # Errors
    /// Rejects out-of-range dimensions, incorrect plane count or insufficient stride or storage.
    pub fn new(format: Format, size: Size, planes: &'a [Plane<'a>]) -> Result<Self, Error> {
        let sizes = format.plane_sizes(size)?;
        if planes.len() != sizes.as_ref().len() {
            return Err(Error::PlaneCount);
        }
        for (plane, &extent) in planes.iter().zip(sizes.as_ref()) {
            validate_buffer(plane.bytes.len(), plane.stride, extent)?;
        }
        Ok(Self { size, format, planes, extents: sizes })
    }

    /// Converts a chroma-aligned crop to a tightly packed, top-down 8-bit RGB/alpha buffer.
    ///
    /// # Errors
    /// Rejects an invalid crop, an unsupported chroma filter or an allocation failure.
    pub fn convert(&self, crop: Rect, conversion: Conversion) -> Result<Vec<u8>, Error> {
        let chroma = self.validate_conversion(crop, conversion.chroma)?;
        let output_size = conversion.rotation.output_size(crop.size);
        let stride = output_size.width * 4;
        let length = stride.checked_mul(output_size.height).ok_or(Error::Allocation)?;
        let mut output = Vec::new();
        output.try_reserve_exact(length).map_err(|_| Error::Allocation)?;
        output.resize(length, 0);
        self.write_pixels(crop, chroma, conversion, &mut output, stride);
        Ok(output)
    }

    /// Converts a chroma-aligned crop into caller-owned rows. Preserves destination padding.
    ///
    /// # Errors
    /// Rejects an invalid crop, unsupported chroma filter or insufficient output storage
    /// before writing any bytes.
    pub fn convert_into(
        &self, crop: Rect, conversion: Conversion, dst: &mut [u8], dst_stride: usize,
    ) -> Result<(), Error> {
        let chroma = self.validate_conversion(crop, conversion.chroma)?;
        let size = conversion.rotation.output_size(crop.size);
        validate_buffer(dst.len(), dst_stride, Size { width: size.width * 4, height: size.height })?;
        self.write_pixels(crop, chroma, conversion, dst, dst_stride);
        Ok(())
    }

    fn validate_conversion(&self, crop: Rect, filter: ChromaFilter) -> Result<(usize, usize), Error> {
        let (sub_x, sub_y) = self.format.subsampling();
        if crop.size.width == 0 || crop.size.height == 0
            || !crop.x.is_multiple_of(sub_x) || !crop.y.is_multiple_of(sub_y)
            || crop.x > self.size.width || crop.size.width > self.size.width - crop.x
            || crop.y > self.size.height || crop.size.height > self.size.height - crop.y
        {
            return Err(Error::Crop);
        }
        if filter == ChromaFilter::Bilinear && !self.format.supports_bilinear() {
            return Err(Error::ChromaFilter);
        }
        Ok((sub_x, sub_y))
    }

    fn write_pixels(
        &self, crop: Rect, (sub_x, sub_y): (usize, usize), conversion: Conversion,
        dst: &mut [u8], dst_stride: usize,
    ) {
        let samples = self.format.samples();
        let extents = self.extents.as_ref();
        let (yg, bias, ub, ug, vg, vr) = conversion.matrix.coefficients();
        let interleaved = self.format.interleaved();
        let chroma_step = if interleaved { 2 } else { 1 };
        let v_plane = if interleaved { 1 } else { 2 };
        let (u_offset, v_offset) = if self.format == Format::Nv21 {
            (1, 0)
        } else {
            (0, chroma_step - 1)
        };
        let filtered = conversion.chroma == ChromaFilter::Bilinear && sub_x == 2;
        for y in 0..crop.size.height {
            let source_y = crop.y + y;
            let luma = self.planes[0].row(source_y, extents[0].width);
            let (upper, lower, bottom_weight) = if filtered && sub_y == 2 {
                chroma_pair(y, crop.size.height)
            } else {
                (y / sub_y, y / sub_y, 0)
            };
            let row_base = crop.y / sub_y;
            let u_row = self.planes[1].row(row_base + upper, extents[1].width);
            let v_row = self.planes[v_plane].row(row_base + upper, extents[v_plane].width);
            let u_lower = self.planes[1].row(row_base + lower, extents[1].width);
            let v_lower = self.planes[v_plane].row(row_base + lower, extents[v_plane].width);
            let alpha = self.planes.get(3).map(|plane| plane.row(source_y, extents[3].width));
            for x in 0..crop.size.width {
                let source_x = crop.x + x;
                let y_value = samples.read(luma, source_x);
                let chroma_x = source_x / sub_x * chroma_step;
                let (u_sample, v_sample) = if filtered {
                    let (left, right, right_weight) = if x + 1 == crop.size.width {
                        (x / 2, x / 2, 0)
                    } else {
                        chroma_pair(x, crop.size.width)
                    };
                    let column_base = crop.x / sub_x;
                    let interpolate = |upper, lower| {
                        let horizontal = |row| {
                            samples.read(row, column_base + left) * (4 - right_weight)
                                + samples.read(row, column_base + right) * right_weight
                        };
                        (horizontal(upper) * (4 - bottom_weight)
                            + horizontal(lower) * bottom_weight + 8) >> 4
                    };
                    (interpolate(u_row, u_lower), interpolate(v_row, v_lower))
                } else {
                    (samples.read(u_row, chroma_x + u_offset), samples.read(v_row, chroma_x + v_offset))
                };
                let u = samples.chroma(u_sample);
                let v = samples.chroma(v_sample);
                let luma = ((samples.luma(y_value) * yg) >> 16) as i32 + bias;
                let a = alpha.map_or(255, |row| {
                    let shift = if samples == Samples::Low10 { 2 } else { 0 };
                    (samples.read(row, source_x) >> shift) as u8
                });
                let channel = |value: i32| {
                    let clipped = (value >> 6).clamp(0, 255) as u16;
                    match conversion.alpha {
                        Alpha::Straight => clipped as u8,
                        Alpha::Premultiplied => ((clipped * u16::from(a) + 255) >> 8) as u8,
                    }
                };
                let r = channel(luma + v * vr);
                let g = channel(luma - u * ug - v * vg);
                let b = channel(luma + u * ub);
                let pixel = match conversion.order {
                    PixelOrder::Rgba => [r, g, b, a],
                    PixelOrder::Bgra => [b, g, r, a],
                };
                let (dx, dy) = match conversion.rotation {
                    Rotation::R0 => (x, y),
                    Rotation::R90 => (crop.size.height - 1 - y, x),
                    Rotation::R180 => (crop.size.width - 1 - x, crop.size.height - 1 - y),
                    Rotation::R270 => (y, crop.size.width - 1 - x),
                };
                let start = dy * dst_stride + dx * 4;
                dst[start..start + 4].copy_from_slice(&pixel);
            }
        }
    }
}

fn chroma_pair(position: usize, extent: usize) -> (usize, usize, u32) {
    if position == 0 || position + 1 == extent && extent.is_multiple_of(2) {
        let sample = position / 2;
        (sample, sample, 0)
    } else {
        let first = (position - 1) / 2;
        (first, first + 1, if position.is_multiple_of(2) { 3 } else { 1 })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Conversion {
    pub matrix: Matrix,
    pub order: PixelOrder,
    pub alpha: Alpha,
    pub rotation: Rotation,
    pub chroma: ChromaFilter,
}
