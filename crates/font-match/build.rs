fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(feature = "embedded-fonts")]
    generate_embeddings().expect("prepare the frozen assets with make font-match-harness");
}

#[cfg(feature = "embedded-fonts")]
fn generate_embeddings() -> Result<(), Box<dyn std::error::Error>> {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    use std::{env, fs, io};
    use std::path::PathBuf;

    println!("cargo:rerun-if-env-changed=FONT_MATCH_ASSETS");
    println!("cargo:rerun-if-changed=src/faces.tsv");
    let assets = env::var_os("FONT_MATCH_ASSETS")
        .ok_or_else(|| io::Error::other("FONT_MATCH_ASSETS must name the absolute frozen asset root"))?;
    let assets = PathBuf::from(assets);
    if !assets.is_absolute() {
        return Err(io::Error::other("FONT_MATCH_ASSETS must be an absolute path").into());
    }
    let mut source = String::from("pub fn font_bytes(name: &str) -> &'static [u8] {\n    match name {\n");
    for row in include_str!("src/faces.tsv").lines() {
        let (name, _) = row.split_once('\t').expect("frozen file name");
        let (_, digest) = row.rsplit_once('\t').expect("frozen file digest");
        let path = assets.join("fonts/noto").join(name);
        let path_text = path.to_str().ok_or_else(|| io::Error::other("font asset path is not UTF-8"))?;
        println!("cargo:rerun-if-changed={path_text}");
        let actual = Sha256::digest(fs::read(&path)?);
        if format!("{actual:x}") != digest {
            return Err(io::Error::other(format!("frozen font digest mismatch for {name}")).into());
        }
        writeln!(source, "        {name:?} => include_bytes!({path_text:?}),")?;
    }
    source.push_str("        _ => unreachable!(\"unknown frozen font identity\"),\n    }\n}\n");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo supplies OUT_DIR"));
    let temporary = out.join("embedded_fonts.rs.tmp");
    fs::write(&temporary, source)?;
    fs::rename(temporary, out.join("embedded_fonts.rs"))?;
    Ok(())
}
