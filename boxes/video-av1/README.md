# AV1 decoding

`video_av1::Decoder::new(Config)` constructs a stateful, single-threaded
decoder for low-overhead AV1 OBU packets. The caller chooses a pixel limit,
an operating point and whether to apply film grain. `decode` takes ownership
of each packet and passes timestamped display frames to a callback. `drain`
emits remaining pictures. `reset` discards references and pending data and
allows a new sequence after a seek or decode error.

The owned `Frame` exposes dimensions, layout, sample bit depth, timestamp and
duration. `Frame::plane(Component)` exposes borrowed visible rows without
stride padding. High-bit-depth samples use native-endian u16. Grayscale has
a Y plane only. The media pipeline, WebCodecs and AVIF can supply the same
OBU packets once their demuxer or AVIF item reader has extracted them.
Color descriptions, HDR metadata and container configuration belong to the
remaining consumer work.

The Rust backend is the BSD-2-Clause `memorysafety/rav1d` revision
`1cdd04065421c51acf1900a5fbb03dcd4da344ed` from 2026-12-10. The published
`rav1d-safe` releases use AGPL or a commercial license. Only the two Rust
bit-depth features are enabled here. The pinned crate still has internal
unsafe code, including in its decoded-plane accessor. Its assembly build
script body is feature-gated. Cargo compiles the upstream `cc` and `nasm-rs`
build dependencies, and the selected build script runs neither compiler
nor assembler. The candidate has no direct dependency on the oracle C
libraries. The upstream bitmap, parser and DSP code remain the maintained
decoder source, while the Manganese wrapper and adapter use safe Rust.

The source oracle links dav1d from the Chromium 156 builder volume. Corpus
inputs include public Chromium media fixtures pinned by SHA-256 and samples
generated deterministically with the same build's libaom. The wire reply
compares every visible Y/U/V byte and frame ordering. The separate frozen
browser anchor reads visible planes through WebCodecs on the software route.
The box uses one thread and explicit record limits. Native consumer routing,
hardware decode and appliance qualification are separate claims.

On Threadripper with the pinned builder image and populated source-oracle
volume, fetch Cargo dependencies and run the lane:

```sh
export TMPDIR="$PWD/.work/tmp"
cargo fetch --locked --target x86_64-unknown-linux-musl
flock /tmp/stuff-build-slot-2.lock make video-av1-harness
make video-av1-record
flock /tmp/stuff-build-slot-2.lock make box BOX=video-av1
flock /tmp/stuff-build-slot-2.lock make accept BOX=video-av1
```

The record command checks and caches the upstream inputs, then reconstructs
the golden rows and blobs. The acceptance command requires a committed tree
and writes the receipt beside the box spec. Select a free build slot on the
host when reproducing the commands.
