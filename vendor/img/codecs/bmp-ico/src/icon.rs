use std::cmp::Reverse;
use std::io::{self, ErrorKind};

use crate::{Frame, Size, pixel_count, premultiply};

/// An icon directory entry in image selection order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Entry {
    pub size: Size,
    pub hotspot: Option<(u16, u16)>,
    pub offset: u32,
    pub byte_len: u32,
    depth: u16,
}

impl Entry {
    pub fn received(self, len: usize) -> bool {
        self.offset.wrapping_add(self.byte_len) as usize <= len
    }
}

/// The directory of an ICO or CUR file.
#[derive(Debug)]
pub struct Directory {
    pub entries: Vec<Entry>,
}

impl Directory {
    /// Read the image directory, ranked by pixel area and bit depth.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if the directory is incomplete or invalid.
    pub fn read(data: &[u8]) -> io::Result<Self> {
        let header = prefix(data, 6)?;
        let kind = le16(header, 2);
        let count = usize::from(le16(header, 4));
        if !matches!(kind, 1 | 2) || count == 0 {
            return Err(invalid());
        }
        let end = 6 + count * 16;
        let records = prefix(data, end)?;
        let mut entries = Vec::with_capacity(count);
        for record in records[6..].as_chunks::<16>().0 {
            let dimension = |value| if value == 0 { 256 } else { u32::from(value) };
            let size = Size { width: dimension(record[0]), height: dimension(record[1]) };
            let offset = le32(record, 12);
            if (offset as usize) < end {
                return Err(invalid());
            }
            let hotspot = (kind == 2).then(|| (le16(record, 4), le16(record, 6)));
            let colors = dimension(record[2]) - 1;
            let depth = if kind == 1 && le16(record, 6) != 0 {
                le16(record, 6)
            } else {
                (u32::BITS - colors.leading_zeros()) as u16
            };
            entries.push(Entry { size, depth, hotspot, offset, byte_len: le32(record, 8) });
        }
        entries.sort_by_key(|entry| Reverse((entry.size.pixels(), entry.depth)));
        Ok(Self { entries })
    }
}

fn invalid() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, "invalid Windows icon bitmap")
}

fn prefix(data: &[u8], count: usize) -> io::Result<&[u8]> {
    data.get(..count).ok_or_else(|| ErrorKind::UnexpectedEof.into())
}

fn le16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn le32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

struct Dib<'a> {
    size: Size,
    top_down: bool,
    depth: u16,
    compression: u32,
    palette: &'a [u8],
    masks: [u32; 4],
    raster: &'a [u8],
}

