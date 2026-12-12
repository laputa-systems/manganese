use crate::{Error, Plane, Size, validate_buffer};

/// Scales a top-down 8-bit plane using libyuv's point sampling and preserves destination padding.
///
/// # Errors
/// Rejects dimensions outside 1 through 32767 or insufficient source or destination storage.
pub fn scale_plane_nearest(
    src: Plane<'_>, source: Size, dst: &mut [u8], dst_stride: usize, destination: Size,
) -> Result<(), Error> {
    source.validate()?;
    destination.validate()?;
    validate_buffer(src.bytes.len(), src.stride, source)?;
    validate_buffer(dst.len(), dst_stride, destination)?;

    let horizontal = Step::new(source.width, destination.width, false);
    let vertical = Step::new(source.height, destination.height, source.width == destination.width);
    let ratio = if destination.width * 4 == source.width * 3
        && destination.height * 4 == source.height * 3
    {
        Some((4, [0, 1, 3]))
    } else if destination.width * 8 == source.width * 3
        && destination.height * 8 == source.height * 3
    {
        Some((8, [0, 3, 6]))
    } else {
        None
    };
    let sample = |step: Step, index: usize| match ratio {
        Some((block, offsets)) => index / 3 * block + offsets[index % 3],
        None => step.at(index),
    };
    for y in 0..destination.height {
        let row = src.row(sample(vertical, y), source.width);
        let start = y * dst_stride;
        for (x, value) in dst[start..start + destination.width].iter_mut().enumerate() {
            *value = row[sample(horizontal, x)];
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Step {
    start: usize,
    stride: usize,
}

impl Step {
    fn new(source: usize, destination: usize, vertical_only: bool) -> Self {
        let stride = (source << 16) / destination;
        let mut start = stride / 2;
        if vertical_only && destination <= source {
            start -= 1 << 15;
        }
        Self { start, stride }
    }

    fn at(self, index: usize) -> usize {
        (self.start + index * self.stride) >> 16
    }
}
