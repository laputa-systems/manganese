# YUV video processing

The `yuv` crate ports the conversion and sampling kernels of Chromium 156's
libyuv 1973, pinned by Chromium DEPS to
`f1c9b5898619f2ced836030c023249f5a8b189d1`. The production candidate is safe
Rust with no dependencies. The reference harness links Chromium's built
`libyuv_internal.a` from the pinned x86-64 musl builder. It dispatches at run
time on Threadripper (`make yuv-harness`, then
`.work/tmp/yuv/oracle --cpu-flags` reports `0x4ffff09`, including SSSE3 and
AVX2). Chromium's libyuv compile flags end in `-ffp-contract=off`. The
ported kernels use integer arithmetic.

Use `Format::plane_sizes` to allocate input storage and
`Frame::new(format, size, planes)` to validate and borrow decoder or WebCodecs
planes with byte strides. `Frame::convert` allocates a packed RGBA8 or BGRA8
frame. `Frame::convert_into` writes into caller-owned strided storage and
preserves destination padding. Both support a chroma-aligned crop, clockwise
quarter turns, explicit BT.601, BT.709 or BT.2020 limited/full matrices, and
straight or premultiplied alpha. `ChromaFilter::Bilinear` selects libyuv's
quarter-phase expansion for subsampled planar 8- and 10-bit input.
`scale_plane_nearest` resizes an 8-bit plane, including the dedicated libyuv
3/4 and 3/8 sampling phases. Use it for individual planes or channels where
point scaling is required.

Formats cover planar I420, I422 and I444 at 8 and 10 bits, with or without
alpha, planar I012, and biplanar NV12, NV21, P010, P210 and P410. Samples in
16-bit storage are little-endian. The 10-bit planar families use the low
10 bits and I012 uses the low 12. The P010 family puts 10-bit samples in
the high bits of each word.

## Reproduction

On Threadripper with the production source-oracle volume and frozen archive
available, run these in order. `make yuv-record` reconstructs the corpus
blobs in the default artifact store or `MANGANESE_STORE` and checks against
the committed rows in [goldens.lock](../../goldens.lock).

```sh
export TMPDIR="$PWD/.work/tmp"
flock /tmp/stuff-build-slot-1.lock make yuv-harness
make yuv-record
flock /tmp/stuff-build-slot-1.lock make box BOX=yuv
flock /tmp/stuff-build-slot-1.lock make accept BOX=yuv
make check lint
```

All 1,504 distinct corpus and result blobs are published under
`manganese/goldens:2026-12-12-yuv-v1`, OCI manifest
`sha256:31103833053f920c9fab284d96f4b539f833a8435ccae513e05c06a1e401cc37`.
Anonymous readback matched every locked digest and byte count. The
[acceptance receipt](acceptance.txt) identifies the qualified code and
oracle binary.

Seen and holdout frames test different seeds and dimensions. The fuzz driver
mixes layout mutations with valid varied planes, crops, matrices, strides,
alpha, rotation and scaling. The frozen headless browser compares exact
`VideoFrame.copyTo` RGBA, unscaled canvas readback, and doubled nearest
canvas readback for seven input formats, each with full-frame and cropped
inputs and two matrix/range combinations. The anchor uses nonconstant chroma
and binary alpha where present.

Filtered frame resizing beyond planar chroma expansion, reverse conversion
and high-bit-depth RGB output, Skia color-space transforms and filtered
canvas scaling, and integration through video decoders, WebCodecs and canvas
remain outside the qualified seam.

## Box wire

All integers in the headers are big-endian. Opcode 0 carries format IDs in
this order: I420, I422, I444, I420A, I422A, I444A, NV12, NV21, I010, I210,
I410, I012, P010, P210, P410, I010A, I210A, I410A. The next byte selects
BT.601 limited/full, BT.709 limited/full or BT.2020 limited/full in that
order. Flag bits 0, 1 and 2 select BGRA, premultiplication and chroma
filtering respectively. The next byte is the number of clockwise quarter
turns. Eleven u16 values follow: coded width/height, crop x/y/width/height,
four source plane strides, and destination stride. Unused source strides
are zero. Each plane contains all rows including the final row's padding.

Opcode 1 carries source width/height/stride, destination width/height/stride
as six u16 values, then the source rows with all padding. The reply payload
for either opcode is a single zero byte on rejection, or a one byte
followed by destination rows including their untouched `0xa5` padding.
