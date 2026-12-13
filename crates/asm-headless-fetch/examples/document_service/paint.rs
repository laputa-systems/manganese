use std::ffi::c_void;
use std::io::{self, Cursor};
use base64::Engine;
use glyph_masks::{MaskFormat, QuarterPixel, SubpixelOffset};
use glyph_outlines::{Face, GlyphId, Hinting};
use raster_2d::{Blend, Color, PaintOp, Rect};
use serde_json_lenient::{Value, json};

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct Paint {
    kind: u32,
    color: u32,
    x: f32,
    y: f32,
    right: f32,
    bottom: f32,
}

unsafe extern "C" {
    fn manganese_blink_paint(frame: *mut c_void, state: *mut c_void,
        emit: unsafe extern "C" fn(*mut c_void, Paint, *const u8, usize) -> bool) -> bool;
}

const WIDTH: u32 = 640;
const HEIGHT: u32 = 480;

#[derive(Default)]
struct Page {
    ops: Vec<PaintOp>,
    stack: Vec<([i32; 2], Option<(usize, f32)>)>,
    offset: [i32; 2],
    font: Option<(Paint, Vec<u8>)>,
    count: usize,
}

fn integer(n: f32) -> Option<i32> {
    (n.fract() == 0.0 && n.abs() <= 1_000_000.0).then_some(n as i32)
}

fn color(argb: u32, coverage: u8) -> Option<Color> {
    let [a, r, g, b] = argb.to_be_bytes().map(|c| f32::from(c) / 255.0);
    Color::new(r, g, b, a * (f32::from(coverage) / 255.0))
}

fn black_text_coverage(value: u8) -> u8 {
    // Chromium 156 uses Skia's quantized contrast and gamma for black A8 masks.
    let coverage = f64::from(value) / 255.0;
    let contrast = coverage + (1.0 - coverage) * (51.0 / 255.0) * coverage;
    (255.0 * (1.0 - (1.0 - contrast).powf(64.0 / 76.0))).round() as u8
}

impl Page {
    fn push(&mut self, op: PaintOp) -> Option<()> {
        self.count += 1;
        if self.count > 1_000_000 { return None; }
        self.ops.push(op);
        Some(())
    }

    fn draw(&mut self, rect: Rect, color: Color) -> Option<()> {
        self.push(PaintOp::DrawRect { rect, color, blend: Blend::SourceOver })
    }

    fn emit(&mut self, op: Paint, bytes: &[u8]) -> Option<()> {
        let [x, y] = self.offset;
        let bounds = || Some(Rect {
            left: x + integer(op.x)?, top: y + integer(op.y)?,
            right: x + integer(op.right)?, bottom: y + integer(op.bottom)?,
        });
        match op.kind {
            1 | 2 => {
                if self.stack.len() >= 128 { return None; }
                self.push(PaintOp::Save)?;
                self.stack.push((self.offset, (op.kind == 2).then_some((self.ops.len(), op.x))));
            }
            3 => {
                let (offset, group) = self.stack.pop()?;
                self.offset = offset;
                if let Some((start, opacity)) = group {
                    let layer = raster_2d::replay(WIDTH, HEIGHT, &self.ops[start..]).ok()?;
                    self.ops.truncate(start);
                    for (row, pixels) in layer.pixels().chunks_exact(WIDTH as usize * 4).enumerate() {
                        let mut left = 0;
                        for run in pixels.as_chunks::<4>().0.chunk_by(|a, b| a == b) {
                            let right = left + run.len() as i32;
                            let [r, g, b, a] = run[0].map(f32::from);
                            if a != 0.0 {
                                let top = row as i32;
                                self.draw(Rect { left, top, right, bottom: top + 1 },
                                    Color::new(r/a, g/a, b/a, a/255.0 * opacity)?)?;
                            }
                            left = right;
                        }
                    }
                }
                self.push(PaintOp::Restore)?;
            }
            4 => {
                self.offset = [integer(x as f32 + op.x)?, integer(y as f32 + op.y)?];
            }
            5 => self.push(PaintOp::ClipRect(bounds()?))?,
            6 => self.draw(bounds()?, color(op.color, 255)?)?,
            7 => self.font = Some((op, bytes.to_vec())),
            8 => self.glyph(op)?,
            9 => self.image(bounds()?, bytes)?,
            10 => self.push(PaintOp::DrawRect { rect: bounds()?, color: color(0, 0)?, blend: Blend::Source })?,
            _ => return None,
        }
        Some(())
    }

