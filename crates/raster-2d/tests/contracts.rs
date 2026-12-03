use raster_2d::{Blend, Color, PaintOp, Rect, replay};

#[test]
fn clip_save_restore_empty_and_source_replacement() {
    let opaque = Color::new(1.0, 0.0, 0.0, 1.0).unwrap();
    let clear = Color::new(0.0, 0.0, 0.0, 0.0).unwrap();
    let all = Rect { left: -10, top: -10, right: 10, bottom: 10 };
    let rect = Rect { left: 1, top: 0, right: 2, bottom: 1 };
    let empty = Rect { left: 2, top: 0, right: 1, bottom: 1 };
    let ops = [PaintOp::DrawRect { rect: all, color: opaque, blend: Blend::SourceOver },
        PaintOp::Save, PaintOp::ClipRect(empty), PaintOp::DrawRect { rect: all, color: clear, blend: Blend::Source },
        PaintOp::Restore, PaintOp::DrawRect { rect, color: clear, blend: Blend::Source }, PaintOp::Restore];
    let image = replay(2, 1, &ops).unwrap();
    assert_eq!((image.width(), image.height(), image.pixels()), (2, 1, [255, 0, 0, 255, 0, 0, 0, 0].as_slice()));
}

#[test]
fn invalid_colors_and_unbounded_surfaces_are_rejected() {
    assert!(Color::new(f32::NAN, 0.0, 0.0, 1.0).is_none());
    assert!(Color::new(0.0, 0.0, 0.0, 1.01).is_none());
    assert!(replay(0, 1, &[]).is_err());
    assert!(replay(4097, 1, &[]).is_err());
}
