# Audio decoding

The qualified surface covers native-rate PCM, selected FLAC, Vorbis, AAC-LC,
MP3, and mono and stereo Opus SILK, hybrid and CELT with and without packet loss. It also covers
Opus concealment before the first good frame.

The packet candidate consumes path dependencies from play revision
`25c3c8e72c8ce9f2cc2c313c849671f7b81af9c2`. It uses
[Symphonia](../../vendor/symphonia/UPSTREAM.md) for PCM, FLAC, MP3, Vorbis
and the Opus adapter, [ruopus](../../vendor/ruopus/UPSTREAM.md) for Opus
decoding and encoding, and [rusty-aac](../../vendor/rusty-aac/UPSTREAM.md)
for AAC. These are pure Rust under MPL-2.0, MIT and Apache-2.0 respectively.
The PCM adapter uses Chromium's asymmetric integer-to-float scaling.

`Decoder::try_new(&AudioCodecParameters)` opens one track.
`Decoder::decode(&PacketRef)` takes one demuxed packet and returns
`Result<Option<Pcm>, DecodeError>`. `Pcm` contains the native sample rate,
channel positions and interleaved float samples. AAC output is currently limited
to mono and stereo. `Decoder::reset()` discards history for a caller-directed
seek. Demuxing, timing, resampling and preroll are caller responsibilities.
Callers construct the pinned Symphonia parameter and packet types through
`audio_decode`'s re-exports.

`OpusEncoder::try_new(channels, bitrate)`, `encode(&[f32])` and `reset()`
are the packet encoding entry points. Input is interleaved mono or stereo
48 kHz PCM in 20 ms frames. Container writing and encoder flush padding are
outside that API.

The source harness links Chromium's compiled Symphonia MP3, FFmpeg and libopus objects,
including the x86 SSE4.1 and AVX2 dispatch objects, from the x86-64 builder
volume. Its adapter is compiled with `-ffp-contract=off`. The reference ran on
Threadripper's AMD Ryzen 9 9950X with native CPU dispatch. The source packet
cases cover PCM, FLAC, MP3, Vorbis, Opus and AAC-LC and raw mono and stereo Opus
encoding. The decode wire compares the number and order of channels and the
float sample bits. The acceptance anchor uses same-rate WAV, FLAC, MP3 and
Ogg Opus via `decodeAudioData`. A separate diagnostic also checks raw
WebCodecs `AudioEncoder` packets before its extra flush packet.

Run on Threadripper with the prepared source-oracle builder image and volume,
the frozen browser archive, and cached Cargo and golden-store inputs.

```sh
export TMPDIR="$PWD/.work/tmp"
flock /tmp/stuff-build-slot-2.lock make audio-decode-harness
make box BOX=audio-decode
SEED=20261212 make accept BOX=audio-decode
```

`make audio-decode-record` regenerates the lock rows. To regenerate, also cache
the named `media-demux` corpus inputs and use the owned FFmpeg 9.0.2 build with
AAC encoding to prepare the AAC-LC fixtures. Chromium's linked decoder produces
the goldens. Keep recorded inputs and outputs in the content-addressed store.

## Qualification

The exact comparison covers 61 seen cases and 59 holdouts. Fuzzing varies
PCM samples and framing, compressed packet prefixes and Opus packets with
zero or one payload byte. The five-packet streams cover SILK at 20 ms, hybrid at 10 and 20 ms,
and CELT at 2.5, 5, 10 and 20 ms. The fixture generator checks the mode,
duration and channel count in each TOC. Loss cases keep only the third
packet's TOC. Separate ten-packet stereo streams use bursts of noise and
three consecutive losses. The separate initial concealment
streams have one payload byte per frame. The old decoder synthesized noise starting at interleaved sample
88 and differed by up to 0.001068115234375. With no previous audio, libopus
returns silence for the duration in the packet header. Both streams now match.
`make audio-decode-pcm-anchor` compares 31 digests against frozen Hydrogen,
including every hybrid and CELT duration and channel count with and without
one lost packet.

The first seen mono CELT packet uses short blocks and anti-collapse.
The four following packets use long blocks. The decoder follows libopus's
single-precision spreading, normalization, inverse transform and postfilter
order. Concealment reproduces the SSE and AVX2 reduction order in Rust.
Only the eight-lag pitch correlation batches use explicit fused operations.
The stereo recovery regression checks all four packet digests, including
the concealed frame and the following good frame.

Chromium 156's `media/filters/audio_file_reader.cc` selects Symphonia for
MP3 before falling back to FFmpeg. `kSymphoniaMp3Decoding` is enabled by
default. The frozen browser's Mozart digest matches play's decoder.
Chromium's pinned FFmpeg at `9db86ce5b5b454dfc96c435f9f0723012980c37f`
enables fixed-point `mp3` and disables `mp3float`. The oracle's
`--ffmpeg-mp3` switch exercises that fallback. Its output differed from the
frozen browser by up to 3.32e-5 on the Mozart excerpt. The box uses the default
browser route for MP3.

Vorbis and AAC-LC use a split-radix IMDCT with FFmpeg's x86 rotation and
butterfly rounding order. Vorbis also rounds the window to ten decimal places.
The two seen Vorbis names identify the same request, including the misleading
`fixture-hit-mp3`. On the distinct holdout, fixing the transform alone left a
difference of 2.91e-11 at sample 8384. Matching the window eliminated it.
AAC-LC additionally matches the FMA reduction of noise-band energy and the
single-precision angle used by the sine window. All four AAC-LC streams
match, covering both channel counts at 44.1 and 48 kHz. These comparisons
are at the packet seam.

## Out of range

The harness removes Opus pre-skip and supplies no container trims. Gapless
playback remains unqualified.

Opus encoding is out of range. Both encoders use the audio profile,
variable bitrate, complexity 10 and the same stream bitrate. At 32 kbps
ruopus caps mono at super-wideband until 42 kbps. Removing that cap in a
probe changed the TOC from 104 to the oracle's 120, but the packet remained
81 bytes versus 74 seen and 89 holdout. The probe was reverted. For stereo
the seen TOC is 252 on both sides but packet lengths are 249 versus 318.
The ruopus CELT allocator passes zero stereo saving and temporal VBR inputs.
At seed 20261212 the fourth full fuzz request encodes stereo at 16 kbps and
produces 50 versus 39 bytes in packet one. Frozen WebCodecs matches the source
encoder in both anchor cases. MediaRecorder multiplexing and browser consumer
integration remain unqualified.

`make audio-decode-record` writes all 124 rows into `full.lock` and the
qualified subset into `goldens.lock`. The diagnostics below run the extended
packet corpus, the hybrid and CELT browser anchors, and the existing
WebCodecs encoding and full fuzz probes.

```sh
python3 -B oracle/harness/audio-decode/compare.py
python3 -B oracle/harness/audio-decode/anchor.py --ordinary
make audio-decode-anchor
SEED=20261212 CASES=20000 FUZZ_ORACLE=.work/tmp/audio-decode/oracle \
  FUZZ_CANDIDATE=.work/tmp/target/x86_64-unknown-linux-musl/debug/audio-decode \
  FUZZ_RESULT="$TMPDIR/full.result" python3 -B oracle/harness/audio-decode/fuzz.py --full
```
