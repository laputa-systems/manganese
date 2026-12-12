//! Incremental BMP and ICO/CUR decoding in Chromium's top-down N32 layout.

use std::io::{self, Cursor, ErrorKind};

use img_bmp_ico::{Bitmap, Directory, premultiply, read_dib};
#[doc(inline)]
pub use img_bmp_ico::{Entry, Frame, Size};

/// Input format selected by the image consumer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    Bmp,
    IcoOrCur,
}

/// Bounds enforced across one decode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limits {
    pub input_bytes: usize,
    pub frame_pixels: u64,
    pub frames: usize,
}

/// Whether all bytes of the file have arrived.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reception {
    More,
    Complete,
}

/// A rejected feed operation. The decoder state is preserved.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FeedError {
    InputLimit,
    Finished,
}

impl std::fmt::Display for FeedError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::InputLimit => "image exceeds input byte limit",
            Self::Finished => "image stream already finalized",
        })
    }
}

impl std::error::Error for FeedError {}

/// Header observations and the contiguous decoded frames available after a feed.
#[derive(Debug)]
pub struct Progress<'a> {
    pub size: Option<Size>,
    pub frame_count: usize,
    pub hotspot: Option<(u16, u16)>,
    pub failed: bool,
    pub frames: &'a [Frame],
}

#[derive(Debug)]
enum Source {
    Bmp { bitmap: Box<Bitmap>, header_seen: bool, frame_seen: bool },
    Icon { bytes: Vec<u8>, directory: Option<Directory> },
}

/// A decoder for a single stream of BMP, ICO, or CUR bytes.
#[derive(Debug)]
pub struct Decoder {
    source: Source,
    limits: Limits,
    bytes_received: usize,
    finished: bool,
    failed: bool,
    frames: Vec<Frame>,
}

impl Decoder {
    pub fn new(format: Format, limits: Limits) -> Self {
        let source = match format {
            Format::Bmp => Source::Bmp { bitmap: Box::default(), header_seen: false, frame_seen: false },
            Format::IcoOrCur => Source::Icon { bytes: Vec::new(), directory: None },
        };
        Self { source, limits, bytes_received: 0, finished: false, failed: false, frames: Vec::new() }
    }

