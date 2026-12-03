use raster_2d::{Blend, Color, PaintOp, Rect, replay};
use serde_json::Value;

fn rectangle(value: &Value) -> Rect {
    let edge = |name: &str| i32::try_from(value[name].as_i64().expect("integer rectangle edge")).unwrap();
    Rect { left: edge("left"), top: edge("top"), right: edge("right"), bottom: edge("bottom") }
}

fn color(value: &Value, half_alpha: bool) -> Color {
    let hex = value.as_str().expect("Skia color").strip_prefix('#').expect("color prefix");
    assert_eq!(hex.len(), 8);
    let byte = |start| u8::from_str_radix(&hex[start..start + 2], 16).unwrap();
    // The diagnostic log rounds alpha to a byte; the matching HTML supplies the original value.
    let alpha = match byte(0) { 128 if half_alpha => 0.5, other => f32::from(other) / 255.0 };
    Color::new(f32::from(byte(2)) / 255.0, f32::from(byte(4)) / 255.0, f32::from(byte(6)) / 255.0, alpha).unwrap()
}

fn snapshot(json: &str, png: &[u8], half_alpha: bool) -> (Vec<PaintOp>, Vec<u8>) {
    let snapshot: Value = serde_json::from_str(json).unwrap();
    assert_eq!((snapshot["width"].as_u64(), snapshot["height"].as_u64()), (Some(16), Some(16)));
    let mut ops = Vec::new();
    for command in snapshot["commands"].as_array().unwrap() {
        let params = &command["params"];
        match command["method"].as_str().unwrap() {
            "drawPaint" => {
                assert_eq!(color(&params["paint"]["color"], half_alpha), Color::new(0.0, 0.0, 0.0, 0.0).unwrap());
                assert_eq!(params["paint"]["blendMode"], "Src");
            }
            "save" => ops.push(PaintOp::Save),
            "restore" => ops.push(PaintOp::Restore),
            "clipRect" => {
                assert_eq!(params["SkRegion::Op"], "kIntersect_Op");
                ops.push(PaintOp::ClipRect(rectangle(&params["rect"])));
            }
            "drawRect" => {
                let paint = &params["paint"];
                assert_eq!(paint["styleName"], "Fill");
                assert_eq!(paint["flags"], "AntiAlias");
                let blend = match paint["blendMode"].as_str() {
                    None => Blend::SourceOver,
                    Some("Src") => Blend::Source,
                    other => panic!("unsupported reference blend {other:?}"),
                };
                ops.push(PaintOp::DrawRect { rect: rectangle(&params["rect"]), color: color(&paint["color"], half_alpha), blend });
            }
            other => panic!("unsupported reference operation {other}"),
        }
    }
    let mut reader = png::Decoder::new(std::io::Cursor::new(png)).read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    assert_eq!((info.width, info.height, info.color_type, info.bit_depth), (16, 16, png::ColorType::Rgba, png::BitDepth::Eight));
    pixels.truncate(info.buffer_size());
    (ops, pixels)
}

#[test]
fn clipped_overlapping_page_fills_match_hydrogen_snapshot() {
    let (ops, expected) = snapshot(include_str!("../../../oracle/harness/raster-2d/fixtures/clip.json"),
        include_bytes!("../../../oracle/harness/raster-2d/fixtures/clip.png"), true);
    assert_eq!(expected, include_bytes!("../../../oracle/harness/raster-2d/fixtures/clip.rgba"));
    let actual = replay(16, 16, &ops).unwrap();
    for (index, (actual, expected)) in actual.pixels().as_chunks::<4>().0.iter().zip(expected.as_chunks::<4>().0).enumerate() {
        assert_eq!(actual, expected, "pixel ({}, {})", index % 16, index / 16);
    }

    let mut missing_clip = ops.clone();
    missing_clip.retain(|op| !matches!(op, PaintOp::ClipRect(_)));
    assert_ne!(replay(16, 16, &missing_clip).unwrap().pixels(), expected);

    let mut reversed = ops;
    let fills: Vec<_> = reversed.iter().enumerate().filter_map(|(index, op)| match op {
        PaintOp::DrawRect { color, .. } if *color == Color::new(1.0, 0.0, 0.0, 0.5).unwrap()
            || *color == Color::new(0.0, 0.0, 1.0, 0.5).unwrap() => Some(index),
        _ => None,
    }).collect();
    assert_eq!(fills.len(), 2);
    reversed.swap(fills[0], fills[1]);
    assert_ne!(replay(16, 16, &reversed).unwrap().pixels(), expected);
}

