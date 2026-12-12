#![forbid(unsafe_code)]

use std::{fmt, sync::atomic::AtomicBool};

#[allow(dead_code)]
mod avif_container;

mod cancellation {
    use std::sync::atomic::{AtomicBool, Ordering};

    pub(super) struct Cancellation<'a>(pub &'a AtomicBool);

    impl Cancellation<'_> {
        pub(super) fn is_cancelled(&self) -> bool {
            self.0.load(Ordering::Relaxed)
        }
    }
}

const IMAGE_MEMORY_BYTES: u64 = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Invalid,
    Limit,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: &'static str,
}

impl Error {
    fn new(kind: ErrorKind, message: &'static str) -> Self {
        Self { kind, message }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(self.message)
    }
}

impl std::error::Error for Error {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cicp {
    pub primaries: u16,
    pub transfer: u16,
    pub matrix: u16,
    pub full_range: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemId(u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Aperture {
    pub width: (u32, u32),
    pub height: (u32, u32),
    pub horizontal_offset: (i32, u32),
    pub vertical_offset: (i32, u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grid {
    pub rows: u32,
    pub columns: u32,
    pub width: u32,
    pub height: u32,
}

pub struct Container<'a>(avif_container::AvifContainer<'a>);

impl<'a> Container<'a> {
    /// Read a complete still image container without decoding its AV1 items.
    pub fn read(bytes: &'a [u8], stop: &AtomicBool) -> Result<Self, Error> {
        let parser = avif_container::read(bytes, &cancellation::Cancellation(stop))?;
        if parser.animation_info().is_some() {
            return Err(Error::new(ErrorKind::Unsupported, "unsupported AVIF image sequence"));
        }
        Ok(Self(parser))
    }

    pub fn primary(&self) -> ItemId {
        ItemId(self.0.primary_id())
    }

    pub fn alpha(&self, color: ItemId) -> Result<Option<ItemId>, Error> {
        self.0.alpha_id(color.0).map(|id| id.map(ItemId))
    }

    pub fn premultiplied(&self, id: ItemId) -> bool {
        self.0.alpha_is_premultiplied(id.0)
    }

    pub fn coded(&self, id: ItemId) -> Result<Vec<u8>, Error> {
        self.0.coded_item(id.0)
    }

    pub fn grid(&self, id: ItemId) -> Result<Option<Grid>, Error> {
        let grid = self.0.grid(id.0)?;
        Ok(grid.map(|grid| Grid {
            rows: grid.rows, columns: grid.columns, width: grid.output_width, height: grid.output_height,
        }))
    }

    pub fn tiles(&self, id: ItemId) -> impl Iterator<Item = ItemId> + '_ {
        self.0.grid_tiles(id.0).map(ItemId)
    }

    pub fn extent(&self, id: ItemId) -> Option<(u32, u32)> {
        self.0.spatial_extent(id.0)
    }

    pub fn identity_source(&self, id: ItemId) -> Result<Option<ItemId>, Error> {
        self.0.identity_source(id.0).map(|id| id.map(ItemId))
    }

    pub fn cicp(&self, id: ItemId) -> Option<Cicp> {
        match self.0.cicp(id.0)? {
            avif_container::ColorInformation::Nclx {
                color_primaries, transfer_characteristics, matrix_coefficients, full_range,
            } => Some(Cicp {
                primaries: color_primaries, transfer: transfer_characteristics,
                matrix: matrix_coefficients, full_range,
            }),
            avif_container::ColorInformation::IccProfile(_) => None,
        }
    }

    pub fn icc(&self, id: ItemId) -> Option<&[u8]> {
        self.0.icc(id.0)
    }

    pub fn rotation_ccw(&self) -> Option<u16> {
        self.0.rotation().map(|value| value.angle)
    }

    pub fn mirror_axis(&self) -> Option<u8> {
        self.0.mirror().map(|value| value.axis)
    }

    pub fn aperture(&self) -> Option<Aperture> {
        let [w, wd, h, hd, x, xd, y, yd] = self.0.clean_aperture_values()?;
        Some(Aperture {
            width: (w, wd), height: (h, hd),
            horizontal_offset: (x as i32, xd), vertical_offset: (y as i32, yd),
        })
    }
}
