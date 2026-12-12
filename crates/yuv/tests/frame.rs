use yuv::{Alpha, ChromaFilter, Conversion, Error, Format, Frame, Matrix, PixelOrder, Plane, Rect,
          Rotation, Size, scale_plane_nearest};

const RGBA: Conversion = Conversion {
    matrix: Matrix::Bt601Full,
    order: PixelOrder::Rgba,
    alpha: Alpha::Straight,
    rotation: Rotation::R0,
    chroma: ChromaFilter::Nearest,
};

#[test]
fn convert_rotates_visible_pixels_and_preserves_padding() -> Result<(), Error> {
    let planes = [
        Plane { bytes: &[5, 15, 25, 0, 35, 45, 55], stride: 4 },
        Plane { bytes: &[128, 128], stride: 2 },
        Plane { bytes: &[128, 128], stride: 2 },
    ];
    let frame = Frame::new(Format::I420, Size { width: 3, height: 2 }, &planes)?;
    let crop = Rect { x: 0, y: 0, size: Size { width: 3, height: 2 } };
    let mut dst = [0xa5; 28];
    let convert = Conversion { rotation: Rotation::R90, ..RGBA };
    frame.convert_into(crop, convert, &mut dst, 10)?;
    assert_eq!(dst, [
        35, 35, 35, 255, 5, 5, 5, 255, 0xa5, 0xa5,
        45, 45, 45, 255, 15, 15, 15, 255, 0xa5, 0xa5,
        55, 55, 55, 255, 25, 25, 25, 255,
    ]);
    let owned = frame.convert(crop, convert)?;
    assert_eq!(owned, [&dst[..8], &dst[10..18], &dst[20..]].concat());
    Ok(())
}

#[test]
fn invalid_conversion_leaves_destination_intact() -> Result<(), Error> {
    let size = Size { width: 2, height: 2 };
    let planes = [
        Plane { bytes: &[16; 4], stride: 2 },
        Plane { bytes: &[128, 128], stride: 2 },
    ];
    let frame = Frame::new(Format::Nv12, size, &planes)?;
    let mut dst = [0xa5; 16];
    let full = Rect { x: 0, y: 0, size };
    let misaligned = Rect { x: 1, y: 0, size: Size { width: 1, height: 2 } };
    let filtered = Conversion { chroma: ChromaFilter::Bilinear, ..RGBA };
    assert_eq!(frame.convert_into(misaligned, RGBA, &mut dst, 8), Err(Error::Crop));
    assert_eq!(frame.convert_into(full, filtered, &mut dst, 8), Err(Error::ChromaFilter));
    assert_eq!(frame.convert_into(full, RGBA, &mut dst, usize::MAX), Err(Error::Buffer));
    assert_eq!(dst, [0xa5; 16]);
    Ok(())
}

#[test]
fn nearest_uses_libyuv_three_quarter_phase() -> Result<(), Error> {
    let source = Size { width: 4, height: 4 };
    let destination = Size { width: 3, height: 3 };
    let pixels = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
    let mut output = [0xa5; 11];
    scale_plane_nearest(Plane { bytes: &pixels, stride: 4 }, source, &mut output, 4, destination)?;
    assert_eq!(output, [0, 1, 3, 0xa5, 4, 5, 7, 0xa5, 12, 13, 15]);
    Ok(())
}