    fn glyph(&mut self, op: Paint) -> Option<()> {
        let (font, data) = self.font.as_ref()?;
        let face = Face::try_new(data, 0).ok()?;
        let hinting = match integer(font.y)? {
            0 => Hinting::None,
            1 => Hinting::Light,
            2 => Hinting::Normal,
            _ => return None,
        };
        let scaler = face.scale(font.x, &[], hinting).ok()?;
        let format = match integer(font.right)? {
            0 => MaskFormat::Monochrome,
            1 => MaskFormat::Grayscale,
            _ => return None,
        };
        let x = if font.bottom == 1.0 { (op.x * 4.0).round() as i32 } else { (op.x.round() as i32).checked_mul(4)? };
        let quarter = [QuarterPixel::Zero, QuarterPixel::OneQuarter, QuarterPixel::Half, QuarterPixel::ThreeQuarters];
        let offset = SubpixelOffset { x: quarter[x.rem_euclid(4) as usize], ..Default::default() };
        let mask = glyph_masks::rasterize(&scaler, GlyphId::new(op.color), format, offset).ok()?;
        let bounds = mask.bounds();
        if mask.row_bytes() == 0 { return Some(()); }
        let x = x.div_euclid(4) + self.offset[0] + i32::from(bounds.left);
        let y = integer(op.y.round())? + self.offset[1] + i32::from(bounds.top);
        let ink = font.color;
        if ink != 0xff00_0000 { return None; }
        for (row, pixels) in mask.pixels().chunks_exact(mask.row_bytes()).enumerate() {
            for column in 0..usize::from(bounds.width) {
                let coverage = match format {
                    MaskFormat::Grayscale => black_text_coverage(pixels[column]),
                    MaskFormat::Monochrome => if pixels[column / 8] & (128 >> (column % 8)) == 0 { 0 } else { 255 },
                };
                if coverage != 0 {
                    let left = x + column as i32;
                    let top = y + row as i32;
                    self.draw(Rect { left, top, right: left + 1, bottom: top + 1 }, color(ink, coverage)?)?;
                }
            }
        }
        Some(())
    }

    fn image(&mut self, rect: Rect, data: &[u8]) -> Option<()> {
        use img_png::{BitDepth, ColorType, chromium::Reader};
        let mut reader = Reader::new(Cursor::new(data)).ok()?;
        let info = reader.info();
        if info.interlaced || info.animation_control.is_some() || info.width > WIDTH || info.height > HEIGHT ||
            info.width as i32 != rect.right - rect.left || info.height as i32 != rect.bottom - rect.top { return None; }
        let channels = match reader.output_color_type() {
            (ColorType::Rgb, BitDepth::Eight) => 3,
            (ColorType::Rgba, BitDepth::Eight) => 4,
            _ => return None,
        };
        for top in rect.top..rect.bottom {
            let row = reader.next_interlaced_row().ok()??;
            for (column, pixel) in row.chunks_exact(channels).enumerate() {
                let left = rect.left + column as i32;
                let argb = u32::from_be_bytes([pixel.get(3).copied().unwrap_or(255), pixel[0], pixel[1], pixel[2]]);
                self.draw(Rect { left, top, right: left + 1, bottom: top + 1 }, color(argb, 255)?)?;
            }
        }
        Some(())
    }

    fn png(&self) -> Option<Vec<u8>> {
        if !self.stack.is_empty() { return None; }
        let image = raster_2d::replay(WIDTH, HEIGHT, &self.ops).ok()?;
        let surface = compositor::SoftwareSurface::from_page(&image).ok()?;
        img_png::encode(WIDTH, HEIGHT, img_png::ColorType::Rgba, img_png::BitDepth::Eight,
            surface.pixels()?, img_png::Compression::Low).ok()
    }
}

unsafe extern "C" fn emit(state: *mut c_void, op: Paint, data: *const u8, length: usize) -> bool {
    // SAFETY: the writer borrows the page exclusively until emit returns.
    let page = unsafe { &mut *state.cast::<Page>() };
    // SAFETY: each nonempty font or image payload stays readable throughout emit.
    let bytes = if length == 0 { &[] } else { unsafe { std::slice::from_raw_parts(data, length) } };
    if page.emit(op, bytes).is_none() {
        eprintln!("unsupported paint {op:?}");
        return false;
    }
    true
}

/// # Safety
/// The caller must own Blink's live frame on its renderer thread throughout capture.
pub(super) unsafe fn capture(frame: *mut c_void, id: i32, message: &[u8]) -> io::Result<Vec<u8>> {
    let request: Value = serde_json_lenient::from_slice(message).map_err(io::Error::other)?;
    let mut page = Page::default();
    let result = if request.get("params").is_some_and(|params| params != &json!({}) && params != &json!({"format":"png"})) {
        json!({"id":id,"error":{"code":-32602,"message":"Only full viewport PNG is supported"}})
    } else {
        // SAFETY: drive owns the frame and the writer neither retains nor shares the page pointer.
        let ok = unsafe { manganese_blink_paint(frame, (&raw mut page).cast(), emit) };
        if let Some(png) = ok.then(|| page.png()).flatten() {
            json!({"id":id,"result":{"data":base64::engine::general_purpose::STANDARD.encode(png)}})
        } else {
            json!({"id":id,"error":{"code":-32000,"message":"Unsupported page paint"}})
        }
    };
    serde_json_lenient::to_vec(&result).map_err(io::Error::other)
}
