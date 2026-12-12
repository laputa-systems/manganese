# Color

The Rust crate ports the profile and color transform paths of skcms from the
Chromium 156 source oracle. Skia's skcms snapshot records upstream revision
`7e711e0a4467b5844f8de27ef43b680aecc6d287`. The source harness links Chromium's
compiled skcms objects and leaves CPU dispatch enabled. The Rust crate has no
dependencies and uses no native code. Its port retains skcms's float operation
order, transfer approximations, grid interpolation and integer rounding.

Image codecs can call `Profile::parse` on borrowed ICC bytes or
`Profile::parse_with_intents` with an ordered rendering-intent choice. Callers
with decoded primaries and transfer metadata can use
`primaries_to_xyz_d50` with `Profile::from_rgb` or `Profile::from_rgb_hdr`.
`Profile::SRGB` and `Profile::XYZ_D50` cover common destinations and linear
connection space. `Transform::new` prepares a conversion from two profiles and
pixel layouts. `convert` writes a row or whole tightly packed image to a caller
buffer. `convert_in_place` handles layouts with equal pixel sizes. Callers keep
ownership of row padding, ICC bytes, and the choice of profile and alpha format.

The box compares RGB and gray ICC v2/v4 matrix profiles, sampled input transfer
curves, XYZ and Lab lookup tables in both directions, inverted CMYK, and CICP PQ
and HLG. It covers encoded premultiplication, 8-bit and 16-bit fixed pixels and
finite 32-bit float pixels. The Gray8 lane preserves the pinned skcms result
for an opaque red pixel, where Gray8 stores green and GrayAlpha8 stores
luminance. The tagged PNG anchor verifies that the profile changes canvas pixels
and has untagged controls. The source corpus also uses profiles from pinned
Skia PNG, JPEG and WebP images.

Open work includes consumer integration, table-to-parametric approximation for
destinations lacking B2A, other skcms packed and half-float formats, gain maps,
tone mapping, CSS Color semantics and libyuv.

On Threadripper, with the prepared source oracle and Cargo dependencies:

```sh
export TMPDIR="$PWD/.work/tmp"
flock /tmp/stuff-build-slot-2.lock make color-harness
make color-record
make box BOX=color
make accept BOX=color
```

The record command reconstructs the locked requests and stores the replies
under the configured artifact store. Acceptance requires a committed tree and
writes its receipt beside the box spec.
