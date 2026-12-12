mod wire;

use std::io;

use shaping::{FontFace, TextRun};

fn respond(request: wire::Request<'_>) -> Vec<u8> {
    let Ok(face) = FontFace::try_new(request.font, request.index) else {
        return vec![2];
    };
    let Ok(instance) = face.instance(&request.variations) else {
        return vec![1];
    };
    let run = TextRun {
        text: request.text,
        direction: request.direction,
        script: request.script,
        language: request.language,
        features: &request.features,
    };
    let Ok(glyphs) = instance.shape(run) else {
        return vec![3];
    };
    let metrics = instance.glyph_metrics();
    let strike = face.bitmap_strikes().get(0);
    wire::reply(face.units_per_em(), glyphs.into_iter().map(|glyph| {
        let bitmap_advance = strike.as_ref().and_then(|strike| {
            let pixels_per_em = strike.ppem();
            if pixels_per_em <= 0.0 {
                return None;
            }
            Some(strike.get(glyph.id)?.advance? / pixels_per_em)
        });
        [
            glyph.id.to_u32(),
            glyph.cluster,
            glyph.x_advance as u32,
            glyph.y_advance as u32,
            glyph.x_offset as u32,
            glyph.y_offset as u32,
            u32::from(glyph.unsafe_to_break),
            wire::metric_bits(metrics.advance_width(glyph.id)),
            wire::metric_bits(metrics.left_side_bearing(glyph.id)),
            wire::metric_bits(bitmap_advance),
        ]
    }))
}

fn main() -> io::Result<()> {
    wire::serve(io::stdin().lock(), io::stdout().lock(), respond)
}
