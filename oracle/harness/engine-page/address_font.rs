use std::env;
use std::fs;
use std::path::PathBuf;

use glyph_masks::{MaskFormat, SubpixelOffset};
use glyph_outlines::{Face, Hinting};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Both the musl browser and its unit tests call the donor's host-permission matcher.
    println!("cargo:rerun-if-env-changed=MANGANESE_MUSL_PAGE");
    if let Ok(inputs) = env::var("MANGANESE_MUSL_PAGE") {
        println!("cargo:rerun-if-changed={inputs}");
        println!("cargo:rustc-link-arg=-Wl,@{inputs}");
    }
    println!("cargo:rerun-if-env-changed=LADYBIRD_ROOT");
    let path = PathBuf::from(env::var("LADYBIRD_ROOT")?).join("Base/res/fonts/SerenitySans-Regular.ttf");
    println!("cargo:rerun-if-changed={}", path.display());
    let data = fs::read(path)?;
    let face = Face::try_new(&data, 0)?;
    let scaler = face.scale(16.0, &[], Hinting::None)?;
    let mut atlas = Vec::new();
    for ch in ' '..='~' {
        let glyph = face.glyph_id(ch).ok_or("missing ASCII glyph")?;
        let mask = glyph_masks::rasterize(&scaler, glyph, MaskFormat::Grayscale, SubpixelOffset::default())?;
        let bounds = mask.bounds();
        let advance = scaler.linear_advance(glyph).ok_or("missing advance")?.round() as usize;
        let mut cell = [0u8; 20 * 24];
        let left = usize::try_from(bounds.left + 2)?;
        let top = usize::try_from(bounds.top + 18)?;
        let width = usize::from(bounds.width);
        let height = usize::from(bounds.height);
        if !(1..=20).contains(&advance) || left + width > 20 || top + height > 24 {
            return Err("address glyph exceeds its cell".into());
        }
        for row in 0..height {
            let start = (top + row) * 20 + left;
            let from = row * mask.row_bytes();
            cell[start..start + width].copy_from_slice(&mask.pixels()[from..from + width]);
        }
        atlas.push(advance as u8);
        atlas.extend_from_slice(&cell);
    }
    fs::write(PathBuf::from(env::var("OUT_DIR")?).join("address.gray"), atlas)?;
    Ok(())
}
