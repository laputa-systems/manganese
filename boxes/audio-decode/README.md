# Audio decoding

The qualified surface covers native-rate PCM, the selected FLAC streams,
synthetic silent MP3 and Opus concealment before the first good frame.
The crate also exposes experimental lossy paths. See the exact differences below.

The packet candidate consumes play revision `25c3c8e72c8ce9f2cc2c313c849671f7b81af9c2`.
It uses Symphonia's PCM, FLAC, MP3 and Vorbis decoders, the Symphonia Opus
adapter with [Laputa ruopus](https://github.com/laputa-systems/ruopus/commit/ebe090af98378af90cc24d91f9188ef9d7971ff4),
and rusty-aac for AAC. The fork keeps play's mixed-radix FFT and applies
the libopus concealment rule to individual frame payloads after parsing the
packet header. The PCM adapter
carries Chromium's asymmetric integer-to-float scaling. The Opus encoder uses
the same pinned ruopus. These dependencies are pure Rust. Symphonia is MPL-2.0,
ruopus is MIT, and rusty-aac is Apache-2.0. Only the codec packages and their
support crates enter the candidate, with AAC's SIMD feature disabled as in play.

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

The exact comparison covers 26 seen cases and 25 holdouts. Fuzzing varies
PCM samples and framing, compressed packet prefixes and Opus packets with
zero or one payload byte. Both recorded Opus streams have one payload byte
per frame. The old decoder synthesized noise starting at interleaved sample
88 and differed by up to 0.001068115234375. With no previous audio, libopus
returns silence for the duration in the packet header. Both streams now match.
`make audio-decode-pcm-anchor` checks all four native-rate mono and stereo
WAV and FLAC digests against frozen Hydrogen.

## Out of range

The following decodes have identical packet boundaries, rates, channel counts
and frame counts. Differences are in the float samples. Maxima are observations
on these inputs only. Every comparison still requires exact bytes.

| Input | Maximum absolute PCM difference | Evidence |
| --- | ---: | --- |
| Non-silent MP3 | 3.31942e-5 | Chromium enables the fixed-point MP3 decoder and disables MP3FLOAT. Symphonia synthesizes floats. On Mozart sample 2 is zero versus 2.61864e-14. |
| Vorbis | 2.98023e-8 | The first sample differs on both streams. Despite its name, fixture-hit-mp3 contains the same Vorbis request as ogg-vorbis-0. |
| AAC-LC | 4.76837e-7 | Sample 0 differs for both channel counts at 44.1 and 48 kHz. |
| Ordinary Opus | 8.46386e-6 | Decoding three libopus ramp packets produces 2,880 frames per channel with different sample bits. |

The first differing internal operations in Vorbis, AAC and ordinary Opus
remain unidentified. The harness removes Opus pre-skip and supplies no
container trims. These measurements do not establish gapless playback.

Opus encoding is also out of range. Both encoders use the audio profile,
variable bitrate, complexity 10 and the same stream bitrate. The mono seen
case starts with TOC 120 versus 104, so the automatic bandwidth decisions
already differ. The stereo seen case has TOC 252 on both sides but packet
lengths 249 versus 318. At seed 20261212 the fourth full fuzz request
encodes stereo at 16 kbps and produces 50 versus 39 bytes in packet one.
Frozen WebCodecs matches the source encoder in both anchor cases. MediaRecorder
multiplexing and browser consumer integration remain unqualified.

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
