//! Pure Rust BMP and Windows icon primitives.

mod bitmap;
mod icon;

pub use icon::{Directory, Entry, read_dib};
use std::io::{self, Cursor, ErrorKind};

/// Natural image dimensions in pixels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

impl Size {
    pub fn pixels(self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }
}

/// An image in top-down, tightly packed, premultiplied BGRA8.
pub struct Frame {
    pub size: Size,
    pub bgra: Vec<u8>,
}

impl std::fmt::Debug for Frame {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Frame")
            .field("size", &self.size)
            .field("bytes", &self.bgra.len())
            .finish()
    }
}

/// A resumable decoder for a standalone BMP file.
pub struct Bitmap {
    source: bitmap::BmpDecoder<Cursor<Vec<u8>>>,
    size: Option<Size>,
    samples: Vec<u8>,
}

impl std::fmt::Debug for Bitmap {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Bitmap")
            .field("size", &self.size)
            .field("sample_bytes", &self.samples.len())
            .finish_non_exhaustive()
    }
}

impl Bitmap {
    pub fn new() -> Self {
        Self {
            source: bitmap::BmpDecoder::new(Cursor::new(Vec::new())),
            size: None,
            samples: Vec::new(),
        }
    }

    /// Append a segment of the same BMP file in stream order.
    pub fn append(&mut self, data: &[u8]) {
        self.source.reader_mut().get_mut().extend_from_slice(data);
    }

    /// Read or resume the BMP header. More data may follow an EOF error.
    ///
    /// # Errors
    ///
    /// Returns an I/O error for an incomplete, invalid, or unsupported header.
    pub fn read_header(&mut self) -> io::Result<Size> {
        if let Some(size) = self.size {
            return Ok(size);
        }
        self.source.read_metadata()?;
        let (width, height) = self.source.dimensions();
        let size = Size { width, height };
        self.size = Some(size);
        Ok(size)
    }

    /// Embedded ICC bytes, if the decoded header supplied them.
    pub fn icc_profile(&self) -> Option<&[u8]> {
        self.source.icc_profile()
    }

    /// Current byte position, which can be beyond bytes received after a header seek.
    pub fn stream_position(&mut self) -> u64 {
        self.source.reader_mut().position()
    }

    /// Read or resume the raster using the existing sample buffer.
    ///
    /// # Errors
    ///
    /// Returns an I/O error for incomplete or invalid pixels or when the frame
    /// would exceed the caller's pixel limit.
    pub fn read_frame(&mut self, max_pixels: u64) -> io::Result<Frame> {
        let size = self.read_header()?;
        let pixels = pixel_count(size, max_pixels)?;
        let channels = self.source.channels();
        self.samples.resize(pixels * channels, 0);
        self.source.read_image_data(&mut self.samples)?;
        let bgra = self.samples.chunks_exact(channels)
            .flat_map(|pixel| premultiply(pixel[0], pixel[1], pixel[2], pixel.get(3).copied().unwrap_or(255)))
            .collect();
        Ok(Frame { size, bgra })
    }
}

impl Default for Bitmap {
    fn default() -> Self {
        Self::new()
    }
}

pub fn premultiply(r: u8, g: u8, b: u8, a: u8) -> [u8; 4] {
    let scale = |channel: u8| {
        let biased = u16::from(channel) * u16::from(a) + 128;
        ((biased + (biased >> 8)) >> 8) as u8
    };
    [scale(b), scale(g), scale(r), a]
}

fn pixel_count(size: Size, max_pixels: u64) -> io::Result<usize> {
    let count = size.pixels();
    if count == 0 || count > max_pixels || count > (isize::MAX as u64) / 4 {
        return Err(io::Error::new(ErrorKind::InvalidData, "bitmap exceeds pixel limit"));
    }
    Ok(count as usize)
}
