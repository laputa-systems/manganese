#![forbid(unsafe_code)]

use std::io::{self, Read, Write};

use yuv::{Alpha, ChromaFilter, Conversion, Format, Frame, Matrix, PixelOrder, Plane, Rect,
          Rotation, Size};

const MAX_RECORD: usize = 1 << 20;

fn words<const N: usize>(bytes: &[u8]) -> Option<[usize; N]> {
    let mut words = [0; N];
    for (word, pair) in words.iter_mut().zip(bytes.as_chunks::<2>().0) {
        *word = u16::from_be_bytes(*pair).into();
        if *word > 4096 {
            return None;
        }
    }
    Some(words)
}

fn convert(record: &[u8]) -> Option<Vec<u8>> {
    let (&[format, matrix, flags, rotation], body) = record.split_first_chunk::<4>()?;
    let format = *[
        Format::I420, Format::I422, Format::I444, Format::I420A, Format::I422A, Format::I444A,
        Format::Nv12, Format::Nv21, Format::I010, Format::I210, Format::I410, Format::I012,
        Format::P010, Format::P210, Format::P410, Format::I010A, Format::I210A, Format::I410A,
    ].get(usize::from(format))?;
    let matrix = *[
        Matrix::Bt601Limited, Matrix::Bt601Full, Matrix::Bt709Limited,
        Matrix::Bt709Full, Matrix::Bt2020Limited, Matrix::Bt2020Full,
    ].get(usize::from(matrix))?;
    let rotation = *[Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270]
        .get(usize::from(rotation))?;
    if flags > 7 {
        return None;
    }
    let conversion = Conversion {
        matrix,
        order: if flags & 1 == 0 { PixelOrder::Rgba } else { PixelOrder::Bgra },
        alpha: if flags & 2 == 0 { Alpha::Straight } else { Alpha::Premultiplied },
        chroma: if flags & 4 == 0 { ChromaFilter::Nearest } else { ChromaFilter::Bilinear },
        rotation,
    };
    let (header, mut bytes) = body.split_at_checked(22)?;
    let [width, height, x, y, crop_w, crop_h, stride_y, stride_u, stride_v, stride_a, dst_stride] =
        words(header)?;
    let size = Size { width, height };
    let crop = Rect { x, y, size: Size { width: crop_w, height: crop_h } };
    let sizes = format.plane_sizes(size).ok()?;
    let strides = [stride_y, stride_u, stride_v, stride_a];
    let mut planes = [Plane { bytes: &[], stride: 0 }; 4];
    for ((plane, &stride), extent) in planes.iter_mut().zip(&strides).zip(sizes.as_ref()) {
        let (data, rest) = bytes.split_at_checked(stride * extent.height)?;
        *plane = Plane { bytes: data, stride };
        bytes = rest;
    }
    let count = sizes.as_ref().len();
    if !bytes.is_empty() || strides[count..].iter().any(|&stride| stride != 0) {
        return None;
    }
    let frame = Frame::new(format, size, &planes[..count]).ok()?;
    let dst_len = dst_stride * rotation.output_size(crop.size).height;
    if dst_len >= MAX_RECORD {
        return None;
    }
    let mut reply = vec![0xa5; dst_len + 1];
    frame.convert_into(crop, conversion, &mut reply[1..], dst_stride).ok()?;
    reply[0] = 1;
    Some(reply)
}

fn scale(record: &[u8]) -> Option<Vec<u8>> {
    let (header, bytes) = record.split_at_checked(12)?;
    let [width, height, stride, dst_w, dst_h, dst_stride] = words(header)?;
    if stride * height != bytes.len() || dst_stride * dst_h >= MAX_RECORD {
        return None;
    }
    let mut reply = vec![0xa5; dst_stride * dst_h + 1];
    yuv::scale_plane_nearest(
        Plane { bytes, stride }, Size { width, height }, &mut reply[1..], dst_stride,
        Size { width: dst_w, height: dst_h },
    ).ok()?;
    reply[0] = 1;
    Some(reply)
}

fn run(mut input: impl Read, mut output: impl Write) -> io::Result<()> {
    let mut marker = [0; 4];
    input.read_exact(&mut marker)?;
    if &marker != b"MGB1" {
        return Err(io::ErrorKind::InvalidData.into());
    }
    output.write_all(&marker)?;
    output.flush()?;
    while input.read(&mut marker[..1])? != 0 {
        input.read_exact(&mut marker[1..])?;
        let length = u32::from_be_bytes(marker) as usize;
        if length > MAX_RECORD {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes = vec![0; length];
        input.read_exact(&mut bytes)?;
        let reply = match bytes.split_first() {
            Some((0, record)) => convert(record),
            Some((1, record)) => scale(record),
            _ => None,
        };
        let reply = reply.as_deref().unwrap_or(&[0]);
        output.write_all(&(reply.len() as u32).to_be_bytes())?;
        output.write_all(reply)?;
        output.flush()?;
    }
    Ok(())
}

fn main() -> io::Result<()> {
    run(io::stdin().lock(), io::stdout().lock())
}