    /// Append a chunk and report the header and contiguous complete frames visible at this point.
    /// A size reported alongside failure was available before the frame decode failed.
    ///
    /// # Errors
    ///
    /// Returns an error if the input limit would be exceeded or the stream was already finalized.
    pub fn feed(&mut self, chunk: &[u8], reception: Reception) -> Result<Progress<'_>, FeedError> {
        if self.finished {
            return Err(FeedError::Finished);
        }
        if chunk.len() > self.limits.input_bytes - self.bytes_received {
            return Err(FeedError::InputLimit);
        }
        self.bytes_received += chunk.len();
        self.finished = reception == Reception::Complete;
        let mut size = None;
        let mut frame_count = 0;
        let mut hotspot = None;
        if !self.failed {
            match &mut self.source {
                Source::Bmp { bitmap, header_seen, frame_seen } => {
                    bitmap.append(chunk);
                    match bitmap.read_header() {
                        Ok(dimensions) if dimensions.pixels() <= i32::MAX as u64 / 4 => {
                            size = Some(dimensions);
                            let memory_stream = !*header_seen && self.finished && self.bytes_received <= 4096;
                            *header_seen = true;
                            let present = memory_stream || bitmap.stream_position() <= self.bytes_received as u64;
                            *frame_seen |= present;
                            frame_count = usize::from(*frame_seen);
                            if present && self.limits.frames > 0 && self.frames.is_empty() {
                                append_frame(bitmap.read_frame(self.limits.frame_pixels), &mut self.frames, &mut self.failed, self.finished);
                            }
                        }
                        Ok(_) => self.failed = true,
                        Err(error) => self.failed = self.finished || error.kind() != ErrorKind::UnexpectedEof,
                    }
                }
                Source::Icon { bytes, directory } => {
                    bytes.extend_from_slice(chunk);
                    if directory.is_none() {
                        match Directory::read(bytes) {
                            Ok(parsed) => *directory = Some(parsed),
                            Err(error) => self.failed = self.finished || error.kind() != ErrorKind::UnexpectedEof,
                        }
                    }
                    if let Some(directory) = directory {
                        size = Some(directory.entries[0].size);
                        hotspot = directory.entries[0].hotspot;
                        frame_count = if self.finished {
                            directory.entries.len()
                        } else {
                            directory.entries.iter().take_while(|entry| entry.received(bytes.len())).count()
                        };
                        if frame_count <= self.limits.frames {
                            for entry in &directory.entries[self.frames.len()..frame_count] {
                                let result = read_icon_frame(bytes, *entry, self.limits.frame_pixels);
                                if !append_frame(result, &mut self.frames, &mut self.failed, self.finished) {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
        let complete = if size.is_some() && frame_count <= self.limits.frames {
            &self.frames[..self.frames.len().min(frame_count)]
        } else {
            &[]
        };
        Ok(Progress { size, frame_count, hotspot, failed: self.failed, frames: complete })
    }

    /// The source BMP's embedded ICC bytes after the header has arrived.
    pub fn bmp_icc_profile(&self) -> Option<&[u8]> {
        match &self.source {
            Source::Bmp { bitmap, .. } => bitmap.icc_profile(),
            Source::Icon { .. } => None,
        }
    }

    /// Entries are available once the complete icon directory has been read.
    pub fn icon_entries(&self) -> Option<&[Entry]> {
        match &self.source {
            Source::Icon { directory: Some(directory), .. } => Some(&directory.entries),
            _ => None,
        }
    }
}

fn append_frame(frame: io::Result<Frame>, frames: &mut Vec<Frame>, failed: &mut bool, finished: bool) -> bool {
    match frame {
        Ok(frame) => {
            frames.push(frame);
            true
        }
        Err(error) => {
            *failed = finished || error.kind() != ErrorKind::UnexpectedEof;
            false
        }
    }
}

fn read_icon_frame(bytes: &[u8], entry: Entry, max_pixels: u64) -> io::Result<Frame> {
    let payload = bytes.get(entry.offset as usize..).filter(|data| data.len() >= 4)
        .ok_or_else(|| io::Error::from(ErrorKind::UnexpectedEof))?;
    if &payload[..4] == b"\x89PNG" {
        read_png(payload, entry.size, max_pixels)
    } else {
        read_dib(payload, entry.size, max_pixels)
    }
}

fn read_png(data: &[u8], size: Size, max_pixels: u64) -> io::Result<Frame> {
    use png_codec::{BitDepth, ColorType, DecodeOptions, DecodingError, Transformations};

    fn png_error(error: DecodingError) -> io::Error {
        match error {
            DecodingError::IoError(error) => error,
            other => io::Error::new(ErrorKind::InvalidData, other),
        }
    }

    let mut options = DecodeOptions::default();
    options.set_ignore_text_chunk(true);
    let mut decoder = png_codec::Decoder::new_with_options(Cursor::new(data), options);
    let header = decoder.read_header_info().map_err(png_error)?;
    if (header.width, header.height) != (size.width, size.height) || size.pixels() > max_pixels {
        return Err(io::Error::new(ErrorKind::InvalidData, "icon PNG dimensions or pixel limit"));
    }
    let mut transformations = Transformations::EXPAND;
    if matches!(header.color_type, ColorType::Grayscale | ColorType::GrayscaleAlpha) {
        transformations |= Transformations::STRIP_16;
    }
    decoder.set_transformations(transformations);
    let mut reader = decoder.read_info().map_err(png_error)?;
    let bytes = reader.output_buffer_size().ok_or_else(|| io::Error::from(ErrorKind::InvalidData))?;
    let mut samples = vec![0; bytes];
    let info = reader.next_frame(&mut samples).map_err(png_error)?;
    let (left, top) = reader.info().frame_control().map_or((0, 0), |frame| (frame.x_offset, frame.y_offset));
    let wide = info.bit_depth == BitDepth::Sixteen;
    let stride = size.width as usize * 4;
    let mut bgra = vec![0; stride * size.height as usize];
    let sample = |pixel: &[u8], index: usize| {
        pixel[index * if wide { 2 } else { 1 }]
    };
    let pixel_bytes = info.color_type.samples() * if wide { 2 } else { 1 };
    for (y, row) in samples[..info.buffer_size()].chunks_exact(info.line_size).enumerate() {
        let start = (y + top as usize) * stride + left as usize * 4;
        let end = start + info.width as usize * 4;
        for (output, input) in bgra[start..end].as_chunks_mut::<4>().0.iter_mut().zip(row.chunks_exact(pixel_bytes)) {
            let (r, g, b, a) = match info.color_type {
                ColorType::Grayscale => (input[0], input[0], input[0], 255),
                ColorType::GrayscaleAlpha => (input[0], input[0], input[0], input[1]),
                ColorType::Rgb => (sample(input, 0), sample(input, 1), sample(input, 2), 255),
                ColorType::Rgba => (sample(input, 0), sample(input, 1), sample(input, 2), sample(input, 3)),
                ColorType::Indexed => return Err(io::Error::from(ErrorKind::InvalidData)),
            };
            *output = premultiply(r, g, b, a);
        }
    }
    Ok(Frame { size, bgra })
}
