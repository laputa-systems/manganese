# BMP and icon primitives

This standalone package provides a resumable BMP decoder, an ICO/CUR directory
reader, and DIB frame decoding. It has no registry or native dependencies. The
caller supplies the frame allocation limit and handles embedded PNG separately.

The standalone BMP parser in `src/bitmap.rs` comes from Chromium 156.0.8078.79
revision 2, `third_party/rust/chromium_crates_io/vendor/image-v0_25/src/codecs/bmp/decoder.rs`.
Chromium declares image-rs 0.25.10 at revision
`76e57184f22772dad1138e96954e57945406b15e` and carries local resumable-decoder
changes. The source file at extraction has SHA-256
`30a9c04337f355e56821eb73879801ce43ff644cea8593352a6ad69aa78be66d`.
The extraction removes the host crate's traits and error wrappers, retains its
raster and metadata algorithms, and exposes the result through `Bitmap`.
The image-rs MIT and Apache-2.0 license texts are included.

The ICO/CUR directory and DIB behavior in `src/icon.rs` follows the legacy
Chromium Blink `ICOImageDecoder` and `BMPImageReader` from the same source
archive. Their BSD terms are included in `LICENSE-CHROMIUM`.
