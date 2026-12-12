# Audio decoding

The qualified surface covers native-rate PCM, selected FLAC, Vorbis and
mono and stereo AAC-LC streams, synthetic silent MP3 and Opus concealment
before the first good frame. The crate also exposes experimental lossy paths.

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

The source harness links Chromium's compiled FFmpeg and libopus objects,
including the x86 SSE4.1 and AVX2 dispatch objects, from the x86-64 builder
volume. Its adapter is compiled with `-ffp-contract=off`. The reference ran on
Threadripper's AMD Ryzen 9 9950X with native CPU dispatch. The source packet
cases cover PCM, FLAC, MP3, Vorbis, Opus and AAC-LC and raw mono and stereo Opus
encoding. The decode wire compares the number and order of channels and the
float sample bits. The browser anchor uses same-rate mono and stereo WAV and
FLAC via `decodeAudioData`, and checks raw WebCodecs `AudioEncoder` packets
before its extra flush packet.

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

The exact comparison covers 30 seen cases and 28 holdouts. Fuzzing varies
PCM samples and framing, compressed packet prefixes and Opus packets with
zero or one payload byte. Both recorded Opus streams have one payload byte
per frame. The old decoder synthesized noise starting at interleaved sample
88 and differed by up to 0.001068115234375. With no previous audio, libopus
returns silence for the duration in the packet header. Both streams now match.
`make audio-decode-pcm-anchor` checks all four native-rate mono and stereo
WAV and FLAC digests against frozen Hydrogen.

Vorbis and AAC-LC use a split-radix IMDCT with FFmpeg's x86 rotation and
butterfly rounding order. Vorbis also rounds the window to ten decimal places.
The two seen Vorbis names identify the same request, including the misleading
`fixture-hit-mp3`. On the distinct holdout, fixing the transform alone left a
difference of 2.91e-11 at sample 8384. Matching the window eliminated it.
AAC-LC additionally matches the FMA reduction of noise-band energy and the
single-precision angle used by the sine window. All four AAC-LC streams
match, covering both channel counts at 44.1 and 48 kHz. These comparisons
are at the packet seam. Browser evidence remains limited to WAV and FLAC.

## Out of range

Non-silent MP3 and ordinary Opus have matching packet boundaries, rates,
channel counts and frame counts on the probes. Both still differ in sample bits.
The harness removes Opus pre-skip and supplies no container trims. Gapless
playback remains unqualified.

- **MP3** differs by up to 3.31942e-5. Chromium enables fixed-point MP3 and
  disables MP3FLOAT. All 23,040 Mozart samples lie on the oracle's asymmetric
  signed 16-bit grid. Rounding Symphonia's float synthesis to the nearest
  integer missed 5,273 samples. Carrying the fractional residue in FFmpeg's
  paired synthesis order still missed 7,264. FFmpeg carries the low bits of
  an integer window sum across samples. Exact decoding needs the preceding
  fixed-point stages too.
- **Opus** differs by up to 8.94e-8 mono and 2.08617e-7 stereo over 2,880
  frames per channel. Using the exact one-eighth-bin rotation in both CELT
  transforms reduced the stereo maximum from 8.46e-6. A separate f32
  butterfly experiment still differed by 2.38e-7 and was discarded.
  The first remaining internal divergence is unresolved.

Opus encoding is also out of range. Both encoders use the audio profile,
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

`make audio-decode-record` preserves all 63 original rows in `full.lock`
and writes the qualified subset into `goldens.lock`. The following independent
diagnostics still fail. The first compares all 63 rows and both ordinary Opus
decodes. The second also checks WebCodecs. The last replays the original fuzz mix.

```sh
python3 -B oracle/harness/audio-decode/compare.py
make audio-decode-anchor
SEED=20261212 CASES=20000 FUZZ_ORACLE=.work/tmp/audio-decode/oracle \
  FUZZ_CANDIDATE=.work/tmp/target/x86_64-unknown-linux-musl/debug/audio-decode \
  FUZZ_RESULT="$TMPDIR/full.result" python3 -B oracle/harness/audio-decode/fuzz.py --full
```