#[test]
fn integer_rectangle_color_matrix_matches_hydrogen_snapshot() {
    let (ops, expected) = snapshot(include_str!("../../../oracle/harness/raster-2d/fixtures/matrix.json"),
        include_bytes!("../../../oracle/harness/raster-2d/fixtures/matrix.png"), false);
    let actual = replay(16, 16, &ops).unwrap();
    for (index, (actual, expected)) in actual.pixels().as_chunks::<4>().0.iter().zip(expected.as_chunks::<4>().0).enumerate() {
        assert_eq!(actual, expected, "pixel ({}, {})", index % 16, index / 16);
    }
}

#[test]
fn cc_serialized_page_operations_match_source_and_frozen_pixels() {
    let stream = include_bytes!("../../../oracle/harness/raster-2d/fixtures/clip.ccpaint");
    let (_, expected) = snapshot(include_str!("../../../oracle/harness/raster-2d/fixtures/clip.json"),
        include_bytes!("../../../oracle/harness/raster-2d/fixtures/clip.png"), true);
    let image = raster_2d::replay_serialized(16, 16, stream).unwrap();
    assert_eq!(image.pixels(), expected);
    assert_eq!(image.pixels(), include_bytes!("../../../oracle/harness/raster-2d/fixtures/clip.rgba"));

    let mut hard_clip = stream.to_vec();
    hard_clip[0xd0 + 24] = 0;
    assert_eq!(raster_2d::replay_serialized(16, 16, &hard_clip).unwrap().pixels(), expected);
    let mut missing_clip = stream.to_vec();
    missing_clip.drain(0xd0..0xf0);
    assert_ne!(raster_2d::replay_serialized(16, 16, &missing_clip).unwrap().pixels(), expected);
    let mut reversed = stream.to_vec();
    let first = reversed[0xf0..0x140].to_vec();
    let second = reversed[0x140..0x190].to_vec();
    reversed[0xf0..0x140].copy_from_slice(&second);
    reversed[0x140..0x190].copy_from_slice(&first);
    assert_ne!(raster_2d::replay_serialized(16, 16, &reversed).unwrap().pixels(), expected);
}

#[test]
fn transparent_destination_matches_premultiplied_source_pixels() {
    let stream = include_bytes!("../../../oracle/harness/raster-2d/fixtures/transparent.ccpaint");
    let expected = include_bytes!("../../../oracle/harness/raster-2d/fixtures/transparent.rgba");
    let image = raster_2d::replay_serialized(16, 16, stream).unwrap();
    assert_eq!(image.pixels(), expected);
    let pixel = |x: usize, y: usize| &expected[(y * 16 + x) * 4..][..4];
    assert_eq!(pixel(0, 0), [0, 0, 0, 0]);
    assert_eq!(pixel(2, 3), [128, 0, 0, 128]);
    assert_eq!(pixel(5, 6), [64, 0, 128, 192]);
}

#[test]
fn renderer_display_list_wire_matches_composited_page_screenshot() {
    let wire = include_bytes!("../../../oracle/harness/raster-2d/fixtures/renderer.ccpaint");
    let screenshot = include_bytes!("../../../oracle/harness/raster-2d/fixtures/renderer.png");
    let mut reader = png::Decoder::new(std::io::Cursor::new(screenshot)).read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    assert_eq!((info.width, info.height, info.color_type, info.bit_depth), (16, 16, png::ColorType::Rgb, png::BitDepth::Eight));
    pixels.truncate(info.buffer_size());
    let actual = raster_2d::replay_serialized(16, 16, wire).unwrap();
    for (index, (actual, expected)) in actual.pixels().as_chunks::<4>().0.iter().zip(pixels.as_chunks::<3>().0).enumerate() {
        assert_eq!(actual, &[expected[0], expected[1], expected[2], 255], "pixel ({}, {})", index % 16, index / 16);
    }
    let mut missing_clip = wire.to_vec();
    missing_clip.drain(0xf0..0x110);
    assert_ne!(raster_2d::replay_serialized(16, 16, &missing_clip).unwrap().pixels(), actual.pixels());
    let mut invalid_noop = wire.to_vec();
    invalid_noop[0x201] = 32;
    invalid_noop.extend_from_slice(&[0; 16]);
    assert!(matches!(raster_2d::replay_serialized(16, 16, &invalid_noop),
        Err(raster_2d::ReplayError::Unsupported { offset: 0x200, op: 26 })));
    let mut dither = wire.to_vec();
    dither[0x10 + 28] |= 2;
    assert!(matches!(raster_2d::replay_serialized(16, 16, &dither),
        Err(raster_2d::ReplayError::Unsupported { offset: 0x10, op: 18 })));
}

