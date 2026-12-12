use raster_2d::InvalidFrame;

#[test]
fn translated_fill_respects_device_clip_and_opacity() {
    let frame = "quad 3 1 0 0 2 1 2 0 3 1 1 0 1 0 1 0 0 0 1 0.5 3\nsolid 1 0 0 1\nend\n";
    let image = raster_2d::replay_frame(frame).unwrap();
    assert_eq!(image.pixels(), &[0, 0, 0, 0, 0, 0, 0, 0, 128, 0, 0, 128]);
    for bad in [
        frame.replace("0.5", "NaN"),
        frame.replace("1 0 1 0 1 0", "2 0 1 0 1 0"),
        frame.replace("1 0 1 0 1 0", "1 0 2147483647 0 1 0"),
    ] {
        assert_eq!(raster_2d::replay_frame(&bad), Err(InvalidFrame { line: 1 }));
    }
    for bad in ["tile 0 0 2 1 ffffffff", "tile 0 0 1 1 ffffffff", "solid 0 0 0 1 extra", "end"] {
        let input = frame.replace("solid 1 0 0 1", bad);
        assert_eq!(raster_2d::replay_frame(&input), Err(InvalidFrame { line: 2 }));
    }
    assert_eq!(raster_2d::replay_frame(frame.trim_end_matches("end\n")), Err(InvalidFrame { line: 3 }));
    assert_eq!(raster_2d::replay_frame(&frame.repeat(2)), Err(InvalidFrame { line: 3 }));
}

fn verify(frame: &str, screenshot: &[u8]) {
    let image = raster_2d::replay_frame(frame).unwrap();
    assert_eq!((image.width(), image.height()), (64, 64));
    let mut reader = png::Decoder::new(std::io::Cursor::new(screenshot)).read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    assert_eq!((info.width, info.height, info.color_type, info.bit_depth),
        (16, 16, png::ColorType::Rgb, png::BitDepth::Eight));
    for (index, pixel) in pixels[..info.buffer_size()].chunks_exact(3).enumerate() {
        let (x, y) = (index % 16, index / 16);
        let offset = (y * image.width() as usize + x) * 4;
        assert_eq!(&image.pixels()[offset..offset + 4], &[pixel[0], pixel[1], pixel[2], 255],
            "pixel ({x}, {y})");
    }
}

macro_rules! page {
    ($name:literal) => {
        verify(
            include_str!(concat!("../../../oracle/harness/raster-2d/compositor/fixtures/", $name, ".frame")),
            include_bytes!(concat!("../../../oracle/harness/raster-2d/compositor/fixtures/", $name, ".png")),
        )
    };
}

#[test]
fn overlap_matches_hydrogen() { page!("clip"); }

#[test]
fn a_changed_paint_cannot_pass_by_copying_the_recorded_tile() {
    let frame = include_str!("../../../oracle/harness/raster-2d/compositor/fixtures/clip.frame");
    let changed = frame.replace("rect 0 3 8 10", "rect 0 3 7 10");
    assert_eq!(raster_2d::replay_frame(&changed), Err(InvalidFrame { line: 4 }));
    let incomplete = frame.replace("finish\n", "");
    assert_eq!(raster_2d::replay_frame(&incomplete), Err(InvalidFrame { line: 4 }));
}

#[test]
fn color_matrix_matches_hydrogen() { page!("matrix"); }

#[test]
fn translated_layers_match_hydrogen() { page!("layers"); }

#[test]
fn clipped_layers_match_hydrogen() { page!("window"); }

#[test]
fn changing_the_foreground_quad_changes_the_overlap_only_inside_the_clip() {
    let frame = include_str!("../../../oracle/harness/raster-2d/compositor/fixtures/window.frame");
    let original = raster_2d::replay_frame(frame).unwrap();
    let changed = raster_2d::replay_frame(&frame.replace("solid 1 0 0 1", "solid 0 0 1 1")).unwrap();
    let differences = original.pixels().chunks_exact(4).zip(changed.pixels().chunks_exact(4))
        .enumerate().filter(|(_, (a, b))| a != b).map(|(i, _)| (i % 64, i / 64)).collect::<Vec<_>>();
    assert_eq!(differences, (7..12).flat_map(|y| (6..13).map(move |x| (x, y))).collect::<Vec<_>>());
}
