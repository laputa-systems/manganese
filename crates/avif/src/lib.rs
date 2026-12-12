#![forbid(unsafe_code)]
//! Planar still-image decode through img's AVIF container reader and retained dav1d.

use std::{fmt, sync::atomic::{AtomicBool, Ordering}};

use img_avif_container::{Container, Grid, ItemId};
pub use img_avif_container::{Aperture, Cicp};
pub use video_av1::Chroma;

const MAX_INPUT_BYTES: usize = 1 << 20;
const MAX_PIXELS: u32 = 1 << 20;
const MAX_TILES: u32 = 256;

#[derive(Debug, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub chroma: Chroma,
    pub cicp: Cicp,
    pub icc: Option<Vec<u8>>,
    pub alpha: Option<Alpha>,
    pub rotation_ccw: Option<u16>,
    pub mirror_axis: Option<u8>,
    pub aperture: Option<Aperture>,
    pub planes: [Vec<u8>; 3],
}

#[derive(Debug, PartialEq, Eq)]
pub struct Alpha {
    pub premultiplied: bool,
    pub samples: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Container(img_avif_container::Error),
    Limit,
    Unsupported,
    Decode,
    Cancelled,
}

impl fmt::Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Container(error) => error.fmt(out),
            Self::Limit => out.write_str("AVIF input, image or grid exceeds the decode limit"),
            Self::Unsupported => out.write_str("unsupported AVIF item layout"),
            Self::Decode => out.write_str("invalid AV1 image item"),
            Self::Cancelled => out.write_str("AVIF decode cancelled"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Container(error) => Some(error),
            _ => None,
        }
    }
}

impl From<img_avif_container::Error> for Error {
    fn from(error: img_avif_container::Error) -> Self {
        match error.kind {
            img_avif_container::ErrorKind::Unsupported => Self::Unsupported,
            img_avif_container::ErrorKind::Limit => Self::Limit,
            img_avif_container::ErrorKind::Invalid => Self::Container(error),
        }
    }
}

struct Planar<'a> {
    width: u32,
    height: u32,
    depth: u32,
    chroma: Chroma,
    cicp: Cicp,
    icc: Option<&'a [u8]>,
    planes: [Vec<u8>; 3],
}

fn check_stop(stop: &AtomicBool) -> Result<(), Error> {
    if stop.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    Ok(())
}

fn dimensions(width: u32, height: u32) -> Result<(), Error> {
    match width.checked_mul(height) {
        Some(1..=MAX_PIXELS) => Ok(()),
        Some(0) => Err(Error::Decode),
        _ => Err(Error::Limit),
    }
}

fn coded<'a>(container: &'a Container<'_>, id: ItemId, stop: &AtomicBool) -> Result<Planar<'a>, Error> {
    check_stop(stop)?;
    let (width, height) = container.extent(id).ok_or(Error::Decode)?;
    dimensions(width, height)?;
    let bytes = container.coded(id)?;
    let frame = video_av1::decode_image(&bytes);
    check_stop(stop)?;
    let frame = frame.ok_or(Error::Decode)?;
    if (width, height) != (frame.width, frame.height) {
        return Err(Error::Decode);
    }
    Ok(Planar {
        width, height, depth: frame.depth, chroma: frame.chroma,
        cicp: container.cicp(id).unwrap_or(Cicp {
            primaries: frame.color.primaries as u16,
            transfer: frame.color.transfer as u16,
            matrix: frame.color.matrix as u16,
            full_range: frame.color.range != 0,
        }),
        icc: container.icc(id),
        planes: frame.planes.map(|plane| plane.packed_rows),
    })
}

fn sampling(chroma: Chroma, plane: usize) -> (u32, u32) {
    match (plane, chroma) {
        (0, _) | (_, Chroma::I444 | Chroma::Monochrome) => (1, 1),
        (_, Chroma::I422) => (2, 1),
        (_, Chroma::I420) => (2, 2),
    }
}

fn copy_tile(output: &mut Planar<'_>, tile: &Planar<'_>, x: u32, y: u32) {
    let sample_bytes = usize::from(output.depth > 8) + 1;
    for (plane, (target, source)) in output.planes.iter_mut().zip(&tile.planes).enumerate() {
        if source.is_empty() {
            break;
        }
        let (horizontal, vertical) = sampling(output.chroma, plane);
        let pitch = output.width.div_ceil(horizontal) as usize * sample_bytes;
        let length = (output.width - x).min(tile.width).div_ceil(horizontal) as usize * sample_bytes;
        let source_pitch = tile.width.div_ceil(horizontal) as usize * sample_bytes;
        let rows = (output.height - y).min(tile.height).div_ceil(vertical) as usize;
        let start = (y / vertical) as usize * pitch + (x / horizontal) as usize * sample_bytes;
        for (dest, source) in target[start..].chunks_mut(pitch).zip(source.chunks_exact(source_pitch)).take(rows) {
            dest[..length].copy_from_slice(&source[..length]);
        }
    }
}

