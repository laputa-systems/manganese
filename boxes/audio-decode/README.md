# Audio decoding

The qualified surface covers native-rate PCM, selected FLAC, Vorbis, AAC-LC,
MP3, and mono and stereo Opus SILK with and without packet loss. It also covers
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
Ogg Opus SILK via `decodeAudioData`. A separate diagnostic also checks raw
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

The exact comparison covers 35 seen cases and 33 holdouts. Fuzzing varies
PCM samples and framing, compressed packet prefixes and Opus packets with
zero or one payload byte. Each recorded SILK stream has five 20 ms packets.
The loss cases replace the third packet's payload with an empty payload,
preserving its TOC and time slot. The decoder conceals the missing frame and
continues decoding the last two packets. The separate initial concealment
streams have one payload byte per frame. The old decoder synthesized noise starting at interleaved sample
88 and differed by up to 0.001068115234375. With no previous audio, libopus
returns silence for the duration in the packet header. Both streams now match.
`make audio-decode-pcm-anchor` compares seven digests against frozen Hydrogen,
including a stereo SILK stream with loss and a ten-frame stereo Mozart excerpt.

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

The source harness and frozen browser agree on the four hybrid and CELT
anchors. The Rust decoder differs from sample zero on both
`seen-opus-hybrid-1` and `seen-opus-celt-1`. The first frame's coded band
energies agree in both cases. The normalized band shapes already differ at
the input to band denormalization, and the first inverse MDCT input differs
at coefficient 40 for hybrid and coefficient 3 for CELT. Substituting
Chromium's exact inverse MDCT leaves the hybrid case different at sample two
and the CELT case at sample zero. The Rust inverse
transform itself also differs at all four block sizes on a shared input
spectrum. It uses a generic mixed-radix FFT in f64, while libopus uses
single-precision KISS FFT butterflies and a fixed rotation and overlap-add
order.

On `seen-opus-celt-2-loss`, the history shift preserved only half of the
concealed overlap needed by the next good packet. Preserving the full tail
reduces that recovery packet's maximum absolute error from 0.47649 to
3.04e-6. The concealed packet still differs by up to 1.70e-5. The ruopus
regression checks sample values across the recovery overlap using the same
stereo packet sequence.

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

`make audio-decode-record` writes all 88 rows into `full.lock` and the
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