#[test]
fn cc_serialized_stream_rejects_corruption_and_unsupported_paints() {
    use raster_2d::{ReplayError, replay_serialized};
    let stream = include_bytes!("../../../oracle/harness/raster-2d/fixtures/clip.ccpaint");
    assert!(matches!(replay_serialized(16, 16, &stream[..stream.len() - 1]), Err(ReplayError::Malformed { .. })));
    let mut unknown = stream.to_vec();
    unknown[0] = 0xff;
    assert!(matches!(replay_serialized(16, 16, &unknown), Err(ReplayError::Unsupported { offset: 0, op: 0xff })));
    let mut nonzero_clear = stream.to_vec();
    nonzero_clear[4..8].copy_from_slice(&1.0_f32.to_le_bytes());
    assert!(matches!(replay_serialized(16, 16, &nonzero_clear), Err(ReplayError::Unsupported { offset: 0, op: 8 })));
    let mut shader = stream.to_vec();
    shader[0x20 + 52] = 1;
    assert!(matches!(replay_serialized(16, 16, &shader), Err(ReplayError::Unsupported { offset: 0x20, op: 18 })));
    let mut difference = stream.to_vec();
    difference[0xd0 + 20] = 0;
    assert!(matches!(replay_serialized(16, 16, &difference), Err(ReplayError::Unsupported { offset: 0xd0, op: 2 })));
    let mut fractional = stream.to_vec();
    fractional[0xf0 + 56..0xf0 + 60].copy_from_slice(&0.5_f32.to_le_bytes());
    assert!(matches!(replay_serialized(16, 16, &fractional), Err(ReplayError::Unsupported { offset: 0xf0, op: 18 })));
}

#[test]
fn renderer_display_items_correspond_to_the_replayed_page_operations() {
    let trace: Value = serde_json::from_str(include_str!("../../../oracle/harness/raster-2d/fixtures/renderer-display-items.json")).unwrap();
    assert_eq!(trace["layer_rect"], serde_json::json!([0, 0, 16, 16]));
    let mut commands = Vec::new();
    let items = trace["items"].as_array().unwrap();
    let names: Vec<_> = items.iter().map(|item| item["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["DrawRecordOp", "DrawRecordOp", "SaveOp", "ClipRectOp", "DrawRecordOp", "DrawRecordOp", "RestoreOp", "NoopOp"]);
    for item in items {
        match item["name"].as_str().unwrap() {
            "DrawRecordOp" => {
                let nested = item["commands"].as_array().unwrap();
                assert_eq!(nested.len(), 1);
                assert_eq!(nested[0]["method"], "drawRect");
                commands.push(nested[0].clone());
            }
            "SaveOp" => commands.push(serde_json::json!({"method":"save"})),
            "RestoreOp" => commands.push(serde_json::json!({"method":"restore"})),
            "ClipRectOp" => {
                let nested = item["commands"].as_array().unwrap();
                assert_eq!(nested.len(), 3);
                assert_eq!((nested[0]["method"].as_str(), nested[1]["method"].as_str(), nested[2]["method"].as_str()),
                    (Some("save"), Some("clipRect"), Some("restore")));
                commands.push(nested[1].clone());
            }
            "NoopOp" => {}
            name => panic!("unexpected renderer operation {name}"),
        }
    }
    let image = include_bytes!("../../../oracle/harness/raster-2d/fixtures/clip.png");
    let trace_json = serde_json::json!({"width":16,"height":16,"commands":commands}).to_string();
    let (renderer_ops, expected) = snapshot(&trace_json, image, true);
    let (picture_ops, _) = snapshot(include_str!("../../../oracle/harness/raster-2d/fixtures/clip.json"), image, true);
    assert_eq!(renderer_ops, picture_ops);
    assert_eq!(replay(16, 16, &renderer_ops).unwrap().pixels(), expected);
}
