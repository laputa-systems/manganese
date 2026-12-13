# Media implementation and test asset licensing

This inventory records the media code and media test inputs retained by this
tree at the current pinned revisions. It describes source license metadata and
notice obligations; it is not a determination of patent coverage or a release
approval. Vendoring Rust code, translating it to Rust, or statically linking a
native archive does not by itself remove source-license, notice, source, or
patent questions.

## Archive notice placement

The Manganese source tree currently has no media-specific notice collector or
archive packaging rule. When a shippable archive is assembled, put a readable
`LICENSES/THIRD_PARTY_NOTICES` index and the applicable full license texts under
`LICENSES/` at the archive root. Keep license-specific attribution and patent
grant files alongside that index. Include the corresponding source and any
relinking material required by the license of each statically linked native
library. Include notices for source assets only if those assets are copied into
the archive; the harness-only corpora below are not linked into the product
binary. The package must also carry any patent-program notice required by a
license actually obtained for the shipped use. No such H.264 or AAC patent
license is recorded here.

## Retained implementations

| Surface and selected implementation | License evidence and static redistribution | Patent and archive notice |
| --- | --- | --- |
| Audio PCM, FLAC, MP3, Vorbis: the pinned play Symphonia crates under `vendor/symphonia/` (`symphonia-core`, common, metadata, FLAC, MP3, PCM and Vorbis). The Opus adapter crate is also Symphonia, but its codec implementation is `ruopus` below. | Symphonia's source license is MPL-2.0; `symphonia-core/Cargo.toml` declares it and `symphonia-core/LICENSE` contains the full text. Several sibling manifests omit a license field, so preserve the project license and notices. For a static executable include the license and satisfy MPL file-level source obligations for modified covered files. | MPL patent grant is scoped to contributor claims as described by the license. MP3: Fraunhofer IIS says its and Technicolor's licensing program for certain MP3-related patents/software ended 2017; that statement is not a patent-clearance conclusion for every jurisdiction or use. Archive: `LICENSES/THIRD_PARTY_NOTICES` and `LICENSES/MPL-2.0`. |
| Opus: `vendor/ruopus` 0.1.2, reached through Symphonia's Opus adapter; its `LICENSE` is MIT and `LICENSE.opus` contains the BSD-3-Clause Opus tables notice and royalty-free patent-license references. | Cargo metadata says `MIT AND BSD-3-Clause`; both license texts and the Opus patent text are present. Retain all three with a static binary. | The bundled Opus notice names the Xiph.Org, Microsoft and Broadcom patent grants. Archive: `LICENSES/THIRD_PARTY_NOTICES`, `LICENSES/MIT`, `LICENSES/BSD-3-Clause`, and `LICENSES/OPUS-PATENTS`. |
| AAC-LC: `vendor/rusty-aac` 2.0.1, directly selected by `crates/audio-decode`; Symphonia's AAC implementation is not wired into that adapter. | `vendor/rusty-aac/Cargo.toml` declares Apache-2.0 and `vendor/rusty-aac/LICENSE` is Apache 2.0. Preserve the license, copyright/patent notices and any upstream NOTICE material; Apache 2.0 has an express contributor patent grant and patent-litigation termination clause. | AAC essential-patent portfolios are licensed through Via Licensing Alliance's AAC pool and bilaterally by patent owners. The repository records no AAC patent license; the applicable rights for this product and use remain unresolved. Archive: `LICENSES/THIRD_PARTY_NOTICES` and `LICENSES/Apache-2.0`; patent review is a release blocker, not settled by the Rust implementation. |
| Video H.264: Chromium's pinned FFmpeg 8 decoder object, exposed by `crates/video-h264` and archived as `libmn_h264.a`. The Manganese bridge crate declares BSD-3-Clause in its Cargo metadata. | `oracle/harness/video/README.md` identifies FFmpeg source revision `9db86ce5b5b454dfc96c435f9f0723012980c37f`; that revision's [`LICENSE.md`](https://github.com/FFmpeg/FFmpeg/blob/9db86ce5b5b454dfc96c435f9f0723012980c37f/LICENSE.md) and [`COPYING.LGPLv2.1`](https://github.com/FFmpeg/FFmpeg/blob/9db86ce5b5b454dfc96c435f9f0723012980c37f/COPYING.LGPLv2.1) document LGPL-2.1-or-later as the default and GPL-2-or-later optional components. The retained H.264 member list has no GPL-named source member, but this checkout does not contain the full Chromium build configuration needed to verify the effective compiled closure. Static distribution needs the applicable FFmpeg license, notices, corresponding source and any required relinking materials. | AVC/H.264 has an active Via Licensing Alliance patent-portfolio program. Applicability, licensee status and any product notice are unresolved. Archive: `LICENSES/THIRD_PARTY_NOTICES`, applicable LGPL/GPL text as established from the exact source closure, and any notice required by an obtained AVC license. |
| Video VP8/VP9: Chromium's pinned libvpx decoder object in `libmn_vpx.a`, exposed by `crates/video-vpx`. | Chromium's source dependency is libvpx revision `de61454cf81594d5927899da122fc53dcc4a846e`; its pinned [`LICENSE`](https://github.com/webmproject/libvpx/blob/de61454cf81594d5927899da122fc53dcc4a846e/LICENSE) is BSD-3-Clause and [`PATENTS`](https://github.com/webmproject/libvpx/blob/de61454cf81594d5927899da122fc53dcc4a846e/PATENTS) contains the WebM patent grant. Preserve both with a static binary. | The source patent grant is limited to the claims and implementation it describes. Archive: `LICENSES/THIRD_PARTY_NOTICES`, `LICENSES/BSD-3-Clause`, and the retained libvpx patent grant. |
| Video AV1: Chromium's pinned dav1d decoder object in `libmn_av1.a`, exposed by `crates/video-av1`. | The pinned source is dav1d revision `bf5a8792744ee78c977dfb16503f9156dde6401d`; its [`COPYING`](https://code.videolan.org/videolan/dav1d/-/blob/bf5a8792744ee78c977dfb16503f9156dde6401d/COPYING) is BSD-2-Clause. Preserve its license and copyright notices with the static object. | No AV1 patent clearance is established by this record. Archive: `LICENSES/THIRD_PARTY_NOTICES` and `LICENSES/BSD-2-Clause`; record any separate patent grant or required notice if one is obtained. `rav1d`/`rav1e` are not present in the lockfile or linked archive, so they are not current implementations. |
| JPEG XL: `jxl` 0.7.4 via `crates/jxl`. | The pinned [`Cargo.toml.orig`](https://docs.rs/crate/jxl/0.7.4/source/Cargo.toml.orig) declares BSD-3-Clause; retain its crate license and copyright notices with the static executable. | No specific patent grant is recorded with this crate inventory. Archive: `LICENSES/THIRD_PARTY_NOTICES` and `LICENSES/BSD-3-Clause`. |
| PNG: local `vendor/img/codecs/png` (`img-png`, Apache-2.0) plus upstream `png` 0.18.1 (MIT OR Apache-2.0). | The local vendored manifest and license files under `vendor/img/` are the evidence for `img-png`; the pinned `png` package metadata lists both options. Retain the selected upstream license text and notices. | No codec-specific patent grant is identified. Cargo.lock also contains `png` 0.17.16 through pinned `laputa-systems/tiny-skia`; the `png` box and BMP icon decoder directly select 0.18.1. Keep one direct PNG implementation. Archive: `LICENSES/THIRD_PARTY_NOTICES`, `LICENSES/Apache-2.0` and, if the selected license is MIT, `LICENSES/MIT`. |
| WebP: local `vendor/img/codecs/webp` and `webpkit` (MIT OR Apache-2.0). | Their Cargo metadata declares the dual license; preserve upstream notices and the selected license text. | No additional patent grant is recorded in these local package manifests. Archive: `LICENSES/THIRD_PARTY_NOTICES` and selected MIT/Apache-2.0 text. |
| GIF: local `vendor/img/codecs/gif` (Apache-2.0). | The vendored manifest declares Apache-2.0; the shared `vendor/img/LICENSE-APACHE` is present. Preserve copyright and license. | No codec-specific patent grant identified. Archive: `LICENSES/THIRD_PARTY_NOTICES` and `LICENSES/Apache-2.0`. |
| BMP/ICO/CUR: local `vendor/img/codecs/bmp-ico`, including PNG frame decoding by `png` 0.18.1. | The vendored manifest says `(MIT OR Apache-2.0) AND BSD-3-Clause`; its README and `LICENSE-CHROMIUM` identify included Chromium BSD-3-Clause code, and the vendor tree includes MIT and Apache texts. Preserve every conjunctive notice and the PNG dependency notice. | No codec-specific patent grant identified. Archive: `LICENSES/THIRD_PARTY_NOTICES`, `LICENSES/MIT`, `LICENSES/Apache-2.0`, and `LICENSES/BSD-3-Clause`. |
| JPEG decode and encode: local `vendor/img/codecs/jpeg` (`img-jpeg`, Apache-2.0), used by `crates/jpeg-decode` and `crates/jpeg-encode`. | The local vendored manifest declares Apache-2.0. Preserve its license and source notices. The JPEG test harness also builds Chromium's libjpeg-turbo 3.1.0, whose separate license and notices apply to that harness binary. | No codec-specific patent grant identified. Archive product uses the Rust crate, not the oracle-only libjpeg-turbo harness. Archive: `LICENSES/THIRD_PARTY_NOTICES` and `LICENSES/Apache-2.0`. |
| Embedded JPEG sRGB profile: `crates/jpeg-encode/data/srgb-icc.bin`, included in the product executable by `include_bytes!`. | The 470-byte profile embeds a `Google Inc. 201` copyright string, but this repository records no source URL, creation method, or license for the profile bytes. Its redistribution terms are unresolved; obtain provenance/license and include the profile notice before shipping. | This resource is in the product binary, unlike harness-only fixtures. Archive: record its verified license/attribution in `LICENSES/THIRD_PARTY_NOTICES` and include any required text under `LICENSES/`. |
| SVG: `resvg`/`usvg` 0.45.1 (MIT OR Apache-2.0) and their selected dependency closure, via `crates/svg`. | Crate metadata and the package license files provide the dual-license choice. Preserve selected license texts, source notices, and any NOTICE files in the compiled dependency closure. | No SVG patent grant identified. Archive: `LICENSES/THIRD_PARTY_NOTICES` and selected MIT/Apache-2.0 texts. |
| Color conversion: `crates/color`, copied Chromium skcms implementation. | `crates/color/LICENSE` is BSD-3-Clause. Preserve the copyright, conditions and disclaimer in binary documentation/materials. | No additional patent grant identified. Archive: `LICENSES/THIRD_PARTY_NOTICES` and `LICENSES/BSD-3-Clause`. |
| YUV conversion: `crates/yuv`, copied libyuv implementation. | `crates/yuv/LICENSE` is BSD-3-Clause and `crates/yuv/PATENTS` is Google's additional patent grant with a termination condition. Preserve both with a static binary. | The grant covers only the claims described in `PATENTS`; it is not a blanket codec grant. Archive: `LICENSES/THIRD_PARTY_NOTICES`, `LICENSES/BSD-3-Clause`, and `LICENSES/LIBYUV-PATENTS`. |
| Web Audio DSP: `crates/audio-dsp`, copied Chromium kernels and AudioBus routines; RustFFT 6.4.1 supplies the FFT. | `LICENSE.chromium` and `LICENSE.audio-bus` contain BSD-style redistribution terms; RustFFT declares MIT OR Apache-2.0. Include all three notices/texts with the product. | No codec patent grant identified. Archive: `LICENSES/THIRD_PARTY_NOTICES`, `LICENSES/BSD-3-Clause`, `LICENSES/MIT`, and `LICENSES/Apache-2.0`. |
| Media demux: `crates/media-demux` ports FFmpeg 8 demux/parser behavior and uses Symphonia's FLAC checksums. | `crates/media-demux/Cargo.toml` declares no license and the crate has no license file. The source documentation calls it a port of FFmpeg 8 paths. Its copyright/license status must be resolved against the exact copied/translated source before shipping; the Symphonia dependency separately remains MPL-2.0. Do not infer that Rust translation or a separate crate boundary settles FFmpeg obligations. | No patent conclusion recorded for demux support. Archive: no release until the port's license provenance is resolved; then include the applicable FFmpeg and MPL texts/notices at `LICENSES/`. |

The user-facing media pipeline, clock, seeking, MSE and WebCodecs remain
Chromium integration. Those layers do not select additional codec engines by
themselves; any Chromium code actually copied into product crates keeps its
own source notice, as recorded for color, YUV, DSP and the native video bridge.

## Test assets in this repository

`boxes/*/` contains text box specifications, scoreboards and acceptance notes,
not checked-in media payload fixtures. The media corpus inputs and oracle
outputs are addressed by `goldens.lock`; the payload blobs live in the external
artifact store. Most harnesses generate or mutate their media deterministically
at record time, and downloaded/extracted fixture trees are scratch inputs under
`.work/tmp`, not files shipped by the browser. The following table covers the
media-bearing harnesses and the provenance/language applying to their fixture
classes.

| Harness paths | Fixture classes and source | License/redistribution handling |
| --- | --- | --- |
| `oracle/harness/audio-decode/`, `audio-dsp/`, `color/`, `jpeg-encode/`, `png/`, `svg/`, `yuv/` | Deterministic generated samples, encoded bitstreams, images, SVG markup, malformed/truncated variants and pseudorandom signals produced by the checked-in corpus generators. | Generator-authored test data; no third-party media bytes are imported by these generated cases. Not part of the product archive. |
| `oracle/harness/media-demux/corpus.py` | Extracts the explicit WAV/FLAC/MP3/Ogg list from pinned Chromium 156 source paths: ChromeOS startup/accessibility/power sounds; `third_party/webrtc/data/voice_engine` audio samples; `third_party/google_input_tools/src/chrome/os/sounds`; Blink IRC impulse responses and `Composite.flac`; Chrome intro/net-error sounds; depot_tools' gsutil test MP3; and WebRTC's `mozart.mp3`. Generated WAV/FLAC/MP3/Ogg and mutations are additional locally generated cases. | Each extracted source file remains subject to its own Chromium component `LICENSE`, `README.chromium` and any asset-specific attribution; the archive-level Chromium license alone is not proof of a fixture's individual terms. The pinned source tree is not checked into this repository, so the exact per-file asset license and any separately licensed sound-recording rights are not evidenced here. These are test-only and excluded from the product archive; do not redistribute their extracted payloads until each source notice is checked. |
| `oracle/harness/jpeg-decode/` | Generated JPEGs plus files staged from Chromium 156 `third_party/libjpeg_turbo/testimages`, Blink image decoder/platform/core test data, Skia images/orientation/invalid/empty images, Go image tests, TFLite JPEG tests, libyuv testdata, `content/test/data`, and crabbyavif tests. | Generated cases as above. Imported files retain their respective upstream notices and individual source terms; directory names alone do not establish permission to redistribute them. The staging tree is test-only and scratch. |
| `oracle/harness/gif/` | Generated GIF cases plus Skia resource, invalid-image and empty-image GIFs selected from the pinned Chromium tree. | Generated cases as above. Skia assets keep individual Skia/resource notices; test-only, not shipped. |
| `oracle/harness/color/` | Generated ICC profiles and pixels plus named, SHA-256-pinned Skia PNG/JPEG/WebP profile fixtures in the corpus source. | Generated profiles/pixels as above. Skia source files keep their individual notices; test-only, not shipped. |
| `oracle/harness/bmp-ico/` | Generated BMP/ICO/CUR byte streams plus BMP, ICO and CUR files staged from Chromium Blink test data and Skia image resources. | Generated cases as above. Imported Blink/Skia assets keep their individual notices; test-only, not shipped. |
| `oracle/harness/webp/` | Generated WebP streams plus fixture files copied from libwebp fuzz seeds, Skia image resources, TFLite testdata, Blink testing data and WebGPU CTS resources in pinned Chromium source. | Generated cases as above. Imported assets keep their own upstream notices and individual source terms; test-only, not shipped. |
| `oracle/harness/jxl/fixtures.py` and `oracle/harness/jxl/` | JPEG XL test files downloaded from the Web Platform Tests repository at revision `d8b153fad69fc3c4d51f8b69cead3634da0c7380`. | The pinned WPT [`LICENSE.md`](https://github.com/web-platform-tests/wpt/blob/d8b153fad69fc3c4d51f8b69cead3634da0c7380/LICENSE.md) is BSD-3-Clause; retain that notice and any per-file notice if fixtures are redistributed. The named fetch list and revision are the provenance record. Test-only, not shipped. |
| `oracle/harness/video/` | Deterministically generated H.264, VP8/VP9 and AV1 elementary streams, encoded by the pinned Chromium source toolchain; no separately sourced movie clip is declared by `corpus.py`. | Generated test bitstreams; patent questions for decoded standards remain as in the implementation table. Test-only, not shipped. |
| `oracle/harness/raster-2d/` and `oracle/harness/raster-2d/compositor/` | Local HTML/JSON scene descriptions and captures (`.ccpaint`, `.frame`, `.rgba`, `.png`) generated by this harness from those authored scenes and the pinned Chromium renderer. | Harness-authored inputs and generated oracle captures, with Chromium source code's BSD-3-Clause notice applying to copied capture code. Not product assets. If retained captures contain third-party source images, their origin must be recorded before redistribution; the checked-in provenance file describes the present generated capture set. |
| `vendor/img/codecs/webpkit/tests/fixtures/` | Tiny RGBA test patterns and encoded VP8 payloads (`checker`, `gradient`, `noise`) vendored from `joshuarli/img`'s pinned webpkit snapshot (`cc1311e`, recorded in `vendor/img/UPSTREAM.md`). The fixture generation tool/source is not recorded. | The webpkit package declares MIT OR Apache-2.0; retain that license. No separate asset notice is recorded. Test-only and not product assets. |
| `vendor/symphonia/symphonia-codec-aac/tests/fixtures/` | AAC layout/PCE test streams included in the vendored Symphonia source. | Upstream Symphonia test assets; check any per-file source notice in the pinned source before redistributing. Not used by the current AAC product route and not shipped. |
| `vendor/ruopus/src/celt/celt-recovery.opus-packets` and `vendor/rusty-aac/tests/regress/*` | Opus recovery packet fixture and five AAC regression bitstreams included with the vendored decoder sources. | Vendored with the source package under `ruopus`'s MIT AND BSD-3-Clause terms or `rusty_aac`'s Apache-2.0 terms, respectively. Retain those notices; test-only and not shipped. |
| Other `oracle/harness/*/` and `boxes/*/` paths | No additional media payload fixture class is declared by the media box specs at this revision; goldens are external blobs, not repository files. | Recheck this inventory when a new corpus source or checked-in payload is added. |

The media source corpus deliberately includes upstream and possible copyrighted
works for differential testing. Its use as a local test input does not itself
authorize republishing the bytes. In particular, `mozart.mp3` identifies a
composition but does not establish rights in the recording. Maintain source
notices next to any test corpus distribution; keep these fetched test assets out
of the shipped archive unless separately cleared.

## Selection and duplicate formats

| Format/function | Selected implementation in this tree | Other implementation status |
| --- | --- | --- |
| PCM, FLAC, MP3, Vorbis | Symphonia 0.6.1 (PCM/FLAC/MP3/Vorbis modules) | No second decoder selected. |
| Opus | ruopus 0.1.2 behind the Symphonia Opus adapter | Chromium's native libopus is not linked by the retained audio box. |
| AAC-LC | rusty_aac 2.0.1 | The vendored Symphonia AAC crate exists but is not in `crates/audio-decode/Cargo.toml`'s active dependencies. |
| H.264, VP8/VP9, AV1 | FFmpeg, libvpx and dav1d respectively, through the retained Chromium archives | No FFmpeg compatibility layer beyond the actual demux and H.264 callers; `rav1d`/`rav1e` are not current dependencies or archives. |
| PNG, WebP, GIF, BMP/ICO, JPEG decode/encode, SVG, JPEG XL | The local `img-*` codecs, `resvg`/`usvg`, and `jxl` as listed above | `Cargo.lock` has `png` 0.17.16 and 0.18.1. Manganese's direct PNG codec use is pinned to 0.18.1; 0.17.16 is a transitive graph duplicate, not a second direct format selection. Avoid adding another direct PNG stack. |
| Color and YUV | `crates/color` and `crates/yuv` ports | No alternative direct implementation selected. |

The K20 Rust-family preference is the play vendored Symphonia, `ruopus`, and
`rusty-aac`, plus focused OxideAV codec/container crates, with `rav1d` (or its
safe wrapper) for AV1 decode and `rav1e` for AV1 encode. The audio selections
are present and wired as above. No OxideAV, `rav1d`, or `rav1e` package is
currently pinned in this tree, so their exact package revisions and license
metadata remain to be recorded when those focused crates are chosen. The
current AV1 decoder is the Chromium `dav1d` object selected by the existing
video decision and archived in this tree. Keep it as the single active AV1
decoder until an authorized integration replaces it; do not ship it alongside
`rav1d` as a second decoder. `rav1e` would supply the separate encode role.

The version numbers and implementation wiring above are checked against the
current crate manifests, `Cargo.lock`, `crates/audio-decode/Cargo.toml`, the
video archive inventory, and the media harness source descriptions. The
registry package licenses are the `license` fields from the exact pinned crate
metadata; examples include [`jxl` 0.7.4](https://docs.rs/crate/jxl/0.7.4),
[`resvg` 0.45.1](https://docs.rs/crate/resvg/0.45.1),
[`usvg` 0.45.1](https://docs.rs/crate/usvg/0.45.1),
[`png` 0.18.1](https://docs.rs/crate/png/0.18.1), and
[`rustfft` 6.4.1](https://docs.rs/crate/rustfft/6.4.1). The lock file is not a
complete SBOM or a substitute for reading each included crate's actual license
and notice files when its version changes.

## Patent facts recorded for follow-up

- **H.264/AVC:** Via Licensing Alliance currently administers an AVC/H.264
  patent-portfolio program. The presence of a decoder in the binary does not
  establish whether a particular Manganese distribution or use is licensed.
- **AAC:** Via Licensing Alliance's AAC program describes essential patent
  portfolios and also notes bilateral licensing. No Manganese license is
  recorded.
- **MP3:** Fraunhofer IIS states that the Technicolor/Fraunhofer licensing
  program for certain MP3-related patents/software terminated on 2017-04-23.
  This reports that program only and does not decide patent status for every
  patent, territory, or implementation.
- **Opus and libyuv:** The retained source trees include express patent grants
  with their own scope and termination terms; preserve those source notices.
- **VP8/VP9, AV1, JPEG XL and image formats:** Preserve any patent-grant text
  bundled with the exact retained source revision. This inventory makes no
  general clearance claim for these formats.

References: [Via AVC/H.264 program](https://www.via-la.com/licensing-programs/avc-h-264/),
[Via AAC program](https://www.via-la.com/licensing-programs/aac/),
[Fraunhofer MP3 history](https://www.iis.fraunhofer.de/en/ff/amm/consumer-electronics/mp3.html),
[Chromium third-party license practice](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/docs/adding_to_third_party.md).

No `make check` license-file guard was added: there is no existing cheap
mechanism in this tree that checks every vendored codec crate's license file.
