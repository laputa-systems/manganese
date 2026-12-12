# Upstream pin

This directory contains the published `rusty_aac` 2.0.1 crate from https://static.crates.io/crates/rusty_aac/rusty_aac-2.0.1.crate.

Archive SHA-256: `93388483e43ffd3bb3c347794a849edb204438258d8642b8449992a56433798a`.
Upstream revision: `14e850877147deb698f4c218df3ba815c418dd12`, path `crates/rusty_aac` in https://github.com/Remade-With-Rust/remade_ffmpeg_rs.

The Apache-2.0 license is in `LICENSE`. Manganese copied
[play's vendor/rusty-aac](https://github.com/joshuarli/play/tree/25c3c8e72c8ce9f2cc2c313c849671f7b81af9c2/vendor/rusty-aac)
at 25c3c8e72c8ce9f2cc2c313c849671f7b81af9c2 and disables default features.
The standalone workspace lock includes the local symphonia-core dependency.
The SBR documentation qualifies the error link for rustdoc.

## Local changes for play

- In dsp.rs use the shared Symphonia split-radix half IMDCT for 128 and
  1024 coefficients. Apply the output normalization in the two rotations.
  Round the sine window angle to f32 before evaluating sine as in FFmpeg.
- In decode/channel.rs accumulate perceptual noise substitution energy in
  the same order as FFmpeg's x86 FMA scalar product. The four-value tail
  rounds the product before adding. Verify with the mono and stereo AAC-LC
  audio-decode rows at both sample rates.
