# Web Audio DSP

The crate provides these render kernels for one graph caller.

- `apply_gain` multiplies one channel with a constant or per-frame envelope.
- `mix_channels` applies the speaker or discrete interpretation to planar
  buffers. Speaker layouts cover mono, stereo, quad and 5.1, with discrete
  transfer for other layouts.
- `IirFilter::new` normalizes the coefficients once. `process` keeps
  double-precision input and output histories across render blocks.
- `RealFft::new` plans a forward and inverse transform and allocates scratch.
  `forward` and `inverse` use separate real and imaginary planes.
  `packed_len` gives the plane length. For even sizes, the real Nyquist bin
  occupies the first imaginary slot. Odd sizes have no Nyquist slot.
- `pcm16_to_float` maps signed PCM16 to float. Chromium applies separate
  positive and negative scale factors, so 32767 and -32768 map to 1 and -1.
- `SincResampler::new` takes the input/output frame-rate ratio and callback
  block size. `process` renders into a caller-supplied block and pulls input
  through a synchronous callback. Fill with zero past the end of input.
  The resampler keeps its virtual sample position, kernel phase and overlap
  between calls. The 32- and 64-tap modes follow the media kernel's request
  size convention. The K16 buffer-loading path uses requests of 64 frames.

The source harness links the built Chromium 156 Blink AudioBus, IIRFilter and
FFTFrame kernels and the media SincResampler in the pinned x86-64 musl builder.
It calls Chromium's signed 16-bit sample-conversion traits. The candidate uses
safe Rust and pins RustFFT 6.4.1, the same backend, version and SIMD feature
selection as the Chromium build. Its dependency tree has six normal
dependencies beyond RustFFT, with no native library or runtime. RustFFT and
the six crates are MIT or Apache-2.0. RustFFT contains unsafe SIMD and
buffer-access kernels. Transpose uses unchecked indexing, and num-traits
uses a range-checked unsafe conversion primitive. Transpose 0.2.3 includes the fix for
[RUSTSEC-2023-0080](https://rustsec.org/advisories/RUSTSEC-2023-0080.html).
RustFFT is actively maintained. The small arithmetic dependencies have more
infrequent releases and are pinned to Chromium's versions in
[Cargo.lock](../../Cargo.lock).

The frozen anchor checks bit-exact OfflineAudioContext gain, sample-accurate
gain, channel mixing, IIR output and AnalyserNode float-frequency data. WAV
decode at the context rate isolates PCM conversion. Decoding the same signals
at different rates checks conversion and sinc resampling together, including
the exact output frame count. The source corpus tests both FFT directions,
both resampling filter lengths, clipping-free PCM, signed zero, subnormal
sinc input and invalid records. The two corpora together visit every signed
16-bit sample value.

Other sample formats, Biquad/Delay/Convolver and other nodes, noise suppression,
echo cancellation, rate changes on a running resampler, audio graph scheduling
and the no-device real-time clock remain open. The crate has no consuming
assembly yet.

## Reproduction

On Threadripper, with the pinned source-oracle volume and frozen archive:

```sh
export TMPDIR="$PWD/.work/tmp"
flock /tmp/stuff-build-slot-2.lock make audio-dsp-harness
make audio-dsp-record
flock /tmp/stuff-build-slot-2.lock make box BOX=audio-dsp
flock /tmp/stuff-build-slot-2.lock make accept BOX=audio-dsp SEED=12122026
make check lint
```

`make audio-dsp-record` regenerates the deterministic corpus in the local
artifact store and verifies the locked input and output rows. The 1,399
distinct inputs and results are published under
`manganese/goldens:2026-12-12-audio-dsp-v2` with manifest
`sha256:4236a68b4fcc1338da25b9c005ac2b4d670923657b096b960b70a1359aefa6b8`.
The [acceptance receipt](acceptance.txt) records 354 seen, 354 holdout and
20,000 fuzz cases. The frozen-browser run adds 72 exact observations.

## Box wire

Each request starts with an opcode byte and a big-endian u16 frame count. All
remaining fields are big-endian. Follow the operation header with the
specified samples. An accepted response starts with 1 and contains binary32
words. A rejected response is the byte 0.

| Opcode | Fields after frame count |
|---|---|
| 0 | One input plane and one binary32 gain |
| 1 | One input plane and a binary32 gain per frame |
| 2 | u8 source and destination plane counts, u8 interpretation (0 speakers, 1 discrete), then source planes |
| 3 | u16 render block length, u8 numerator and denominator lengths, binary64 coefficients in that order, then one input plane |
| 4 | One input plane, producing the real spectrum followed by the imaginary spectrum |
| 5 | Real spectrum then imaginary spectrum, each with ceil(frame count / 2) words |
| 6 | u16 callback block size, u16 output block size, u16 input frame count, binary64 ratio, then the input plane |
| 7 | One plane of signed 16-bit samples |

Samples use binary32 unless the opcode specifies another representation.
Both adapters reject nonfinite numeric inputs and bound the wire record to
1 MiB and the frame count to 8192. The corpus and fuzzer explicitly choose
output block lengths for the stateful operations.