impl<'a> Dib<'a> {
    fn read(data: &'a [u8], size: Size) -> io::Result<Self> {
        let header_len = le32(prefix(data, 4)?, 0) as usize;
        if !matches!(header_len, 40 | 52 | 56 | 108 | 124) {
            if matches!(header_len, 12 | 42 | 46)
                || ((16..=64).contains(&header_len) && header_len % 4 == 0)
            {
                prefix(data, header_len)?;
            }
            return Err(invalid());
        }
        let header = prefix(data, header_len)?;
        let width = le32(header, 4) as i32;
        let height = (le32(header, 8) as i32) / 2;
        if width != size.width as i32 || height.unsigned_abs() != size.height {
            return Err(invalid());
        }
        let mut depth = le16(header, 14);
        let compression = le32(header, 16);
        let valid_depth = matches!(depth, 1 | 2 | 4 | 8 | 16 | 24 | 32);
        if !valid_depth || !match compression {
            0 => true,
            1 => depth <= 8,
            2 => depth <= 4,
            3 | 6 => matches!(depth, 16 | 32),
            _ => false,
        } {
            return Err(invalid());
        }
        let mut data = &data[header_len..];
        let mut masks = [0; 4];
        if depth >= 16 {
            masks = if depth == 16 {
                [0x7c00, 0x03e0, 0x001f, 0]
            } else {
                [0xff0000, 0x00ff00, 0x0000ff, 0]
            };
            if header_len >= 56 {
                masks[3] = le32(header, 52);
            } else if depth == 32 && compression == 0 {
                masks[3] = 0xff000000;
            }
            if matches!(compression, 3 | 6) {
                let external_len = if compression == 6 { 16 } else { 12 };
                let fields = if header_len >= 52 {
                    &header[40..]
                } else {
                    let fields = prefix(data, external_len)?;
                    data = &data[external_len..];
                    fields
                };
                for (index, mask) in masks[..3].iter_mut().enumerate() {
                    *mask = le32(fields, index * 4);
                }
                if header_len == 40 && compression == 6 {
                    masks[3] = le32(fields, 12);
                }
            }
            validate_masks(&mut masks, depth)?;
        }
        let palette = if depth < 16 {
            let color_count = le32(header, 32);
            let max_colors = 1 << depth;
            let colors = if color_count == 0 { max_colors } else { color_count.min(max_colors) };
            let palette = prefix(data, colors as usize * 4)?;
            data = &data[palette.len()..];
            if compression == 1 {
                depth = 8;
            } else if compression == 2 {
                depth = 4;
            }
            palette
        } else {
            &[]
        };
        Ok(Self { size, top_down: height < 0, depth, compression, palette, masks, raster: data })
    }

    fn row_offset(&self, file_row: usize) -> usize {
        let height = self.size.height as usize;
        let row = if self.top_down { file_row } else { height - 1 - file_row };
        row * self.size.width as usize * 4
    }

    fn palette_pixel(&self, index: u8) -> [u8; 4] {
        let offset = index as usize * 4;
        match self.palette.get(offset..offset + 3) {
            Some(bgr) => [bgr[0], bgr[1], bgr[2], 255],
            None => [0, 0, 0, 255],
        }
    }

    fn unpack(&self, pixels: &mut [u8]) -> io::Result<(usize, bool)> {
        let width = self.size.width as usize;
        let height = self.size.height as usize;
        let stride = (width * usize::from(self.depth)).div_ceil(32) * 4;
        let raster = prefix(self.raster, stride * height)?;
        let mut saw_alpha = false;
        let mut saw_zero = false;
        for (index, row) in raster.chunks_exact(stride).enumerate() {
            let offset = self.row_offset(index);
            for x in 0..width {
                let pixel = if self.depth < 16 {
                    self.palette_pixel(packed(row, x, self.depth))
                } else {
                    let bytes = usize::from(self.depth) / 8;
                    let mut word = [0; 4];
                    word[..bytes].copy_from_slice(&row[x * bytes..(x + 1) * bytes]);
                    let word = u32::from_le_bytes(word);
                    let [r, g, b, mut a] = self.masks.map(|mask| component(word, mask));
                    if self.masks[3] == 0 {
                        a = 255;
                    }
                    if !saw_alpha && a == 0 {
                        saw_zero = true;
                        a = 255;
                    } else {
                        saw_alpha = true;
                        if saw_zero {
                            pixels.fill(0);
                            saw_zero = false;
                        }
                    }
                    premultiply(r, g, b, a)
                };
                pixels[offset + x * 4..offset + (x + 1) * 4].copy_from_slice(&pixel);
            }
        }
        Ok((raster.len(), saw_alpha))
    }

