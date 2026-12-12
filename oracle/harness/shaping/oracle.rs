#[path = "../../../crates/shaping/src/wire.rs"]
mod wire;

use std::io;

use harfrust::{FontRef, GlyphId, ShapeOptions, ShaperData, ShaperInstance, UnicodeBuffer};
use read_fonts::TableProvider;
use skrifa::bitmap::BitmapStrikes;
use skrifa::instance::Size;
use skrifa::metrics::GlyphMetrics;

fn shape(request: wire::Request<'_>) -> Vec<u8> {
    let Ok(font) = FontRef::from_index(request.font, request.index) else {
        return vec![2];
    };
    let Ok(head) = font.head() else {
        return vec![2];
    };
    let upem = head.units_per_em();
    if !(16..=16384).contains(&upem) || font.cmap().is_err() || font.hmtx().is_err() || font.maxp().is_err() {
        return vec![2];
    }
    if !request.variations.iter().all(|variation| variation.value.is_finite()) {
        return vec![1];
    }
    let instance = ShaperInstance::from_variations(&font, request.variations);
    let data = ShaperData::new(&font);
    let shaper = data.shaper(&font).instance(Some(&instance)).build();

    let mut buffer = UnicodeBuffer::new();
    for (offset, character) in request.text.char_indices() {
        buffer.add(character, offset as u32);
    }
    buffer.set_direction(request.direction);
    if let Some(script) = request.script {
        buffer.set_script(script);
    }
    if let Some(language) = request.language {
        buffer.set_language(language);
    }
    buffer.guess_segment_properties();
    let glyphs = shaper.shape(buffer, ShapeOptions::new().features(&request.features));
    let metrics = GlyphMetrics::new(&font, Size::unscaled(), instance.coords());
    let strike = BitmapStrikes::new(&font).iter().next();
    wire::reply(upem, glyphs.glyph_infos().iter().zip(glyphs.glyph_positions()).map(|(info, pos)| {
        let id = GlyphId::new(info.glyph_id);
        let bitmap_advance = strike.as_ref().filter(|strike| strike.ppem() > 0.0).and_then(|strike| {
            Some(strike.get(id)?.advance? / strike.ppem())
        });
        [
            info.glyph_id,
            info.cluster,
            pos.x_advance as u32,
            pos.y_advance as u32,
            pos.x_offset as u32,
            pos.y_offset as u32,
            u32::from(info.unsafe_to_break()),
            wire::metric_bits(metrics.advance_width(id)),
            wire::metric_bits(metrics.left_side_bearing(id)),
            wire::metric_bits(bitmap_advance),
        ]
    }))
}

fn main() -> io::Result<()> {
    wire::serve(io::stdin().lock(), io::stdout().lock(), shape)
}
