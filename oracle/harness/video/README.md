# Retained video inputs

The frozen chromium-wayland-release profile enables proprietary codecs and Chrome
FFmpeg branding. Both capability inventories advertise VideoDecoder support for
AVC, VP8, VP9 and AV1. This harness targets x86_64 Alpine musl on Threadripper.

## Static artifact manifest

The source is Chromium 156.0.8078.79 r2. The base archive SHA-512 and source
overlays are pinned in [inputs.lock](../../build/config/inputs.lock).
Use the production volume from `sh oracle/source-oracle image ensure-source build`.
The builder tag is `manganese-oracle-builder:156.0.8078.79-amd64-ee0ab76843b1`.
[inputs.sha256](inputs.sha256) binds the prepared source metadata, patch series,
GN args, filtered production compile commands, PGO profile, Chromium clang 24,
LLD, llvm-ar, llvm-objcopy and NASM. [bridge.sha256](bridge.sha256) binds the
additional ABI sources and the sole configuration override. The Cargo build
pins [archive SHA-256 values](../../../crates/video-frame/archives.sha256).

| Archive and sole member | Upstream revision | Native function and closure |
| --- | --- | --- |
| libmn_h264.a / h264-decoder.o | FFmpeg 9db86ce5b5b454dfc96c435f9f0723012980c37f | [H.264 inputs](h264.members) provide Annex B decoding, reference pictures, reordering, frame and packet allocation and x86 DSP. The local codec_list.c restricts registry lookup to H.264 to avoid audio and libopus. |
| libmn_vpx.a / vpx-decoder.o | libvpx de61454cf81594d5927899da122fc53dcc4a846e | [VPx inputs](vpx.members) provide VP8 and VP9 decode, loop filtering, buffers and runtime dispatch. Production dispatch tables reference encoder helpers too. |
| libmn_av1.a / av1-decoder.o | dav1d bf5a8792744ee78c977dfb16503f9156dde6401d | [AV1 inputs](av1.members) provide OBU decoding, prediction, transforms, filtering, film grain and x86 implementations. |

Each inventory row records the object path, its SHA-256, the aggregate SHA-256
of the sorted dependency paths and content hashes from its compiler depfile,
the requesting object and the symbol that caused extraction. These are LLD
extractions before section garbage collection. Only the mn_ entry point remains
global after partial linking. The bridge translates the pinned C layouts and
manages decoder ownership. No encoder is exposed. FFmpeg includes LGPL code,
libvpx uses BSD and the WebM patent grant, and dav1d uses BSD-2-Clause. Release
licensing and the frozen native implementation exception remain open.

## Replay

From the repository root on the campaign host with the production volume ready,
choose a shared build slot and run the following commands.

```sh
export TMPDIR="$PWD/.work/tmp"
flock /tmp/stuff-build-slot-3.lock make video-harness
make video-record
make box BOX=video-av1
make box BOX=video-h264
make box BOX=video-vpx
make video-static
make accept BOX=video-av1 SEED=12122026
make accept BOX=video-h264 SEED=12122026
make accept BOX=video-vpx SEED=12122026
```

The harness replays the production C and assembly commands twice without
compiler cache, using separate empty object directories and the same read-only
source and generated inputs. It checks the inventories, archive digests and ELF
headers. Cargo consumes the first verified copy offline and rechecks its digest.
The static check stores the archives by digest and checks each Rust PIE for the
musl interpreter and sole libc dependency. The reference process links the
original production object sets, including Opus for the full FFmpeg registry.
It shares the C decoder bridge and independently parses and serializes the box
protocol. The Rust side bounds the packet sequence and copies visible samples
synchronously before the native picture is released.

Recording uses the frozen software VideoEncoder with 12 spatial patterns per
codec string, three frames each. Even seeds are seen, odd seeds held out.
Each sequence supplies three packet prefixes and a truncated envelope. Two
oracle processes must agree. Inputs and outputs are stored by SHA-256 and
regeneration must match goldens.lock. Fuzz mutates seen compressed packets and
framing. The browser anchor decodes full seen sequences and compares ordered
timestamps, dimensions, format and packed pixel digests. Native strides and
decoder-specific color fields are compared against the source harness only.

The qualified corpus covers 8-bit 4:2:0. The seam rebases the visible image to
the origin and preserves source strides separately from packed data. It does
not model coded padding, arbitrary cropping, seeking, long-lived streaming,
other chroma formats or browser color-space conversion. The eight-frame and
one-megapixel output limits do not bound all decoder-internal allocations.