    fn unpack_rle(&self, pixels: &mut [u8]) -> io::Result<usize> {
        let (width, height) = (self.size.width as usize, self.size.height as usize);
        let (mut x, mut y, mut pos) = (0, 0, 0);
        loop {
            let code = prefix(&self.raster[pos..], 2)?;
            let (count, value) = (usize::from(code[0]), usize::from(code[1]));
            if (count, value) == (0, 1) {
                return Ok(pos);
            }
            if y >= height {
                return Err(invalid());
            }
            pos += 2;
            match (count, value) {
                (0, 0) => {
                    x = 0;
                    y += 1;
                }
                (0, 2) => {
                    let delta = prefix(&self.raster[pos..], 2)?;
                    x += usize::from(delta[0]);
                    y += usize::from(delta[1]);
                    if x > width || y >= height {
                        return Err(invalid());
                    }
                    pos += 2;
                }
                (0, run) => {
                    if x + run > width {
                        return Err(invalid());
                    }
                    let bytes = (run * usize::from(self.depth)).div_ceil(16) * 2;
                    let samples = prefix(&self.raster[pos..], bytes)?;
                    let start = self.row_offset(y);
                    for index in 0..run {
                        let pixel = self.palette_pixel(packed(samples, index, self.depth));
                        pixels[start + x * 4..start + (x + 1) * 4].copy_from_slice(&pixel);
                        x += 1;
                    }
                    pos += bytes;
                }
                (run, _) => {
                    let start = self.row_offset(y);
                    for index in 0..run.min(width - x) {
                        let palette_index = if self.depth == 4 {
                            packed(&[value as u8], index % 2, 4)
                        } else {
                            value as u8
                        };
                        let pixel = self.palette_pixel(palette_index);
                        pixels[start + x * 4..start + (x + 1) * 4].copy_from_slice(&pixel);
                        x += 1;
                    }
                }
            }
        }
    }

    fn apply_and_mask(&self, pixels: &mut [u8], start: usize) -> io::Result<()> {
        let (width, height) = (self.size.width as usize, self.size.height as usize);
        let stride = width.div_ceil(32) * 4;
        let mask = prefix(&self.raster[start..], stride * height)?;
        for (index, row) in mask.chunks_exact(stride).enumerate() {
            let start = self.row_offset(index);
            for x in 0..width {
                if packed(row, x, 1) != 0 {
                    pixels[start + x * 4..start + (x + 1) * 4].fill(0);
                }
            }
        }
        Ok(())
    }
}

fn packed(row: &[u8], x: usize, depth: u16) -> u8 {
    let bit = x * usize::from(depth);
    let shift = 8 - usize::from(depth) - bit % 8;
    (row[bit / 8] >> shift) & ((1u16 << depth) - 1) as u8
}

fn validate_masks(masks: &mut [u32; 4], depth: u16) -> io::Result<()> {
    let mut used = 0;
    for mask in masks {
        *mask &= u32::MAX >> (32 - depth);
        if *mask == 0 {
            continue;
        }
        let ones = *mask >> mask.trailing_zeros();
        if (ones & ones.wrapping_add(1)) != 0 || used & *mask != 0 {
            return Err(invalid());
        }
        used |= *mask;
    }
    Ok(())
}

fn component(pixel: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let bits = mask.count_ones();
    let sample = (pixel & mask) >> mask.trailing_zeros();
    if bits >= 8 {
        (sample >> (bits - 8)) as u8
    } else {
        let max = (1 << bits) - 1;
        ((sample * 255 + max / 2) / max) as u8
    }
}

/// Decode the DIB payload of an icon or cursor. The directory supplies its expected size.
///
/// # Errors
///
/// Returns an I/O error for an incomplete or invalid DIB, a directory size
/// mismatch, or a frame that exceeds the caller's pixel limit.
pub fn read_dib(data: &[u8], size: Size, max_pixels: u64) -> io::Result<Frame> {
    let dib = Dib::read(data, size)?;
    let mut bgra = vec![0; pixel_count(size, max_pixels)? * 4];
    let (used, alpha) = if matches!(dib.compression, 1 | 2) {
        (dib.unpack_rle(&mut bgra)?, false)
    } else {
        dib.unpack(&mut bgra)?
    };
    if dib.depth < 16 || dib.masks[3] == 0 || !alpha {
        dib.apply_and_mask(&mut bgra, used)?;
    }
    Ok(Frame { size, bgra })
}
