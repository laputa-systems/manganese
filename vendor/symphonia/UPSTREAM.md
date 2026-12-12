# Symphonia snapshot

Source is [joshuarli/play at 25c3c8e7](https://github.com/joshuarli/play/tree/25c3c8e72c8ce9f2cc2c313c849671f7b81af9c2/vendor/symphonia),
path `vendor/symphonia` (MPL-2.0). The workspace members list names the
packages included here. The AAC package is included for comparison. Production
AAC decoding uses rusty-aac. The workspace omits unused profiles and packages.
The Opus adapter uses the adjacent ruopus by path.

The existing standalone core manifest retains explicit workspace fields and
omits the rand development dependency. The core sources at the former play
pin db7f14bf and this pin match before local changes. The media-demux box
continues to use core's CRC-8/CCITT and CRC-16/ANSI for FLAC.

## Local changes for play

- Core adds `dsp::mdct::SplitImdct` for the x86 Chromium FFmpeg arithmetic.
  It uses split-radix butterflies, fused products with stage-specific rounding
  and separate Vorbis and AAC phase and sign conventions. The existing
  `Imdct` remains available to other codecs.
- The Vorbis decoder uses that transform and rounds the window curve to
  ten decimal places before converting to f32, matching FFmpeg's vwin tables.
  Verify both window sizes and transitions with the audio-decode Vorbis rows.