fn grid<'a>(
    container: &'a Container<'_>, grid: Grid, mut ids: impl Iterator<Item = ItemId>, stop: &AtomicBool,
) -> Result<Planar<'a>, Error> {
    dimensions(grid.width, grid.height)?;
    let count = grid.rows * grid.columns;
    if count > MAX_TILES {
        return Err(Error::Limit);
    }
    let first = coded(container, ids.next().ok_or(Error::Decode)?, stop)?;
    let (horizontal, vertical) = sampling(first.chroma, 1);
    if grid.width <= first.width * (grid.columns - 1)
        || grid.width > first.width * grid.columns
        || grid.height <= first.height * (grid.rows - 1)
        || grid.height > first.height * grid.rows
        || first.width % horizontal != 0
        || first.height % vertical != 0
        || (count > 1 && (first.width < 64 || first.height < 64))
    {
        return Err(Error::Decode);
    }
    let sample_bytes = usize::from(first.depth > 8) + 1;
    let mut output = Planar {
        width: grid.width,
        height: grid.height,
        depth: first.depth,
        chroma: first.chroma,
        cicp: first.cicp,
        icc: first.icc,
        planes: std::array::from_fn(|plane| {
            if plane > 0 && first.chroma == Chroma::Monochrome {
                return Vec::new();
            }
            let (horizontal, vertical) = sampling(first.chroma, plane);
            vec![0; (grid.width.div_ceil(horizontal) * grid.height.div_ceil(vertical)) as usize * sample_bytes]
        }),
    };
    copy_tile(&mut output, &first, 0, 0);
    for index in 1..count {
        let tile = coded(container, ids.next().ok_or(Error::Decode)?, stop)?;
        if (tile.width, tile.height, tile.depth, tile.chroma)
            != (first.width, first.height, first.depth, first.chroma)
        {
            return Err(Error::Decode);
        }
        let x = index % grid.columns * first.width;
        let y = index / grid.columns * first.height;
        copy_tile(&mut output, &tile, x, y);
    }
    if ids.next().is_some() {
        return Err(Error::Decode);
    }
    Ok(output)
}

fn item<'a>(container: &'a Container<'_>, id: ItemId, stop: &AtomicBool) -> Result<Planar<'a>, Error> {
    match container.grid(id)? {
        Some(description) => {
            if container.extent(id) != Some((description.width, description.height)) {
                return Err(Error::Decode);
            }
            grid(container, description, container.tiles(id), stop)
        }
        None => coded(container, id, stop),
    }
}

fn alpha(
    container: &Container<'_>, color_id: ItemId, color: &Planar<'_>, stop: &AtomicBool,
) -> Result<Option<Alpha>, Error> {
    let (plane, premultiplied) = if let Some(id) = container.alpha(color_id)? {
        (item(container, id, stop)?, container.premultiplied(id))
    } else if let Some(description) = container.grid(color_id)? {
        let mut tiles = container.tiles(color_id);
        let first = tiles.next().ok_or(Error::Decode)?;
        let Some(first_alpha) = container.alpha(first)? else { return Ok(None) };
        let mut ids = Vec::with_capacity((description.rows * description.columns) as usize);
        ids.push(first_alpha);
        for tile in tiles {
            ids.push(container.alpha(tile)?.ok_or(Error::Decode)?);
        }
        (grid(container, description, ids.into_iter(), stop)?, false)
    } else {
        return Ok(None);
    };
    if (plane.width, plane.height, plane.depth, plane.chroma)
        != (color.width, color.height, color.depth, Chroma::Monochrome)
    {
        return Err(Error::Decode);
    }
    let [samples, _, _] = plane.planes;
    let samples = if plane.cicp.full_range {
        samples
    } else {
        expand_alpha(samples, plane.depth)
    };
    Ok(Some(Alpha { samples, premultiplied }))
}

fn expand_alpha(mut samples: Vec<u8>, depth: u32) -> Vec<u8> {
    let shift = depth - 8;
    let min = 16 << shift;
    let span = 219 << shift;
    let max = (1 << depth) - 1;
    let expand = |value: u32| (value.saturating_sub(min).min(span) * max + span / 2) / span;
    if depth == 8 {
        for value in &mut samples {
            *value = expand(u32::from(*value)) as u8;
        }
    } else {
        for value in samples.as_chunks_mut::<2>().0 {
            *value = (expand(u32::from(u16::from_le_bytes(*value))) as u16).to_le_bytes();
        }
    }
    samples
}

/// Decode one complete AVIF still. Plane rows are packed and high-depth samples
/// are little-endian u16. Display orientation and clean aperture are returned
/// separately from the coded plane coordinates. Alpha samples are full-range.
///
/// # Errors
/// Rejects malformed or unsupported containers, invalid AV1 items, cancellation,
/// inputs over 1 MiB, images over 1 megapixel and grids with over 256 tiles.
pub fn decode(bytes: &[u8], stop: &AtomicBool) -> Result<Image, Error> {
    check_stop(stop)?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(Error::Limit);
    }
    let container = Container::read(bytes, stop);
    check_stop(stop)?;
    let container = container?;
    let primary = container.primary();
    let mut color_id = primary;
    let mut chain = Vec::new();
    while let Some(source) = container.identity_source(color_id)? {
        if source == primary || chain.contains(&source) || chain.len() == 64 {
            return Err(Error::Decode);
        }
        chain.push(source);
        color_id = source;
    }
    let color = item(&container, color_id, stop)?;
    let alpha = alpha(&container, color_id, &color, stop)?;
    Ok(Image {
        width: color.width, height: color.height, depth: color.depth, chroma: color.chroma,
        cicp: container.cicp(primary).unwrap_or(color.cicp),
        icc: container.icc(primary).or(color.icc).map(<[u8]>::to_vec),
        alpha, rotation_ccw: container.rotation_ccw(), mirror_axis: container.mirror_axis(),
        aperture: container.aperture(), planes: color.planes,
    })
}
