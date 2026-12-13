use compositor::{Content, Frame, Layer, LayerTransform, Rect, RenderPass, Rgba, SoftwareSurface};
use compositor::{Filter, PictureRect};

fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
    Rect { x, y, width, height }
}

fn solid(bounds: Rect, color: Rgba) -> Layer {
    Layer {
        parent: None,
        transform: LayerTransform::default(),
        clip: None,
        scroll: [0; 2],
        opacity: 255,
        content: Content::Solid { bounds, color },
    }
}

fn frame(size: [u32; 2], damage: Rect, layers: Vec<Layer>) -> Frame {
    Frame { damage, passes: vec![RenderPass { size, layers }] }
}

#[test]
fn damage_scissors_redraw_and_failed_submission_preserves_readback() {
    let mut surface = SoftwareSurface::new([3, 1]).unwrap();
    let full = rect(0, 0, 3, 1);
    let red = [255, 0, 0, 255];
    let blue = [0, 0, 255, 255];

    assert!(surface.pixels().is_none());
    surface.submit(&frame([3, 1], rect(1, 0, 1, 1), vec![solid(full, red)])).unwrap();
    assert_eq!(surface.pixels(), Some(red.repeat(3).as_slice()));

    let mut invalid = solid(full, red);
    invalid.parent = Some(1);
    assert!(surface.submit(&frame([3, 1], full, vec![solid(full, blue), invalid])).is_err());
    assert_eq!(surface.pixels(), Some(red.repeat(3).as_slice()));

    surface.submit(&frame([3, 1], rect(1, 0, 1, 1), vec![solid(full, blue)])).unwrap();
    assert_eq!(surface.pixels(), Some([red, blue, red].as_flattened()));
}

#[test]
fn scrolling_moves_descendants_but_keeps_ancestor_clip_stationary() {
    let mut surface = SoftwareSurface::new([5, 1]).unwrap();
    let red = [255, 0, 0, 255];
    let black = [0, 0, 0, 255];
    let mut viewport = solid(rect(0, 0, 0, 0), red);
    viewport.content = Content::Empty;
    viewport.transform.translation = [1, 0];
    viewport.clip = Some(rect(0, 0, 2, 1));
    viewport.scroll = [2, 0];
    let mut child = solid(rect(1, 0, 3, 1), red);
    child.parent = Some(0);

    surface.submit(&frame([5, 1], rect(0, 0, 5, 1), vec![viewport, child])).unwrap();
    assert_eq!(surface.pixels(), Some([black, red, red, black, black].as_flattened()));
}

#[test]
fn raster_tile_edges_do_not_change_paint_order() {
    let mut surface = SoftwareSurface::new([4, 1]).unwrap();
    let bounds = rect(0, 0, 4, 1);
    let mut picture = solid(bounds, [0; 4]);
    picture.content = Content::Picture {
        bounds,
        tile_side: 2,
        paints: vec![
            PictureRect { bounds: rect(0, 0, 3, 1), rgb: [255, 0, 0] },
            PictureRect { bounds: rect(1, 0, 2, 1), rgb: [0, 255, 0] },
        ],
    };
    picture.opacity = 128;
    surface.submit(&frame([4, 1], bounds, vec![picture])).unwrap();
    assert_eq!(surface.pixels(), Some([
        [128, 0, 0, 255], [0, 128, 0, 255], [0, 128, 0, 255], [0, 0, 0, 255],
    ].as_flattened()));
}

#[test]
fn premultiplied_pass_uses_skia_image_alpha_rounding() {
    let mut surface = SoftwareSurface::new([2, 1]).unwrap();
    let bounds = rect(0, 0, 2, 1);
    let child = RenderPass {
        size: [2, 1],
        layers: vec![
            solid(bounds, [207, 145, 29, 128]),
            solid(rect(1, 0, 1, 1), [45, 46, 4, 255]),
        ],
    };
    let mut sample = solid(bounds, [0; 4]);
    sample.content = Content::Pass { index: 0, origin: [0, 0], filter: Filter::None };
    sample.opacity = 46;
    let output = RenderPass { size: [2, 1], layers: vec![solid(bounds, [208, 87, 187, 255]), sample] };
    surface.submit(&Frame { damage: bounds, passes: vec![child, output] }).unwrap();
    assert_eq!(surface.pixels(), Some([[208, 92, 172, 255], [178, 79, 153, 255]].as_flattened()));
}

#[test]
fn page_readback_preserves_viewport_and_composites_over_white() {
    use raster_2d::{Blend, Color, PaintOp};
    let image = raster_2d::replay(640, 480, &[PaintOp::DrawRect {
        rect: raster_2d::Rect { left: 639, top: 479, right: 640, bottom: 480 },
        color: Color::new(1.0, 0.0, 0.0, 0.5).unwrap(),
        blend: Blend::SourceOver,
    }]).unwrap();
    let surface = SoftwareSurface::from_page(&image).unwrap();
    assert_eq!(surface.size(), [640, 480]);
    let pixels = surface.pixels().unwrap();
    assert_eq!(pixels.len(), 640 * 480 * 4);
    assert!(pixels[..pixels.len()-4].iter().all(|&byte| byte == 255));
    assert_eq!(&pixels[pixels.len()-4..], &[255, 127, 127, 255]);
}
