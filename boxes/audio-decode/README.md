# Audio decoding and Opus packets

The packet candidate consumes play revision `25c3c8e72c8ce9f2cc2c313c849671f7b81af9c2`.
It uses Symphonia's PCM, FLAC, MP3 and Vorbis decoders, the Symphonia Opus
adapter with play's patched ruopus, and rusty-aac for AAC. The PCM adapter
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

The source harness matches 25 of 32 seen and 24 of 31 holdout cases at
`b38f3de8`. PCM, the selected FLAC streams, malformed framing and synthetic
silent MP3 pass. The non-silent MP3, Vorbis, Opus and AAC-LC cases differ in
decoded PCM. Mono and stereo Opus encoding differ in packet bytes. The promotion
run with seed `20261212` matches three cases before the fourth diverges. That
request encodes two 20 ms stereo frames at 16,000 bits per second. The pinned libopus
first packet is 50 bytes and ruopus returns 39 bytes.

All four native-rate WAV and FLAC digests match frozen Hydrogen. The source
libopus packets also match frozen WebCodecs in both cases. The candidate Opus
packets differ in both cases. `make accept` exits 2 and keeps the failed
receipt under `.work/tmp/accept-audio-decode/`. Bit-exact lossy decoding and
Opus encoding remain open. MediaRecorder WebM multiplexing and browser
consumer integration have no qualification in this box.
