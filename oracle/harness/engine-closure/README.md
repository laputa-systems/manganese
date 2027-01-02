# E1 B, a reduced Ladybird test-web runtime

## Comparing the two amd64 Crabc pins

The [previous consumer pin](../engine-page/README.md#appliance-networking)
at `4b9bc66a` was 164,305,384 bytes. The [published browser](https://oci-blobs.17166969.xyz/sha256/6dca7b7386fd1b0ccb1e1c09d0f4b34a07bf635645ead6cdf6ca92cf9de403ba)
at `4efaac42` is 188,670,784 bytes. The increase is 24,365,400 bytes
(14.83%). These are file lengths. Resident memory depends on the workload.

| File bytes | Previous | Published | Change |
|---|---:|---:|---:|
| `.text` | 73,602,257 | 87,550,801 | 13,948,544 |
| Other bytes in load segments | 58,146,024 | 63,577,544 | 5,431,520 |
| Nonloaded `.strtab` and `.symtab` | 32,553,412 | 37,538,720 | 4,985,308 |
| Remaining file bytes outside load segments | 3,691 | 3,719 | 28 |

The largest identified contributor is the database engine used for
persistent cookies. Compare `crates/manganese/Cargo.toml` between the
two revisions. The browser enables cookie storage, which pulls in
`profile-cookies`, `sqlite` and Turso. Demangled text symbols naming
Turso cover 11,932,112 distinct bytes in the published file and zero
in the previous one. This includes generic code naming Turso types.
It leaves 2,016,432 bytes of net text growth outside those ranges.
Symbol attribution alone cannot establish the savings from removing
a dependency. The separate musl link map also lists the Turso archives.

On Threadripper set `old` to
`$HOME/.local/share/manganese/p1-6dca7b73/previous-crabc`
(SHA-256 `fd3b587161b43b2b0ad51a18ff2f64375cc3daefe842b40386bd3e4f3c5a05f5`)
and `new` to the published file. Verify the hashes. Compare the
nonoverlapping `PT_LOAD` file ranges and the three section sizes with
`llvm-readelf -lSW`. Count overlapping symbol ranges only once.

```sh
for file in "$old" "$new"; do
    sha256sum "$file"
    wc -c "$file"
    llvm-readelf -lSW "$file" | rg ' LOAD | (\.text|\.strtab|\.symtab) '
    llvm-nm --defined-only --numeric-sort --print-size --radix=d --demangle "$file" >"$TMPDIR/text.nm" || exit 1
    awk '$3 ~ /^[TtWw]$/ && $2+0 > 0 && /turso(_[[:alnum:]_]+)?::/ {
        start = $1+0
        stop = start+$2
        if (start < end) start = end
        if (stop > start) { bytes += stop-start; end = stop }
    } END { print bytes+0 }' "$TMPDIR/text.nm"
done
```

## Crabc browser link trace inventory

The native browser's `link.tsv` groups text sections from the native
`browser.map`; it does not enumerate the separate Crabc linker trace.
Inventory that trace and identify the supplied browser with:

```sh
agent-admit --memory-max 2G --wait 10m -- cpu-slot run --cpus 2 -- \
  python3 -B oracle/harness/engine-closure/link_trace.py \
  "$page/manganese-crabc" "$page/browser-crabc.trace" > "$TMPDIR/link-inputs.json"
```

JSON contains both input digests, every distinct absolute container path
and archive member, its observation count, and whether its container is
currently a regular file. Missing containers remain in the inventory;
permission errors and malformed or empty traces fail the command. An
archive's presence does not check whether the member is still present or
unchanged. A trace can include metadata, inspected or discarded inputs;
it is not an inventory of retained code. The supplied binary digest does
not prove the trace was produced by that binary. Capture and authenticate
that association separately. Paths and presence reflect the original
host and can change; retain output only after a successful exit.

For a new Crabc browser link, set
`MANGANESE_LINK_INPUTS="$TMPDIR/link-inputs"` in the environment of
`replay.sh --static-crabc-browser`. Use a fresh absolute path under
the checkout's writable scratch directory. The linker wrapper saves
each file before rustc removes its objects. It records the one-based
positions of same-named archive members and snapshots external objects
from thin archives. Repeated observations of a unique member share
one position. Verify the final executable after the build finishes.

```sh
agent-admit --memory-max 2G --wait 10m -- cpu-slot run --cpus 2 -- \
  python3 -B oracle/harness/engine-closure/link_trace.py \
  --verify "$TMPDIR/link-inputs" "$page/manganese-crabc" "$page/browser-crabc.trace"
```

Verification reads only the snapshots, executable and trace. In this
mode `container_present` refers to the snapshot. Keep the full directory
with the binary and trace outside scratch and record the SHA-256 of
`manifest.json` independently. Discard incomplete captures.

### Retained sections in the Crabc browser

With `MANGANESE_LINK_INPUTS` set, the pinned Crabc driver also requests
the mold map and garbage collection log. Both digests join the input
manifest. To report contributions from that same link, run

```sh
python3 -B oracle/harness/engine-closure/link_trace.py --sections \
    --verify "$TMPDIR/link-inputs" "$page/manganese-crabc" "$page/browser-crabc.trace"
```

The report checks the map against the ELF addresses and sizes and
counts nonoverlapping contributions to allocated sections. Compare
`attributed` with `size` for each output. Leave padding, merged strings
and linker-generated bytes without a named contribution unattributed.
Sections without file backing consume memory only. One archive member
can contribute bytes and lose other sections to garbage collection.
`discarded_only` lists inputs with explicit removal records and no
mapped bytes. `trace_only` lists inputs with neither. Duplicate names
share a total across the archive positions recorded in the manifest.

The development browser `96427caf` relinked from its saved inputs with
the same trace and executable bytes. Of 15,336 path/member pairs, 4,498
contributed 134,060,130 allocated bytes, 414 had only removal records
and 10,424 appeared only in the trace. Of 87,552,273 bytes of `.text`,
86,495,480 had an input attribution. This report applies to that link
alone. The musl browser has its own map.

For the published x86-64 `mng6-4efaac42/c` trial, the supplied binary
digest was `6dca7b7386fd1b0ccb1e1c09d0f4b34a07bf635645ead6cdf6ca92cf9de403ba`.
The trace had 15,338 observations and 15,336 distinct path/member pairs;
15,091 pairs had missing containers when inspected. The separate `d`
receipt recorded the same binary digest, but its trace has a different
digest and uses different scratch paths. This does not establish an
offline rebuild, license coverage, runtime resources or shipping closure.

This experiment repackages the [pinned musl build](../wpt/ladybird.rev)
without relinking it. On Threadripper the reduced filesystem passed the
same 21 local tests as the warm build. It kept 449,872,447 of 525,242,079
regular file bytes. Removing eight unused helper executables saved
46,174,792 bytes. The surviving LibWeb alone is 94,100,944 bytes.

## Embedded browser resources

Use the browser and generated atlas from the same build, together with the
Manganese and Ladybird sources used to produce it. For musl, use `host` and
`manganese` in place of `host-crabc` and `manganese-crabc`. Run on Threadripper
under `agent-admit` and `cpu-slot`.

```sh
page="$PWD/.work/tmp/engine-static/page"
set -- "$page/host-crabc"/x*/release/build/manganese/*/out/address.gray
test "$#" = 1 && test -f "$1" || exit 1
set -- "$page/manganese-crabc" "$LADYBIRD_ROOT" "$1"
tool=oracle/harness/engine-closure/resources.py
python3 -B "$tool" "$@" >"$TMPDIR/resources.json" || exit 1
python3 -B "$tool" "$@" --verify "$TMPDIR/resources.json"
```

Keep the report digest independently. The report binds the browser digest to
the first exact file offset, size, digest and notice source of each resource.
Replay rejects changes to the executable, source bytes, generated atlas or
extension script set. As a negative control, replace one byte in a copy of
the atlas and pass the copy as the third argument.

The storage candidates contained the same 21 resources across Crabc and musl.
These include two fonts, four user agent stylesheets, the address glyph atlas,
the public suffix list, the JPEG profile and twelve extension scripts. The
[JPEG profile provenance](../../../docs/media-licensing.md) remains unresolved.
Byte matches alone cannot establish attribution of compiled tables, ICU data
or other transformed resources, or prove that all shipped assets were found.

To check compiled resources too, collect these inputs from the static
replay before it removes its staging directory. Set `stage` to that
replay's `replay.*` directory, `source` to the checkout used to build
the browser and `inputs` to a new inventory directory. Use the same
three positional arguments and tool as above. The optional source
checkout supplies the extension scripts, suffix list and JPEG profile.

```sh
set -e
mkdir "$inputs"
ports="$stage/vcpkg/ports/x64-linux"
llvm-ar p "$ports/lib/libicudata.a" icudt78l_dat.o >"$inputs/icudt78l_dat.o"
cp "$ports/share/icu/copyright" "$inputs/icu-copyright"
cp "$stage/objects/Libraries/LibHTTP/CMakeFiles/LibHTTP.dir/HSTSPreloadData.cpp.o" "$inputs/"
cp "$LADYBIRD_ROOT/Build/release/Libraries/LibHTTP/HSTSPreloadData.cpp" "$inputs/"
cp "$LADYBIRD_ROOT/Build/caches/HSTSPreload/transport_security_state_static.json" "$inputs/"
set -- "$@" --source "$source" --compiled "$inputs"
python3 -B "$tool" "$@" >"$inputs/report.json"
python3 -B "$tool" "$@" --verify "$inputs/report.json"
```

The checker extracts three exact sections with `llvm-objcopy`. It binds
the two input objects, the generated preload source, Chromium list and
ICU notices to the report. A fresh inventory requires independent input
review. Replay compares the hashes with the saved report.

For the published `4efaac42` Crabc file, these sections contribute
27,687,488 bytes of ICU data, 1,410,416 bytes of HSTS names and 392,276
bytes of offsets. Verify the 24 matches in
`~/.local/share/manganese/assets-4efaac42/report.json` on Threadripper.
The inputs came from a clean replay at that revision. The original
build's temporary objects were discarded. This inventory still leaves
other generated tables and redistribution of the profile and preload
list unresolved.

For the amd64 browser at `4efaac42`, the URL generator also turns the
suffix list into two arrays. Keep the same arguments above and set
`page` to the replay's `.work/tmp/engine-static/page`. Extract the Rust
codegen unit from the standalone URL archive.

```sh
set -e
archive="$page/host/x86_64-unknown-linux-musl/release/libmanganese_url.a"
member=$(llvm-ar t "$archive" | rg '^manganese_url-.*[.]manganese_url[.].*-cgu[.]0[.]rcgu[.]o$')
llvm-ar p "$archive" "$member" >"$inputs/url.o"
python3 -B "$tool" "$@" --suffix-object "$inputs/url.o" >"$inputs/suffix.json"
python3 -B "$tool" "$@" --suffix-object "$inputs/url.o" --verify "$inputs/suffix.json"
```

The two relocated builds produced the same object. Its first two
anonymous read-only sections are the sorted names and 10,725 records
from [the suffix generator](../engine-page/suffix-index.rs). This
layout is specific to the pinned compiler and target. Each record has
a little-endian 32-bit start, a 16-bit length and two one-byte flags.
The checker requires consecutive ranges covering the names and matches
both complete arrays against the browser. The names occupy 144,543
bytes at file offset 17,341,966. The records occupy 85,800 bytes at
17,486,512. The 26-match report and controls are in
`~/.local/share/manganese/suffix-4efaac42`. Verify them there with
`sha256sum -c SHA256SUMS`. This adds two matches to the original
inventory and leaves the remaining provenance work open.

At `d877b4fe` also verify the two-column scalar table and seven
NUL-separated string tables in [the regex provider](#libunicode-character-properties).
Use the node-build checkout from the page build. Keep the atlas,
compiled inputs and URL object matched to that build.

```sh
digest=eb63a12439f3fd9199886808275900229a5638fb0ee88d3c3c528eca7b811e60
export_zip="$NODE_BUILD/build/cache/icu4x/icuexport-$digest.zip"
printf '%s  %s\n' "$digest" "$export_zip" | sha256sum -c - || exit 1
set -- "$@" --suffix-object "$inputs/url.o" --emoji-export "$export_zip"
python3 -B "$tool" "$@" >"$inputs/with-emoji.json" || exit 1
python3 -B "$tool" "$@" --verify "$inputs/with-emoji.json"
```

The checker reads the seven ICU 78.3 TOML properties directly from
the export with `jaq`. It validates the property IDs and scalar range
order, then locates the little-endian pairs and ordered UTF-8 strings.
The two scalar sets are identical and stored once. With 13 extension
scripts the two amd64 executables each matched 35 resources. Their
sizes, digests and notice references agree across runtimes. The eight
emoji tables account for 86,397 bytes. Verify the reports with
`sha256sum -cs SHA256` in `~/.local/share/manganese/assets-d877b4fe`
on Threadripper. Run `python3 -B -m unittest test_run.EmbeddedResources`
in this directory to check detection of changed ranges, a missing
separator and inconsistent source tables. The reports cover these
known resources. They leave the remaining generated data, JPEG profile
and preload list reviews open.

The `--keyword-values` option checks the five global CLDR inventories.
Use the header in `$page/inputs/Libraries/LibUnicode/keyword-values.h`
or regenerate it from the pinned node-build inputs. Keep the arguments
above, including the two optional inputs for the suffix and emoji tables.

```sh
set -e
sh oracle/harness/engine-page/keyword-values.sh "$NODE_BUILD" x86_64-unknown-linux-musl >"$inputs/keyword-values.h"
set -- "$@" --keyword-values "$inputs/keyword-values.h"
python3 -B "$tool" "$@" >"$inputs/with-keywords.json"
python3 -B "$tool" "$@" --verify "$inputs/with-keywords.json"
```

The checker binds the complete generated header to its replay digest.
It locates the five space-separated strings in each executable. The
report counts the entries in the stored data before any runtime filters.
For instance, the calendar list has 18 entries and the browser exposes
16 of them. On both `7ada7af8` browsers the five lists contain 906 locale
names, 18 calendars, 78 numbering systems, 307 currencies and 12
collations in 7,340 bytes. Both reports cover 40 resources. The checker
rejected a missing or changed header and a one-byte change to the
embedded locale list in either executable. Omitting the option preserves
the previous report. Verify the retained reports with `sha256sum -cs SHA256`
in `~/.local/share/manganese/keywords-7ada7af8`. Header verification
covers the input to the build. It does not locate each compiled entry
of the region-specific preference tables or approve redistribution.

## Reproduce

Use a clean checkout with the existing [test-web build](../wpt/README.md#local-browser-contracts)
at its **original physical path**. It has absolute library search paths.
From the Manganese root, set `LADYBIRD_ROOT` to the existing checkout.
The example uses the default path in the WPT instructions. No build,
fetch, service endpoint or downloads are needed.

```sh
export TMPDIR="$PWD/.work/tmp"
export LADYBIRD_ROOT="$TMPDIR/ladybird-1f8ec02"
agent-admit --memory-max 2G --wait 10m -- cpu-slot run --cpus 2 -- \
  python3 -B oracle/harness/engine-closure/run.py --ladybird "$LADYBIRD_ROOT"
```

This uses the Threadripper x86-64 musl host, its Python 3.14 including
cryptography, Git, readelf, strace, bubblewrap and the build's own Ninja.
The measured test-web SHA-256 was
`a53789b0fd5839ace5360f0860c6d2c99efda4f65c8351986c7fb2268f74bbef`.
The runner checks the Git revision, clean status and release COMMIT
before and after the replay. Those checks cannot authenticate ignored
build products. Compare the printed digest and the per-file inventory
when using another build.

A successful run prints its disposable `closure-*.verified` directory.
Each run starts fresh. The directory contains the reduced `root/`,
the records below and each run's inputs, output, test status and raw
traces where applicable. All paths in the inventory refer to their
original locations inside the namespace.

## What was measured

| Regular files | Kept files | Kept bytes | Omitted bytes |
| --- | ---: | ---: | ---: |
| test-web | 1 | 628,096 | 0 |
| libexec | 5 | 33,647,408 | 46,174,792 |
| Lagom shared libraries | 31 | 206,419,920 | 9,722,312 |
| Target dependency libraries including OpenSSL legacy provider | 51 | 105,413,660 | 7,609,662 |
| Ladybird resources, notices and fixture sources | 93 | 6,290,579 | 11,862,866 |
| Host ELF including musl and fixture Python | 84 | 93,265,520 | 0 |
| Host data including Python sources, fontconfig and certificates | 337 | 4,207,264 | 0 |
| Total | 602 | 449,872,447 | 75,369,632 |

`inventory.tsv` gives each path, group, decision, bytes, exact Ninja
path membership and SHA-256. The comparison pool includes the runner,
all release libexec files, top-level DSOs in release/lib and the dynamic
target lib directory, release/share, the four linked LibWeb test
directories excluding bytecode caches, and any additional retained files.
It charges the same observed host files to both sides. Logical sizes count
regular paths once and exclude aliases, directories, writable test data,
generated profiles and instrumentation. This is a defined candidate pool.
The unmodified build has no official package with that size.

* **Build.** `inputs.txt` records `ninja -t inputs test-web`. Normalizing
  paths gave 6,953 distinct paths including 57 static archives.
  `recorded.txt` lists 4,599 of those paths present as outputs in the
  release Ninja log, including 1,305 objects. The UA stylesheet compiler
  (6,150,048 bytes) is a build tool and excluded from both payloads.
  Ninja does not fully describe Rust transitive inputs or configure tools.
  An archive's code may survive in a linked library.
* **ELF.** `needed.json` records readelf DT_NEEDED edges for each
  executed image, mapped shared object and the musl loader. The runner
  has 15 direct dependencies. Traversal by SONAME from all executed
  images reached 103 of 172 ELF files including the roots.
  `additional.txt` lists the other 69, including 28 Python modules and
  both system and Ladybird libavcodec. These include dependencies of
  runtime-loaded modules. A DT_NEEDED walk alone would miss them.
  Data-only mappings matter for ICU. The two absent Lagom libraries
  were regex and XML.
* **Processes.** `observed.json` and per-task strace logs distinguish
  preopened helper descriptors from successful execve and execveat.
  With the default zygote the traces saw 15 process starts including
  the runner and non-thread forks. The runner executed net twice, gpu,
  render, media and video once each. Python executed three times for
  the fixture and multiprocessing. The reduced root omitted audio,
  camera, hub, image, probe, screen, symbolizer and webrtc. It still
  carries library code for several such features.
* **Shutdown.** The default runner can exit successfully while its
  renderer zygote dies by SIGKILL. This occurred in both roots. One
  repeat had 61 normal exits on the upstream runs and a killed zygote
  on the reduced run. The process armed a parent-death
  SIGKILL before exec and subsequently forked twice. No traced task sent
  it a kill signal. This is consistent with parent death. The reduced
  root also runs with `--disable-zygote`. That run executed render twice,
  started 12 processes, passed the same checks and recorded 60 normal
  task exits in the first comparison. The test requires every direct
  launch task to exit successfully and requires a final exit record in
  each trace. These checks cover normal completion of the local pages.
  Interruption and forced teardown still need separate qualification.

## Controls and boundaries

Two traced upstream profiles supply the union of successful file opens,
executions and file-backed library mappings. The reduction keeps opened
data, including the default theme, WebCompat.json, NotoEmoji, SerenitySans
and WPT test fonts. It copies the license files and rebuilds aliases for
retained targets. Each replay uses a new bubblewrap namespace including
private networking and a fresh writable work directory. Upstream mounts
the clean source/build and selected system directories read-only.
The traced reduced replay adds only tracer mounts to its read-only root.
The standalone replay and missing-library control use that root without
host libraries, source mounts or tracer. With the staged
`liblagom-webview.so.0` alias withheld, musl refused to start with exit
127 and named the missing library.

All positive runs checked the [19 local text pages](../wpt/local.json)
against expected values independently of test-web's rebaseline status.
A scripted page creates a green 64 by 31 pixel rectangle and must match
a static green reference and differ from a red one. This checks pixels
within each engine run. It does not compare screenshots across engines.

A separate video capability page extends this workload. It checks the
canPlayType result domain and an invalid type, without playback. Its
two-second dwell covers the pin's one-second delayed decoder query
after compositor discovery in LibWebView/Application.cpp. Shorter runs
without this page saw 13 or 14 starts depending on video helper startup.
A run with video but without this page kept 442,532,143 bytes. The extra
media helper costs 7,340,304 bytes. The extended experiment requires both
helpers to appear across upstream traces and again in the reduced trace.

All pages use local files. The runner itself starts its bundled fixture
listener even for these pages. Both sides explicitly use /usr/bin/python3
because a broken fixture interpreter can leave text tests reporting
success. The traced runs recorded 15 successful INET binds, zero INET
connect calls and the same mapped libraries. No external network or
fixture requests are needed. Fontconfig emitted warnings on both sides.

This is a workload-specific reduction. It does not establish minimality,
safe redistribution, a smaller compilation graph, fleet memory, speed,
sandbox qualification, real media support or the page protocol. Other
pages, fonts, optional drivers and dynamic loading paths may require
omitted files. The [embedded worker](../engine-page/README.md) runs a different workload.

## Ladybird digest and HMAC providers

The static page replay patches `LibCrypto` behind `sha_digest` and
`hmac_sign`. Graviola supplies SHA-256, SHA-384 and SHA-512. The SHA-1
and SHA-3 variants use RustCrypto with `SimpleHmac`, which accepts SHA-3's
digest interface. The browser workspace already pins the five additional
packages in the donor lockfile. The overlay leaves existing package
versions unchanged. Populate both Cargo caches before replay. The donor
build reads the browser's Git and registry sources offline with
`--locked`. The original Ladybird checkout stays unchanged.

For a differential test, run the following from Manganese with the same
`LADYBIRD_ROOT` and `TMPDIR` as the static page build. Only this comparison
appends [the reference calls](libcrypto.rs) to the temporary crate. It
links the donor's dynamic libcrypto to run the original implementations.
The test compares 91 digests and 728 tags over seven algorithms, thirteen
message lengths and eight key lengths including zero.

The second overlay uses RustCrypto HKDF and PBKDF2 with the same
seven hash choices, `subtle` for equality and `zeroize` for secret
buffers including spare capacity. It uses `tiny-keccak` for cSHAKE and
KMAC because the pinned SHA-3 library lacks both interfaces. The added
lock entries are pbkdf2 0.13.0, tiny-keccak 2.0.2 and crunchy 0.2.4.
[Derivation tests](derivation.rs) compare 266 HKDF and 336 PBKDF2
results, including rejections. [cSHAKE and KMAC tests](xof.rs) exercise
binary inputs, key limits and output lengths against the original donor
functions. Only the test build compiles the old OpenSSL MAC wrapper.

The [CBC and CTR overlay](../engine-page/aes-stream.patch) reuses four
RustCrypto packages already in the donor lock. Graviola supports raw CBC
with 128- and 256-bit keys. RustCrypto supplies AES-192, the padding
operations and CTR. Ladybird still owns the counter width and wrap
rules. The [reference comparison](aes-stream.rs) checks both directions,
all three key widths, padded and unpadded input, rejected inputs and
CTR widths from 1 to 128. Only the extracted reference module retains
the unused GCM, OCB and KW variants of its original mode enum.

The [ChaCha20-Poly1305 overlay](../engine-page/chacha20-poly1305.patch)
uses the pinned Graviola authenticated cipher. The [interoperability
test](chacha20-poly1305.rs) compares complete records, opens each
provider’s output with the other, and checks rejection of altered tags,
short inputs and invalid key and nonce lengths. The browser entry point
uses the `raw-secret` import format, a 12-byte IV and a 128-bit tag.

The [GCM and key wrap overlay](../engine-page/aes-aead.patch) shares
the native WebCrypto crate’s private block, GCM and RFC 3394 code.
Graviola handles 128- and 256-bit keys with a 12-byte nonce and a full
GCM tag. Other donor parameters use the same RustCrypto primitives as
the native crate. Its public key import and generation policies stay
unchanged. [Compare against the donor](aes-aead.rs) with all three key
sizes, truncated tags and varied IVs. The LibCrypto boundary retains
the provider’s 128-byte IV limit and empty key wrap update behavior.

The [OCB overlay](../engine-page/ocb-provider.patch) uses the
detached-tag API in [oxi-ssl-symm 1.0.0](https://docs.rs/oxi-ssl-symm/1.0.0/oxi_ssl_symm/struct.AesOcb.html)
(Apache-2.0). This Rust crate adds no native library. Its two
dependencies are already in the browser lock. Move the donor overlay
to the browser's zeroize 1.9.2. Cache the crate with
`cargo info --registry crates-io oxi-ssl-symm@1.0.0` before the
offline replay. Neither the pinned Graviola nor RustCrypto's ocb3
covers all 15 nonce lengths. Do not pad or remap short nonces.

Compare decrypted and encrypted bytes with the donor for all three
AES key sizes, 1–15 byte IVs, 64-, 96- and 128-bit tags and eight
message and additional-data length pairs. Require rejection after
changing a tag on every record. Separately compare invalid parameters
and short ciphertexts. The [runtime journey](../engine-page/journey.py)
crosses the browser bindings for 45 of these combinations, plus the
Ed448 context limit. These checks cover interoperability. Independent
provider review is still required before release.

The [Argon2 overlay](../engine-page/argon2.patch) uses the unchanged
`hash_into_with_ad` API of `argon2-rust` 1.1.0 (MIT). Populate the host
registry with `cargo info argon2-rust@1.1.0` before going offline.
The lock adds only this package and reuses `memchr` 2.8.4. Enable
memory wiping and leave the thread pool and default features off.
Keep version 19 and one thread even for multiple lanes. The
[donor comparison](argon2.rs) exercises 990 combinations across all
three variants, including invalid costs, partial memory segments,
empty and binary inputs and up to 1,024 associated bytes. RustCrypto
`argon2` 0.6.0 limits its parameter to 32 associated bytes. The donor
accepts longer input. Only tests retain the OpenSSL KDF wrapper.

Compare `deriveBits` in each browser against the previous build. Use
`raw-secret` keys of 16 bytes, 256 output bits, an eight-byte nonce,
two passes, two lanes and 32 KiB. Fill each byte string with ascending
bytes from zero, wrapping at 256. For each variant compare four
derivations and five refusals. Derive with no optional fields, with
a 12-byte secret and 32 associated bytes, with just 1,024 associated
bytes and with one lane at 8 KiB. Reject version 18, zero lanes, 15
KiB, zero passes and seven-byte nonces individually. This checks
interoperability only. The library reports no independent third-party
security audit. Keep review and deployment approval separate.

The [OKP overlay](../engine-page/okp.patch) uses Graviola's signing
and static agreement keys for Ed25519 and X25519. Public imports
retain the 32-byte encoding. Ed25519 checks it at verification and
keeps the upstream Web Crypto rejection rules. The key handles
distinguish private and public material without changing the stored
tags, bytes or public API. [The comparison](okp.rs) checks raw key
lengths, generation, stored-key round trips, DER, signatures and
shared secrets against the donor.

The [448-bit key overlay](../engine-page/okp448-provider.patch) uses
RustCrypto's Ed448 signing and X448 static agreement APIs. The private
X448 handle retains the original bytes in zeroizing storage. Rebuilding
a key from the library's normalized form would change subsequent
exports. Check the peer at agreement and the Ed448 encoding at
verification. Compare signatures with empty, application and 255-byte
contexts, including a mismatch, and round-trip imported private bytes.

Graviola supplies neither operation at this pin. The four additional
locked crates are ed448 0.5.0, ed448-goldilocks 0.14.0-pre.15,
hash2curve 0.14.0 and x448 0.14.0-pre.12. These prerelease providers
are development candidates pending independent cryptographic review
and a decision on release dependencies.

Generation imports fresh private bytes through the same API as
PKCS#8. It asks LibCrypto for the seed. In the static page build
the [existing page entropy adapter](../engine-page/page-entropy.patch)
draws from the renderer's OS-seeded generator. Both the original
OpenSSL generator and Graviola's system RNG need OS access that the
renderer gives up. The standalone comparison uses the donor's entropy
source. Run the [runtime case](../engine-page/journey.py) in each
confined browser. It generates two pairs for each curve and checks
for distinct public encodings, extracts each public key from its
private key and verifies a signature or compares both sides of an
agreement.

```sh
cpu-slot run --cpus 2 -- agent-admit --memory-max 384M --pids-max 128 -- \
    unshare -Urn python3 -B oracle/harness/engine-page/journey.py \
    --limits delegated --browser "$browser" --case runtime
```

The [ML provider](../engine-page/ml-provider.rs) adapts Ladybird's
existing [ML-DSA and ML-KEM entry points](../engine-page/ml-provider.patch)
to the same RustCrypto versions as `crates/web-crypto`. It uses the
high-level interfaces for all three parameter sets of each algorithm.
A boxed key retains its type and the renderer supplies randomness
through the same AK function as the other confined users. The key
store still needs all three buffers, including the expansion, and
imports with both forms still check the expansion against the seed.
RustCrypto deprecates these two expansion exports. Remove them only
when both the stored format and the combined PKCS#8 check allow it.

The [comparison](ml.rs) uses the original provider for the opposite
side of each signature and encapsulation. It checks generated and
imported keys, all stored buffers, DER, context handling, public
key use and wrong lengths. The standalone process supplies the AK
random word from the test provider. The browser `runtime` case uses
the real renderer. At `ef6425ce` all six runtime operations returned
`OperationError`.

[Hybrid KEMs](../engine-page/hybrid.patch) reuse the same page random
source, SHA3-256 and cSHAKE256 with empty name and customization for
SHAKE256. Ladybird still owns the key derivation, wire formats and
combiner.
The [exchange test](hybrid.rs) runs in both the original LibCrypto
and the replacement. Each reads the other's six fixtures, covering
two fixed seeds for each of MLKEM768-P256, MLKEM768-X25519 and
MLKEM1024-P384. Compare the public key and the hash of the
decapsulated secret. Exercise stored keys, generated pairs and
invalid lengths in both processes.

[EC keys](../engine-page/ec-provider.patch) use the existing Ladybird
interfaces, uncompressed points and stored buffers. The [adapter](../engine-page/ec-provider.rs)
uses Graviola for P-256 and P-384 key agreement. Ladybird passes
precomputed digests to ECDSA, while Graviola signs messages. RustCrypto
handles those digests and the P-521 keys and agreement. EC and ML both
use the [page generator](../engine-page/page-rng.rs) in confinement.
The [key envelope overlay](../engine-page/der-provider.patch) handles
the Web Crypto DER formats. The separate XPI verifier uses OpenSSL.

The two curve packages in the donor lock stay at 0.14.0. The additional
RustCrypto `p521` 0.14.1 crate requires `ecdsa` 0.17.1. Both use the
Apache-2.0 or MIT license. These are the only new or changed registry
packages in this overlay. Populate the same Cargo registry as the
other host inputs before disconnecting.

```sh
cargo info p521@0.14.1
cargo info ecdsa@0.17.1
```

The [EC checks](ec.rs) exchange the public and private encodings of
synthetic keys, a shared secret digest and signatures over 20, 32, 48
and 64 byte digests in both directions. Each side checks imported,
generated and restored handles, compressed points, rejected scalar
values, key/curve mismatches and incorrect signatures.

The [RSA overlay](../engine-page/rsa-provider.patch) uses RustCrypto
through its public key constructors, signing and blinded decryption
APIs, and the renderer's existing random source. Web Crypto needs
OAEP with arbitrary binary labels, configurable PSS salt lengths,
and the existing key import and storage formats. The pinned Graviola
API alone does not expose this combination. The donor lock adds
only rsa 0.10.0, crypto-primes 0.7.2 and pkcs1 0.8.0, with the same
versions and checksums as the browser workspace. Leave the system
random source, default features and hazmat APIs disabled for this
dependency.

The [RSA comparison](rsa.rs) imports the workspace's Hydrogen test
key. It checks storage order, JWK integers, PKCS#8 and SPKI, three
Hydrogen operations and a generated 2048-bit pair. Exchange OAEP
ciphertexts, PKCS#1 v1.5 signatures and PSS signatures at two salt
lengths across the separate builds for all seven digest algorithms.
Reject mismatched labels, changed messages, incorrect lengths and
inconsistent CRT components. Check the confined renderer separately
with the runtime journey on both browsers.

RustCrypto's checked generation API has a 1024-bit minimum and a
limited range of public exponents. Retain the upstream input validation
and surface a provider refusal as an operation failure. The 2048-bit
tests do not establish equivalence across the donor's entire legacy
input range. Keep that compatibility check and independent review
open before promotion.

The [key envelope overlay](../engine-page/der-provider.patch) keeps
LibCrypto's key handles and Web Crypto import API. It decodes SPKI
and SEC 1 using spki 0.8.1 and sec1 0.8.1 from the existing lock.
The two direct dependency edges introduce no new packages. The general PKCS#8 decoder also accepts
OneAsymmetricKey extensions. Use the same library's borrowed DER
reader for the narrower version-zero PrivateKeyInfo grammar and
check the order of both attribute sets before discarding them.
Keep the distinction between a valid prefix and complete input.
An unsupported algorithm fails import. ML-KEM public material is
checked at use, as in the pinned donor.

The [envelope checks](key-info.rs) run against both implementations
for all twelve supported algorithm identifiers. They cover trailing
input, truncated structures, empty and populated attributes, EC keys
with and without embedded parameters and compressed or uncompressed
points, the Hydrogen RSA pair and the six module-lattice key types.
The unmodified provider runs six tests and the replacement runs 28
in each direction. This comparison does not cover XPI certificates.

Compare the donor and replacement providers outside confinement.

```sh
(
set -eu
patches=$PWD/oracle/harness/engine-page
project=$PWD
. oracle/harness/wpt/linux/rust.sh
host_cargo=${CARGO_HOME:-$HOME/.cargo}
copy=$(mktemp -d "$TMPDIR/libcrypto.XXXXXXXX")
cd "$LADYBIRD_ROOT"
lib=Libraries/LibCrypto/Rust
mkdir -p "$copy/$lib/src"
cp Cargo.lock "$copy/"
cp "$lib/Cargo.toml" "$copy/$lib/"
mkdir -p "$copy/Libraries/LibWebView/Rust"
cp Libraries/LibWebView/Rust/Cargo.toml "$copy/Libraries/LibWebView/Rust/"
for file in lib openssl key sys ml hybrid ec rsa key_info der; do cp "$lib/src/$file.rs" "$copy/$lib/src/"; done
patch --batch --forward -F0 -d "$copy" -p1 <"$patches/graviola.patch"
patch --batch --forward -F0 -d "$copy" -p1 <"$patches/derivation.patch"
patch --batch --forward -F0 -d "$copy" -p1 <"$patches/aes-stream.patch"
patch --batch --forward -F0 -d "$copy" -p1 <"$patches/chacha20-poly1305.patch"
patch --batch --forward -F0 -d "$copy" -p1 <"$patches/aes-aead.patch"
patch --batch --forward -F0 -d "$copy" -p1 <"$patches/argon2.patch"
patch --batch --forward -F0 -d "$copy" -p1 <"$patches/okp.patch"
patch --batch --forward -F0 -d "$copy" -p1 <"$patches/ml-provider.patch"
patch --batch --forward -F0 -d "$copy" -p1 <"$patches/hybrid.patch"
patch --batch --forward -F0 -d "$copy" -p1 <"$patches/ec-provider.patch"
patch --batch --forward -F0 -d "$copy" -p1 <"$patches/rsa-provider.patch"
patch --batch --forward -F0 -d "$copy" -p1 <"$patches/der-provider.patch"
patch --batch --forward -F0 -d "$copy" -p1 <"$patches/okp448-provider.patch"
patch --batch --forward -F0 -d "$copy" -p1 <"$patches/ocb-provider.patch"
cp "$patches/ml-provider.rs" "$patches/ec-provider.rs" "$patches/page-rng.rs" "$copy/$lib/src/"
mkdir -p "$copy/AK/Rust/src"
awk '/^--- a\// { emit = ($2 == "a/AK/Rust/src/lib.rs") } emit' "$patches/page-entropy.patch" >"$copy/random.patch"
patch --batch --forward -F0 -o "$copy/AK/Rust/src/lib.rs" AK/Rust/src/lib.rs <"$copy/random.patch"
awk '/^--- a\// { emit = ($2 == "a/Libraries/LibCrypto/Rust/src/lib.rs") } emit' "$patches/page-entropy.patch" >"$copy/entropy.patch"
patch --batch --forward -F0 -d "$copy" -p1 <"$copy/entropy.patch"
cp "$patches/../../../crates/web-crypto/src/aes_block.rs" "$patches/../../../crates/web-crypto/src/aes_gcm_parameters.rs" "$copy/$lib/src/"
{
    echo '#[cfg(test)] mod donor { use super::*; use openssl::{octet_string_parameter, uint_parameter, utf8_parameter}; use core::ffi::c_uint;'
    awk '/^pub fn hkdf_derive_key\(/{copy=1}
         /^pub fn timing_safe_compare\(/{copy=0}
         /^pub fn kmac_validate_parameters\(/{copy=1}
         /^pub fn argon2_validate_parameters\(/{copy=0}
         /^pub fn argon2_derive_key\(/{copy=1}
         /^impl OkpCurve /{copy=0}
         copy' "$lib/src/lib.rs"
    echo '}'
    for file in libcrypto derivation xof aes-stream chacha20-poly1305 aes-aead argon2 okp ml provider-mode hybrid ec rsa key-info; do cat "$patches/../engine-closure/$file.rs"; done
} >>"$copy/$lib/src/lib.rs"
original=$(mktemp -d "$TMPDIR/original.XXXXXXXX")
mkdir -p "$original/$lib/src"
cat "$lib/src/lib.rs" "$patches/../engine-closure/provider-mode.rs" "$patches/../engine-closure/hybrid.rs" "$patches/../engine-closure/ec.rs" "$patches/../engine-closure/rsa.rs" "$patches/../engine-closure/key-info.rs" >"$original/$lib/src/lib.rs"
deps=$PWD/Build/release-deps/x64-linux-dynamic
export LD_LIBRARY_PATH="$deps/lib" CARGO_HOME="$PWD/Build/caches/cargo"
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 RUSTC_WRAPPER=
export RUSTFLAGS="-Ctarget-feature=-crt-static -Lnative=$deps/lib -Clink-arg=-lcrypto"
export LADYBIRD_LINKS_AK=1 LADYBIRD_STATIC_FLY_STRINGS="$PWD/Build/release/AK/Utf16StaticFlyStrings.rs"
export LLVM_LIBC_INCLUDE_DIR="$deps/include/llvm-libc"
export LADYBIRD_PYTHON="$HOME/.local/share/uv/python/cpython-3.13-linux-x86_64-musl/bin/python3.13"
compare() {
    export CARGO_TARGET_DIR="$TMPDIR/crypto-test-$1" PROVIDER_MODE=$3 PROVIDER_VECTORS=$4
    agent-admit --memory-max 2200M --wait 16m -- cpu-slot run --cpus 2 -- \
    bwrap --die-with-parent --unshare-user --unshare-net --ro-bind / / --proc /proc --dev /dev \
    --bind "$TMPDIR" "$TMPDIR" --overlay-src "$PWD" --overlay-src "$2" --ro-overlay "$PWD" \
    --ro-bind "$host_cargo/git" "$CARGO_HOME/git" \
    --overlay-src "$CARGO_HOME/registry" --overlay-src "$host_cargo/registry" --ro-overlay "$CARGO_HOME/registry" \
    --chdir "$PWD" -- cargo test -j2 --target x86_64-unknown-linux-musl --offline --locked \
    --lib --no-default-features -p libcrypto_rust

}
vectors=$(mktemp -d "$TMPDIR/vectors.XXXXXXXX")
export RSA_ANCHOR="$vectors/fixture"
mkdir "$vectors/donor" "$vectors/replacement" "$RSA_ANCHOR"
for field in pkcs8 spki oaep pkcs1 message label pss; do
    jaq -er --arg field "$field" '.[$field]' "$patches/../../../crates/web-crypto/tests/data/rsa-hydrogen.json" >"$vectors/hex"
    xxd -r -p "$vectors/hex" "$RSA_ANCHOR/$field"
done
compare donor "$original" write "$vectors/donor"
compare replacement "$copy" read "$vectors/donor"
compare replacement "$copy" write "$vectors/replacement"
compare donor "$original" read "$vectors/replacement"
)
```

For each unstripped browser, inspect the retained entry points separately
from the complete archive inventory.

```sh
symbols=$(llvm-nm -j "$browser" | rg 'libcrypto_rust.*(sha_digest|hmac_sign|hkdf_derive_key|pbkdf2_derive_key|cshake_digest|kmac_sign|aes_cbc_cipher|aes_cbc_cipher_without_padding|aes_ctr_cipher|chacha20_poly1305_cipher|aes_kw_cipher|aes_gcm_cipher|argon2_derive_key)$' | paste -sd, -)
test -n "$symbols"
llvm-objdump -d --disassemble-symbols="$symbols" "$browser"
```

Replay [the loopback WebCrypto fixture](../web-crypto/fixture.js) via
`Runtime.evaluate` with promise resolution on each browser. Compare all
fields with the previous build, including a rejected HMAC verification.
Only the separately selected donor WebView consumes the XPI
certificate API. Its Cargo dependency enables `webview-xpi`, retaining
the original verifier. The embedded page build excludes WebView.
Only the comparison tests and WebView compile OpenSSL bindings.
Check the final browser symbols and both link inventories even when
the differential tests pass.

For the additional CBC and CTR comparison, import raw keys with both
usages and lengths of 128, 192 and 256 bits. Use bytes starting at zero
and increasing by one for each key, the 16-byte IV or counter and each
message. Set the CTR length to 64. Compare the complete encrypted bytes
at input lengths 0, 1, 16, 31 and 48 and decrypt each back to the input.
Require `OperationError` for a 17-byte input with a 15-byte CBC IV or
a zero-bit CTR length. These are deterministic test inputs only.

The static browsers built at `0833e37f` matched all 51 fields from
`58fef56c` and passed all 103 [browser journeys](../engine-page/README.md).
The Crabc SHA-256 was `1210df6e400f3f500abe8e091b73ddf9f214ddea4b184501d4408b96d1f4188d`
and the musl SHA-256 was `d1a7f7c465f961e6a115a5c40655b3961fea66f457cf1a7757bbb221b3233978`.
The eight retained provider entry points had no direct OpenSSL calls.
The full browser still links OpenSSL.

For ChaCha20-Poly1305, import 32 successive bytes starting at zero.
Encrypt and decrypt successive bytes starting at zero at lengths
0, 1, 15, 16, 17, 63, 64, 65 and 257. Use the same sequence for
a 12-byte IV, replacing the final byte with the input length modulo
251. For nonempty messages, set a 128-bit tag and use the sequence of
length `input.length % 31` as additional data. Compare every ciphertext
and require `OperationError` for an 11-byte IV or a 96-bit tag.

At `4ceb2f35` these 11 results and the original 51 matched `0833e37f`
on Crabc (`d482e31a7d0e0d0330f09f27e3a059d086ea32d8a40044aa080b23c038582415`)
and musl (`2f79fbfcc4dd96ca19eecf8e329c35c8ee6e04896b288783b4634d1f28b3d5d0`).
Each passed all 103 journeys. The nine inspected Rust entry points
had no direct OpenSSL calls. Both binaries retained `EVP_PKEY_new`,
`OSSL_PROVIDER_load`, `manganese_unicode_normalize` and `manganese_utf16_casing`.

For the GCM and key wrap browser comparison, use 16-, 24- and
32-byte keys of ascending bytes from zero. Encrypt 17 ascending
bytes with 11 ascending bytes of additional data. Use ascending IVs
of 8, 12 and 20 bytes, setting the first byte to the tag length in
bits (32, 64, 96, 104, 112, 120 or 128). Check the plaintext after
decryption and compare all 63 records. Wrap each size of extractable
raw GCM key filled in reverse order with each size of wrapping key.
Compare the nine wrapped records and re-export the unwrapped keys.
Altering the first wrapped byte must produce nine `OperationError` results.

At `afa1ca50`, all 143 WebCrypto fields matched `4ceb2f35`. Crabc
(`2ba62fd39dae4ca51ba4780d413358795ebcb825886fdf2178ef314be8711490`)
and musl
(`d46380e676c9b9ef0db7bc5c512383838f0b43906c78b3a48bb24e8e0baed59d`)
each passed 103 journeys. Eleven retained entry points showed no
direct OpenSSL calls. The musl link map still counted 3,461,957
text bytes from `libcrypto.a`. The Crabc trace still listed 1,063
distinct archive members before section collection. Both defined
`EVP_PKEY_new` and `OSSL_PROVIDER_load`.

Both browsers defined `manganese_unicode_general_category`,
`manganese_unicode_binary_property`, `manganese_utf8_casing`,
`manganese_utf16_casing` and `manganese_unicode_normalize`.
On musl the text attributed to `libicuuc.a` changed from 644,546
bytes to 639,807, and `libicui18n.a` stayed at 1,196,350. The
Crabc trace included 202, 254 and one member of `libicuuc.a`,
`libicui18n.a` and `libicudata.a` respectively. The isolated H07
casing and normalization comparison still passed all 12,150 fields.
The full replay still failed on both runtimes.

### Combined amd64 browser check

The static replay at `ef6425ce` produced Crabc
`e99dbec778e6a42ddb18d3cb6596c124fc7580d9e52dac82bb1d312dbc8a26fe`
and musl
`3df80c70ae279469dab96ab7b2a69169c93248e1f4ec818757dc277128d4af1f`.
The collector passed 168 cases and two small-cage cases. Each browser
passed 103 journeys and all 178 required web contracts in both profiles.
Use the [static replay](../engine-page/README.md), then run
`journey.py --all-cases` and `sample.py --contracts --engine ../vanadium`
with each `--browser` under the documented limits.

Compare with `afa1ca50` through the same secure loopback page. The 143
previous WebCrypto fields, 27 Argon2 fields and 68 deterministic OKP
fields matched on each runtime. The four generation checks failed with
`OperationError` on both controls and passed on both candidates. Exercise
the four key types with PKCS#8 test inputs containing consecutive bytes
starting at zero. Check raw and SPKI public exports, JWK and PKCS#8
round trips, and refusal of short public and truncated private imports.
Sign messages of 0, 1 and 257 bytes, verify and test a different message
and a short signature. For agreement use a second test input starting
at one, compare results in both directions at 8, 127 and full length,
then check overlong requests and an all-zero public input. The confined
generation test uses fresh keys. See [the runtime journey](../engine-page/journey.py).

For `Intl.ListFormat`, compare UTF-16 units and the ordered part types
and values for all nine style and type combinations in en, en-GB, de,
es, he, ar, fa, hi, ja, zh-Hant-HK, th and ta. Use twelve lists covering
empty, repeated and empty-string elements, contextual Spanish and
Hebrew joins, mixed scripts, embedded NULs and lone surrogates. For
`Intl.Segmenter` compare grapheme indices, text and `containing` at each
code unit on nine strings per locale, including CRLF, flags, combining
marks, a conjunct, emoji sequences and lone surrogates. The candidates
matched all 1,296 list and 108 grapheme cases. Both matched the 12,150
isolated H07 fields. Full H07 remained at 12,928/21,850 on musl and
exceeded the Crabc renderer memory limit after the holdout batch.

The [retained section check](#retained-sections-in-the-crabc-browser)
and `native.sh` matched the Crabc inputs to 15 vcpkg archives. The
node-build archive is a separate input. Its pinned SHA-256 appears
in [replay.sh](../engine-page/replay.sh).

| Crabc archive | Extracted members | Retained members | Retained .text bytes | All retained bytes |
|---|---:|---:|---:|---:|
| libcrypto.a | 1,063 | 874 | 3,461,957 | 4,331,369 |
| libicudata.a | 1 | 1 | 0 | 27,687,488 |
| libicui18n.a | 254 | 189 | 1,196,306 | 1,347,713 |
| libicuuc.a | 202 | 132 | 639,807 | 1,049,881 |
| libnode_icu4x.a | 503 | 43 | 95,125 | 4,075,392 |

Neither runtime had direct OpenSSL references in the twelve inspected
entry points above. Both still defined `EVP_PKEY_new` and
`OSSL_PROVIDER_load`. On Threadripper, verify the saved binaries,
trace and comparison records, then verify the captured inputs against
the trace and the packages.

```sh
d="$HOME/.local/share/manganese/providers-ef6425ce"
(cd "$d" && sha256sum -c SHA256)
sh oracle/harness/engine-closure/native.sh "$d" "$d/node-static.log" \
    "$LADYBIRD_ROOT/Build/caches/vcpkg-binary-cache" >"$TMPDIR/checked.tsv"
cmp "$TMPDIR/checked.tsv" "$d/native.tsv"
```

### Integrated key and text providers

The static replay at `abe245e2` produced these development binaries.

| Runtime | Bytes | SHA-256 |
|---|---:|---|
| Crabc | 201,047,512 | `bd36d2f5d86aabb12579a41015b2629280f1303f435c5681ee11ed87a438c86e` |
| musl | 200,612,776 | `2e59cfb73594e3434165bf165971ecb9a9e00138b67b7c9e2e01375949885a19` |

Use the same [static replay and browser checks](#combined-amd64-browser-check)
as for `ef6425ce`. The Rust graph needed explicit `core::fmt::Result`
return types for two HTML accessibility output callbacks. Remove
[that overlay](../engine-page/accessibility-format.patch) once the
unmodified callbacks compile in the same graph on both targets.
Kache fell back to local compiler execution during the build.

Both browsers passed all 103 journeys and all 178 required documents
in both profiles. The 407 WebCrypto fields matched across runtimes.
Against `ef6425ce`, 314 matched, including all 242 earlier fields.
The following counts refer to observations in each browser. A fix is
a change from `OperationError` to a successful check. Extra fields are
checks that ran only after a preceding operation succeeded.

| Algorithm family | Control fields | Candidate fields | Fixes | Extra fields |
|---|---:|---:|---:|---:|
| EC | 42 | 42 | 18 | 0 |
| Hybrid | 9 | 27 | 6 | 18 |
| ML-DSA and ML-KEM | 57 | 96 | 12 | 39 |

Use [the runtime journey](../engine-page/journey.py) for the confined
operations and the donor comparisons above for wire interchange.
Keep negative results for invalid encapsulation keys, short ciphertexts
and overlong contexts. The 1,404 list and grapheme cases and the 12,150
isolated H07 text fields still matched. Full H07 remained at
12,928/21,850 on musl, with 545/786 explicit en-US cases. Crabc again
hit the renderer memory limit after the holdout batch.

The 15 vcpkg archive identities were verified against the link inputs.
The five archive rows in the previous table are unchanged. Both OpenSSL
and ICU4C remain linked. The absence of direct OpenSSL calls at the
twelve inspected entry points does not clear that gate. Verify the
retained evidence on Threadripper from this checkout.

```sh
d="$HOME/.local/share/manganese/providers-abe245e2"
(cd "$d" && sha256sum -c SHA256)
TMPDIR="$d" sh "$d/verify-fields.sh"
sh oracle/harness/engine-closure/native.sh "$d" "$d/layout-static.log" \
    "$LADYBIRD_ROOT/Build/caches/vcpkg-binary-cache" >"$TMPDIR/checked.tsv"
cmp "$TMPDIR/checked.tsv" "$d/native.tsv"
```

### Embedded browser without OpenSSL

The RSA and key-envelope build at `256506e9` was the control for
`6529f716`, which adds the 448-bit and OCB providers and drops the
OpenSSL inputs from the static page. These are development builds.
The [published opt-in executable](../../../docs/roadmap.md#status)
still contains OpenSSL. The separate donor WebView still uses its
XPI verifier.

| Source | Runtime | Bytes | SHA-256 |
|---|---|---:|---|
| `256506e9` | Crabc | 201,663,648 | `1cff3ba54e034412ffad41bb94790df2e1e474f48a016651db9595795ddfe9bd` |
| `256506e9` | musl | 201,233,136 | `4de9bf1dbf4b83105fdb32a957074b499f0a8f6d5542d5faa68a3bbb027ce773` |
| `6529f716` | Crabc | 195,338,664 | `7495181873e5c6ac91498ebad8aafc5e7c880685f2a3ecd49f3ebfbf3e37e3da` |
| `6529f716` | musl | 194,937,424 | `a04dfff60ebebfe38a65a27589827e6a06a3f94700cc14f0efe43620f930f2d3` |

Use the [same replay and browser checks](#combined-amd64-browser-check).
Both builds passed 103 journeys and all 178 protected documents in
both profiles on each runtime. Kache fell back to local compilation.
The 1,404 list and grapheme cases and 12,150 isolated H07 text fields
matched on both. Full H07 still hit the Crabc renderer limit. The
musl result was 12,928/21,850 including 545/786 explicit en-US cases.

At `256506e9` the original 407 Web Crypto observations matched
`abe245e2`. For each of RSA-PSS, RSASSA-PKCS1-v1_5 and RSA-OAEP,
use the [Hydrogen pair](../../../crates/web-crypto/tests/data/rsa-hydrogen.json)
with SHA-1, SHA-256, SHA-384 and SHA-512. Check DER and JWK round
trips, signing or decryption, and rejection of a truncated SPKI.
For SHA-256 also check the Hydrogen message and a fresh 2,048-bit
pair. The 24 valid imports and three generations that had failed now
passed. Twelve malformed imports still raised `DataError`. Another 39
checks could run, giving 66 successes and 12 expected errors.

At `6529f716` all 485 fields and 135 more OCB ciphertexts matched
`256506e9` on both runtimes. For the latter use the three all-zero
keys, IV lengths from 1 through 15 bytes and 64-, 96- and 128-bit
tags. Fill the IV with the tag length in bits and use
`[0, 9, 18, 255]` for both message and additional data. Decrypt each
result, flip one bit in the last byte and require `OperationError`.
The separate 1,080-record comparison and both directions of the
donor exchange passed. The WebView feature compiled separately.
A provider check still reported three deprecations for expanded
module-lattice key formats.

At `256506e9`, 874 of the 1,063 extracted `libcrypto.a` members
retained 3,461,957 text bytes. At `6529f716`, neither the Crabc
link inputs nor the musl map contained `libcrypto.a` or `libssl.a`.
All 924 page C++ objects were checked for direct references. The
[unstripped symbol checks](../engine-page/browser_linux.sh) passed for
both browsers and were repeated on both JavaScript shells. The new
[vcpkg inventory](native-6529f716.tsv) has 14 archives contributing
1,060 retained path/member pairs. Each use remains unreviewed.
The separate node-build archive contributes 43 retained members.
ICU4C remains, including 27,687,488 bytes of ICU data.

Verify the recorded comparisons and regenerate the package inventory
on Threadripper. Run the native step under the same admission as the
[link trace](#crabc-browser-link-trace-inventory).

```sh
set -eu
for rev in 256506e9 6529f716; do
    d="$HOME/.local/share/manganese/providers-$rev"
    (cd "$d" && sha256sum -cs SHA256)
    TMPDIR="$d" sh "$d/verify-fields.sh"
done
agent-admit --memory-max 2G -- cpu-slot run --cpus 2 -- \
    sh oracle/harness/engine-closure/native.sh "$d" "$d/ocb-static.log" \
    "$LADYBIRD_ROOT/Build/caches/vcpkg-binary-cache" >"$TMPDIR/checked.tsv"
cmp "$TMPDIR/checked.tsv" oracle/harness/engine-closure/native-6529f716.tsv
```

Release still requires provider review, including the prerelease
448-bit libraries, Argon2, legacy RSA inputs and the certificate
paths. Repeat the checks on the ARM64 browser and the exact candidate
proposed for publication.

### ICU4X comparisons still open

Compare pinned node-build `e4ffde30` with Ladybird's ICU 78.3
before selecting a replacement. The following probes did not
change the browser.

* Relative time matched 13,440 texts and partitions over 14 locales
  against the page's [group separator overlay](../engine-page/relative-parts.patch).
  Omitting the overlay changed 1,344 partitions. A wider probe using
  reconstructed numeric operands matched 1,985,280 cases over 940
  locales but differed in 10,126 of 2,210,880 cases after adding
  extreme inputs. With the seven plural operands read from the rounded
  ICU 78.3 decimal quantity, all 2,210,880 texts and partitions matched.
  This comparison used 940 locales, three styles, eight units, two
  numeric modes and 49 values. The group separator overlay was active.

  To check the rounding separately, convert the magnitude with
  `AK::convert_to_decimal_exponential_form`, round ties to even at
  three fractional places (six for US English POSIX), strip trailing
  fractional zeroes and retain the low 18 digits of the integer operand.
  Compare N, I, V, W, F, T and E with `DecimalQuantity::getPluralOperand`
  before comparing formatted parts. This reproduced the full set and
  matched 549,886 random and near-tie cases at each precision.

  To reproduce the numbering failure, append `-u-nu-<system>` to
  `en`, `ja`, `ar`, `hi`, `zh`, `fr-CH` and `sd` for each of the
  donor's 78 numbering systems. Compare long seconds with numeric
  display set to always, using 1234567.895, 1.5 and 0.0001. The
  original archive changed text and parts in 1,095 of 1,638 cases.
  An earlier probe with unsupported numbering tags terminated with
  SIGSEGV and is excluded. A separate raw alias and fallback probe
  had 19,323 differences in 91,728 comparisons. The operand check
  also reported 15,696 errors. Resolve the effective locale before
  attributing those differences to the producer.

  The [standalone producer experiment](https://github.com/laputa-systems/node-build/commit/2ee567d9f8d3ea190e7129c6bc79fd40c1ca1ce9)
  uses the number provider for decimals. Build `icu4x-archive` with
  `sh bootstrap/buildlib-tasks build.xsh icu4x-archive --target x86_64-unknown-linux-musl --jobs 3`.
  Link the same `tests/icu4x-witness.cc` against the original and
  candidate archives. The original failed the new exact-parts test.
  The candidate passed it for English mathematical bold and Swiss
  French and Sindhi fullwidth digits on both witness runs. The wider
  locale and target comparisons have not been repeated with it.
  Verify `SHA256` under `~/.local/share/manganese/relative-ecf2a1a3`
  for the probes and `relative-digits-2ee567d9` for the archive hashes,
  driver and both input corpora. The browser producer pin is unchanged.

* Word boundaries matched all 21,384 Unicode 17 cases (1,944 rows
  across eleven locale settings). The word-like flag differed 2,827
  times. A Myanmar sample changed the boundaries themselves. Across
  that corpus, targeted strings and every single UTF-16 unit there
  were 11 boundary changes and 3,335 flag-only changes in 87,063 cases.
* Adjacent code point comparisons matched 4,456,444 times across
  English, Japanese, Traditional Chinese and Thai. The producer
  rejected the empty locale and `not a tag` where the donor compared
  `a` before `b`. These comparisons do not cover substring search.
* The direct likely-subtag call differed on 34 maximizations and
  two minimizations over 18,673 inputs. Compare actual strings,
  including `und-Arab-KH` → `cja-Arab-KH`. The lengths are equal.
* Canonicalization matched all 906 installed locales. Of the 780,994
  [likely-subtag inputs](likely-subtags.jaq), LibJS accepted 778,204.
  The producer rejected 2,876 of those, including `abcde`. It returned
  different text for 13, all with the language `jaw`. The donor maps it
  to `jv`. The separate keyword probe showed why Ladybird preserves
  `en-u-ca-yes` while shortening `en-u-kn-yes` to `en-u-kn`. The producer
  shortens both. Preserve the distinction in `LocaleData::canonicalize`.
* Number formatting needs the locale resolved by LibJS and its
  conversion of the signed-zero operand. With those inputs the donor
  matched both interpreters at `6529f716` on all 6,336 records. The
  producer differed on 815 formatted strings and another 77 part
  sequences with equal strings. Compare the UTF-16 hex fields as bytes
  to preserve leading zeroes. Comparing the originally requested locale
  instead produced 1,021 differences.

On Threadripper use `cd ~/.local/share/manganese` and run
`sha256sum -cs SHA256` inside each comparison directory. Sentence,
field and relative time inputs are in `sentence-b1433610` and
`intl-candidates-b1433610`. The other four are in `word-31b3f502`,
`collator-31b3f502`, `likely-50921b27` and `number-8725003c`.
In the last directory, use `confirm.sh` and the `mapped-*.tsv`
files for the resolved-input comparison.

The canonicalization comparison is in `canonical-dea9ce43`. Check
`SHA256` and `corpus.sha256`. Read `repro.log` alongside `probe.cpp`
and `validity.rs`. The executables call the unmodified LibUnicode
implementation, the producer and the LibJS language tag validator
separately. Compare each success flag before comparing output bytes.
The second run matched all input, output and validity files.

The donor probe’s `--negative` option changes only `en` to `zz`.
Check the saved rows from `run.sh`. Each successful value starts
with `S`, followed by the hexadecimal UTF-8 bytes.

```sh
set -eu
cd "$HOME/.local/share/manganese/canonical-dea9ce43"
sha256sum -cs SHA256
sha256sum -cs corpus.sha256
cmp installed.donor installed.producer
diffs=$(paste installed.txt installed.donor installed.negative | awk '$2 != $3 {print $1, $2, $3}')
test "$diffs" = 'en S656e S7a7a'
```

## ICU4X and Ladybird text mapping

Use [node-build's standalone producer](https://github.com/laputa-systems/node-build/blob/e4ffde3047a8540d67a456f207b3c7a9e8c8caf6/docs/ICU4X.md)
without building Node. On Threadripper start in Manganese with the repository
Rust toolchain on PATH. The fetch verifies the locked Unicode, CLDR and crate
inputs. The producer then builds offline.

```sh
set -eu
n=$(cd ../node-build && pwd)
target=x86_64-unknown-linux-musl
(
    cd "$n"
    test "$(git rev-parse HEAD)" = e4ffde3047a8540d67a456f207b3c7a9e8c8caf6
    test -z "$(git status --porcelain)"
    export TMPDIR="$PWD/.work/tmp"
    mkdir -p "$TMPDIR"
    agent-admit --memory-max 3G -- cpu-slot run --cpus 2 -- \
        sh bootstrap/buildlib-tasks build.xsh fetch --icu4x --target "$target"
    agent-admit --memory-max 3G -- cpu-slot run --cpus 2 -- \
        sh bootstrap/buildlib-tasks build.xsh icu4x-archive --jobs 2 --target "$target"
)
export TMPDIR="$PWD/.work/tmp"
mkdir -p "$TMPDIR"
export NORMALIZATION_TEST="$TMPDIR/NormalizationTest.txt"
ucd="$n/build/cache/icu4x/ucd-2066d1909b2ea93916ce092da1c0ee4808ea3ef8407c94b4f14f5b7eb263d28e.zip"
unzip -p "$ucd" NormalizationTest.txt >"$NORMALIZATION_TEST"
printf '%s  %s\n' 5019ffd530751a741900c849c0e010332f142a3612234639bd200b82138a87db "$NORMALIZATION_TEST" | sha256sum -c -
lib="$n/build/$target/icu4x"
sha256sum "$lib/libnode_icu4x.a"
agent-admit --memory-max 2G -- cpu-slot run --cpus 2 -- rustc --edition=2024 \
    --test oracle/harness/engine-closure/icu4x.rs -L "native=$lib" -o "$TMPDIR/icu4x-test"
agent-admit --memory-max 512M -- cpu-slot run --cpus 1 -- "$TMPDIR/icu4x-test" --test-threads=1
```

Archive `b057250b56dd0786ae8bf2ab9fa15951e9a4afe4f0b9335b68ae3fd570db446d`
passed all 20,034 Unicode 17 rows with all five input columns in all four
forms, isolated surrogate boundaries and six casing examples.
Ladybird's `LibJS/Rust/src/unicode.rs` assigns 0–3 to NFD, NFC, NFKD,
NFKC. The producer expects 1, 0, 3, 2 respectively. Passing Ladybird's
ordinals directly in a control copy failed both normalization tests.

### LibUnicode likely subtags

The [overlay](../engine-page/locale-subtags.patch) keeps Ladybird's
locale parser, extensions, variants and UTF-16 conversion.
The two operations in [the Rust adapter](../engine-page/locale-subtags.rs)
use ICU4X `LocaleExpander::new_extended`. The caller supplies three
borrowed fields and receives bounded, NUL-terminated output. No string
allocation crosses this interface. The donor lock adds `icu_locale`
and `icu_locale_data` 2.2.0 with the checksums in Manganese's lock.
Other calls in `Locale.cpp` and `ICU.cpp` still require ICU4C.

Pass the original language, script and region separately. Converting
to a language tag first changes some obsolete regions. The direct
node-build call also missed equal-length changes such as
`und-Arab-KH` → `cja-Arab-KH`. For minimization follow the
[ICU 78.3 alias table](https://github.com/unicode-org/icu/blob/release-78.3/tools/cldr/cldr-to-icu/src/main/java/org/unicode/icu/tool/cldrtoicu/localedistance/LikelySubtagsBuilder.java).
A canonical language with an obsolete region can have different
script defaults from a language alias paired with that same region.
For example, `aze-Latn-SU` minimizes to `az-SU` and `azj-Latn-SU`
retains its script. The [generator](../engine-page/locale-aliases.sh)
uses the checked CLDR archive from node-build. Missing or changed
input fails before producing the alias module.

Set `NODE_BUILD` and `LADYBIRD_ROOT` to the producer and compiled donor
checkouts. Run this once with `1f8ec02e` and again with `495196aa`,
each with its own libraries. A successful run leaves its output in
the printed proof directory. Ctrl-C stops the run, discards the
partial comparison and returns SIGINT (130 in the shell).

```sh
export TMPDIR="$PWD/.work/tmp"
agent-admit --memory-max 3G --wait 30m -- cpu-slot run --cpus 2 -- \
    unshare -Urn sh oracle/harness/engine-closure/likely-subtags.sh
```

The [comparison](likely-subtags.cpp) links the original and replacement
objects separately. Its [corpus](likely-subtags.jaq) includes all CLDR
likely-subtag keys and values, all three-letter languages, aliases,
script and region combinations, 906 installed locales with extensions,
reserved languages, embedded NUL and lone surrogates. On each revision
784,079 inputs produced identical maximizations and minimizations.
Both output files hash to
`34484555a6af564621f9b8465441e1c07335dffe1677db1370ea3f069e82d8d6`.
Swapping the operation for `en` and `en-Latn-US` must change exactly
the two corresponding rows. Only the control object may import
`Locale::addLikelySubtags`, `Locale::minimizeSubtags` or `LocaleBuilder`.

The adapter passes the cached language, script and region to ICU4X.
To rebuild the tag, parse its serialized form with Ladybird's
`parse_unicode_locale_id`, update the inferred fields and call
`LocaleID::to_utf16_string`. Leave unchanged language and region
fields in their serialized form. Replacing them with raw spellings
changed 97,900 rows, including minimizations of `aam` and `aa-BU`.

ICU interprets the private-use marker `lvariant` as introducing
variants. Check the extracted pieces with Ladybird's BCP 47 validator
before serialization. Without this check the adapter accepted 937
extra inputs in a second comparison against Manganese at `831853ad`.
With it, all 44,980 records matched, including the failure for
`en-x-lvariant-usa` and successful conversion of
`de-CH-x-lvariant-1994`. The unmodified donor stopped at an assertion
in `apply_extensions_to_locale` on the larger extension set. The
[replay](likely-subtags.sh) therefore pins a separate result for
twelve extension probes plus the standard installed-locale and
boundary cases, using the preceding Manganese builder as reference.
Generate that reference by passing the script's `extensions` file
and a new output path to the `831853ad` replay's `replacement`.

At `dea9ce43`, both amd64 browsers retained the `d877b4fe` results for
61 `Intl.Locale` inputs, including eight `RangeError` results. Both
passed 105 journeys and all 178 protected cases in two profiles.
All 93,004 admitted Test262 IDs and modes matched the control.
The Crabc trace still contains 127 ICU common objects, 163 ICU
internationalization objects and 27,687,488 data bytes. The full H07
run still exceeded Crabc’s renderer memory limit. Musl matched
12,928 of 21,850 observations. Each passed all 12,150 casing and
normalization fields in isolation.

On Threadripper check the receipts under
`~/.local/share/manganese/subtags-d877b4fe/final`. Run
`sha256sum -cs SHA256` there and in each of `reviewed`, `browser`
and `replay`. Evaluate `browser/subtags-page.js` on a blank page
and compare the returned fields by input. For each browser in
`replay/binaries.sha256`, compare the corresponding
`browser/pre-web-subtags-*.json` and `replay/post-web-subtags-*.json`.
Use the [link trace](#crabc-browser-link-trace-inventory) to repeat
the native inventory.

### LibUnicode installed locales

[Generate the installed inventory](../engine-page/keyword-values.jaq)
from the pinned node-build relative-time tags and the CLDR full and
default-content lists. Using CLDR alone adds 216 tags and loses
`en-US-u-va-posix`. Intersecting those lists with the relative-time
data gives 903 tags. Keep the US POSIX variant from the latter and the
two regional Bokmål tags `nb-NO` and `nb-SJ` from CLDR. Using the
relative-time list by itself also advertises `ars` and `no-NO`.

The [subtag driver](likely-subtags.cpp) compares all 906 input tags
with ICU 78.3. Reject duplicate and missing entries. Keep Ladybird's
`define_locales_without_scripts` to add the 44 scriptless forms.
Compare `is_locale_available` on all 950 installed forms, the subtag
corpus and absent controls including `az-Arab`. Replacing `af-NA`
with `qaa-ZZ` in the compiled candidate failed that check, even
though the inventory length was unchanged.

Run the [likely-subtag comparison](#libunicode-likely-subtags) on both
revisions. The amd64 and ARM64 node-build inputs produce the same
header. The byte-sorted input tags, one per line, hash to
`0a49d487e30a1c23aee85bb589223a5e143b5c50d5799299806f4ce599780351`.
The replacement `Locale.cpp` no longer calls `Locale::getAvailableLocales`.

### LibUnicode script direction

LibJS asks for the direction of a four-letter script subtag, either
explicit or inferred by `add_likely_subtags`. Use Ladybird's
`script_from_string` for alias resolution. Index [CLDR direction
data](../engine-page/keyword-values.jaq) by the same 213 script IDs
as the [property names](../engine-page/unicode-names.jaq). Both
inputs come from node-build. Preserve an absent direction for
Common, Inherited and scripts with no data. `Root` resolves to Latin
through ICU's locale lookup. The spelling `Miao` names `Plrd` and
`Qaac` aliases `Copt`.

Run the [subtag comparison](#libunicode-likely-subtags). Compare all
456,976 four-letter codes in compact and mixed-case wide strings,
including 180 with a defined direction. For the C++ API also check
213 long names with original case, lowercase, spaces and hyphens.
ICU tries locale syntax before looking up a separated name.
`Old_North_Arabian` and `Old_South_Arabian` produce left-to-right
there, while the two `Inscriptional_` names give no direction.
Space-separated names resolve as scripts. The comparison covers script
names. Arbitrary locale strings fall outside the LibJS call.

The direction records from each Ladybird control hash to
`aa7e08d44f239f697ac0fa3c0a71d727365d74f28961b400af0dfcd83a8cd515`.
The replacement `Locale.cpp` no longer calls the three `uscript_`
functions.

### LibUnicode quotation marks

CSS `quotes: auto` uses two nested pairs of marks for each language.
[Generate the pairs](../engine-page/quotation.sh) from the same pinned
node-build CLDR archive as the numbering systems. The 766 locale rows
share 26 sets of four single UTF-16 units. Reject data that no longer
fits this representation. Keep Ladybird's cache and the lifetime of
its returned string buffers. Only the lookup changes. Parsing and the
cached strings still use ICU4C.

Use the donor's installed locale set and the 49 explicit CLDR root
parents. For example, `az-Arab` inherits root marks. Follow [ICU 78
fallback](https://github.com/unicode-org/icu/blob/release-78.3/icu4c/source/common/uresbund.cpp#L127-L157)
and its [script table](https://github.com/unicode-org/icu/blob/release-78.3/icu4c/source/common/localefallback_data.h#L9-L21)
when a region implies Latin for a language with another default
script. For `ky-TR`, fall back through Kyrgyz. An explicit script
still takes precedence.

Run the [subtag comparison](#libunicode-likely-subtags) against each
donor. It compares all four marks on 785,169 tags and checks that
previously returned pointers survive cache growth and repeated lookup.
Each pair of runs matches SHA-256
`2ba72e976b467736c1ebb622ab189be1413c2d140f92d469a75ee6b766f316d3`.
The object check rejects any remaining `ulocdata_` call in `ICU.cpp`.
Run the [browser journey](../engine-page/README.md) with
`--case unicode-quotes` to check the rendered result.

At `831853ad`, the [static browser replay](../engine-page/README.md)
with `MANGANESE_LINK_INPUTS` produced these SHA-256 digests.

| Runtime | Browser |
| --- | --- |
| Crabc | `420570b3957cd4b9e5b0ba4ff86d6a574ea4a311b579d63db7b257ffd28746d0` |
| musl | `2de83fa9f8766d8be339c455be2da2f10c6fd641324f23941395afe3cd4720a7` |

All 13 browser comparisons matched their previous results on both
runtimes. Repeat the [page Intl comparison](../engine-page/page_intl.py)
and the isolated prototype comparison below. Both browsers matched
12,150 casing and normalization fields. The full run exhausted the
Crabc renderer's memory limit. Musl matched 12,928 of 21,850 paired
observations and 545 of 786 explicit en-US cases.

The Crabc link still retained 27,687,488 bytes from `libicudata`,
1,243,397 from `libicui18n` and 968,935 from `libicuuc`. The
node-build ICU4X contribution was 4,215,625 bytes. Repeat the
[resource check](resources.py) with the generated keyword lists and
the matching browser for each runtime. Both checks recovered all 40
resources. Each rejected a stale report, incorrect list, missing
header and changed executable.

### LibUnicode keyword aliases

The [locale adapter](../engine-page/locale-subtags.rs) uses the
generated `locale_aliases.rs` from node-build directly. The browser
copies it as `keyword_aliases.rs` to keep the keyword table separate
from the subtag aliases. Both target archives provide the same table.
Use its 60 `u` aliases. The five `t` entries apply to transformed
extensions. Preserve Ladybird's ASCII lowercase conversion and empty
result for `true`. For example, `kn=yes` maps to the empty value,
but `ca=yes` stays `yes`. Applying the full node-build locale
canonicalizer here would drop `yes` for every key.

Run the [subtag comparison](#libunicode-likely-subtags) against both
donors. The [corpus](keyword-aliases.jaq) crosses the 29 CLDR Unicode
keys and an unknown key with 1,001 values. Compare lowercase in
compact storage with uppercase in wide storage. Each control and
replacement gives the same 30,030 records, SHA-256
`dc72ccf85d74830474e1a855b3d683600244dcbe8be136060e8fca3bb97bb07b`.
Changing the compiled `islamicc` alias to `islamic-tbla` changes only
that calendar record. An empty option violates the caller's contract
and trips verification in both builds. The adapter uses Ladybird's
key and type parsers before borrowing either input.

Check that `Locale.cpp` drops `setUnicodeLocaleKeyword` and
`getUnicodeKeywordValue`.

### LibUnicode canonical tags

`LocaleData::canonicalize` uses node-build's ICU4X entry point in
place of `icu::Locale::canonicalize`. Keep the donor's cached locale
and initial `toLanguageTag` conversion. For example, the raw producer
maps `jaw` differently. Preserve long primary language subtags around
the producer's normalization of the rest of the tag. Use the parsed
Unicode keys to restore `yes` where it has no alias for `true`. Preserve
compound types containing a `true` subtag. For example, ICU4X shortens
`en-u-nu-foo-true` to `en-u-nu-foo`. In the browser built at `347874ed`,
`new Intl.Locale("en", {numberingSystem: "foo-true"})` retained
`foo-true` as a property but lost the last subtag in `toString()`.
Both runtimes differed from `831853ad` on this option across eight
base locales. The other 152 records matched.

[UTS 35 Annex C](https://www.unicode.org/reports/tr35/tr35.html#Canonicalization)
only removes a Unicode keyword's entire `true` value. ICU 78.3 and
Node 26.14.0 also turn `en-x-true` into the incomplete tag `en-x`.
Restore a lost private or other extension value at its original
singleton in ICU's ordered output. The wide run checks seven explicit
expectations in both storage forms for these cases, including the
language alias in `jaw-x-yes` and ordering alongside a transform.

Keep the transformed extension in Ladybird's parsed form until the
other fields are canonical. A map loses duplicate transform keys.
Sort fields before substituting the five transform aliases. A transform
key ends in a digit and a Unicode key ends in a letter. Canonicalize
only the embedded language recursively. If it expands into another
extension, omit the transform as the donor does for `en-t-en-US-posix`.

Run the [subtag comparison](#libunicode-likely-subtags) with each
checkout. For this standalone test the Rust adapter is a shared
library so the two Rust runtimes link separately. The browser still
builds the adapter in LibJS. Check that `ICU.cpp` imports the node-build
entry point and drops the ICU canonicalizer. The comparison records
9,326 pairs including aliases, compound types, repeated transform keys,
private use and a tag larger than the first 128-byte buffer. The previous
adapter differs on 192 of these records. The control SHA-256 is
`a79deaa4e0e1a3570a11bf29c02e852b09c9362d3ece411016f07e910e8e0c38`.
Compare both compact and two-byte storage with the donor's compact
results. The original pinned overload asserted on two-byte storage
in `Utf16View::ascii_bytes`. The adapter rejects non-ASCII first and
converts wide ASCII before entering the cache.

An additional differential run used the LibJS language tag predicate
and compared length-preserving hex records from both compiled donors.
All 778,204 admitted likely-subtag inputs, 906 installed tags, 4,383
keyword and language cases and 15,765 transform cases matched. Changing
`en` to `zz` in the candidate changed exactly one installed record.
On inputs the predicate rejects, the adapter accepted 150 additional
tags with a four-letter primary and rejected 260 invalid Unicode keys
and six invalid transforms that the donor accepted. Keep these outside
the equivalence claim. On Threadripper verify `sha256sum -cs SHA256`
in `~/.local/share/manganese/canonical-53a2b44a`. The two
`check-*.log` files pin the input, predicate, output and difference
digests. Check the recorded differences with `rg '^V' *-*.diff`.
Only the two deliberate negative controls should match.

### LibUnicode display labels

[DisplayNames.cpp](../engine-page/display-labels.patch) uses node-build's
static ICU4X labels for regions, scripts, calendars, currencies and
date and time fields.
Keep Ladybird's validation, capitalization and calendar aliases.
LibJS resolves one of 950 locale forms before requesting a name.
For other callers, look up the parsed tag using the same ICU4X fallback
as quotation marks. Distinguish explicit root data from a missing bundle
that must retry with the process default. A direct lookup for `az-Arab`
previously returned 31 extra labels. `sh` resolves through an alias and
`qaa` depends on the default. The lookup borrows each trial tag and
returns only static names. The donor still parses unresolved tags
and supplies the process default.

Use `node_icu4x_display_language` for both standard and dialect names.
It borrows the input and returns UTF-8 through a synchronous callback.
Copy into Ladybird's UTF-16 result before returning. Keep a direct name
ahead of an alias. For instance, a locale may have both Tagalog and
Filipino. Resolve `ars` to Saudi Arabic. Preserve ICU 78's two localized
root names, English spelling of Sourashtra and missing Devanagari
Kashmiri variant table where the producer's CLDR data differs.

The comparison checks 1,543,785 pairs of names across the installed
locales and 23 unresolved forms under three process defaults. It
includes all 676 non-alternate language codes and 130 variant probes
from the pinned CLDR archive. Verify the control digest
`f640a1e04f819e356d63ef096f036822873d43073d4fdde95e37704022ca13b2`.
The negative run replaces just American English with its standard
form in English. Check that neither of the donor's display name
factories is referenced from the replacement object.

The language argument follows the Unicode language ID grammar checked
by LibJS. In a separate 1,026,216-result C++ comparison, the only
108 differences used full locale IDs with `-u-ca-gregory` or
`-u-nu-latn`. The old internal API can describe those options.
The adapter returns no name. Both browser controls reject these
codes with `RangeError` before the lookup. The display locale itself
may still include options.

For date and time field names pass the resolved resource tag to
`node_icu4x_display_field`. LibJS validates the twelve field names
and three widths. The producer supplies a static UTF-8 label even
at the root. Passing the requested tag instead changed 69,258 of
175,212 records under `en_US.UTF-8`, 67,627 under `de_DE.UTF-8`
and 6,948 under `und`. Preserve those controls by running the
[comparison](likely-subtags.sh) in a separate process for each
default. Collect the 1,356 producer tags from the pinned CLDR date
fields and likely subtags. Their union with the 906 installed tags
has 1,619 entries. Repeat with Islamic calendar and Arabic digits,
then add unresolved, aliased and invalid inputs. The resulting
4,867 tags match the donor for every field and width under each
default, including 180 missing labels. Compare the exact UTF-16
code units. Substituting month for the long English year changes
one record. Verify that the new object calls neither the pattern
generator nor its field lookup. Time zone names at a particular
instant still use the donor.

Node-build exposes long currency names. Generate the symbol pairs
from its pinned CLDR archive with [currency-symbols.sh](../engine-page/currency-symbols.sh).
The 766 bundles share 346 rows of symbol indexes. Only a subset of
regional aliases resolve to a regional currency bundle in ICU 78.
For example, `ff-GH` uses `ff` and `zh-MY` uses `zh`. In Montenegro
the currency bundle for `sr-Cyrl-ME` resolves via `sr-ME` to Latin
Serbian. Passing the raw tag changed 286 names. Without the symbol
table the name lookup omitted 4,867 code-valued results. If only
the standard symbol or the name exists, use the uppercase code for
its missing counterpart. Narrow forms prefer the narrow symbol.
Keep a missing result distinct from the code for LibJS fallback.

Run the [subtag comparison](#libunicode-likely-subtags) against both
donors. The object must import `node_icu4x_display_locale_name` and
drop all `LocaleBuilder` references. Compare every two-letter and
three-digit region, all 213 ICU script codes, the calendar inventory
and mixed-case, alias and invalid probes. Repeat the unresolved tags
under English, German and root defaults. The two controls and
replacements each produce 1,871,054 records with SHA-256
`6106f3e2036204ea245fb8c34fd50d3505cf21b3006379b55495723c2ddc6518`.
Substituting `GB` for `US` in the English region query must change
only the United States label to United Kingdom.

The same run must eliminate `ucurr_getName_78` from the replacement
object. Compare long, short and narrow outputs for 307 codes, four
unknowns and seven mixed-case or invalid probes. Include 18 direct
locale probes under each of the three defaults. The 319,272 triples
have SHA-256
`68f916f8b0464a149d860fa4f666afbad81be847df473e725276a7c89ccc87b1`.
Querying EUR for just the narrow English USD symbol must change only
that dollar sign to the euro sign. Language, date field and time zone
names still use ICU4C.

### LibUnicode global keyword lists

The [keyword overlay](../engine-page/keyword-values.patch) replaces
the four global lists behind `Intl.supportedValuesOf`. The
[generator](../engine-page/keyword-values.sh) checks node-build's
`node-locale-metadata.h`, `node-collation-keywords.h` and CLDR archive.
The amd64 and ARM64 builds at `e4ffde30` produce identical header
bytes. Reuse the generated collation list. The raw BCP 47 registry
also contains `big5han`, `direct`, `ducet`, `gb2312` and `reformed`.
Advertising them would change the result.

Keep Ladybird's exclusion of `islamic` and `islamic-rgsa` in one
predicate for both calendar paths. The [CLDR selection](../engine-page/keyword-values.jaq)
retains the donor's [LSM exclusion](https://unicode-org.atlassian.net/browse/ICU-21687)
and includes only numeric numbering systems in the global list.

For the preferred numbering system, [generate](../engine-page/numbering.sh)
a table of 766 CLDR locale preferences and all 97 system names from
the same node-build archive. A locale can name an algorithmic system
such as `roman`. Keep the preferred system first and skip any duplicate
in the numeric list. Preserve the four values for default, native,
traditional and financial digits. Missing traditional and finance
entries inherit native and default respectively. Unknown names select
`latn`. ICU 78 ignores a keyword of 96 bytes or longer.

Use ICU4X locale fallback with Ladybird's installed-locale check.
For example, CLDR includes `az-Arab` but the pinned donor omits its
resource bundle. With an explicit implied script, try the exact tag
and then the language and region. Retain resource aliases for `in`,
`iw` and `mo`. Replacing every deprecated two-letter language with its
CLDR alias also changes `ji` and `jw`. Neither has a bundle in ICU 78.
The keyword object now imports only ICU's language, script and
region getters directly. Ladybird still owns locale parsing and its
inventory of installed locales.

For calendars, use node-build's supplemental region preferences.
Resolve a valid `rg` override before the locale's country, a valid
`sd` subdivision and finally the maximized locale's country. Exclude
the unknown territory `ZZ` from subdivision prefixes. A bare `rg`
has the implicit value `true`, so ICU 78 reads its prefix as `TR`.
Parse the Unicode extension with Ladybird. If a legacy language
tag such as `zh-yue` needs canonicalization first, use the UTF-8
entry point so two-byte ASCII storage is also accepted.

After preferred types, ICU 78 appends the other calendars in
[`ECalType` order](https://github.com/unicode-org/icu/blob/release-78.3/icu4c/source/i18n/calendar.cpp).
Keep that compatibility order local to the locale-specific list.
Appending the sorted global inventory changed the order for all
906 installed locales, with no change in membership. When updating
the donor, check the enum and replay the comparison before accepting
a new order.

The locale collation lookup preserves the order in Ladybird's
`available_collations`. Begin with `default`, then use node-build's
language keywords for a matching script, then the root keywords.
The only regional entry in the pinned header (`de-AT`) duplicates
its language. A sorted union changed 80 of 906 installed results.
Leave handling of the explicit `co` override to the caller. Passing
it to this lookup left all 906 donor lists unchanged.

For `zh` and `yue`, traditional Han puts `stroke` before `pinyin`.
Use an explicit script first, then the exact region, then the
language default. The generator orders the 18 matching CLDR
likely-subtag entries with each language default last. General
maximization also expands region aliases. That changed the order
for `zh-PZ`, `zh-UK` and `zh-VD` compared with the donor. The
compiled object no longer calls ICU's collation inventory methods.
It still reads language, script and region from Ladybird's parsed
ICU locale. These three getters are also used by the subtag adapter.

Run the [likely-subtag comparison](#libunicode-likely-subtags) above.
It also links the [keyword driver](keywords.cpp) separately against
the two implementations. Both `1f8ec02e` and `495196aa` returned
the same 16 calendars, 12 collations, 307 currencies and 78 numbering
systems. Preserve the first 2,746 records, including all three lists
for 906 installed locales and eight other inputs. The additional
11,021 collation records cover every two-letter region for each of
the 15 languages, explicit scripts, overrides, aliases and invalid
tags. The next 16,461 records check calendar order with `rg`, `sd`,
implicit and explicit territories, aliases and malformed inputs.
The final 8,422 records compare the full ordered numbering lists
across keyword overrides, scripts, aliases, missing bundles, malformed
tags and the keyword length boundary. The test also checks 17 tags
with both compact and two-byte storage. All 38,650 records hash to
`3314c5bfcd41a2be826b18dd5c6381aa776d430f42064e350112ba745d4f7f62`
with the original code, the keyword overlay alone and the overlay
linked with the ICU4X subtag implementation. Swapping the first two
global collations changes exactly one row.

### LibUnicode fullwidth mapping

The [fullwidth overlay](../engine-page/fullwidth.patch) retains
LibUnicode's grapheme loop and the UTF-16 edit records used by layout.
It applies the CLDR Halfwidth-Fullwidth rules for ASCII and the eight
other narrow characters with fullwidth variants. For halfwidth
forms, [node-build](#icu4x-and-ladybird-text-mapping) supplies NFKC on
one unit or one kana and its voicing mark. These inputs never expand
beyond two units. Normalizing a whole grapheme would also change
unrelated compatibility characters or compose adjacent Hangul jamo.
The C++ convenience wrapper returns an empty result directly. The
donor asserts when its empty vector becomes a null UTF-16 view.
The layout entry point accepts empty input and calls its allocator
once in both implementations.

Use the same pinned inputs as the [grapheme check](#libunicode-grapheme-boundaries).
Set `GRAPHEME_TEST` to the absolute path of Unicode 17
`auxiliary/GraphemeBreakTest.txt`. From the repository root run

```sh
agent-admit --memory-max 2400M -- cpu-slot run --cpus 2 -- unshare -Urn \
    sh oracle/harness/engine-closure/fullwidth.sh
```

The [comparison](fullwidth.cpp) links the original and replacement
objects under distinct names. Only the replacement uses the patched
grapheme iterator. Check every scalar and lone surrogate, every pair
in U+FF00–FFFF, all 126 kana-block and voice-mark pairs, mixed text
with length changes, NULs and the 766 grapheme rows. Require the same
units, ordered edit spans and single allocation. At `1f8ec02e` and
`495196aa` all 1,181,697 cases matched. The two negative runs must
each detect one difference, first in text and then in an edit offset.

### LibUnicode grapheme boundaries

The [grapheme adapter](../engine-page/grapheme.patch) uses node-build's
UTF-16 grapheme boundaries. It retains the original string for byte
alignment and translates offsets to UTF-8 once for byte strings. A
position in the boundary array supports constant-time sequential
movement in either direction. A seek uses binary search after aligning
to the containing code point. Explicit ASCII fast paths and the word
and line iterators are unchanged. The grapheme path
materializes a boundary array when the text changes. Account for its
retained capacity along with the text. It can use more memory than
the previous lazy iterator on dense input.

Use the [standalone producer](#icu4x-and-ladybird-text-mapping) above
with `NODE_BUILD` and `LADYBIRD_ROOT` exported. Run the
[fullwidth check](#libunicode-fullwidth-mapping) above. It compiles
both variants of the [comparison](grapheme.cpp). The harness
uses the original and replacement C++ objects with the same 766 Unicode
17 test rows. It checks both offset units, repeated and reverse calls,
callback state changes, selected malformed strings, isolated surrogates
and dense and sparse 32,768-unit inputs. Use the pinned clone's current
position or reset its text before seeking. A clone in this donor does
not own the string used to align arbitrary seeks.

Both objects passed 60,971 checks. Their output records matched
`25f2779b9953aa1d59bf6618120c85f7a383394b492a613e412c7df32790792d`.
The deliberate boundary discrepancy failed exactly one check.

### LibUnicode sentence boundaries

The same [adapter](../engine-page/grapheme.patch) selects the
node-build sentence iterator, including its Greek tailoring. It
keeps the raw boundaries for inclusive forward seeks. Backward
seeks, iteration and exclusive movement also consult a status byte
per boundary. This preserves how the upstream filtered iterator
handles a suppressed break, even at the end of the text.

The [Rust status calculation](../engine-page/sentence.rs) uses the
existing ICU4X sentence properties. ICU's separator rule has status
100, which the Ladybird interface reports as word-like. The standard
filter clears that status, including when locale fallback creates a
filter with no entries. The [generator](../engine-page/sentence-exceptions.sh)
reads the pinned node-build CLDR archive. It uses parent locales,
likely scripts and the seven nonempty suppression lists. Check all
873 entries against the donor independently of the transformation
into longest matching prefixes and forward matches.

Run the [fullwidth check](#libunicode-fullwidth-mapping) once per
Ladybird checkout. Use `1f8ec02e` and `495196aa`. The standalone C++
probe loads the status module as a shared library to separate the
two Rust runtimes. The browser links the same module inside LibJS.
The harness checks both encodings of the 512 Unicode 17 rows,
abbreviation prefixes and suffixes, Greek punctuation, isolated
surrogates, embedded NUL and all 906 installed locale tags with
`ss=standard`. Both donor revisions and the replacement produced
the same 13,523 records and passed 65,358 checks. The pinned record
digest is `8b990fbf72bac4f3c9a4f0227503725ec4c35b00e51dc2a4307f238b8fda27c2`.
Changing the expected end boundary failed exactly one check and
left the recorded observations unchanged. The proof also rejects
remaining references to the old character or sentence factories.

### LibURL host conversion

The [LibURL overlay](../engine-page/url-idna.patch) uses
[UTS #46](https://www.unicode.org/reports/tr46/#Validity_Criteria)
through the donor's locked `idna` 1.1.0 and ICU4X data. It adds no
registry package. The [adapter](../engine-page/url-idna.rs) handles
the two ToASCII option sets that LibURL uses. It rejects malformed
UTF-16, preserves the donor's input limit and checks for an
`xn--` prefix in decoded labels in the non-strict mode. LibURL retains
its ASCII fast path, including the distinct validation behavior for
non-strict ASCII domains. LibWebView uses other IDNA options and
remains outside this overlay.

Use a prepared dynamic Ladybird build, its offline Cargo cache and
the Unicode 17 [IdnaTestV2 input](https://www.unicode.org/Public/17.0.0/idna/IdnaTestV2.txt).
Set `IDNA_TEST` to its absolute path. Run from the Manganese root
with `TMPDIR` in this checkout and the donor in `LADYBIRD_ROOT`.

```sh
agent-admit --memory-max 2300M -- cpu-slot run --cpus 2 -- \
    sh oracle/harness/engine-closure/idna.sh
```

The [comparison](idna.rs) takes source strings from all 6,391 rows.
The expected values come from the unmodified LibUnicode entry point
linked to ICU 78.3. This checks donor agreement, including failures.
It does not score conformance against Unicode's result columns.
Repeat with a non-ASCII suffix and add 624 malformed, length and
other controls. Each mode checks 13,406 names, every Unicode scalar
alone and each scalar in a multi-label name. Require equality of
the whole output or rejection and count the successful conversions.

At `1f8ec02e` and `495196aa`, all 4,475,068 comparisons per revision
matched. The 13,406-name sets gave 2,076 non-strict and 1,192 strict
successes. The nine LibURL tests passed with and without
`debug-validation-errors`. In a separate negative run, disabling the
decoded-prefix check made the comparison fail on row 312,
`xn--xn--a--gua.pt`. The unmodified URL parser still accepts this
ASCII input in non-strict mode. Adding a non-ASCII label forces the
conversion path and rejects the invalid decoded label.

### LibWeb bidirectional layout

The [layout adapter](../engine-page/bidi-provider.rs) replaces the
four calls through LibUnicode's ICU4C bidi wrapper. Ladybird still
builds paragraphs, breaks lines, shapes text, owns the inline boxes
and computes selection geometry. The private [overlay](../engine-page/bidi.patch)
uses the same ICU4X 2.2 properties as the other layout queries and
the browser's locked `unicode-bidi` 0.3.18 without its default data.
The donor lock gains that crate and its ICU4X feature edge.
No new browser service or external ABI is needed.

The [AES dependency patch](../engine-page/aes-aead.patch) includes
the surrounding `cfg-if` and `portable-atomic` context because the
`poly1305` and `polyval` entries end with the same pair of dependencies.
Adding the bidi crate shifted the old hunk onto `poly1305`, even at
zero fuzz. The `zeroize` dependency belongs on `polyval`. Keep the
browser build locked. The combined lockfile must match applying
the bidi changes to the previous complete overlay in isolation.

The resolver works in UTF-16 units. An isolated surrogate has direction
class L in the donor. For direction resolution only, the adapter
substitutes a single non-bracket L unit on encountering malformed
UTF-16. The layout text stays unchanged. Keep the segment and whitespace
tags for resets at each soft line break. Invert the provider's order
to retain LibWeb's logical-to-visual indexing.

On Threadripper set the absolute `LADYBIRD_ROOT` and `NODE_BUILD`
paths used for the other comparisons. Run from Manganese. The runner
selects the Rust toolchain in our `rust-toolchain.toml`.

```sh
export TMPDIR="$PWD/.work/tmp"
export UCD_ZIP="$NODE_BUILD/build/cache/icu4x/ucd-2066d1909b2ea93916ce092da1c0ee4808ea3ef8407c94b4f14f5b7eb263d28e.zip"
agent-admit --memory-max 7G --wait 30m -- cpu-slot run --cpus 2 -- \
    sh oracle/harness/engine-closure/bidi.sh
```

The [runner](bidi.sh) applies the same patch to the donor in an offline
read-only overlay. It builds the LibWeb Rust unit tests using Ladybird's
test-only dead-code setting from `Meta/CMake/rust_crate.cmake`.
The incremental parser's callers are absent under `cfg(test)`.
The [standalone comparison](bidi.rs) builds with `-Dwarnings` and links
the original shared LibUnicode. It checks both fast queries for every
scalar and compares the direction, reset tags, trailing offsets and
display order on wrapped lines. LibWeb splits plaintext paragraphs
before computing alignment. On a combined line, compare alignment
against the first paragraph in isolation. In particular the strong
text after `123\u2029` or `123\r\n` must stay in its own paragraph.

Use Unicode 17's `BidiCharacterTest.txt` and `BidiTest.txt` for required
levels and order. Ignore only levels marked `x` by the data. Require
a permutation of all UTF-16 unit indices before projecting to those
characters. ICU4C optimizes some unidirectional levels without changing
visible order, so record its deviations separately. The first differing
character order is visible in the [browser geometry check](../engine-page/README.md#browser-journey).

On `1f8ec02e` all 1,251 LibWeb tests passed. On `495196aa`
all 1,266 passed. Both passed 1,112,064 scalar probes, 55,296
malformed UTF-16 comparisons, 2,085 wrapped fragments, all 91,707
character rows and 770,241 modes across 490,846 class rows.
The donor differed from Unicode's expected levels on 31 character
rows and 105,785 class modes. Order differed on 30 character rows
and zero class modes. In the fragment check 69 index maps differed
only in control placement. The two visible orders always agreed.
To check that the harness detects errors, invert the output map,
assign U+FFFD to a lone surrogate or drop the whitespace reset flag
in separate throwaway copies. Each must fail.

### LibJS normalization

The node-build producer may materialize the whole normalized result
even for a length query. The static page replay uses the ICU4X normalizer
already locked in Ladybird and streams its output into a bounded UTF-16
buffer. It splits the input at lone surrogates and preserves them verbatim.
The same mapping serves [LibUnicode normalization](#libunicode-normalization). Layout case mapping
still requires edit offsets, and ICU4C remains in other engine paths.
Require each consumer to pass its memory limits and browser persona
checks before switching providers.

Both implementations run the same Unicode 17 vectors. The LibJS check
also tries every nonempty result with a limit one code unit too small.
Use the pinned Ladybird checkout, the same `NORMALIZATION_TEST` file and
a fresh target directory. Build this test separately to keep the two
Rust runtimes out of the same executable.

```sh
export CARGO_TARGET_DIR="$TMPDIR/normalize-target"
project=$PWD
. oracle/harness/wpt/linux/rust.sh
(
    cd "$LADYBIRD_ROOT"
    export CARGO_HOME="$PWD/Build/caches/cargo" RUSTC_WRAPPER=
    agent-admit --memory-max 2G -- cpu-slot run --cpus 2 -- unshare -Urn \
        cargo build --locked --offline --target x86_64-unknown-linux-musl -p icu_normalizer -j2
)
deps="$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/debug/deps"
set -- "$deps"/libicu_normalizer-*.rlib
test "$#" -eq 1
agent-admit --memory-max 2G -- cpu-slot run --cpus 2 -- \
    rustc --edition=2024 --test --target x86_64-unknown-linux-musl \
    --extern "icu_normalizer=$1" -L "dependency=$deps" -L "dependency=$CARGO_TARGET_DIR/debug/deps" \
    oracle/harness/engine-closure/libjs_normalization.rs -o "$TMPDIR/normalize"
agent-admit --memory-max 512M -- cpu-slot run --cpus 1 -- "$TMPDIR/normalize" --test-threads=1
```

The static page shell runs `engine-js/normalization.js` for each runtime.
It checks all four forms, combining marks on either side of a lone surrogate,
a surrogate pair and the 18-unit compatibility expansion of U+FDFA.

For each unstripped browser built by `replay.sh --static-crabc-browser`,
run `llvm-nm -jC --defined-only "$browser"`. The amd64 build defined
`libjs_rust::unicode::normalization::normalize_units` and dropped
`unicode_normalize` before the C++ overlay. Check `link.tsv` for musl
text contributions and
`browser-crabc.trace` for Crabc archive inputs. Extraction alone cannot
establish the number of bytes retained after section collection.

### LibUnicode normalization

The [LibUnicode overlay](../engine-page/unicode-normalize.patch) uses
the same bounded ICU4X producer through a synchronous [Rust
callback](../engine-page/unicode-normalize.rs). The output slice is
borrowed only during the call. The existing C++ sink still owns the
destination. A short limit returns false without calling the allocator.
UTF-8 input keeps each encoded surrogate as a boundary, including
adjacent surrogate encodings that would coalesce if decoded together.

Run the [C++ comparison](unicode-normalize.cpp) after the LibJS check
above, in the same shell with `LADYBIRD_ROOT`, `NORMALIZATION_TEST`
and `CARGO_TARGET_DIR` exported. The pinned donor uses a GCC diagnostic
pragma in `AK/ByteBuffer.h` that Clang does not recognize. Only this
standalone test suppresses its unknown-warning diagnostic.

```sh
agent-admit --memory-max 2G --wait 20m -- cpu-slot run --cpus 2 -- sh -es <<'EOF'
deps="$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/debug/deps"
set -- "$deps"/libicu_normalizer-*.rlib
test "$#" -eq 1
p=$PWD/oracle/harness/engine-page
d=$(mktemp -d "$TMPDIR/normalization.XXXXXXXX")
donor=$LADYBIRD_ROOT
build=$donor/Build/release
ports=$donor/Build/release-deps/x64-linux-dynamic
cp "$p/normalization.rs" "$d/"
cp "$p/unicode-normalize.rs" "$d/unicode_normalize.rs"
printf '%s\n' 'mod normalization;' 'mod unicode_normalize;' >"$d/lib.rs"
rustc --edition=2024 --crate-type=staticlib --target x86_64-unknown-linux-musl \
    --extern "icu_normalizer=$1" -L "dependency=$deps" -L "dependency=$CARGO_TARGET_DIR/debug/deps" \
    "$d/lib.rs" -o "$d/libnormalize.a"
mkdir -p "$d/Libraries/LibUnicode"
source=Libraries/LibUnicode/Normalize.cpp
cp "$donor/$source" "$d/$source"
GIT_CEILING_DIRECTORIES="$TMPDIR" git -C "$d" apply --no-index --include="$source" "$p/unicode-normalize.patch"
compile() {
    clang++ -std=c++23 -Werror -Wall -Wextra -Wno-unqualified-std-cast-call -Wno-user-defined-literals -Wno-unknown-warning-option \
        -I"$donor" -I"$donor/Libraries" -I"$build" -I"$build/Libraries" -isystem "$ports/include" -c "$1" -o "$2"
}
compile "$p/../engine-closure/unicode-normalize.cpp" "$d/test.o"
compile "$donor/$source" "$d/original.o"
compile "$d/$source" "$d/replacement.o"
for name in original replacement; do
    set -- "$d/$name.o"
    if test "$name" = replacement; then set -- "$@" "$d/libnormalize.a"; fi
    clang++ "$d/test.o" "$@" -L"$build/lib" -L"$ports/lib" -Wl,-rpath,"$build/lib" -Wl,-rpath,"$ports/lib" \
        -llagom-unicode -llagom-ak -licui18n -licuuc -licudata -ldl -lpthread -lm -o "$d/$name"
    "$d/$name" "$NORMALIZATION_TEST" "$d/$name.bin"
    llvm-nm -uC "$d/$name.o" >"$d/$name.undefined"
done
rg -q 'icu_.*::Normalizer2' "$d/original.undefined"
rg -q 'manganese_unicode_normalize$' "$d/replacement.undefined"
if rg 'icu_|u_.*_[0-9]+' "$d/replacement.undefined"; then exit 1; fi
cmp "$d/original.bin" "$d/replacement.bin"
sha256sum "$d/original.bin" "$d/replacement.bin"
EOF
```

On amd64, both implementations matched 400,704 input/form combinations
including all 20,034 Unicode 17 rows. The two output files had SHA-256
`e9ae13a9477f1d73a4bd0bea96187fb8154dacc01da245e48aba26c23fa08331`.
The harness also exercises Latin-1 storage, NUL, single surrogates,
exact capacity and short buffers. ICU4C still serves other LibUnicode
operations, including collation.

### LibJS case mapping

The static overlay uses ICU4X 2.2 for JavaScript upper and lower case.
It separates runs at lone surrogates and enforces the LibJS limit in
UTF-16 units as the mapper writes. Titlecase still uses LibUnicode.
Greek uppercase needs locale-specific accent, dialytika and iota rules.
[The adapted tables and logic](../engine-page/greek.rs) come from
[node-build](https://github.com/laputa-systems/node-build/blob/e4ffde3047a8540d67a456f207b3c7a9e8c8caf6/rust/icu4x/src/casing/greek.rs)
under the [Unicode license](../engine-page/LICENSE-Unicode). The adapter
uses compiled ICU4X properties and the same bounded writer as other locales.

Run [the output-limit checks](casing.rs) and the [C++ comparison](utf16-casing.cpp)
with the pinned donor prepared as above. The standalone test resolves
transitive dependencies from the local cache. The browser build uses
the donor lock with the pinned overlay. The JS shells also run [the
public API cases](../engine-js/casing.js).

The [UTF-16 overlay](../engine-page/utf16-casing.patch) uses the same
mapper for lower and upper case, and ICU4X default folding. Ladybird
resolves explicit and default locales. The
[synchronous callback](../engine-page/utf16-casing.rs) borrows the
input and output. AK owns the resulting string.

The [UTF-8 overlay](../engine-page/utf8-casing.patch) uses the same
mapper directly on valid UTF-8 runs. The [adapter](../engine-page/utf8-casing.rs)
preserves malformed bytes between runs and selects casing rules
from raw ICU locale IDs. A null locale selects the process default.
ICU 78.3 lowercases `I` to `i` with `tr@foo=bar` and to `ı` with
`tr_TR@foo=bar`. The test requires both results.
The [comparison](utf8-casing.cpp) refuses existing output paths,
including dangling symlinks.

The [titlecase comparison](titlecase.cpp) uses both encodings, both
trailing-case modes, all 1,112,064 Unicode scalar values in word
contexts and all 2,048 surrogate units. The donor word segmenter
supplies boundaries for the [ICU4X mapper](../engine-page/casing.rs).
Skip uncased modifier letters at word starts. Preserve Dutch IJ with
matching acute accents, even when the rest of the word must stay
unchanged. In Turkish and Azerbaijani the initial capital I can
remove a combining dot from a lowercased suffix.

[Layout case mapping](../engine-page/case-edits.rs) returns the text
and every length-changing edit through Ladybird’s existing callbacks.
Group a Greek base and its following accents as one change. Lithuanian
uppercase can delete a dot and expand another letter in the same
string. Check the individual offsets even if the total length stays
constant. On a length failure the caller must receive no allocations
or edits.

Run [the comparison](casing.sh) from the repository root on Threadripper,
with `LADYBIRD_ROOT` set to the built donor. Repeat with `495196aa` and
its own shared libraries. The harness links separate donor and
replacement objects, checks their imports, and repeats each probe
with one deliberate mismatch.

```sh
export TMPDIR="$PWD/.work/tmp"
agent-admit --memory-max 3G --wait 30m -- cpu-slot run --cpus 2 -- \
    unshare -Urn sh oracle/harness/engine-closure/casing.sh
```

Both revisions matched 123,536 titlecase cases and 222,612
[layout mappings](case-edits.cpp), including 21,001 length changes.
All 222,516 short buffers failed before any allocation or edit.
The layout control moves one destination offset while preserving
the text. Only the original objects imported `icu::CaseMap`,
`icu::Edits` or the `UnicodeString` case transformations. Locale
selection and the donor word iterator still use ICU4C.

The UTF-16 objects matched ICU4C for 3,337,704 mappings. These cover
every Unicode scalar and additional locale and surrogate sequences.
The injected mismatch produced exactly one failure. Only the original
object still referenced ICU4C's lower, upper and fold operations.

The UTF-8 comparison matched 3,582,480 mappings and 2,356 searches
on both paths. Both record files hashed to
`627a884b2c61aa796379421ca33e736d790fac1af381a5870fa875cc04386b12`.
The negative run reported the injected error and no search failures.

For a differential check, concatenate each code point in U+0370–03FF
and U+1F00–1FFF with each of seven sequences (empty, grave, acute,
diaeresis, ypogegrammeni, acute then diaeresis, diaeresis then acute)
and each of six suffixes (empty, ι, υ, ή, A, U+D800 followed by ι).
Compare all 16,800 `toLocaleUpperCase('el')` results before and after
the change using batches of 256 in the page harness. Plain ICU4X
differed from Node with ICU 78.3 on 3,728 cases. The tailored mapper
matched all 16,800. The new musl browser also matched the musl
browser from `6bc993e8` on every case.

Run the complete [page Intl comparison](../engine-page/page_intl.py)
under its original limits. To isolate case mapping and normalization, select the 2,025
`prototype` cases from the digest-checked Hydrogen rows after the
inventory and defaults. Evaluate the unchanged [Intl probe](../intl/compare.py)
in batches of 64 in the same page harness. Compare the last six fields
of each result with those of the corresponding decoded reference row
(lowercase, uppercase, NFC, NFD, NFKC, NFKD). This diagnostic omits other Intl observations
and cannot qualify the full persona.

### LibUnicode character properties

[CharacterTypes.cpp](../engine-page/unicode-properties.patch) uses
[the ICU4X data already selected for LibJS](../engine-page/unicode-properties.rs)
for general category, binary property membership, script membership,
script extensions, CJK classification, bidi and paired brackets, line and
grapheme breaks, joining type, vertical orientation, East Asian width
and Unicode-mode simple case folding in regular expressions.
Like
[node-build](https://github.com/laputa-systems/node-build/blob/e4ffde3047a8540d67a456f207b3c7a9e8c8caf6/rust/icu4x/src/properties.rs),
use integer code points so the surrogate range retains its category.
Case-insensitive membership now queries ICU4X's case mapper for
scalar alternatives. The predicate runs synchronously and does
not allocate a set per match or keep per-thread property sets.
The upstream range and enumeration APIs still return sorted,
merged code point ranges or scalar values. The private callback
shares the ICU4X 2.2 `icu_collections` inversion list already used
by `icu_casemap`. Its direct dependency adds no registry package.
The signed input conversion retains ICU's endpoint clamping.
Set `NODE_BUILD` to the [producer checkout](#icu4x-and-ladybird-text-mapping).
[The generator](../engine-page/unicode-names.sh) reads the cached
[Unicode 17 export](https://github.com/laputa-systems/node-build/blob/e4ffde3047a8540d67a456f207b3c7a9e8c8caf6/sources.lock.json)
from ICU 78.3 (Unicode-3.0). Only exact property and value names, emoji
singleton ranges and ordered emoji sequences enter the generated header.
No data is fetched at runtime. The donor resolves names and validates
ECMAScript property kinds as before. The Rust lookup now accepts the
donor's full 32-bit property ID. IDs 65 and 71 share the basic emoji
scalar set. The five sequence-only properties match no individual
code point. ICU headers still define the constants, and locale services
still link to ICU4C.

The [comparison](unicode-properties.cpp) links the original and
replacement objects separately. Use a fresh directory for each run.
The programs create both record files exclusively. The negative
control must fail exactly one check. A symlink at either output
path must be rejected without creating its target.

```sh
agent-admit --memory-max 3G --wait 20m -- cpu-slot run --cpus 2 -- sh -es <<'PROOF'
set -u
root=$PWD
donor=$LADYBIRD_ROOT
p=$root/oracle/harness/engine-page
build=$donor/Build/release
ports=$donor/Build/release-deps/x64-linux-dynamic
d=$(mktemp -d "$TMPDIR/properties.XXXXXXXX")
echo "proof_dir=$d"
test "$(hostname)" = threadripper
test "$(git -C "$donor" rev-parse HEAD)" = "$(cat oracle/harness/wpt/ladybird.rev)"
git -C "$donor" diff --exit-code HEAD -- Libraries/LibUnicode/CharacterTypes.cpp
sha256sum "$donor/Libraries/LibUnicode/CharacterTypes.cpp" "$donor/Cargo.lock" "$ports/lib/libicuuc.so.78.3" "$ports/lib/libicudata.so.78.3"
export LD_LIBRARY_PATH="$build/lib:$ports/lib"
mkdir -p "$d/Libraries/LibUnicode"
cp "$donor/Libraries/LibUnicode/CharacterTypes.cpp" "$d/Libraries/LibUnicode/"
GIT_CEILING_DIRECTORIES="$TMPDIR" git -C "$d" apply --no-index \
    --include=Libraries/LibUnicode/CharacterTypes.cpp "$p/unicode-properties.patch"
sh "$p/unicode-names.sh" "$NODE_BUILD" >"$d/Libraries/LibUnicode/unicode-names.h"
printf '%s  %s\n' a4d48d1cbab5a8f366579c95c9497a448cda1bb40fd7a5c8ce8024b108330594 "$d/Libraries/LibUnicode/unicode-names.h" | sha256sum -c -
cat > "$d/Cargo.toml" <<'TOML'
[workspace]
[package]
name = "properties-test"
version = "0.1.0"
edition = "2024"
[lib]
path = "lib.rs"
crate-type = ["staticlib"]
[dependencies]
icu_properties = "=2.2.0"
icu_collections = { version = "=2.2.0", default-features = false, features = ["alloc"] }
icu_casemap = { version = "=2.2.0", default-features = false, features = ["compiled_data"] }
TOML
cp "$p/unicode-properties.rs" "$d/lib.rs"
cp "$donor/Cargo.lock" "$d/Cargo.lock"
for patch in normalization casing; do
    GIT_CEILING_DIRECTORIES="$TMPDIR" git -C "$d" apply --no-index --include=Cargo.lock "$p/$patch.patch"
done
cp "$d/Cargo.lock" "$d/patched.lock"
export RUSTC_WRAPPER= CARGO_TARGET_DIR="$d/target"
cargo metadata --offline --format-version 1 --manifest-path "$d/Cargo.toml" >"$d/metadata.json"
for name in test donor; do
    lock=$d/Cargo.lock
    if test "$name" = donor; then lock=$d/patched.lock; fi
    jaq --from toml -r '.package[] | select(.source) | [.name, .version, .source, .checksum] | @tsv' \
        "$lock" >"$d/$name.packages"
    LC_ALL=C sort -u "$d/$name.packages" >"$d/$name.sorted"
done
test -s "$d/test.sorted"
LC_ALL=C comm -23 "$d/test.sorted" "$d/donor.sorted" >"$d/unpinned"
test ! -s "$d/unpinned"
cargo build --offline --locked -j2 --release --manifest-path "$d/Cargo.toml"
compile() {
 clang++ -std=c++23 -Werror -Wall -Wextra -Wno-unqualified-std-cast-call -Wno-user-defined-literals -Wno-unknown-warning-option \
   -I"$donor" -I"$donor/Libraries" -I"$build" -I"$build/Libraries" -isystem "$ports/include" -c "$1" -o "$2"
}
compile "$root/oracle/harness/engine-closure/unicode-properties.cpp" "$d/test.o"
compile "$donor/Libraries/LibUnicode/CharacterTypes.cpp" "$d/original.o"
compile "$d/Libraries/LibUnicode/CharacterTypes.cpp" "$d/replacement.o"
for name in original replacement; do
 set -- "$d/$name.o"
 if test "$name" = replacement; then set -- "$@" "$d/target/release/libproperties_test.a"; fi
 clang++ "$d/test.o" "$@" -L"$build/lib" -L"$ports/lib" -Wl,-rpath,"$build/lib" -Wl,-rpath,"$ports/lib" \
    -llagom-unicode -llagom-ak -licui18n -licuuc -licudata -ldl -lpthread -lm -o "$d/$name"
 "$d/$name" "$d/$name.bin" > "$d/$name.log"
 cat "$d/$name.log"
 rg -x 'ICU=78.3' "$d/$name.log"
 rg -x 'checks=631705272 failures=0 negative=0' "$d/$name.log"
 llvm-nm -C "$d/$name" | rg -q -F ' T Unicode::code_point_has_general_category('
 llvm-nm -C "$d/$name" | rg -q -F ' T Unicode::code_point_has_script('
 llvm-nm -C "$d/$name" | rg -q -F ' T Unicode::code_point_has_script_extension('
 llvm-nm -C "$d/$name" | rg -q -F ' T Unicode::cjk_script_class('
 llvm-nm -uC "$d/$name.o" > "$d/$name.undefined"
done
cmp "$d/original.bin" "$d/replacement.bin"
cmp "$d/original.bin.layout" "$d/replacement.bin.layout"
sha256sum "$d/original.bin" "$d/replacement.bin" "$d/original.bin.layout" "$d/replacement.bin.layout"
test "$(sha256sum "$d/replacement.bin" |cut -d' ' -f1)" = 0c0bc66049df007dc3cea7d02787f917864e3d817ac5dc29255942291ef5899b
test "$(sha256sum "$d/replacement.bin.layout" |cut -d' ' -f1)" = 7e811a3d9cd6e9d670277810f7b676f8dca546759e2007fd0244c5fa42e64d10
for sym in 'Unicode::bidirectional_class(' 'Unicode::line_break_class(' 'Unicode::code_point_extends_grapheme_cluster(' 'Unicode::joining_type(' 'Unicode::vertical_orientation(' 'Unicode::paired_bracket_key(' 'Unicode::find_forced_line_break(' 'unicode_layout_general_category' 'unicode_layout_line_break_class' 'unicode_layout_autospace_class' 'unicode_layout_joining_type' 'unicode_layout_vertical_orientation' 'unicode_layout_paired_bracket_key' 'unicode_layout_find_forced_line_break'; do
 for name in original replacement; do
  llvm-nm --defined-only -C "$d/$name" | rg -F " T $sym" >/dev/null
 done
done
rg -q 'manganese_unicode_simple_fold$' "$d/replacement.undefined"
rg -q 'manganese_unicode_layout_property$' "$d/replacement.undefined"
rg -q 'manganese_unicode_paired_bracket_key$' "$d/replacement.undefined"
for symbol in u_charDirection_ u_getBidiPairedBracket_ u_getIntPropertyValue_ u_foldCase_; do
 rg -q "$symbol" "$d/original.undefined"
 if rg "$symbol" "$d/replacement.undefined"; then exit 1; fi
done
llvm-nm -u "$d/target/release/libproperties_test.a" 2>/dev/null > "$d/rust.undefined"
if rg 'u_charDirection_|u_getBidiPairedBracket_|u_getIntPropertyValue_|u_foldCase_' "$d/rust.undefined"; then exit 1; fi
rg -q 'manganese_unicode_general_category$' "$d/replacement.undefined"
rg -q 'manganese_unicode_binary_property$' "$d/replacement.undefined"
rg -q 'manganese_unicode_script$' "$d/replacement.undefined"
rg -q 'manganese_unicode_has_script$' "$d/replacement.undefined"
if rg 'uscript_(getScript|hasScript)' "$d/replacement.undefined"; then exit 1; fi
ln -s "$d/missing" "$d/link"
status=0
"$d/replacement" "$d/link" || status=$?
test "$status" = 2 && test ! -e "$d/missing" || exit 1
ln -s "$d/missing" "$d/collision.bin.layout"
status=0
"$d/replacement" "$d/collision.bin" || status=$?
test "$status" = 2 && test ! -e "$d/missing" || exit 1
status=0
"$d/replacement" "$d/negative.bin" --negative > "$d/negative.log" || status=$?
test "$status" = 1
cat "$d/negative.log"
rg -x 'checks=631705272 failures=1 negative=1' "$d/negative.log"
compile "$root/oracle/harness/engine-closure/case-closure.cpp" "$d/case-closure.o"
for name in original replacement; do
 set -- "$d/$name.o"
 if test "$name" = replacement; then set -- "$@" "$d/target/release/libproperties_test.a"; fi
 clang++ "$d/case-closure.o" "$@" -L"$build/lib" -L"$ports/lib" -Wl,-rpath,"$build/lib" -Wl,-rpath,"$ports/lib" \
    -llagom-unicode -llagom-ak -licui18n -licuuc -licudata -ldl -lpthread -lm -o "$d/case-$name"
 "$d/case-$name" > "$d/case-$name.log"
 rg -x 'sensitive=3048 intervals=1121594 checks=3621218 failures=0 negative=0' "$d/case-$name.log"
done
status=0
"$d/case-replacement" --negative > "$d/case-negative.log" || status=$?
test "$status" = 1
rg -x 'sensitive=3048 intervals=1121594 checks=3621218 failures=1 negative=1' "$d/case-negative.log"
rg -q 'manganese_unicode_case_ranges$' "$d/replacement.undefined"
rg -q 'manganese_unicode_has_case_variant$' "$d/replacement.undefined"
rg -q 'UnicodeSet::closeOver' "$d/original.undefined"
if rg 'UnicodeSet::(applyIntPropertyValue|closeOver|contains)' "$d/replacement.undefined"; then exit 1; fi
compile "$root/oracle/harness/engine-closure/regex-properties.cpp" "$d/regex-properties.o"
for name in original replacement; do
 set -- "$d/$name.o"
 if test "$name" = replacement; then set -- "$@" "$d/target/release/libproperties_test.a"; fi
 clang++ "$d/regex-properties.o" "$@" -L"$build/lib" -L"$ports/lib" -Wl,-rpath,"$build/lib" -Wl,-rpath,"$ports/lib" \
    -llagom-unicode -llagom-ak -licui18n -licuuc -licudata -ldl -lpthread -lm -o "$d/regex-$name"
 "$d/regex-$name" > "$d/regex-$name.log"
 rg -x 'properties=76 singles=2386 sequences=5520 checks=84681273 failures=0 negative=0' "$d/regex-$name.log"
done
status=0
"$d/regex-replacement" --negative > "$d/regex-negative.log" || status=$?
test "$status" = 1
rg -x 'properties=76 singles=2386 sequences=5520 checks=84681273 failures=1 negative=1' "$d/regex-negative.log"
for sym in u_getBinaryPropertySet u_hasBinaryProperty u_getPropertyName u_getPropertyValueName uscript_getName uscript_getShortName; do
 rg -q " U ${sym}_78$" "$d/original.undefined"
done
if rg 'icu_78::| U [[:alnum:]_]+_78$' "$d/replacement.undefined"; then exit 1; fi
PROOF
```

Both implementations passed 631,705,272 checks including every code
point and five out-of-range values. The script comparisons cover all
ICU 78.3 script IDs and six invalid IDs. The record files for general
category and binary properties both had SHA-256
`0c0bc66049df007dc3cea7d02787f917864e3d817ac5dc29255942291ef5899b`.
The layout comparisons include the LibWeb wrappers and forced line
breaks in UTF-16 text. Both layout files had SHA-256
`7e811a3d9cd6e9d670277810f7b676f8dca546759e2007fd0244c5fa42e64d10`.

The [case closure check](case-closure.cpp) uses ICU 78.3 directly as
a reference for both executables. Check every single-code-point range,
all 256-code-point blocks, adjacent ranges for the 3,048 case-sensitive
code points, reversed ranges and values outside Unicode. Verify ordered
output prefixes and bounds, sensitive and insensitive properties and
both regular-expression modes. The negative control changes the
expected result for the Kelvin sign. Each executable must pass
3,621,218 checks, including 1,121,594 intervals, and the altered run
must fail exactly once. These counts and the two record hashes matched
on both `1f8ec02e` and `495196aa` with the matching donor libraries.

[The regex comparison](regex-properties.cpp) checks all 76 binary
properties at every code point and seven out-of-range values, all
category and binary aliases, invalid names, and all 2,386 singletons
and 5,520 multi-code-point sequences in donor order across the seven
string properties. Each run must pass 84,681,273 checks. Inverting the
expected Alphabetic result for U+0041 must fail exactly once. The
replacement `CharacterTypes.cpp` object must import no ICU4C symbols.
Both revisions passed. Missing or changed export data stopped generation
before any header bytes were emitted.

### LibUnicode list formatting

Build the [standalone node-build producer](#icu4x-and-ladybird-text-mapping)
above. Set `NODE_BUILD` to the absolute path of that checkout. The
static amd64 replay copies the C header and Rust archive, checks both
digests on the staged files and links the archive after the donor Rust
archives. It does not build or run Node. Altering either source input
must stop the replay before compilation.

The [adapter](../engine-page/list-format.patch) retains Ladybird's
locale selection and uses the node-build list formatter and its existing
CLDR data. The provider calls back synchronously with literal spans or
element indices. Returning the original UTF-16 elements preserves lone
surrogates. Empty elements contribute no field and do not interrupt a
literal. Directly mapping every callback to a separate part disagreed
with ICU on 26,100 of the initial 110,925 comparisons despite identical
formatted text.

Run the [comparison](list-format.cpp) in the pinned environment. It
links the original C++ implementation and the adapter separately. Check
each code unit and every part boundary for all three types and all
three widths, including Spanish and Hebrew context, duplicate entries,
mixed storage, NUL, empty items and unpaired surrogates. The control
uses the unit pattern for every list and must differ. Neither writer
can replace an existing file or follow a symlink. Each implementation
matched 154,548 cases across 954 locale tags with record SHA-256
`1217cbdf05a0d29b7e812755e7e267e13aa1842a0f28011e4967acb1c129c3d7`.

```sh
agent-admit --memory-max 1280M --wait 12m -- cpu-slot run --cpus 2 -- sh <<'PROOF'
set -eu
d=$(mktemp -d "$TMPDIR/lists.XXXXXXXX")
donor=$LADYBIRD_ROOT
build=$donor/Build/release
ports=$donor/Build/release-deps/x64-linux-dynamic
p=$PWD/oracle/harness/engine-page
n=$NODE_BUILD
producer=$n/build/x86_64-unknown-linux-musl/icu4x/libnode_icu4x.a
printf '%s  %s\n' 64be4577e8a73cae0f4c8652b6432b11dd326da26344235205ffd691a48c21d0 "$n/rust/icu4x/node-icu4x.h" \
    b057250b56dd0786ae8bf2ab9fa15951e9a4afe4f0b9335b68ae3fd570db446d "$producer" | sha256sum -c -
compile() {
    clang++ -std=c++23 -Werror -Wall -Wextra -Wno-unqualified-std-cast-call -Wno-user-defined-literals -Wno-unknown-warning-option -fno-exceptions -fno-rtti -ffunction-sections -fdata-sections -I"$donor" -I"$donor/Libraries" -I"$build" -I"$build/Libraries" -I"$n/rust/icu4x" -isystem "$ports/include" -c "$1" -o "$2"
}
patch --quiet --batch --forward -F0 -o "$d/ListFormat.cpp" "$donor/Libraries/LibUnicode/ListFormat.cpp" < "$p/list-format.patch"
compile "$d/ListFormat.cpp" "$d/replacement.o"
check=$PWD/oracle/harness/engine-closure/list-format.cpp
compile "$check" "$d/test.o"
compile "$donor/Libraries/LibUnicode/ListFormat.cpp" "$d/original.o"
ulimit -c 0
for name in original replacement;do
    set -- "$d/$name.o"
    if test "$name" = replacement; then set -- "$@" "$producer"; fi
    clang++ "$d/test.o" "$@" -L"$build/lib" -L"$ports/lib" -Wl,-rpath,"$build/lib" -Wl,-rpath,"$ports/lib" -Wl,--gc-sections -llagom-unicode -llagom-ak -licui18n -licuuc -licudata -ldl -lpthread -lm -o "$d/$name"
    "$d/$name" "$n/rust/icu4x/src/list-locales.txt" "$d/$name.bin"
    sha256sum "$d/$name.bin"
done
cmp "$d/original.bin" "$d/replacement.bin"
"$d/replacement" "$n/rust/icu4x/src/list-locales.txt" "$d/negative.bin" --negative
status=0
cmp -s "$d/negative.bin" "$d/original.bin" || status=$?
test "$status" = 1
ln -s "$d/missing" "$d/link"
status=0
"$d/replacement" "$n/rust/icu4x/src/list-locales.txt" "$d/link" || status=$?
test "$status" = 2 && test ! -e "$d/missing" || exit 1
llvm-nm -uC "$d/replacement.o" > "$d/undefined"
for func in new format drop; do
    rg -q "node_icu4x_list_${func}$" "$d/undefined"
done
if rg 'icu_[0-9]+::ListFormatter' "$d/undefined"; then exit 1; fi
PROOF
```

## Source reduction

Rebuild a separate warm checkout at the same pin with the normal
allocator and `ENABLE_JS_JIT=OFF`. This reconfigures its build directory.
Use the same checkout for the subsequent inventory. Without the option,
the script explicitly selects the normal JIT-enabled build.

```sh
agent-admit --memory-max 9G --wait 30m -- cpu-slot run --cpus 4 -- \
    sh oracle/harness/wpt/linux/ladybird.sh --no-js-jit
agent-admit --memory-max 2G --wait 30m -- cpu-slot run --cpus 2 -- \
    python3 -B oracle/harness/engine-closure/run.py --ladybird "$LADYBIRD_ROOT"
```

The unmodified pin failed to compile without the JS compiler.
[no-js-jit.patch](no-js-jit.patch) imports `Must` in both modes and
gates a slow path re-export and three bound-function offsets on the
JIT feature. The build mounts the three files read-only from a temporary
directory. It leaves warnings fatal and the pinned Git tree unchanged.
The [notice](../engine-js/LICENSE.ladybird) applies to the overlay.

| Measurement | Original | Without JS JIT |
|---|---:|---:|
| LibWeb bytes | 94,100,944 | 90,946,800 |
| Candidate pool bytes | 525,242,079 | 522,087,935 |
| Reduced filesystem bytes | 449,872,447 | 446,718,303 |
| LibWeb symbols containing `libjs_jit::` | 1,907 | 0 |
| LibWeb symbols containing `libwasm_jit::` | 332 | 332 |

Use `nm -C` on `Build/release/lib/liblagom-web.so`. The reduced
SHA-256 was `6610dbf4bbb16e1a7c16a3bb2d48b0427d58911bd9c663b9c6d5002e713ae9f2`.
Ninja's `test-web` inputs dropped the LibJS JIT archive and kept
LibWasm's JIT. Both runs kept all five helpers. The smaller build
passed the same 21 local checks through the isolated filesystem and
direct launch, including 60 normal task exits on the latter. Removing
the required WebView library still stopped the loader. The [interpreter
comparison](../engine-js/README.md) also retained every passing case.
Removing JS code generation alone saves 3,154,144 bytes. It leaves the
service graph and the separate Wasm compiler in place.
