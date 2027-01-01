# Roadmap

This is the single plan for this repository: all current and future work, and the handoff for resuming it. Campaigns are sections below, and their items interleave in **Sequence**. "Resume the roadmap" means continue from **Status**.

## Status

**winding down** 2027-01-01. No new campaign work. Finish or park
the current attempts and verify publication before pausing.

- **Three parallel milestones (2026-12-31).** Prioritize the next
  Laputa desktop trial. Use the same tickets and acceptance witnesses
  for all three milestones. A beta result applies only to the tested
  image, profile and workflows.

  **Practical beta.** Start with an opt-in Crabc build under Tinyland
  on amd64. Use an isolated, disposable profile and signed-out or
  recorded pages. Exercise a real task from launch through restart
  and rollback on one image. First reproduce the Hacker News interaction
  (MNG-75), open a repository file and go back (MNG-72), and recover
  committed state after interruption (MNG-70). Exercise the installed
  suite from the desktop without a debugger (MNG-44, 46, 48–56 and
  69). Verify denial and revocation before relying on optional access.
  Record the exact build, site, failed action and smallest reproducer
  in the owning ticket. Prioritize defects that interrupt these tasks.

  Before use on live sites, require independent review of the exact
  beta build's confinement, origin and permission boundaries, profile
  isolation, network behavior and recovery. Run negative controls and
  resolve any correctness or safety failures affecting those workflows.
  Keep signed-in journeys with the owner at O1. The installed opt-in
  pin predates the recent desktop and extension work. Recheck it or
  qualify a new candidate before attributing those results to an image.

  **Fleet dependency gate.** Block promotion of a browser containing
  OpenSSL under [STUF-148](https://github.com/laputa-systems/stuff/blob/main/work/tickets/STUF-148.json).
  The published `6dca7b73` executable defines `EVP_DigestInit_ex`,
  `EVP_PKEY_new` and `OSSL_PROVIDER_load`. Check the full published
  digest below and run `llvm-nm -j --defined-only "$published"` to
  reproduce. The network transport already uses Rustls and Graviola.
  The amd64 static replay now uses [Graviola and RustCrypto](../oracle/harness/engine-closure/README.md#ladybird-digest-and-hmac-providers)
  for all seven LibCrypto digest, HMAC, HKDF and PBKDF2 variants.
  It uses tiny-keccak for cSHAKE and KMAC. Differential checks against
  the pinned donor include key and output limits and invalid inputs.
  AES-CBC, CTR, GCM, key wrap, ChaCha20-Poly1305, Argon2, Ed25519 and
  X25519 use Rust providers behind the existing LibCrypto interfaces.
  The EC, hybrid and module-lattice providers landed at
  [`abe245e2`](../oracle/harness/engine-closure/README.md#integrated-key-and-text-providers).
  RSA and key imports followed at `256506e9`, fixing 27 failures.
  At [`6529f716`](../oracle/harness/engine-closure/README.md#embedded-browser-without-openssl)
  Ed448, X448 and AES-OCB also use Rust. Neither amd64 page link
  includes OpenSSL. Both browsers passed 103 journeys and all 178
  protected documents in two profiles. All 620 Web Crypto fields
  matched the preceding build. The Crabc [vcpkg inventory](../oracle/harness/engine-closure/native-6529f716.tsv)
  covers 14 archives. Each use still needs review. The WebView XPI
  verifier remains outside the embedded build. Review the prerelease
  448-bit dependencies, Argon2 and the RSA input limits before promotion.
  Keep the gate closed until the complete link inventory,
  WebCrypto and certificate checks pass on both architectures.
  A stripped symbol table cannot establish absence.

  **ICU4C removal.** The amd64 static page replay uses Ladybird’s
  existing ICU4X 2.2 data for JavaScript string normalization. The
  [node-build producer](https://github.com/laputa-systems/node-build/tree/e4ffde3047a8540d67a456f207b3c7a9e8c8caf6/rust/icu4x)
  can allocate the whole output before LibJS checks its length.
  The [bounded implementation](../oracle/harness/engine-closure/README.md#libjs-normalization)
  and that producer each passed 400,680 Unicode 17 comparisons.
  [JavaScript case mapping](../oracle/harness/engine-closure/README.md#libjs-case-mapping)
  also uses ICU4X for upper and lower case. The bounded adaptation of
  node-build’s Greek rules matched 16,800 ICU 78.3 results.
  LibUnicode normalization, UTF-8 and UTF-16 casing, general category,
  scripts and eleven binary properties share ICU4X data with LibJS.
  The C++ controls matched 400,704 normalization cases, 3,582,480
  UTF-8 and 3,337,704 UTF-16 mappings, 2,356 searches and 619,449,493
  property checks. Including layout, scripts and regex properties, the
  comparison covers 631,705,272 checks. List formatting and grapheme
  segmentation use the pinned node-build producer. Both browsers
  matched 1,404 JavaScript list and grapheme cases.

  The [URL host adapter](../oracle/harness/engine-closure/README.md#liburl-host-conversion),
  [fullwidth mapping](../oracle/harness/engine-closure/README.md#libunicode-fullwidth-mapping)
  and [bidirectional layout](../oracle/harness/engine-closure/README.md#libweb-bidirectional-layout)
  now use Rust behind Ladybird’s interfaces. At `bb635998`, two of
  14 layout probes changed. Both now position the isolated run in
  the expected visual order. At `d877b4fe` the [regex and character
  property checks](../oracle/harness/engine-closure/README.md#libunicode-character-properties)
  also cover case closure, aliases and emoji strings on both Ladybird
  revisions. The pinned amd64 browsers passed 105 journeys and 178
  protected documents in both profiles. Both interpreters passed all
  93,004 admitted Test262 case IDs and modes against the control.

  ICU4C remains linked. Eighteen of 922 C++ objects still reference
  ICU4C directly. The Crabc executable retains 27,687,488 ICU data
  bytes. Both builds matched all 12,150 H07 casing and normalization
  fields in isolation. Musl matched 12,928/21,850 observations on the
  full replay and Crabc ran out of renderer memory after holdout.
  Keep the [remaining Intl comparisons](../oracle/harness/engine-closure/README.md#icu4x-comparisons-still-open)
  separate from accepted substitutions. Preserve locale resolution,
  segmentation flags, dictionary boundaries and number parts.
  The [likely-subtag adapter](../oracle/harness/engine-closure/README.md#libunicode-likely-subtags)
  at `dea9ce43` matched all 784,079 inputs in both directions against
  the two compiled Ladybird controls. Both browsers repeated the
  journey, contract and Test262 results. All 61 locale cases matched
  `d877b4fe`. The raw node-build call
  rejected 2,876 LibJS-valid tags and changed 13 `jaw` results in the
  CLDR corpus. The [canonical tag adapter](../oracle/harness/engine-closure/README.md#libunicode-canonical-tags)
  matches both compiled controls on 799,258 LibJS-valid records
  and 9,063 compact and wide cases. There are 416 differences on
  rejected inputs. Initial locale construction and tag export still
  need ICU4C. At `1c6ea81d` the [case mapper](../oracle/harness/engine-closure/README.md#libjs-case-mapping)
  matched 123,536 titlecase records and 222,612 layout edit records
  against both Ladybird revisions. The [sentence adapter](../oracle/harness/engine-closure/README.md#libunicode-sentence-boundaries)
  preserves all 13,523 records in the two standalone comparisons.
  The amd64 replay at `574537d1` passed 105 browser journeys, 178
  protected documents in each profile and all 93,004 Test262 modes
  on each runtime. The [global keyword lists](../oracle/harness/engine-closure/README.md#libunicode-global-keyword-lists)
  and locale-specific collation, calendar and numbering system order
  match both compiled Ladybird revisions on 38,650 records. The
  numbering adapter uses node-build's CLDR archive and ICU4X fallback.
  The [locale inventory](../oracle/harness/engine-closure/README.md#libunicode-installed-locales)
  matches all 906 donor tags and 950 installed forms on both revisions.
  [Script direction](../oracle/harness/engine-closure/README.md#libunicode-script-direction)
  matches both controls for all 456,976 four-letter codes and 852
  long-name checks. The [option aliases](../oracle/harness/engine-closure/README.md#libunicode-keyword-aliases)
  match 30,030 records on both revisions using the node-build table.
  [Quotation marks](../oracle/harness/engine-closure/README.md#libunicode-quotation-marks)
  match both controls on 785,169 tags. The browser journey compares
  automatic and explicit nested quotes across 16 languages.
  The [amd64 replay](../oracle/harness/engine-closure/README.md#libunicode-quotation-marks)
  at `831853ad` passed all 106 journeys, 178 protected documents
  in both profiles and 93,004 Test262 modes on Crabc and musl.
  Both binaries also passed the current extension header journey
  and the resource check. The full Intl comparison remains open.
  [Likely subtags](../oracle/harness/engine-closure/README.md#libunicode-likely-subtags)
  now use Ladybird's locale serializer in place of ICU's builder.
  Both controls match for all 784,079 inputs. The separate extension
  comparison matches 44,980 results from the previous Manganese adapter.
  [Display labels](../oracle/harness/engine-closure/README.md#libunicode-display-labels)
  use node-build and the quotation mark resolver. Both compiled
  controls match 1,871,054 region, script and calendar records and
  319,272 currency triples. They also match 1,543,785 pairs of
  standard and dialect language names. Date and time field labels
  match all 175,212 results under each of three process defaults.
  The replacement object drops `ucurr_getName_78`, both display
  name factories and the field pattern generator. The donor still
  supplies time zone names, the process default and unresolved tag
  parsing.
  Locale parsing, word and line segmentation and dependency review
  remain open.

  **Fleet convergence.** Preserve the Shadowdriver result and rerun
  affected controls on changes. Continue bctl, deployment and rollback
  independently. Give the ARM64 lane first call on the next available
  build capacity alongside desktop work. Use the offline Crabc
  preflight. Keep host tools separate from target archives. Qualify
  the same ARM64 binary at 4 KiB and 16 KiB with explicit allocator
  and GC checks before claiming Aurora support.

  The [ARM64 dependency probe](../oracle/harness/engine-page/README.md#arm64-dependency-probe)
  runs Brotli, simdutf, zlib, zmij, ICU4X normalization and casing,
  HarfBuzz shaping on a FreeType face, Skia CPU rasterization and the
  Rustls/Graviola ClientHello in the ARM64 Linux VM on Sentry macOS.
  Keep ARM64 emulation there. Require a digest from the guest after
  execution. SSH reported success on a failed pixel control.
  Two Manganese checkout paths produced identical bytes with Ladybird
  fixed. [Ladybird's collector](../oracle/harness/engine-page/README.md#arm64-collector-suite)
  also passed on Sentry from two checkout paths. The same static
  executable passed 168 cases and both small-cage controls. The 951
  amd64 compilation records were identical before and after the
  selector change. The offline [ARM64 page preflight](../oracle/harness/engine-page/README.md#arm64-page-objects)
  passed at `abe245e2` (MNG-130), including the same 951 C++ units,
  8,550 members of 14 donor Rust archives, the Vanadium probe and
  the ARM64 node-build producer. It rejects amd64 and mixed inputs.
  After the provider changes at `d877b4fe`, 945 C++ targets and their
  source paths still matched amd64. The cross-build verified 8,882
  members of the 14 Rust archives and 111 port archives.
  The [page geometry check](../oracle/harness/engine-page/README.md#arm64-page-geometry)
  passed at `4ef14897` (MNG-131). The old Crabc reported 4 KiB
  on Aurora's 16 KiB kernel. For this probe only, Crabc
  `9e3b3d6c` reported the actual page size. One binary passed the
  reservation, discard, allocation and atomic checks on both Sentry
  guests. At `4a33e771` the [ARM64 file services](../oracle/harness/engine-page/README.md#arm64-file-services)
  passed 30 tests on Sentry. The amd64 browsers repeated all 105
  journeys and 178 protected documents in both profiles. Both
  interpreters matched the control on all 93,004 Test262 modes.
  Both embedded host targets now pass `cargo check`. The
  [native policy check](../oracle/harness/engine-page/README.md#arm64-native-worker-policies)
  runs the Crabc sandbox suite and the page and network kernel
  tests on Sentry. Keep the allocator reservations in sync with
  the browser. The offline [ARM64 browser link](../oracle/harness/engine-page/README.md#arm64-browser-link)
  reached the AArch64 linker on the tree based on `0c11046c`.
  All 285 unresolved symbols came from ICU4C. At `300176aa`, all
  945 page objects passed target checks and 278 symbols remained,
  all from ICU4C. At `4544237f` the count fell to 272 across the
  same 16 files. The new variant lookup serves quotation fallback
  and legacy variant checks. At `d38c365f` all 945 page objects
  and 597 node-build objects passed architecture checks. The link
  still lacked 264 ICU4C symbols across 16 files, eight fewer than
  at `4544237f`. At `e984a880` both object checks passed again.
  The currency and language substitutions removed two more symbols,
  leaving 262 ICU4C symbols across the same 16 files. No binary
  reached Sentry. MNG-132 remains open for the link, ISA inspection
  and role startup.

  **Engine maturity.** Keep the full web ledger, native dependency
  reduction and upstream maintenance moving. Unrelated conformance
  failures stay open without blocking a bounded beta trial. Preserve
  the MNG-15 performance and compiler prerequisites, MNG-16 final
  security review and R1 through R2 release gates. No beta result
  promotes a build or changes a production default.

- **Native closure resumed 2026-12-30.** Use the fleet `todo` from
  usr `ebdeed509a97552264487afc0cd2e502b67e9253` or a compatible
  successor. Run `todo check`, `todo ready` and `todo show ID`
  from the checkout. The [typed tickets](../work/tickets/) define
  prerequisites and acceptance. The coordinator assigns exclusive
  branches from ready packets, with P0 first, then the milestone
  priorities above and numeric ID as a
  tie-breaker. Packets do not grant a claim. Preserve the admitted
  case IDs in every profile. Missing, incorrect, unsupported, timed
  out, crashed and unexecuted cases remain open. After two attempts
  without progress, diagnose the cause before a third. Park a third
  failure with its reproducer and unblock condition. Require independent
  review before acceptance. Defer performance work until the entire
  native functional surface passes. Keep Hydrogen and desktop defaults
  unchanged through the separate promotion gates.

  **Functional work.** Reserve MNG-8 through MNG-14 for integrated
  qualification by the coordinator. Claim one ready child at a time
  through the fleet claim authority. Check the packet's write scope
  against live claims before assigning overlapping files. A ready
  packet says nothing about who is working on it. Use `todo show`
  on the parent to see its required children, then on a child for
  its prerequisites and acceptance checks. The coordinator verifies
  the joined result against the original parent criteria.

  | Gate | Child tickets | Integration evidence |
  |---|---|---|
  | MNG-8 | MNG-17–28 | Paired Reactor appliances |
  | MNG-9 | MNG-29–38 | Rust SDK, Grab and browser protocol |
  | MNG-10 | MNG-39–56 | Unmodified installed extensions |
  | MNG-11 | MNG-57–78 | Tinyland image and signed-out sites |
  | MNG-12 | MNG-79–120 | Thirty web areas, retained runtimes and complete ledger |
  | MNG-13 | MNG-121–129 | Provenance and reproducible amd64 closure |
  | MNG-14 | MNG-130–139 | ARM64 closure, both page sizes and Reactor comparison |

  **Upstream refresh and desktop control (`003200ab`).** A source
  rehearsal applied 49/49 embedded donor patches at `1f8ec02e` and
  43/49 at `495196aa`. The [direct host](../oracle/harness/engine-host/README.md)
  applied 3/3 at both. The four [previous conflicts](../oracle/harness/engine-page/README.md#rehearsing-an-upstream-update)
  remained. Two more affected audio decode callbacks and mouse event
  geometry. That rehearsal stopped before compiling. MNG-128
  establishes repeatability at the pin only.

  Reproduce on clean source trees with `patch -p1 --batch --forward -F0`
  in static replay order. Include the 42 engine-page patches targeting
  Ladybird, no-js-jit under LibJS/Rust/src, three engine-js patches,
  the Wasm interpreter and Vanadium `f4302e26` listener-count and client.
  Compare engine-host driver, fetch and webview separately. The 117
  engine-page patch files include 70 targeting `crates/`. Neither
  count measures integration effort.

  **First compiled refresh.** The [reproduction instructions and results](https://github.com/laputa-systems/manganese/blob/6e66726c90a442436a1171c8e0b3687745b7689e/oracle/harness/engine-page/README.md#building-the-newer-ladybird-revision)
  cover Manganese `177c81d5` with Ladybird `495196aa` and
  [Vanadium `a4b8609f`](https://github.com/laputa-systems/vanadium/commit/a4b8609fdc02138cd31cac4e935f31b1fa4a9038).
  Upstream weak-token cleanup replaced one overlay. The other five
  conflicts required adaptations. Building exposed further changes to
  proxy exports, frame and font resources, input tracing and VM cleanup.
  The static replay selected 956 C++ units, up from 951, and the same
  14 Rust archives. All 170 collector cases and two small-cage cases
  passed. Both Crabc and musl passed 103 journeys, 178 protected
  documents in each profile and the Tinyland Hacker News replay.
  GitHub still loaded neither scripts nor stylesheets. The two dynamic
  CSS request controls failed at both pins and passed in static replay.

  Keep the production pins unchanged. Repeat with the newer native
  providers and build the direct host for a like-for-like comparison.
  Measure removable adaptations and the remaining deployment work
  on both paths at the next refresh. Threadripper retains the evidence
  in `~/.local/share/manganese/upstream-177c81d5/495196aa/`.

  The [recorded cross-origin experiment](https://github.com/laputa-systems/manganese/blob/f816938d3a1a2f72ce603d50f044c05e385a58df/oracle/harness/engine-page/README.md#recorded-cross-origin-assets)
  with [Vanadium `b80e37ac`](https://github.com/laputa-systems/vanadium/commit/b80e37ac8d7211e7deb0d4706f967f58b765eaf9)
  finished 63 scripts and 21 stylesheets on the first GitHub page.
  Neither build reached the README click. Styles alone changed the
  Tinyland frame. Scripts alone exhausted the 64 MiB Crabc renderer
  and lost the musl page. Keep both experiments off the default path.
  Isolate script execution and memory use before widening access.

  Replaying [Hacker News](../oracle/harness/engine-page/README.md#browsing-a-signed-out-hacker-news-thread)
  with the published `6dca7b73` missed the first Tinyland frame. Without
  Tinyland the replies stayed expanded after the click. Development
  Crabc `38da71d2` passed the Tinyland frames and both interactions.
  Hydrogen r2 passed the interaction. This compares executables on
  Threadripper. Repeat on the installed Laputa image before making a
  beta claim. Verify `~/.local/share/manganese/host-cost-003200ab/SHA256SUMS`
  for the source replay script, ordered input hashes, results and site logs.

  **Recovery.** Threadripper holds the independent recovery store in
  `~/.local/share/manganese/reclaim-2026-12-29/`. From that directory,
  run `sha256sum -c SHA256SUMS` and
  `git --git-dir=recovery.git fsck --full`. The original archive
  `lanes.tar.gz` has SHA-256
  `9b2ef6e56a8ec049d0664bf6c47668d449bdf99b1ea278db3b77b5ddbcbdf945`.
  It preserves staged and unstaged patches and untracked contents.
  The separate Git store contains all 40 bases and reconstructed trees.
  Use `git --git-dir=recovery.git diff refs/bases/engine-intl refs/trees/engine-intl`
  to inspect a lane and `git --git-dir=recovery.git archive refs/trees/engine-intl`
  to export its complete tree. Against `7bd951ff`, `engine-repeat`
  has no remaining change. The other snapshots contain overlapping
  work. See `three-way.txt` for the path-level comparison and
  `harvest/engine-{intl,script,wasm}.diff` for the 16 clean changes,
  each relative to that candidate. Recounted the truncated Intl hunk
  header in the recovered copy. The original export remains intact.
  Both interpreter builds failed `relative-parts.js` and reached the
  ten-second bound on `large-arrays.js`. These are diagnostics outside
  the frozen ledger. Hydrogen r2 passes both probes. Keep the current
  extension sender, event and capacity checks and asynchronous download
  assertions. The older hooks and synchronous fixtures predate these
  contracts. Independent review accepted the snapshot audit (MNG-5).
  Verify the diagnostic receipts with `sha256sum -c audit/SHA256SUMS`
  from the recovery store. Do not apply the archived Wasm pool changes. They require
  a 512 GiB primitive cage in place of 16 GiB. Preserve the trap handler
  and memory cases for separate qualification under the existing limits.
  For the recovered memory case, apply `audit/intl-wasm-journeys.diff`
  to `7bd951ff` with the recovered `relative-parts.js`. Use
  `journey.py --case wasm-memory` with shared limits for Hydrogen
  and delegated limits for Manganese. An inline icon keeps the fixture
  free of unrelated favicon traffic. Hydrogen passed page and worker.
  Both original Manganese builds timed out on the page with a peer
  reset and no renderer OOM. Neither reached the worker.

  **Recovered Intl control.** Run
  `python3 -B oracle/harness/engine-page/page_intl.py --help` for the
  two isolated commands. Require Hydrogen r2 to reproduce all 21,850
  observations before comparing a browser. The original musl control
  matches 12,650, including 536/786 explicit en-US cases. The original
  Crabc candidate lost the renderer to OOM twice after holdout. It has
  no complete score. Keep those failures distinct from the frozen WPT
  counts. None of the recovered engine patches has passed qualification.

  **Corrected amd64 candidate.** `4efaac42` includes atomic cookie
  writes and evictions (`417543bb`), explicit profile rejection before
  readiness (`a400fc84`) and attachment error propagation (`99bed668`).
  Two clean static replays at the same source path on Threadripper
  produced the same 188,670,784-byte Crabc executable, SHA-256
  `6dca7b7386fd1b0ccb1e1c09d0f4b34a07bf635645ead6cdf6ca92cf9de403ba`.
  Keep the qualified donor and its vcpkg inputs fixed. Use the replay
  command below in `.work/wt/p0-pinned` with fresh `.work/tmp` and
  distinct Kache stores, namespaces and daemon sockets for each run.
  The embedded release profile uses one codegen unit for kbvm because
  cross-unit promotion varied LLVM symbol names at `d73bf908`.

  **Cross-checkout replay (MNG-121).** Two more offline builds at
  `verified121-c` and `relocated-121-verification` matched one another
  and the published executable byte for byte. This relocates Manganese.
  The donor and the external Vanadium package path stay fixed. Cargo
  includes the external source path in its package identity.

  The first two relocated controls changed the sizes of `.eh_frame`,
  `.rodata.str1.1`, `.strtab` and `.symtab`. One also changed
  `.relro_padding`. Normalizing LLVM suffixes removed 32,929 symbol
  differences. Four generated Rust filenames embedded the build root.
  Remapping only the donor's temporary path at rustc invocation avoids
  changing Cargo's output directory hash. With that mapping and the
  original Vanadium path, only `.rodata.str1.1` still differed in size
  (−22 bytes). Alpine Clang 23.1.8-r1 selected different vcpkg archives.
  OpenSSL embedded different `engines-3` and `ossl-modules` paths.
  The [replay](../oracle/harness/engine-closure/rebuild.sh) mounts
  Clang 23.1.7-r0 privately and checks the 22 archived port inputs.

  On Threadripper, export the same `LADYBIRD_ROOT`, `CRABC_STATIC`,
  `SHADOWDRIVER_SOURCE` and `XSH_SOURCE` as for the static build. Set
  `VANADIUM` to a clean standalone clone at `3d90456e`. Verify the
  retained inputs and run from current main with two fresh names.
  The donor's `Build/caches/vcpkg-binary-cache` must contain the files
  listed in `ports.sha256`, also retained under `cache/`.

  ```sh
  set -eu
  store="$HOME/.local/share/manganese/path-4efaac42"
  (cd "$store" && sha256sum -c SHA256SUMS)
  (cd "$store/cache" && sha256sum -c ../ports.sha256)
  (cd "$store/toolchain" && sha256sum -c SHA256SUMS)
  rebuild="$PWD/oracle/harness/engine-closure/rebuild.sh"
  published="$HOME/.local/share/manganese/store/sha256/6dca7b7386fd1b0ccb1e1c09d0f4b34a07bf635645ead6cdf6ca92cf9de403ba"
  for root in replay-a replay-second; do
      git worktree add --detach ".work/wt/$root" 4efaac4206ac866ae243c4457af348ae0d20662a
      (cd ".work/wt/$root" && agent-admit --memory-max 8G --wait 120m -- cpu-slot run --cpus 4 -- sh "$rebuild" "$published")
  done
  file=.work/tmp/engine-static/page/manganese-crabc
  cmp ".work/wt/replay-a/$file" ".work/wt/replay-second/$file"
  ```

  Crabc and musl each passed 99 browser journeys and 178 documents
  in both sample profiles with unchanged ordered IDs. On bctl
  `809fb212e`, the installed Crabc file matched the digest above.
  Attachment, reconnect, headed → headless → headed persistence and
  reopening Hydrogen passed with separate profile disks. Check the
  receipts with `sha256sum -cs SHA256SUMS` in
  `~/.local/share/manganese/mng6-4efaac42/`.

  **Published opt-in browser.** The
  [amd64 executable](https://oci-blobs.17166969.xyz/sha256/6dca7b7386fd1b0ccb1e1c09d0f4b34a07bf635645ead6cdf6ca92cf9de403ba)
  from `manganese/browser:amd64-4efaac4206ac` matched both clean builds
  after anonymous readback. Laputa `integrate/manganese-crabc` at
  `8ae3551c` and bctl `integrate/manganese-native` at `534ebe807`
  installed those exact bytes. The Tinyland QEMU profile passed
  including audio. Both consumers still require explicit selection.

  **Reactor display readiness.** The bctl integration branch advanced
  to `812462e7d` with the same guest payload. At `534ebe807`, three of
  ten Manganese mode sequences reset before the first display reply.
  The host now waits for one byte before handing off to the decoder.
  Reproduce with bctl's `tests/qualification/profile.xsh` using
  `BCTL_STARTUP_TRACE=1`, fresh fixture homes and ten alternating rounds
  of `attach` and `modes` for Hydrogen and Manganese. Both reached 40 of
  40 display ready events. The Linux reset controls distinguish an
  unread configuration from a partial reply. Verify `SHA256SUMS` in
  `~/.local/share/manganese/mng8-6dca7b73` and `mng8-readiness` there.

  **SDK reconnect and profile continuity.** In `mng8-readiness`, each
  backend passed ten attachments. After the SDK requested termination,
  a second connection to the same endpoint evaluated `6*7` and the
  session still reported ready. Check for exactly one supervisor log
  with one `runner enter_vm` and one `supervisor console_guest_ready`
  per attachment. The separate `modes` proof requires three generations
  per round, headed → headless → headed. All 60 generations refused a
  live mode change, returned the stored value and sent the cookie while
  hiding it from script. Each first generation saved the exact headed
  download to the host. Check the ordered `roundtrips` in each
  `result.log` against the three supervisor logs.

  **Current consumer results.** The [managed suite](../oracle/harness/engine-page/README.md#managed-sdk-tests)
  advanced from 19/23 at Shadowdriver `5ff073fa` through 20/23 at
  `8b83347f` to 22/23 at `9f2e4a13` on published Crabc. Both Crabc and
  Hydrogen r2 passed the original 15 capture cases and four separate
  Linux controls. The pool test distinguishes process loss from terminal
  shutdown. The reveal test checks plain rendering and Grab's actual
  hook. The two stylesheet origins start 64 threads each. The web
  canary's 128-task leaf failed that fixture. The specified 384-task
  SDK leaf peaked at 146 without a limit event.

  Hydrogen passed the unchanged promotion test. Crabc retained its root
  during all twelve successful cross-site renders, so the SDK's detach
  assertion still failed. The independent close test forced real detaches
  on both browsers and verified retry, exhaustion and generation reuse.
  Replay `sdk_detach.py hydrogen31.jsonl events31.jsonl` on the earlier
  `sdk-8b83347f` traces to compare session lifetimes. Verify `SHA256SUMS`
  in `~/.local/share/manganese/sdk-9f2e4a13` for the new runs, including
  both static suite builds, transfer and target checks.

  **Local frame teardown.** Keep local child removal and root promotion
  as separate checks.
  Use the suite from `oracle/harness/native-shadowdriver/linux/run.sh --build-suite`
  with `sdk_targets.py SUITE --browser BROWSER` under the same isolation
  as the crawler. The staged SDK test addresses a worker session through
  its internal connection. Removing an observed child now emits one
  `Page.frameDetached` and leaves the root usable. This also holds on
  document replacement. Check the paired Crabc and musl receipts in
  `~/.local/share/manganese/frame-db8136ac`. The vcpkg compiler hash
  changed since the navigation replay. These builds qualify behavior
  only and leave the published pins unchanged.

  **Reactor clients and capture.** Replay the [paired guest checks](../oracle/harness/engine-page/README.md#reactor-clients-and-capture)
  with bctl's client selector at `9d3905b5e` and the published
  `6dca7b73` browser. Hydrogen passed 29 browser-use checks and
  18 agent-browser checks. Manganese passed 4 and 10 respectively.
  Neither browser-use mode submitted Ada on Manganese. The client
  reported unsupported key options and requires a Chrome product
  prefix. Preserve the actual browser identity and the assertion.
  Agent-browser submitted Lin by selector but found no Name or Submit
  reference. Six checks failed and the two actions requiring references
  did not run. Dialog, popup and both frame checks remain red.
  Both guests repainted after trusted input in both display modes.
  Only Hydrogen finished the 1280 by 720 form workflow. Both Manganese
  runs stopped at `Accessibility.getFullAXTree` on that baseline.
  Check `~/.local/share/manganese/clients-9d3905b5/SHA256SUMS` for
  the filtered receipts on Threadripper.

  **Focused editing.** The opt-in build pairs Vanadium `f93ba7f4`
  with the matching renderer. Both ends must handle the new
  `KeyboardInput` variants before the browser sends phases 5 and 6.
  Crabc `cdac7023` and musl `393b49f7` passed 100 journeys and all
  178 protected documents each, including the focused Ctrl+A journey
  with canceled and accepted keydown. The isolated Crabc guest still
  failed both browser-use forms. The separate `browser_harness`
  helper uses `SelectAll`, Backspace and split character phases.
  Receipts are in `~/.local/share/manganese/select-cdac7023`.

  **Reactor capture passed.** At `5cf192c4`, Crabc `2615f82e` and
  musl `9460432c` passed 101 browser journeys and all 178 protected
  contracts each. In the isolated Crabc guest and Hydrogen, both
  headed and headless, every pixel matched both 800 by 600 references
  before and after trusted input. All four bctl Shadowdriver runs
  found Name, submitted Ada Lovelace and captured a 1280 by 720 PNG.
  Verify `~/.local/share/manganese/accessible-2615f82e/SHA256SUMS`
  on Threadripper. Apply its `candidate-image.patch` to a separate
  bctl `812462e7d` checkout to replay the candidate. No opt-in or
  default appliance image was promoted.

  **Client progress at `38446009`.** Both native builds passed all
  101 journeys and 178 protected documents. Crabc `a55fd05d` repeated
  the four capture passes. On Reactor both browser-use modes read
  computed controls and the fixture recorded `Ada default` and
  `Ada ultrafast`. The helper omits the optional native key code.
  Browser-use passed 11/29 and agent-browser 12/18, against 29/29
  and 18/18 on Hydrogen. Agent-browser obtained Name and Submit
  references after enabling accessibility. Filling by reference
  requires `DOM.resolveNode`. Clicking requires `DOM.getBoxModel`.
  The named-control journey exercises content quads independently.
  Keep MNG-25 and MNG-26 open for the original client checks.
  See `~/.local/share/manganese/enable-a55fd05d` for both binaries,
  the temporary bctl candidate patch and checksum-verified receipts.

  **Live control references at `31a98312`.** Vanadium `69c70efe`
  adds a main-realm node handle and committed element boxes. Hydrogen
  r2, Crabc `91c3caa4` and musl `8f4f45f7` passed the expanded
  `accessible-controls` journey. Inserting a sibling preserved identity.
  After removal Hydrogen returned the original detached input and
  Manganese rejected the missing ID. Neither returned a different node.
  Both native builds passed 101 journeys and 178 protected documents.

  On Reactor, bctl's `9d3905b5e` agent-browser runner filled Name and
  clicked Submit by snapshot reference on both images. The server
  received exactly `name=Robin` and the next snapshot read `sent Robin`.
  Manganese passed 14/18. Confirm was dismissed, the popup target was
  absent and neither iframe click reached the server. The remote frame
  policy accepts only loopback hosts and the fixture uses an IPv4-mapped
  IPv6 address. Browser-use passed 12/29, including both Ada submissions.
  The extra pass was a socket teardown check, which needs repetition.
  Hydrogen passed 18/18 and 29/29. All four capture runs passed.
  Verify `SHA256SUMS` in `~/.local/share/manganese/actions-91c3caa4`
  and replay with its isolated bctl `812462e7d` image patch as above.
  MNG-25 and MNG-26 remain open. No consumer pin changed.

  **Reactor files.** The [transfer test](../oracle/harness/engine-page/README.md#bctl-guest-and-host) uses
  the published `6dca7b73` browser, bctl `2a94f7ec3` and Hydrogen.
  With the original kernel Manganese refused even an explicitly
  granted, single-link input. The earlier instrumented guest reported
  zero links on both files. See `~/.local/share/manganese/transfer-2a94f7ec`.

  With [the BCTL-248 fix](https://github.com/joshuarli/bctl/commit/daa75940c8c08da9a04fc68bd54ce06473654daf)
  applied to the [opt-in fixture](https://github.com/joshuarli/bctl/commit/376c0fe938bbb01941b9de798a48f2ad12d1c6da),
  both browsers left an empty directory on cancellation, saved the
  150,000-byte retry and posted the selected bytes. Manganese refused
  the neighboring receipt, a symlink and the granted file with two
  links. Removing the alias allowed selection. Restarting the same
  session without a new grant refused the surviving file.
  The browser's one-link check is unchanged. A third pass reused the
  exact control executables for Manganese, bctl-guest and Tinyland.

  Rebuild the system volume with each kernel. Two runs mixing the
  newer modules and old kernel failed during startup and do not
  measure file selection. Verify `SHA256SUMS` under
  `~/.local/share/manganese/transfer-376c0fe938bb/` on Threadripper.
  Check the separate manifest in `identical-userspace/` for the third pass.
  The owner authorized [MNG-24/reactor-links](../work/decisions/mng-24-reactor-links.json)
  on 2027-01-01 for BCTL-248 and its required checks only. The rest of
  [bctl remains paused](https://github.com/joshuarli/bctl/blob/ff7f38037/work/tickets/campaign-bctl.json).
  No appliance pin or production default changed.

  **Reactor relay.** The [guest relay test](../oracle/harness/engine-page/reactor_egress.py)
  passed on both bctl `812462e7d` images. The host logged traffic for
  `orders.test` and refused `denied.test` at loopback. Both browsers
  loaded the allowed literal address before relay removal and reported
  a connection reset afterwards. Only the two permitted requests
  reached each origin. Verify the host and image hashes in
  `~/.local/share/manganese/egress-d55ec850`.

  **Reactor rollback.** The [paired profile test](../oracle/harness/engine-page/reactor_rollback.py)
  booted Hydrogen and the published Manganese image from bctl
  `812462e7d`. Both refused the other profile format. New sessions
  read their own cookies and local storage on the same origin. The
  inactive disk digest stayed unchanged. See
  `~/.local/share/manganese/rollback-7dc249b7` for the image, kernel,
  runtime, host and profile digests. Keep Hydrogen as the default.

  **Session accounting at `1e94260a`.** The
  [Reactor session test](../oracle/harness/engine-page/README.md#reactor-session-accounting)
  passed three pairs of boots on the isolated Crabc `91c3caa4`
  image. Both titles and touched buffers were checked on every pair.
  Each guest reported 384 MiB and 256 MiB ceilings with no swap.
  The highest session peak was 124,178,432 bytes. Empty membership
  preceded libkrun exit and removal from bctl. The guest still
  accounted for some memory between browser stop and VM exit.
  Verify `~/.local/share/manganese/session-be23a9a0/SHA256SUMS`.
  Apply its candidate patch, session patch and additional pressure
  counter patch in that order to bctl `812462e7d`. This closes MNG-21.

  **Shared renderer budget.** Run
  [the seven-page trial](../oracle/harness/engine-page/reactor_pool.py)
  under the same 384 MiB session cap. Crabc `96427caf` and musl
  `2153b6fa` each passed three consecutive Linux runs with the
  256 MiB pool unchanged. Every page peaked below 64 MiB. The pool
  recorded local OOM events, the affected children recorded group
  kills and a new page evaluated JavaScript after cleanup.
  Check `~/.local/share/manganese/aggregate-96427caf`.

  **Reactor pressure at `e01d8045`.** The diagnostic guest above
  passed three [individual trials](../oracle/harness/engine-page/reactor_pressure.py)
  and three [aggregate pairs](../oracle/harness/engine-page/reactor_aggregate.py).
  A single 64 MiB victim left two siblings responsive. In the shared
  trial seven pages reached 256 MiB together. Each stayed below
  64 MiB and every pool kill matched an empty leaf. A second boot
  repeated pressure, closed the six extra targets and evaluated
  JavaScript in a fresh one. Browser exit removed all leaves.
  An earlier replacement raced cleanup. All final runs admitted it
  immediately. The refusal path has a separate deterministic test.
  Verify `~/.local/share/manganese/pressure-be23a9a0/SHA256SUMS`,
  especially `individual19-?.log` and `aggregate20b-?.log`.
  MNG-19 and MNG-20 passed independent review.

  **Dedicated worker replacement at `22a9a03b`.** Run
  [the navigation trial](../oracle/harness/engine-page/worker_navigation.py)
  with Hydrogen r2, Crabc `91c3caa4` and musl `8f4f45f7`. All
  three passed three times with a held request across `location.replace`.
  Verify `~/.local/share/manganese/worker-22a9a03b/SHA256SUMS`.
  With ordinary history navigation Hydrogen committed the late cookie
  after load and did not report worker destruction within six seconds
  in a separate trial. MNG-116 covers replacement only.

  **Signed-out desktop.** [Hacker News item 8863](../oracle/harness/engine-page/README.md#browsing-a-signed-out-hacker-news-thread)
  passed on Hydrogen and both native runtimes at `6640163c`. All six
  recorded paths loaded. Tinyland clicks hid both replies, brought the
  sibling into view and restored the original comment pixels on reopening.
  A deliberately missing request failed the replay. The logo was blank
  in that build and native screenshot capture rejected the page. Repeat the
  interaction signed in with the owner at O1.

  **Installed worker policy (MNG-45).** The musl preview of `2382a550`
  with Vanadium [`5689132`](https://github.com/laputa-systems/vanadium/commit/5689132fb72c0db30435cf68090779c0b2cf58d5)
  installed all 30 verified files of the `a5b5f69e` suite with
  optional HTTPS sites withheld. The private worker bootstrap now
  distinguishes tags 86 and 158. Rebuild both ends together.
  [package_wasm.py](../oracle/harness/engine-page/README.md#the-installed-suite)
  runs both reduced policy controls and the unmodified worker.
  The worker returned subtitles over external messaging. The debugger
  then invoked the packaged Wasm extractor list in that worker.
  All eight names matched Node. Both controls denied string evaluation,
  remote scripts and embedded objects. Only the granted worker compiled
  Wasm. The preview passed 105 focused Rust tests and 102 journeys.
  Verify `SHA256SUMS` in `~/.local/share/manganese/worker-policy-5689132`
  and `~/.local/share/manganese/suite-2653716f`.

  **Optional HTTPS access (MNG-44).** Both `831853ad` controls lacked
  `chrome.permissions.contains`. The Crabc `6e4a0613` and musl
  `f189fab5` previews use [Vanadium `10a19c53`](https://github.com/laputa-systems/vanadium/commit/10a19c53b73221259638e07292be2e4eec8132c7)
  and Ladybird's host matcher. The [installed test](../oracle/harness/engine-page/README.md#optional-https-access)
  observed the unchanged Tansu checkbox deny, allow and revoke all
  HTTPS sites on Tinyland. In a separate fixture, only the requested
  host could return JSON. A held read stayed denied across revocation
  and regrant. Revocation survived a new tab and worker. Restart dropped
  the grant. Neither path granted activeTab. Both previews passed 106
  journeys and 178 protected documents. Verify `SHA256` under
  `~/.local/share/manganese/optional-6e4a0613`. Debugger-assisted local
  checks leave the standalone desktop and live workflows open.

  **Installed worker recovery (MNG-46).** The [suite test](../oracle/harness/engine-page/suite_worker.py)
  found one registered worker per generation in both previews above.
  Each checked all eight event subscriptions and exact subtitle output.
  A message woke a second worker after eviction. The original Tansu
  alarm woke the third without a message and advanced by 60 seconds.
  Relaunch with the same empty account profile gave a fourth worker
  and a fresh schedule. A separate origin had no sender API and a
  cross-tab request failed. Mutating the package, registration stream,
  worker generation, sender or timer expectation failed the checks.
  Verify `SHA256` under `~/.local/share/manganese/worker-session-e8ce90aa`.
  Tansu save and the individual suite workflows need separate checks.

  **Installed action and worker replies (MNG-50, 69, 140, 141).**
  With extensions `a5b5f69e`, the [installed action](../oracle/harness/engine-page/README.md#the-installed-suite)
  at `1ce167d4` passed headless and under Tinyland on the Crabc
  and musl browsers built at `831e3ea9`. The same script failed
  before the popup grant and changed the title after it. A fresh
  worker disabled Allow Right-Click. Both states repeated after
  restart. A separate run without a debugger checked popup focus,
  Escape and isolation between two same-origin tabs across restore.
  The fixture measures DOM cancellation and selection. It uses
  neither a physical secondary button nor a live account.

  Two defects had blocked this workflow. At `94bfaf96` the worker
  could process a nested reply during an injection. Disabling still
  restored the page and left the popup waiting. The script returns
  a JavaScript Map. [Vanadium `6ec15bed`](https://github.com/laputa-systems/vanadium/commit/6ec15bed36e558bbfccf12cb57ebed10ed4bd251)
  now copies its enumerable own string data properties. Run
  `journey.py --case extension-scripting` at `d5e8cb09`. Both native
  worlds refused cycles and accessors without invoking getters.
  Both browsers passed 106 journeys, 178 protected documents and
  all 93,004 admitted Test262 cases and modes. Verify `SHA256` in
  `~/.local/share/manganese/` under `injection-94bfaf96`,
  `map-40c76b57`, `map-refusal-d5e8cb09`, `map-browser-831e3ea9`
  and `right-click-1ce167d4`. The published pins are unchanged.

  **Extension notifications and clipboard (MNG-47).**
  The [installed copy test](../oracle/harness/engine-page/README.md#copying-subtitles)
  at `9cc8187b` passed once headless and three times in Tinyland on
  each `347874ed` runtime. With the unmodified `a5b5f69e` suite,
  a second client read the exact SRT bytes after approval. Escape,
  focus loss and closing the worker before approval left its marker
  intact. The new worker asked again on the same page. The icon,
  title with extension ID and both messages matched independent
  pixel references. Six altered controls caught wrong icon, title,
  punctuation, final newline, late approval and retry cancellation.
  Verify `SHA256` in `~/.local/share/manganese/clipboard-9cc8187b`.
  These local runs used the debugger to supply the page and close
  the worker. The standalone desktop journey remains open.

  At `887b3cde` the earlier suite's pending-copy frame check still
  varied after worker termination. Tinyland differed from the browser
  in 38 bytes on musl and 50 on Crabc in two runs. Both also passed
  unchanged. A diagnostic replay located the difference inside the
  pulsing ellipsis left on the page. Pausing that animation after
  worker termination let the full frame comparison pass three times
  per suite on each runtime. The earlier failures remain in
  `dom-887b3cde/run/approved47-*`. Verify the diagnostic and 12 repeats
  with `sha256sum -c SHA256SUMS` in `dom-887b3cde/pulse`.

  The earlier `2382a550` preview passed the current suite on Tinyland
  and headless. The first copy schedules progress overlay removal.
  Waiting for the original video frame before the second copy fixed
  an intermittent comparison against the previous overlay. All three
  repeat runs and the rebuilt preview passed the second-client and
  worker termination checks.

  Earlier controls and failures follow.
  Run [transcript.py](../oracle/harness/engine-page/README.md#reading-a-video-transcript)
  on Tinyland and headless. The musl integration preview of `0adf4db5`
  with `e1b57dba` passed with the earlier `7e3cbdc` suite. Its banner
  matched the independent libpng crop. A second Wayland client read
  the exact subtitles after approval and kept its selection after
  denial and late approval following worker termination. Headless
  refused the copy. The previous Crabc picker build failed the icon
  check and retained the prompt in an isolated termination check.
  With `--current`, Hydrogen r2 ran the `a5b5f69e` worker but the
  preview rejected the unpacked extension before DevTools opened.
  Verify the controls
  and preview with `sha256sum -c SHA256SUMS` in
  `~/.local/share/manganese/notification-0adf4db5`.

  **Desktop text input (MNG-60).** Manganese `6b0a9cfd` uses
  Vanadium [`0bf516e`](https://github.com/laputa-systems/vanadium/commit/0bf516ec218c7cd05d5a6a1d7819312cc80b5b59)
  for focused selection and cancellable paste. The private page
  protocol adds copy request 156, text reply 157 and paste phase 10.
  Update both endpoints together. The [seat test](../oracle/harness/engine-page/README.md#tinyland-window)
  drives the keys through Tinyland and reads the selection from a
  second Wayland client. The previous Crabc build `ba11c46f` sent
  no paste event and inserted plain `e` after dead acute.
  The stock Tinyland US layout does not supply a dead key. The
  composition check changes a private copy of its XKB data and uses
  the system en_US.UTF-8 Compose table. This leaves IME preedit
  and installed-image composition unqualified.

  Both static builds preserved the 21-byte selection, cancelled
  the first paste without editing and kept the previous clipboard
  on password and empty copies. Dead acute plus `e` committed one
  `é`. After dead acute plus `q` cancelled, `b` entered normally.
  Each build also passed 102 journeys, 178 protected documents per
  profile, 12 paired frames and the file picker and download checks.
  Verify the executables, controls and logs with `sha256sum -c host.sha256`
  in `~/.local/share/manganese/text-6b0a9cfd`.

  **Desktop file selection (MNG-62).** Manganese `48ff467f` with
  Vanadium `139089d3` adds a [one-file picker](../oracle/harness/engine-page/README.md#file-selection-and-the-shadowdriver-transfer).
  Run `uploads.py --limits delegated --browser BROWSER --tinyland TOOLS`
  under the Tinyland journey limits with the pinned keyboard data.
  The standalone window in `ba11c46f` never showed the picker.
  On musl and Crabc, a clipped path, cancellation and a focus change
  transferred nothing. A fresh confirmation sent exactly 150,000
  bytes with trusted input and change events. Cancelling the download
  preserved `saved.bin` and the next approval wrote the same payload
  to `saved (1).bin`. The separate CDP case still needs a file grant.
  Both builds passed 12 paired TodoMVC frames, 102 journeys and all
  178 protected contracts. On Threadripper, verify `host.sha256`
  with `sha256sum -c host.sha256` from
  `~/.local/share/manganese/picker-48ff467f`.
  This covers a local Tinyland seat and a top-level file input.
  Multiple files, directories and a new installed image remain open.

  **Layout clamping (MNG-87, open).** After the first scroll ends,
  shrinking the box now emits both scroll and scrollend at the clamped
  position. The [event replay](../oracle/harness/engine-page/README.md)
  used the integrated preview below plus the layout change. Compare
  `dom/events` rows in `~/.local/share/manganese/dom-559f805f/scroll`
  with `integrated` and verify each directory's `SHA256SUMS`. Only
  the layout case changed in each profile on musl and Crabc, bringing
  both to 652/690. Three unsupported documents and the interrupted
  smooth scroll case remain. Both builds passed all 16 reduced checks,
  102 browser journeys and 178 protected contracts.

  **DOM event and XML replay (MNG-87 and MNG-91, open).** Rebuild
  `3c7d83cd` as below. Both integrated previews used `559f805f` with
  the subpixel correction applied before commit. Run the reduced
  [DOM probes](../oracle/harness/engine-page/README.md) and repeat the
  four canaries for nodes, forms, events and DOM parsing. On each
  runtime all 1,432 rows matched the respective earlier previews,
  including the large select failure. All 16 reduced checks, 102
  journeys and 178 protected contracts passed on musl and Crabc.
  Verify `SHA256SUMS` separately in `preview` and `integrated` under
  `~/.local/share/manganese/dom-559f805f`.

  Compared to the baselines below, event dispatch recovered eight
  nested form cases and one mouse offset case per profile (651/690).
  The three unsupported documents and both scroll misses remain.
  The first preview lost pointer fractions at the layout boundary.
  The corrected probe agrees with Ladybird on fractional coordinates.
  Hydrogen rounds the mouse values to 1 and 0 where Ladybird floors
  to 0 and −1, and its attached pointer fractions differ in precision.
  XML parsing recovered the lone surrogate case (1,768/1,845). The
  two URL documents and the serializer prefix disagreement remain.

  **DOM moves and preferred styles (MNG-79 and MNG-81, open).**
  Repeat the DOM integration checks below on `dca61281`. The musl
  and Crabc previews were built on `887b3cde` with the engine changes
  before commit. Each passed all eight reduced checks, 102 journeys
  and 178 protected contracts. Both fresh profiles reached 8,458 of
  8,459 required DOM cases with 278 observations. Six of 508 rows
  changed, the same three repairs per profile. Only `moveBefore/nonce.html`
  remains. The network service still rejects the unsupported response
  policy before the document loads.

  For `--area html/semantics/forms`, all 626 rows were byte-identical
  before and after on each runtime. Each profile had 3,683/3,760
  required passes across 313 documents. The Crabc runs failed with
  a renderer loss in `options-length-too-large.html` on each profile.
  Musl timed out on that document. No credit for either outcome.
  Verify `SHA256SUMS` under `~/.local/share/manganese/dom-dca61281`
  for both previews and the before and after rows.

  **Admitted Test262 cases (MNG-109).** The page-linked musl control
  from the sanitized font preview and both `3f6bb19b` interpreters
  each passed 93,004/93,004. Use [the identity comparison](../oracle/harness/engine-js/README.md#compare-every-admitted-test262-id)
  with Vanadium `f93d5d1b`. All three full reports matched the
  independently expanded suite byte for byte. The checker rejected
  a dropped case, duplicate, rename, timeout and successful retry.
  Verify `SHA256SUMS` in `~/.local/share/manganese/test262-3f6bb19b`
  and the interpreter binaries in the array receipt below. This
  result excludes deferred Intl, mjsunit and browser workloads.

  **Large arrays (MNG-111).** The unmodified diagnostic timed out
  in both page-linked interpreters on the sanitized font preview.
  The sparse setup and push completed. Concatenation and empty
  separator join each reached ten seconds in isolation. The bounded
  JSON probe failed its access-order check. Hydrogen r2 returned
  `large arrays checked`.

  Apply the [recovered LibJS changes](../oracle/harness/engine-js/README.md#sparse-arrays-and-json-length)
  to the `300b306f` inputs. The trial was built on `4c349545` with
  the same interlaced PNG change. Both shells passed the original
  script at the unchanged deadline. The three corresponding V8
  mjsunit cases went from three timeouts to three passes per shell.
  Separately, all 313 admitted Test262 cases under
  `built-ins/Array/prototype/concat`, `built-ins/Array/prototype/join`
  and `built-ins/JSON/stringify` passed. Use Vanadium `1a8b35f9` for
  these focused runs. Both browsers matched Hydrogen in the runtime
  journey, passed all 102 journeys and retained 178 protected contracts.
  Verify `SHA256SUMS` in `~/.local/share/manganese/arrays-300b306f`.

  **V8 scripts (MNG-112, open).** Run `climb mjsunit` with the same
  interpreter environment and `--failures 10000` without a selector.
  The unmodified musl control passed 588/628. Both patched shells
  passed 591/628 and their complete reports were identical. Only the
  three timeouts changed to passes. The command still exits 1 with
  37 failures and 9,073 deferred files. Verify `mjsunit/SHA256SUMS`
  in the array receipt above.

  **Interlaced PNG and CSS replay (open).** With the full-frame
  decoder on `4c349545`, repeat the background and color canaries
  below. Both background-position negative percentage comparisons
  now pass. They share the interlaced `100x100-blue-and-orange.png`.
  Backgrounds reached 172/361 on both profiles with zero unsupported
  documents. Color stayed at 225/229 with byte-identical rows.
  The shared build passed 110 selected Rust tests. Both linkages
  passed the desktop image controls, 102 browser journeys
  and 178 protected contracts. Verify `SHA256SUMS` in
  `~/.local/share/manganese/png-4c349545`.

  **Grid, transforms and vector backgrounds.** The preceding
  `9bbdc7bf` preview with sanitized fonts completed both profiles
  on musl and Crabc. Run the same CSS canaries with `css/css-grid`
  (1,497 documents, 1,106/1,197 required) and `css/css-transforms`
  (553 documents, 524/552 required). All 4,100 rows matched between
  runtimes. See `web-more/SHA256SUMS` under the CSS receipt below.

  Of 201 background mismatches, 172 were in `background-size`.
  In `vector/background-size-vector-001.html` the musl capture
  included 32 blended pixels across the boundary between two
  solid fills. Case 008 also had the wrong height. Hydrogen r2
  matched the references for 001, 008 and 014, and differed on
  003. Keep the last comparison separate from the scaling failures.

  **Sanitized fonts and CSS images (open).** Repeat the CSS canaries
  below with the browser changes on `9bbdc7bf` and Vanadium
  `f4302e26`. Use `replay.sh --static-crabc-browser` for both linkages.
  The renderer rebuilds the bounded TrueType tables before use.
  The PNG decoder converts embedded profiles to sRGB. The SVG decoder
  accepts complete comments before the root. See the
  [image controls](../oracle/harness/engine-page/README.md#same-origin-png-jpeg-and-webp-files).

  | Area | Baseline | Required passes after changes |
  | --- | ---: | ---: |
  | backgrounds | 110/361 | 170/361 |
  | color | 220/229 | 225/229 |
  | display | 43/50 | 45/50 |
  | multicol | 63/111 | 74/111 |
  | position | 39/97 | 43/97 |
  | sizing | 157/178 | 169/178 |
  | tables | 72/96 | 82/96 |

  The two runtimes matched on all 2,328 rows across two profiles.
  Each profile gained 104 required passes without losing a pass.
  The two unsupported backgrounds cases use the same interlaced PNG.
  Both linkages passed 102 browser journeys, 178 protected contracts,
  16 focused DOM cases and both Ahem probes. Run `desktop_images.py`
  with a short socket path in `TMPDIR`. Hydrogen verified the eight
  retained images and both canvas exports. AVIF stays on hold.
  Verify `SHA256SUMS` in `~/.local/share/manganese/css-9bbdc7bf`.

  **CSS interruptions (MNG-102, MNG-103 and MNG-108).** On the CSS
  baseline below, two fresh profiles of flexbox on each runtime gave
  identical results for 603 documents. Each passed 519/590 required
  cases with 13 observations, 31 incomplete and eight unsupported.
  Discard interrupted runs, including grid and transforms. In a
  separate grid trace two page processes exited with status 1 after
  `sendmsg` returned `ETOOMANYREFS`. The renderer OOM counters stayed
  at zero. Linux compares [the user's in-flight descriptors](https://codebrowser.dev/linux/linux/net/unix/af_unix.c.html#1932)
  with the sender's limit. The page limit stays at 12. Verify
  `css-flexbox` and `css-loss2` through `css-loss6` under
  `~/.local/share/manganese/dom-559f805f`. The trace is diagnostic only.

  **Same-origin TrueType preview (MNG-100, MNG-101 and MNG-105).**
  Build the private browser using `replay.sh --static-crabc-browser`
  with Vanadium `543f7c8d`. The preview used `e526b59f` with the layout
  clamp and font changes. The first attempt fetched all 21,768 bytes
  of Ahem but LibCore requested a memory file without the required
  non-executable seal. The page now retains the bytes locally. The
  [font comparison](../oracle/harness/engine-page/README.md#same-origin-truetype-fonts)
  went from 37 px and a failed face to 128 px and a loaded face,
  matching Hydrogen and Ladybird with and without a query string.

  Against the CSS baselines below, all 43 incomplete documents in
  these three areas rendered. Seven now match. The rest still
  differ, including two SVG text cases. Neither runtime lost a pass.
  Both profiles on each reached 221/229 for color, 45/50 for display
  and 43/97 for position. Both browsers passed 16 reduced DOM checks,
  102 journeys and 178 protected contracts. Verify `SHA256SUMS` under
  `font-first` and `font-memory` in `~/.local/share/manganese/dom-559f805f`.
  These numbers precede the separate OpenType sanitizer check.

  **CSS baselines (open).** Run the same canary command as the web
  engine baselines below on the `3c7d83cd` integrated preview. Prefix
  each area with `css/css-`. All 2,358 rows matched between musl and
  Crabc across both profiles. Verify the individual rows and
  `SHA256SUMS` in `css`, `css-backgrounds` and `css-layout` under
  `~/.local/share/manganese/dom-559f805f`. Counts are per profile.
  Incomplete documents include observations and earn no credit.

  | Ticket | Area | Documents | Required passes | Observations | Incomplete |
  | --- | --- | ---: | ---: | ---: | ---: |
  | MNG-97 | backgrounds | 373 | 110/361 | 12 | 19 |
  | MNG-99 | cascade | 15 | 14/15 | 0 | 0 |
  | MNG-100 | color | 241 | 220/229 | 12 | 1 |
  | MNG-101 | display | 52 | 43/50 | 2 | 4 |
  | MNG-104 | multicol | 115 | 63/111 | 4 | 12 |
  | MNG-105 | position | 98 | 39/97 | 1 | 38 |
  | MNG-106 | sizing | 182 | 157/178 | 4 | 12 |
  | MNG-107 | tables | 103 | 72/96 | 7 | 10 |

  The only cascade miss uses `:visited`. The pinned engine returns
  false for that selector. Preserve this privacy behavior. Four color
  documents with tagged or untagged images were unsupported. All four
  incomplete display documents reported a failed Ahem face. The
  backgrounds run also had 220 unsupported documents.

  **Web engine baselines (open).** On both `887b3cde` browsers run
  `sample.py --canary --area AREA --limits delegated --browser PATH --engine VANADIUM`
  with one CPU, 384 MiB and 128 PIDs in a private loopback namespace.
  Each count below applies to each of two fresh profiles. Compare
  `base<ID>-*.rows` and verify `SHA256SUMS` under
  `~/.local/share/manganese/dom-887b3cde/canaries`. Of 550 document
  rows, 548 matched between runtimes. Only the table limit failure
  differed. No missed or incomplete document earns credit.

  | Ticket | Area | Documents | Required passes | Observations | Remaining failures |
  | --- | --- | ---: | ---: | ---: | --- |
  | MNG-82 | html/semantics/tabular-data | 32 | 157/163 | 0 | `span-limits.html` timed out on musl and disconnected on Crabc. The Crabc run recorded two memory group kills. |
  | MNG-87 | dom/events | 85 | 642/690 | 0 | Three unsupported documents, nested form activation, mouse offsets and two scroll cases |
  | MNG-89 | dom/ranges | 60 | 44,492/44,651 | 0 | All misses in tentative OpaqueRange documents |
  | MNG-91 | domparsing | 64 | 1,767/1,845 | 1,298 | Two unsupported URL documents and one failure each for XML parser errors and serialization |
  | MNG-94 | resize-observer | 34 | 59/75 | 5 | Incomplete `change-layout-in-error.html`, two event loop, one scrollbar and twelve SVG failures |

  **DOM nodes integration (MNG-79, open).** Rebuild `887b3cde` with
  Vanadium `00127c5c` using `replay.sh --static-crabc-browser`. For each
  executable run `oracle/harness/wpt/dom-nodes.py --browser PATH` and
  repeat the canary below. Both profiles on both runtimes reached
  8,455/8,459 required cases with 278 observations. All 508 document
  rows matched between runtimes. Compared with each separate preview,
  only the other change's documents differed. Processing instruction
  attributes added 649 passes and Windows-1252 labels added 18. The
  browser still refuses the unsupported response policy. Default style
  insertion, radio group moves and selected option moves each miss one
  case. Both builds passed 102 journeys and 178 protected contracts.
  Verify `SHA256SUMS` inside `~/.local/share/manganese/dom-887b3cde`
  for the executables, comparison rows, desktop and extension runs.
  The separate controls are in `dom-3172693b` alongside that directory.

  **DOM nodes baseline (MNG-79, open).** On the earlier picker builds,
  `sample.py --canary --area dom/nodes` matched all 508 result rows
  between runtimes. Each fresh profile counted 7,788 of 8,459 required
  cases across 254 documents, with 278 observations. Four processing
  instruction attribute documents account for 649 failures. Two
  windows-1252 documents were unsupported (18 cases), the response
  policy blocked `moveBefore/nonce.html` (one), and three cases failed
  across script insertion, radio groups and option groups. Verify
  `SHA256SUMS` inside `~/.local/share/manganese/picker-48ff467f/dom-nodes`.

  **Desktop frame input (MNG-59).** Manganese `ba11c46f` with
  Vanadium `139089d3` lets a local child scroll after its wheel
  listeners run when there is no page compositor. The parent host
  cannot see the child's hit target. The first wheel event was
  cancelled in both builds. On the next event, `3ab4b5df` scrolled
  the parent by ten pixels and left the child at zero. The candidate
  scrolled only the child. In the [installed KVM proof](https://github.com/laputa-systems/laputa/blob/52f7bef71a021a904cdd13c80589f74cd938df71/docs/TINYLAND.md#opt-in-crabc-browser),
  the child retained its offset and reported `ac` after address editing
  and a trip to the receipt tab. The address bar took `x` and the receipt
  took `p`. No input reached the outer document.

  Repeat the Tinyland journey and installed proof with the local Crabc
  build. In `~/.local/share/manganese/frame-ba11c46f`, run
  `sha256sum -c SHA256SUMS && sha256sum -c host.sha256` and
  `(cd image && sha256sum -c SHA256SUMS)`. Both static browsers passed
  12 paired TodoMVC frames, 102 journeys and 178 protected contracts.
  The opt-in artifact pins and production defaults are unchanged.

  **Desktop session restore.** Manganese `3ab4b5df` with Vanadium
  `139089d3` supports [opt-in standalone restore](../oracle/harness/engine-page/README.md#tinyland-window).
  The [Laputa proof branch](https://github.com/laputa-systems/laputa/blob/58ee9a8e80098d47dd54bc17d392add0d1e01547/docs/TINYLAND.md#opt-in-crabc-browser)
  installed the local Crabc candidate on x86-64 KVM. The secondary
  profile started empty. The primary profile reopened the receipt and
  `/a` before QMP sent any input. Forward reached `/b`, then Ctrl+Tab
  and Back restored the saved order in the first tab. Ghostty survived
  all three launches. Both Crabc and musl passed the standalone profile
  and corrupt-session controls, 12 paired TodoMVC frames, 102 browser
  journeys and 178 protected contracts. In
  `~/.local/share/manganese/history-3ab4b5df`, run
  `sha256sum -c SHA256SUMS && sha256sum -c host.sha256`. Then verify
  the disk, kernel and EFI stub with `(cd image && sha256sum -c SHA256SUMS)`.
  The published
  browser and both integration pins remain at `4efaac42`.

  **Desktop images.** At `d18929ca` with Vanadium `139089d3`, both
  static browsers matched the [eight Tinyland image fixtures](../oracle/harness/engine-page/README.md#same-origin-png-jpeg-and-webp-files)
  and the XML-declared SVG variant. Hydrogen r2 decoded both canvas
  exports with the expected dimensions and alpha. Both browsers rejected
  external SVG resources, unrelated XML, a mismatched media type and a
  truncated GIF. The Crabc executable measured 193,347,208 bytes.

  Before the layout fix both browsers skipped the stylesheet image on
  Hacker News. The initial layout now drains those requests before
  commit ends. Both browsers served all six paths, rendered the logo
  and vote arrows, restored the full expanded frame, and passed 102
  journeys and 178 protected contracts. Verify `SHA256SUMS` in
  `~/.local/share/manganese/images-2eda1a35` and its `before-layout`
  directory. The [AVIF hold](../work/decisions/mng-64-avif.json)
  keeps MNG-64 open. No AVIF decoder work resumed.

  **Fragment history.** Run the [navigation check](../oracle/harness/engine-page/README.md#same-document-history)
  on Hydrogen r2 and both static browsers at `46d256ca` with Vanadium
  `9df1ef2`. Both script and protocol pushes survived Back and Forward
  with the original loader, node and entry IDs and no additional GET.
  After cancellation, the redirect kept its new loader and document.
  The late response left neither a cookie nor a history entry. Both
  candidates passed 101 journeys and 178 protected contracts. Verify
  `SHA256SUMS` in `~/.local/share/manganese/history-46d256ca` for the
  binaries and logs, including the earlier timeout on Crabc `91c3caa4`.
  This check covers browser traversal within one top-level document.

  **Storage isolation.** [Reopen the same profile](../oracle/harness/engine-page/storage_reopen.py)
  three times with fixed origins and extension identities. Verify shared
  same-origin data, independent origins and extension areas, then reject
  an over-quota replacement without losing the previous value. Free space
  and persist the same replacement. All three Hydrogen and three musl runs
  and all twelve Crabc runs passed at `15f34b0f`. One earlier Crabc read
  threw a JavaScript exception that did not recur. Its cause remains unknown.

  **Asset inventory.** The [resource check](../oracle/harness/engine-closure/README.md#embedded-browser-resources)
  found the same 21 byte-exact inputs in both storage candidates. Check
  `~/.local/share/manganese/assets-2737f357` for reports and both rejection
  controls. The later check at `c7067aaa` matched 24 inputs in the
  published `4efaac42` Crabc file, including the ICU data and both HSTS
  tables from a fresh build. A one-byte edit to the preload names in a
  copy failed the check. Verify `SHA256SUMS` and `DONOR.sha256` in
  `~/.local/share/manganese/assets-4efaac42`. At `d877b4fe` each
  development browser matched [35 resources](../oracle/harness/engine-closure/README.md#embedded-browser-resources),
  including the eight new emoji tables. At `7ada7af8`, matching the
  five literal CLDR lists brought the total to 40 on both runtimes.
  The checker rejected a one-byte change to the locale list in both
  executable copies. MNG-126 still needs complete
  transformed-resource coverage and redistribution records, including
  the JPEG profile and Chromium preload list.

  **Offline donor refresh (MNG-128).** On Threadripper, a clean
  Manganese `b452126d` rebuilt both browsers twice without a network
  interface to the host. The [refresh driver](../oracle/harness/engine-closure/refresh.sh)
  reuses the prepared system-allocator Ladybird `1f8ec02e` donor,
  its offline inputs and clean Vanadium `139089d3`. The first pass
  starts with empty browser targets and a private Kache. The repeat
  keeps them, reapplies all overlays without fuzz and runs the original
  facade checks again. This measures a repeat replay with unchanged
  sources. It excludes fetching or building the initial donor.

  | Pass | Wall seconds | User CPU seconds | System CPU seconds |
  |---|---:|---:|---:|
  | Fresh | 1645.73 | 5187.08 | 339.05 |
  | Repeat | 586.66 | 1892.44 | 125.36 |

  These are observations on a busy four-CPU allocation. The replay
  uses the LLVM control (rustc `5b7b37aef`, LLVM 23.1.5) and Kache
  2.0.0-rc.3. Strict Forge qualification remains separate. The Crabc
  archive SHA-256 was `313290822e228acd2decb339f97a7a994ba26d592451bac9305b561eda9db912`.
  Both passes ran the lifetime and frame checks and 168 + 2 GC tests.
  Each repeat executable matched its fresh counterpart byte for byte.
  The musl and Crabc outputs each passed 102 journeys, 178 protected
  contracts in both profiles, downloads and the occupied-file check.

  Export the static build inputs above with `VANADIUM` at this newer
  pin. From main, choose a new worktree name and run the following.
  Then use the [static browser checks](../oracle/harness/engine-page/README.md#static-browser)
  on both executables in `.work/tmp/engine-static/page` in that worktree.
  Verify the saved logs and binaries with `sha256sum -c SHA256SUMS` in
  `~/.local/share/manganese/refresh-b452126d`.

  ```sh
  set -eu
  refresh="$PWD/oracle/harness/engine-closure/refresh.sh"
  git worktree add --detach .work/wt/refresh-test b452126d412579cc7dcdc1969d5b42b91c8510ef
  cd .work/wt/refresh-test
  agent-admit --memory-max 8G --wait 120m -- cpu-slot run --cpus 4 -- sh "$refresh"
  ```

  **Native package provenance.** At `60512033`, the
  [package inventory](../oracle/harness/engine-closure/native.tsv)
  matches 15 vcpkg archives contributing 1,935 retained path/member
  pairs to the `96427caf` development executable. It records the
  package's SPDX fields and upstream locations. OpenSSL is blocked
  under STUF-148. Other uses remain unreviewed.
  MNG-125 still needs the other inputs, license decisions
  and the corresponding proof for the published build.

  On Threadripper, set `TMPDIR` to checkout scratch and `store` to
  `$HOME/.local/share/manganese`. Verify `SHA256SUMS` inside
  `$store/provenance-96427caf`. From the checkout root run
  `agent-admit --memory-max 2G -- cpu-slot run --cpus 1 -- sh oracle/harness/engine-closure/native.sh "$store/sections-03daee75" "$store/provenance-96427caf/package-abis.log" "$store/provenance-96427caf/cache"`
  and compare stdout with the inventory. Removing the OpenSSL entry
  from a copy of the log must fail on `libcrypto.a` before printing rows.

  **Extension commands.** Vanadium `79c82b8f` delivers a named command
  with the selected tab and window. Crabc `d6a6be9b` and musl
  `55305f1c` passed the Tinyland `extension-tabs` test, all 100
  journeys and the 178 protected contracts in both profiles.
  Check `~/.local/share/manganese/commands-d6a6be9b`. The declared
  Ctrl+Shift+S binding respects the standalone download prompt.
  Full suite startup, site consent and packaged Wasm remain open.

  **Extension alarms.** Vanadium `40145143` adds worker-only requests
  and alarm delivery. Crabc `7f3c8a68` and musl `c2ef30b7` passed all
  100 journeys and the 178 protected contracts in both profiles.
  Check `SHA256SUMS` in `~/.local/share/manganese/alarms-7f3c8a68`.
  The [worker check](../oracle/harness/engine-page/extension-worker.rs)
  covers named replacement and periodic delivery. The schedule survives
  worker shutdown for the lifetime of the browser. The full installed
  suite and artifact promotion remain open.

  **Extension storage and native link inventory.** Crabc `96427caf`
  and musl `2153b6fa` passed all 99 journeys and 178 protected contracts
  per profile. The worker and options page can request the browser's
  existing trusted-only policy. A wider grant fails. Run the
  `worker-settings`, `extension-scripting` and `extension-storage`
  cases in `journey.py`. The complete Tansu installation remains open.

  Verify `SHA256SUMS` in `~/.local/share/manganese/storage-96427caf`
  and [replay the link inventory](../oracle/harness/engine-closure/README.md#crabc-browser-link-trace-inventory)
  with `--verify inputs`. All 15,338 trace observations resolved after
  build cleanup. The [Crabc section report](../oracle/harness/engine-closure/README.md#retained-sections-in-the-crabc-browser)
  reproduced the executable and trace from those snapshots. A first
  link kept debug sections and differed. Restoring the release
  `--strip-debug` option matched both files byte for byte. Check
  `SHA256SUMS` in `~/.local/share/manganese/sections-03daee75` and
  run `link_trace.py --verify inputs --sections manganese-crabc browser.trace`
  there. The map attributes 86,495,480 of 87,552,273 text bytes.
  Source and license coverage remains open.

  **Concurrent navigation replay.** Published Crabc stalled after the
  first request when two tabs had to reach the server before either
  could receive a response. The browser now polls independent document
  loads concurrently and keeps pending renderer requests on their tabs
  at capacity. Run `pool.py` with the pinned Rust crawler in separate
  384 MiB groups for each linkage. Both candidates passed the five
  crawler cases, 99 journeys and 178 protected contracts per profile.
  Run `sdk_transfer.py` with the same test executable to verify exact
  uploads, attachment refusal and a second transfer after reconnect.

  The same replay includes the relative-time grouping fix. Both
  interpreters passed `check.sh --static-page`. Musl matched 12,928 of
  21,850 page observations, including 545 of 786 explicit en-US cases.
  Crabc lost the renderer after holdout twice. The published control
  also hit the memory limit. Verify `SHA256SUMS` in
  `~/.local/share/manganese/navigation-dfc1af8f`. These local builds
  leave the published executable and consumer pins unchanged.

  The unchanged
  extensions `a5b5f69e` distribution failed before DevTools readiness.
  The older fixture also rejected its manifest digest. Preserve both
  failures. The tabular-data canary scored 157/163 in each profile.
  Both lost `span-limits.html`. Two aggregate group kills do not
  identify the failed allocation. Verify these receipts with
  `sha256sum -cs SHA256SUMS` in `~/.local/share/manganese/p1-6dca7b73`.

  **Original candidate (superseded).**
  The recovery store also holds the original executable, replay log,
  link trace, input counts and journey receipts. The checked-out source
  at `7bd951ff` has tree `27907db6bca0066f2f5928654a6b16b269ef0e5b`.
  Its [static replay](../oracle/harness/engine-page/replay.sh) checks
  Vanadium probe `3d90456e` and Ladybird `1f8ec02e`. Cargo separately
  pins Vanadium crates at `5db8c4a1`. The Crabc archive SHA-256 is
  `313290822e228acd2decb339f97a7a994ba26d592451bac9305b561eda9db912`
  with XSH linker `9fd9ac28` and Rust `nightly-2026-11-09`. The
  x86-64 ELF has PIE set and no dynamic dependencies. Its SHA-256 is
  `b61a784d6e32ba45d6670c19f3512706203af8239a9ed6d94765a0d612b15e7d`.
  A fresh checkout of `7bd951ff` on Threadripper with the pinned
  system-allocator donor and its vcpkg cache produced SHA-256
  `1c302bc1c86c5b06df91b47b4679c5b932541e02ba96233185e55bdebf0785db`.
  **Byte reproduction failed.** Both executables report
  `7bd951ffb358`. The 15,353 Crabc extraction records agree after
  normalizing checkout, staging and Cargo output paths. Both `.text`
  and `.rodata` differ. Generated Rust paths identify each checkout.
  Both binaries also contain OpenSSL paths from an older vcpkg stage.
  Treat path dependence as one confirmed source of differences.
  Neither build attests the original working tree or qualifies for use.

  From the recovery store run `sha256sum -c replay/SHA256SUMS` to
  check the second binary, tool versions, source trees, generated
  manifests, native input hashes, traces and logs. For the baseline
  use a clean checkout with `TMPDIR=$PWD/.work/tmp`, set
  `LADYBIRD_ROOT` to the qualified donor, `PROBE` to the pinned
  Vanadium `tools/libweb-probe`, `CRABC_STATIC` to the verified
  archive and `XSH_SOURCE` to a checkout containing the linker.
  The donor uses CPython 3.13.18. Run
  `agent-admit --memory-max 8G --wait 5m -- cpu-slot run --cpus 4 -- sh oracle/harness/engine-page/replay.sh --static-crabc-browser`.
  For MNG-6 require stable source paths and independent cache inputs
  before comparing the corrected binaries byte for byte.
  Run builds and qualification inside `agent-admit` and `cpu-slot`.
  The last paired baseline is [Manganese `2a65c175`](https://github.com/laputa-systems/manganese/commit/2a65c1750e127b0c49139a3545e631fb6fb35fee)
  with [Vanadium `3d90456e`](https://github.com/laputa-systems/vanadium/commit/3d90456efb029a6797590586ec12d0733c253003).
  Crabc and musl passed 99 journeys in each mode, both crawler
  variants and the installed extension checks. Keep the 19/23 managed
  SDK result and the wider web canary discrepancies open.

  1. **VM candidate qualified 2026-12-30.** [HTTP attachments](https://github.com/laputa-systems/manganese/commit/ce20f0e8d92922b50e21b132bd4af0b7439fc831)
     plus persistent cookies ([6962db14](https://github.com/laputa-systems/manganese/commit/6962db14),
     recorder patches refreshed in [7bd951ff](https://github.com/laputa-systems/manganese/commit/7bd951ff))
     on `native/engine-http-download`, and Reactor `openat2`
     cherry-picked onto bctl `integrate/manganese-native`
     ([809fb212e](https://github.com/joshuarli/bctl/commit/809fb212e121ce8d8f0b04342aea48d0b6c30096)).
     Candidate Crabc browser `b61a784d` (published
     `release-68c0a7d5` archive pinned for candidate builds) built
     twice with identical digest. [bctl's profile proof](https://github.com/joshuarli/bctl/blob/a7e66058270b903332f0043598937ea676a515a5/tests/qualification/README.md)
     passed on the candidate kernel and image: `attach` and
     `modes` against Hydrogen, then with `--manganese` — exact
     download bytes, HttpOnly cookie and local storage across
     headed, headless and headed boots. Display startup is flaky
     (connection reset on some boots, both images); retries pass.
     The candidate digest was set only in the candidate worktree;
     Hydrogen remains the default.
  2. **Persistent cookies wired** ([6962db14](https://github.com/laputa-systems/manganese/commit/6962db14)):
     a durable staged jar under the exclusive profile for explicit
     `--user-data-dir`, ephemeral sessions otherwise, with
     canonical rules shared across HTTP, script and debugger
     writes. Partitions, expiry, deletion, session-cookie
     discard, failed-commit recovery and restarts are covered by
     unit and integration tests and the bctl `modes` proof above;
     the exact file and cookie assertions hold. Non-UTF-8 profile
     paths fall back to ephemeral cookies with a startup warning
     (the vendored SQLite stack is UTF-8-bound; the owned sqlite
     crate now fails such opens cleanly instead of panicking).
  3. Before moving either package pin, the paired replay,
     [desktop and headless checks](../oracle/harness/engine-page/README.md#desktop-and-headless-qualification)
     (pool, 99 journeys and sample contracts on musl and Crabc)
     and three VM generations above are done with the same Crabc
     executable. Relay policy, teardown and rollback rechecked
     2026-12-30 with distinct Hydrogen and Manganese profile
     disks. Allowed loopback seed and download succeed on both;
     navigation to `192.168.0.1` is refused at the host egress
     service (`is not a public address` in the supervisor log;
     egress unit tests 11/11); each `down` reaches stopped with
     no VM process left; the Hydrogen profile reopens unchanged
     after Manganese boots, with the default still on Hydrogen.
     The guest placement test passes as the sole process in a
     fresh admission leaf (28 guest unit tests pass). Remaining:
     correct and requalify the candidate before moving either pin.
     Leave Hydrogen the default. Arm64, deployment and
     signed-in testing remain open. Return to the
     [native sequence](#sequence-1) for the remaining gates through B1.

- **[Native engine](#campaign-native-engine), 2026-12-29.** The owner accepted H2 and authorized headless work through B1. Follow the [version 4 draft](native-requirements.md) until O1. S1 recorded the client calls and sign-in requirements. The original drop-in campaign remains paused.

- **[Native bctl backend](#native-bctl-backend), 2026-12-29.**
  The owner reopened NE1 for an opt-in appliance. Keep Hydrogen
  as the default and oracle during desktop qualification.
  The [Linux input audit](../oracle/harness/engine-closure/hydrogen.md)
  covers 96 GN entries and 301 patch records. The experimental
  [appliance browser](../oracle/harness/engine-page/README.md#appliance-networking)
  uses the guest relay and fails closed on denial and relay loss.
  The [guest and host test](../oracle/harness/engine-page/README.md#bctl-guest-and-host)
  passed through both components and the real SDK across a restart
  in both modes on Linux. The [portable donor rebuild](../oracle/harness/engine-page/README.md#portable-donor-inputs)
  removed the AVX-512 startup fault. Both versions ran in Reactor.
  [bctl's opt-in image](https://github.com/joshuarli/bctl/commit/2ef0ffc52af3249904fe5e034ca157abb7146b9b)
  and [Laputa's desktop](https://github.com/laputa-systems/laputa/commit/b9cc765132d1d780e4791c208af405ebd708c155)
  still share the `fd3b5871` Crabc executable from Manganese
  `4b9bc66a`. They use separate native profiles from Hydrogen.
  Reactor now enforces [memory domains](https://github.com/joshuarli/bctl/blob/a7e66058270b903332f0043598937ea676a515a5/docs/kernel/memory-domains.md).
  The guest supervisor sets the session limit to 384 MiB and
  the renderer pool to 256 MiB with no swap. The browser creates
  64 MiB page leaves. Two packaged headless boots reused the
  native disk and stopped cleanly. The SDK attached, detached
  and reconnected in a live VM. Keep the four existing Reactor
  `g0` failures visible. The native Linux failures are `userns`
  and `syscall_edges`. The ordinary guest kernel fails
  `exec_partial_map` at one and two CPUs.

- **[Appliance 3.1](../oracle/launch/contract/shadowdriver/README.md), 2026-12-27.**
  The owner approved switching clause 7.5 after matching manifest 3.
  XSH drives Shadowdriver's Rust SDK and Grab at `31e5919`. Both
  versions passed all eleven SDK checks and ten captures against
  Hydrogen r2. The two-run inventories retained all 67 methods and
  44 events. Neither the active appliance client nor the native
  crawler needs Shadowdriver's Python package. Keep version 3 at
  `6b48c3d6` for historical replay and version 4 reserved for O1.

- **[Host comparison](../oracle/harness/engine-host/README.md), 2026-12-27.**
  Keep the Manganese host for the fleet build. A direct Ladybird
  fork with a CDP adapter now passes both shared ten-tab orders,
  profile restart and the ten-origin storage check. The staged
  fork also painted a PNG and a child frame. The embedded
  host has since matched both in the same-origin case.
  The fork used eight executables, stopped at the original crawler's
  process check and missed six protected web cases.
  Both hosts fit the 384 MiB trial group. Only Manganese applied
  the renderer budgets. Keep checking whole service boundaries
  and upstream updates before replacing native code. Use the
  [direct host as a standing control](../oracle/harness/engine-host/README.md#how-to-isolate-a-missing-capability)
  when a missing capability crosses the host boundary. Keep the
  embedded browser as the sole deployment target.

- **[E1 selected C](#engine-selection) for integration on 2026-12-27.**
  Keep Manganese's host. Bring up LibWeb, LibJS, LibGC and LibWasm
  together as Vanadium's candidate. The static browser remains the
  control. Keep the independent builtin pilot parked.
  The [LibJS interpreter](../oracle/harness/engine-js/README.md) passed
  92983 of 93004 cases twice through Vanadium's grader and again
  with the JS JIT compiled out. All 28349 control passes survived.
  This was a shell comparison. The [embedded page](../oracle/harness/engine-page/README.md)
  now navigates through the browser, responds to a trusted click,
  makes an asynchronous request and returns new pixels through CDP.
  Two runs matched 19 of 19 local pages. Both browsers canceled a
  pending request on navigation and discarded the late cookie.
  The unchanged ten-tab Shadowdriver crawler passed twice, including
  below-fold interaction, cancellation and a profile restart. The
  embedded page processes used about 115 MiB of anonymous RSS against
  63 MiB for the debug control. The [release trial](../oracle/harness/engine-page/README.md#release-dependency-and-resource-checks)
  passed with 53 files and separate limits for address growth, each
  renderer and the renderer pool. In a [sample](../oracle/harness/engine-page/README.md#paired-web-sample)
  spanning 30 web areas the embedded browser passed 113 of 134
  required scripted cases and met seven of twelve CSS relations.
  [C1](#bringing-the-engine-into-the-browser) has two
  [static interpreters](../oracle/harness/engine-js/README.md#static-interpreter)
  with identical results. The smaller one excludes the JS JIT.
  Its 50,386,360 bytes include 27,687,488 bytes of ICU data.
  Both retain code from 87 Ladybird C++ objects.
  The [combined static browser](../oracle/harness/engine-page/README.md#static-browser)
  now runs the host, network and confined page roles from one
  163,871,160 byte file with embedded fonts. All 99 browser journeys,
  including the empty insertion checks against Hydrogen,
  the ten-tab crawler, both pressure controls and teardown during a
  pending request passed. The pool peaked at 107,782,144 charged
  bytes and at 107,548,672 on repeat. Renderers now disable
  transparent huge pages locally. Keep tracking the earlier
  intermittent refusal under the existing caps. [Admission checks](../oracle/harness/engine-page/README.md#refusing-a-new-renderer)
  refused HTTP and CDP tab creation and replacement navigation with 32 MiB free in
  the pool. Both live tabs survived. Both operations worked again
  after restoring the limit. Concurrent growth remains subject to
  the hard caps. With synchronous rendering and active
  page timers both profiles passed all 134 scripted assertions
  and nine of twelve CSS relations. The browser schedules another
  page turn on a [relative delay](../oracle/harness/engine-page/README.md#when-the-client-is-silent)
  from Vanadium `2346f74`. With no further client commands the page
  started two GETs, updated the DOM and changed the pixels. A timed
  abort canceled a blocked transfer and a new GET finished on the
  same page. The private build uses both
  the protocol and facade from Vanadium `be36ed91`. The
  [desktop emulation check](../oracle/harness/engine-page/README.md#desktop-emulation)
  matches Hydrogen for identity, viewport, locale and time zone
  across document start, navigation and debugger detach. The static
  page now [awaits the SDK's preload](../oracle/harness/engine-page/README.md#awaiting-script-results)
  and passes the four-tab render pool. [Live main-world objects](../oracle/harness/engine-page/README.md#live-objects-in-the-main-world)
  survive collection and calls through CDP. Two sessions check
  separate group ownership, capacity and release on detach.
  [P3](../oracle/harness/engine-page/README.md#tinyland-window)
  accepts input in one native window under Tinyland. A form and
  four TodoMVC applications check edits and whole-frame output.
  The [address field](../oracle/harness/engine-page/README.md#address-field)
  supports keyboard navigation and plain text copy, cut and paste
  through Tinyland. The [extension prompt](../oracle/harness/engine-page/README.md#copying-subtitles)
  approves one plain text write from an isolated HTTPS script.
  A standalone window with no CDP listener places a local order,
  [saves a receipt](../oracle/harness/engine-page/README.md#document-blob-downloads)
  on approval and recovers the order after restart. Saving a second
  copy preserves the first. The CDP download checks cover both HTTP
  and intercepted HTTPS pages. [History shortcuts](../oracle/harness/engine-page/README.md#keyboard-history-navigation)
  follow a second journey back and forward and reload its destination.
  More controls and media remain open.
  [Isolated worlds](../oracle/harness/engine-page/README.md#isolated-inspector-worlds)
  now have separate globals and wrappers, share DOM edits and
  retire their context identifiers on navigation.
  The [Loupe reader](../oracle/harness/engine-page/README.md#loupe-reader)
  fetched its generated Wasm module. All eight extractor names and
  the article, Markdown and metadata matched Hydrogen and the
  direct host. General Wasm qualification remains open.
  [P2](../oracle/harness/engine-page/README.md#unpacked-mv3-extensions)
  now runs unpacked MV3 document-start scripts on matching hosts.
  Hydrogen and direct Ladybird agreed on isolated properties, a
  trusted click and redirect exclusion. The combined browser also
  checks two extensions, main-world injection and the CDP inventory.
  CDP activates an unpacked package staged at launch. The suite's
  public key gives the expected ID. Isolated scripts share the ID,
  URL builder and manifest copies. Filtered DevTools discovery
  now distinguishes tabs from pages across navigations.
  [Packaged options pages](../oracle/harness/engine-page/README.md#packaged-pages)
  run in extension origins with browser-supplied scripts and styles.
  An [action popup](../oracle/harness/engine-page/README.md#action-popups)
  now opens on a selected tab and closes with the owner. Ctrl+Shift+E
  opens the suite when it is the sole enabled popup. On Tinyland the
  standalone browser matched the CDP popup, dismissed it and applied
  Allow Right-Click to the selected page without a debugger.
  The [suite options module](../oracle/harness/engine-page/README.md#persistent-extension-settings)
  now saves a language and restores it after browser restart with
  a storage-only manifest. Tinyland checks tab activation,
  foreground input and the return to a surviving page on close.
  [Keyboard shortcuts](../oracle/harness/engine-page/README.md#desktop-tab-selection)
  open, switch and close tabs and dismiss the current popup.
  [Extension actions](../oracle/harness/engine-page/README.md#the-active-tab-and-extension-options)
  grant tab details, open options and dismiss the popup. The
  production popup and [Allow Right-Click](../oracle/harness/engine-page/README.md#worker-scripting)
  component toggle page behavior through CDP and Tinyland. A shared
  service worker receives tab events, exchanges messages and named
  ports, shares package settings and can set per-tab action state.
  The browser supplies sender identity and gates tab details on the
  activeTab grant. Hydrogen withheld ungranted URL and title fields
  that direct Ladybird exposed.
  Workers can [open and reuse an installed tab](../oracle/harness/engine-page/README.md#opening-an-installed-dashboard)
  through the browser. A local dashboard checks the tab and window
  commands used by the organizer.
  [Runtime callbacks](../oracle/harness/engine-page/README.md#runtime-callbacks)
  distinguish an ignored message from a failed channel and scope
  the error to the calling world.
  [Worker messages](../oracle/harness/engine-page/README.md#worker-messages-to-package-pages)
  reach installed documents and allow a nested request before the reply.
  [ChatGPT Organizer](../oracle/harness/engine-page/README.md#chatgpt-organizer)
  exercises the original dashboard and a second activation offline.
  [Read-only fixtures](../oracle/harness/engine-page/README.md#read-only-chat-fixtures)
  also load three synthetic chats and verify the filtered preview
  against Hydrogen r2. Require the worker's manifest grant. A GET
  with a caller-supplied Authorization header can receive a local
  JSON reply only. Even an explicit continue must stay offline.
  [Repeated capture](../oracle/harness/engine-page/README.md#repeated-page-captures)
  exposed address exhaustion with Crabc. Release the preceding reply
  before reading the next request. Reserve the larger allocator arena
  at page and frame startup within the existing memory limits.
  [Web Locks](../oracle/harness/engine-page/README.md#web-locks)
  now coordinate top-level documents across renderer processes.
  [Document downloads](../oracle/harness/engine-page/README.md#document-blob-downloads)
  use browser-owned CDP policy and a sealed attachment. Exercise
  the Shadowdriver blob with binary, empty and denial controls.
  [Document submissions](../oracle/harness/engine-page/README.md#http-form-submissions)
  carry bounded POST bodies through the network service. The
  standalone order now survives a 307 and a profile restart.
  [File transfer](../oracle/harness/engine-page/README.md#file-selection-and-the-shadowdriver-transfer)
  checks a browser-granted file and a blob through the 3.1 SDK.
  [Session storage](../oracle/harness/engine-page/README.md#tab-session-storage)
  survives document replacement and remains isolated by tab and origin.
  [HTTPS documents](../oracle/harness/engine-page/README.md#https-documents)
  use the committed origin for same-origin requests and receipt
  navigation after a click. Keep the CDP-intercepted order separate
  from the verified TLS tests. The [checkout](../oracle/harness/engine-page/README.md#page-initiated-document-navigation)
  follows a link, submits a GET form and opens the receipt with
  trusted input in both modes and in a standalone Tinyland window.
  POST form navigation and unload prompts remain open.
  [Messages from websites](../oracle/harness/engine-page/README.md#messages-from-websites)
  now reach the worker on matching hosts. The browser supplies
  the sender URL and tab number.
  [Request listeners](../oracle/harness/engine-page/README.md#observing-outgoing-requests)
  receive a bounded subset of outgoing Fetch and XHR headers on
  matching hosts.
  The [paired desktop and headless run](../oracle/harness/engine-page/README.md#desktop-and-headless-qualification)
  passed all 99 journeys in each mode with the same 164,305,392-byte
  Crabc executable. A second replay reproduced both static binaries.
  The musl control matched. Each passed 19/23
  managed SDK tests including the interval test and all four Linux
  checks. Track the earlier interval miss under load. One Crabc
  [pressure replay](../oracle/harness/engine-page/README.md#static-results)
  lost the replacement renderer after exhausting the aggregate
  budget. Three full repeats passed. Keep investigating.
  Require both modes for
  applicable application and extension changes, starting with Tinyland.
  The two modes matched 12 TodoMVC frames. The installed extension
  suite passed right-click, Organizer, settings and Onefile page
  capture with both valid and damaged PNG inputs. The standalone
  Tinyland window also saved both archives through the installed
  popup with Ctrl+Shift+S. Escape left Downloads absent. After
  [closing the extension worker](../oracle/harness/engine-page/README.md#the-installed-suite),
  the next popup started a new worker and recovered the right-click
  setting. Its
  [Hacker News archive](../oracle/harness/engine-page/README.md#saving-a-hacker-news-thread)
  followed a comment to the parent story, retrieved the sibling and
  saved a complete HTML file using fixture replies. The
  [transcript check](../oracle/harness/engine-page/README.md#reading-a-video-transcript)
  requires exact Markdown and SRT from the installed worker on a
  declared HTTPS host. It also checks refusal on an unrelated tab.
  Its error on a URL without a video ID matched Hydrogen r2.
  The [browser banner](../oracle/harness/engine-page/README.md#extension-notifications)
  now handles basic notifications from installed workers with the
  permission and a manifest icon. The window checks cover replacement,
  click dismissal, expiry and input returning to the page. An approved
  subtitle copy now reaches another Wayland client. Headless mode
  refuses the write. Cookie access remains withheld.
  The [Laputa desktop proof](https://github.com/laputa-systems/laputa/blob/b9cc765132d1d780e4791c208af405ebd708c155/docs/TINYLAND.md#opt-in-crabc-browser)
  packages the [98-journey Crabc build](https://github.com/laputa-systems/manganese/commit/4b9bc66ab79d94d64d379f4dfa46dd59f31ae42b)
  beside Ghostty. Two builds and QEMU boots matched the package
  and all four screenshots. Both boots captured the stereo cue on
  the virtual sound card. The window submitted an order, opened
  the receipt from script and showed the download confirmation.
  Escape left the file absent. Ctrl+Shift+S on a second offer saved
  the exact receipt. Restarting the browser restored the order. The
  separate profile omits Chromium.
  Keep this opt-in until a durable artifact source, installation and
  platform qualification. Continue with installed extension workflows
  and appliance convergence. Keep the production pin unchanged.
  The [history journey](../oracle/harness/engine-page/README.md#same-document-history)
  checks a fragment link and two history changes. The page also
  lays out and reparents 2,048 siblings and reports source errors
  on malformed audio and video. Hydrogen passed the same checks.
  [Offline Web Audio](../oracle/harness/engine-page/README.md#offline-web-audio)
  now runs the donor's graph on the page thread. The browser matched
  Hydrogen and the direct host on gain, suspension and script
  processing. [Audio decoding](../oracle/harness/engine-page/README.md#decoding-audio-buffers)
  handles five WAVE encodings and resamples to the context rate.
  [Live Web Audio](../oracle/harness/engine-page/README.md#live-web-audio)
  runs the graph and its playback clock in both modes. The window
  can opt in to ALSA output for the active document. The Laputa guest
  recorded both channels through its virtual sound device. Media elements and full session history remain open. The
  [style thread setting](../oracle/harness/engine-page/README.md#renderer-thread-count)
  keeps the renderer on one thread even with three or more CPUs.
  The Unicode journey passed at one, two, three, four and eight CPUs.
  The product pin stays
  at `5db8c4a1`. Removing the [camera and WebRTC clients](../oracle/harness/engine-page/README.md#camera-and-webrtc-clients)
  cut 315,112 bytes. Dropping [unused compositor and media paths](../oracle/harness/engine-page/README.md#unused-compositor-and-media-paths)
  saved another 497,032. The link still needs 676 Ladybird C++ objects,
  six facade objects and native libraries beyond the shipping allowance.
  Keep it experimental. The [collector review](../oracle/harness/engine-page/README.md#collector-and-page-lifetime)
  found a weak token retained by LibJS. The fix passed the page
  lifetime checks and the moving collector test. A shell linked
  with the page libraries repeated the 92983 passes and all 21
  diagnostics before and after that fix. Both LLVM and
  strict Forge passed 33 standalone tests in debug and release.
  Independent source review closed for one page per process at
  `7bf882a6` with Vanadium `1562265`. [PNG, JPEG and WebP files](../oracle/harness/engine-page/README.md#same-origin-png-jpeg-and-webp-files)
  now load through the browser. Scaled images and an indexed CSS
  background matched reference boxes. Canvas and OffscreenCanvas
  exported the same lossless WebP. Reloading it preserved transparent,
  half-opaque and opaque pixels. The fixed background case in the web
  sample passed in both profiles. The [local frame checks](../oracle/harness/engine-page/README.md#local-frame-behavior)
  cover initial same-origin HTTP and inline documents, clipped
  pixels, trusted input, network events and response bodies.
  The custom elements document added five passes. A form targeting
  a named child now preserves its query, adding the last two passes
  in the sample. In the larger forms canary both profiles passed
  3,647 of 3,760 required cases in 313 documents. The direct host
  passed 3,694. DevTools now lists direct local children in
  document order. Frame and loader IDs match Network events and
  survive sibling removal, including duplicate URLs. Nested and
  remote frame enumeration remain open.
  [Software canvas](../oracle/harness/engine-page/README.md#software-canvas-and-jpeg-export)
  matched the CSS reference and all 18 Hydrogen JPEG files. The
  static link replaced the native JPEG writer and codec with the
  existing Rust encoder. Keep general image loading open.
  A trusted click in the
  [tea order app](../oracle/harness/engine-page/README.md#concurrent-gets-and-a-persistent-order)
  started four transfers, canceled one and combined the other three.
  The receipt and pixels survived a restart. The host checks aborts
  after the last page turn and before polling the network.
  Independent review of these callbacks closed. [Document-start
  scripts](../oracle/harness/engine-page/README.md#scripts-at-document-start-and-on-a-timer)
  now run before parsing. Silent timer and frame callbacks can use
  cookies and storage. Both passive and instrumented Shadowdriver
  sessions completed the ten-tab journey. In the instrumented run
  the source tab alone reported one pending XHR. Success and abort
  each cleared the count. The [viewport check](../oracle/harness/engine-page/README.md#viewport-recovery-and-inline-fragments)
  recovered the original PNG after a refused capture. CDP matched
  four wrapped fragments before and after scrolling. Independent
  source review closed for the one-page host interface. Both code
  generators are absent from the static link. Removing the [Wasm
  compiler](../oracle/harness/engine-wasm/README.md#interpreter-without-the-wasm-compiler)
  cut 625,728 bytes. The shell kept its 92,983 passes. Removing the
  [request clients](../oracle/harness/engine-page/README.md#request-clients)
  cut 613,144 bytes. A refused WebSocket now closes asynchronously
  and the handler can fetch through the browser. On a loopback echo
  server, Hydrogen and the direct host agreed on the upgrade, ping,
  UTF-8 and binary messages, buffered bytes and a clean close.
  The embedded page now matches them through a
  [confined socket process](../oracle/harness/engine-page/README.md#websockets-on-loopback).
  The browser admits one same-origin loopback connection per page.
  Navigation cancels the handshake. The browser refuses off-origin
  upgrades, named protocols and oversized batches. Run `cargo test
  --locked --offline -p websocket` under both limits. The static build also checks
  script and fragment limits, sink refusal and scroll replies.
  The browser matched the test's CSS coordinates before and after
  scrolling. [Two origin changes](../oracle/harness/engine-page/README.md#origin-changes-with-a-pending-transfer)
  reaped the previous renderer before the server released each
  canceled response. The sibling stayed live, the two storage areas
  stayed distinct and neither late cookie was accepted. The page now
  uses a [read-only suffix index](../oracle/harness/engine-page/README.md#sharing-public-suffix-rules)
  generated with the host's list and matcher. This removed libpsl,
  libidn2 and libunistring from the static link. On ten localhost
  tabs the index saved about 38 MiB of anonymous RSS over building
  the host lists in each page. The IP fixture missed that cost.
  The revised host check also preserves opaque data documents.
  After a renderer exit during React startup, the page initializes its
  active history entry before the first preload. The [TodoMVC trial](../oracle/harness/engine-page/README.md#four-todomvc-applications)
  passed on vanilla ES6, Svelte, Vue 3 and React 17. [Trusted input](../oracle/harness/engine-page/README.md#keyboard-and-text-input)
  now drives submission, completion and clearing in all four. A
  separate check covers Unicode entry, canceled input and Space
  scrolling. A focus change during keypress still differs from
  Hydrogen. [Rust now reads the live document](../oracle/harness/engine-page/README.md#reading-the-live-document)
  for static snapshots and listener counts. Heap and version queries
  still cross C++. Both traversals passed the same refusal and
  collection checks.
  In the [source update rehearsal](../oracle/harness/engine-page/README.md#rehearsing-an-upstream-update)
  all 32 patches applied cleanly at the pin and 28 at Ladybird
  `495196aa`, up from 15 of the first 18. Font serialization,
  render scheduling, token cleanup and column layout changed. Keep
  the current pin. The [shell loader](../oracle/harness/engine-js/README.md#text-modules)
  now distinguishes JavaScript, JSON and text at the same path.
  That fixed seven cases. Matching [DataView bounds](../oracle/harness/engine-js/README.md#dataview-bounds)
  to published ECMAScript 2026 and the pinned V8 fixed the final 14.
  The static shell linked with the page inputs passed all 93,004
  admitted test262 cases twice. A confined page passed the shared
  view tests. [Vanadium's second suite](https://github.com/laputa-systems/vanadium/blob/83a89985fe279f336268a05726fa5137fc0b1049/docs/shell.md#v8-scripts)
  initially gave that shell 587 passes on 628 V8 mjsunit scripts.
  With [d8 diagnostic output](../oracle/harness/engine-js/README.md)
  the shell passed 588, including `print.js`. There were 37 failures,
  three timeouts and 9,073 deferred scripts. All 93,004 test262 cases
  still passed. A separate [Crabc link](../oracle/harness/engine-js/README.md#crabc-on-x86-64)
  of that interpreter passed the same 93,004 cases on x86-64.
  The [full Crabc browser](../oracle/harness/engine-page/README.md#appliance-networking)
  passed the protected web contracts, the same 19 of 23 SDK tests
  and four Linux checks as musl. The renderer pool peaked at
  140,169,216 bytes on Crabc and 122,695,680 on musl. Both
  page-linked interpreters passed 93,004 cases. Track the intermittent
  interval fixture miss alongside the existing SDK failures. Intl,
  Wasm and performance remain open. The independent engine's
  pass ledger stays unchanged.

- **H3 met the build limits.** Vanadium `cdb363f` passed the same 28349 cases as `38344ee` with 64655 unsupported, no ordinary failures, crashes or timeouts. All twelve pilot units are available. Strict Forge met the edit and unit limits on four CPUs. Core protects 1603 passes and three collection stress cases. The admitted helper files that need classes and async functions remain open. The heap is fixed at the same tree tested at `9501d68`. A provider stop interrupted its independent review. That review remains required before the independent H4 pilot. The donor review above is separate. See [Vanadium's Status](https://github.com/laputa-systems/vanadium/blob/main/docs/roadmap.md#status).

- **W1 in progress.** [WPT replay](../oracle/harness/wpt/README.md)
  compares two fresh Hydrogen profiles against a pinned report. The
  script target covers 1699 documents, with 172098 Hydrogen passes
  and 1706 additional requirements. The
  [comparison](../oracle/harness/wpt/README.md#comparison) accounts for
  all 176585 names, including 2781 observations. The
  [CSS comparison](../oracle/harness/wpt/README.md#css-comparison)
  covers 3848 reference pairs, with 2832 Hydrogen passes, 660 additional
  requirements and 356 observations. Both targets are installed in
  Vanadium. At `3affd3d` the [development contracts](https://github.com/laputa-systems/vanadium/blob/3affd3d079826ffd4dc787cce6aced72da12b0dc/conformance/web-contracts.tsv)
  protect 178 reference pairs on every landing. All passed. The
  independent engine's canary at `cdb363f` kept the same 178 of 177296 as `f75a160`,
  including five CSS Box pairs gained since `8c4ab60`. No area
  passed all applicable cases. Across 30 equally weighted areas,
  the mean rose from 2.49% to 3.53%. The paint control passed. The script control
  failed. All 1699 scripted documents still need more JavaScript,
  including async functions. Qualification rejects 27 areas without
  contracts and five open units. Passing the development set alone
  can no longer close an area.

  The [embedded canary](../oracle/harness/engine-page/README.md#embedded-web-canary)
  runs the same 30 areas through CDP. The static browser passed
  both live controls and all 178 protected cases in two clean
  profiles. DOM lists repeated 188/188. DOM events passed 485/690
  in both profiles. One failed fragment navigation accounted for
  132 missing cases and the command failed on renderer loss.
  In the first full trial at `b0ba7e9b`, each profile counted
  159,792/173,804 script passes and 2,539/3,492 reference passes.
  The mean across 30 areas was 80.89% in each. Only DOM abort,
  collections and lists passed all requirements. Eleven documents
  lost the renderer per profile and one observation differed. The
  run failed. With the 20-second reporting interval at `c7e4ca2f`,
  both profiles passed 171,851/173,804 scripted cases. The first met
  2,661/3,492 required reference relations and the second met 2,662.
  One CSS Grid reference disconnected in the first profile only.
  Both lost two custom element documents. The run failed agreement.
  Require matching profiles before reporting a joint score and keep
  the independent engine's results separate.
  With the Crabc browser from `59bdcd5b` both profiles returned the
  same 5,547 rows. Each counted 171,985/173,804 script passes and
  2,662/3,492 required relations. Five areas were complete and the
  mean was 87.88%. The canary failed. Four pages lost the renderer
  per profile and the server rejected a request for `/dummy.css`.
  The [detached import fix](../oracle/harness/engine-page/README.md#imports-in-parsed-documents)
  stopped the request. Two Crabc profiles matched across the 64
  DOM parsing documents with 1,763/1,845 required cases and no
  missing resource. Keep the four losses open. Check both custom
  element documents, large select and table spans under the same limits.

  The full Crabc `96427caf` replay against Vanadium `1a8b35f`
  and WPT `ce7ec4ba` failed. Each profile ran 5,547 documents and
  completed five areas. The first passed 174,673/177,296 required
  cases (87.88% equal-weight mean) with four disconnects. The second
  passed 174,671 (87.84%) with six. Each timed out five times. The
  two dynamic markup counter documents exchanged timeout and
  incomplete outcomes. Two CSS references passed only in the first
  profile. Verify `SHA256SUMS` in
  `~/.local/share/manganese/web-96427caf/full` for the invocation,
  individual rows, area counts and all four disagreements.

  The later HTML parsing replay at `ce6f15da` with Vanadium
  `79288814` passed 2,388/2,388 required checks across 35 documents
  in each fresh profile on both Crabc and musl. One observation
  remains separate. This resolves the eight parsing discrepancies
  only. The browser accepts the two additional legacy declarations
  on ASCII input and still rejects conflicting network encodings.
  Hydrogen matched all four processing instruction filter outcomes.
  Both candidates passed 102 journeys and 178 protected contracts.
  Verify the 22 entries in `SHA256SUMS` in
  `~/.local/share/manganese/parsing-28b82acf`.

  The separate `isolated` replay in the same store sampled the
  renderer's local counters during navigation. On Crabc, the large
  select, table spans and ElementInternals cases each reached the
  64 MiB page cap and recorded a group kill. The cyclic adoption
  case disconnected without a recorded OOM. On musl the first two
  and the cyclic case timed out during navigation. ElementInternals
  recorded a group kill. Neither pool hit its shared limit. These
  diagnostics give no credit toward the full run.

  The embedded browser also compares [whole areas](../oracle/harness/engine-page/README.md#whole-web-areas)
  in two fresh profiles. At `f98f2160` it passed 55/55 required cases
  in DOM collections and 188/188 in DOM lists. The lists observation
  stays separate. CSS Box scored 0/16, with 13 mismatches and three
  unsupported captures. After routing event timing through the
  renderer's existing random source, DOM abort passed 2/2 and DOM
  traversal passed 1599/1607. Three cross-realm documents account
  for the eight unsupported cases. Both profiles repeated the other
  three scores. These measurements leave qualification and the
  independent control unchanged.

  The [protected comparison](../oracle/harness/engine-page/README.md#protected-web-cases-in-the-browser)
  now passes all 178 pairs through CDP in both profiles. Correcting
  ActiveCaption took the browser from 172 to 173. [Trimming block margins](../oracle/harness/engine-page/README.md#trimming-block-margins)
  closed the other five. With the PNG loader, all three replaced
  element pairs now match. CSS Box passes 16/16. CSS Color last
  measured 219/229.
  Keep the independent engine's 178/178 as the floor for replacement.

- **[Local browser contracts](../oracle/harness/wpt/README.md#local-browser-contracts).**
  All seventeen required observations pass. The nineteen pages ran twice
  each in Hydrogen, Manganese and pinned Ladybird. Both controls matched
  all nineteen. The three new requirements check reconstruction of
  formatting elements, original attributes after a script edit and live
  node identity across a connected subtree move. Manganese still fails
  to load the Promise job case. `document.write` throws TypeError.
  Promote each with its verified fix.

- **[HTML parser comparison](../oracle/harness/html-parser/README.md).**
  Both experimental hosts can pause for a script, write more input
  synchronously and resume with the same live Vanadium nodes. Both
  reject foster parenting before an already published table.
  Neither donor lost a matching token stream. The [cost comparison](../oracle/harness/html-parser/README.md#reproduce-the-cost-comparison)
  found that building an intermediate tree and projecting it into
  Vanadium cost more CPU time and allocation traffic on equivalent
  trees. The native parser now handles insertion before a published
  table. Ladybird's direct host produced 1180 matching trees out of 1725,
  with 89 mismatches and 456 rejections. The direct host matched 54
  of 58 inert Hydrogen trees and 52 of 58 navigated ones. It still
  needs insertion into a closed head and more general reparenting.

- **[CSS syntax comparison](../oracle/harness/css-syntax/README.md).**
  Ladybird and cssparser both passed 16 component checks. Hydrogen
  and Ladybird agreed on 26 final colors. Vanadium `50b16cc` matched
  six and reported 20 unsupported. Compare a bounded cssparser adapter
  with native recovery before changing the shipping dependency graph.
  Check comments, escapes and continuation after invalid declarations.

- **P1 Shadowdriver render pool.** The pinned Rust SDK at `401a3c99`
  also asks each page session to auto-attach to related targets.
  Match Hydrogen for direct and flattened sessions. Neither a sibling
  page nor browser UI belongs to this subscription. The static
  experiment can now [pause a dedicated worker](../oracle/harness/engine-page/README.md#dedicated-workers)
  at startup and inspect its own execution context. The browser session still requires flattened
  delivery and refuses debugger suspension. Run the endpoint tests
  with `make native-test`. The static experiment passed live
  emulation and all four concurrent captures through the real SDK,
  including two stable visual samples per tab. An evaluation can
  wait across a timer, a request or collection without blocking
  another client command. Detach frees the waiting slots.
  The [managed SDK tests](../oracle/harness/engine-page/README.md#managed-sdk-tests)
  at `401a3c99` passed 19 of 23 on each browser. The failures differ.
  Only the embedded host missed cross-origin detach. It passed
  the identity mismatch test that failed on Hydrogen r2.
  The [launch policy](development.md#native-browser) now distinguishes
  native and emulated user agents on reconnect. With the SDK's process
  lookup available in the client, the combined browser and
  `make native-release` control passed three of four persistence
  cases. The remaining case requests macOS compatibility on Linux.
  Four additional [Linux consumer checks](../oracle/harness/engine-page/README.md#linux-consumer-checks)
  passed on Hydrogen and the combined static build. They cover
  that rejection, retries after a tab closes, pool recovery after
  browser death, permanent pool shutdown and Grab's explicit reveal
  hook. Keep the original 23 tests
  and report the pinned discrepancies to the SDK owner.
  The crawler now keeps independent blank tabs across
  [fragment navigation](../oracle/harness/engine-page/README.md#same-document-history).
  Eight concurrent fetches now complete with four live transfers,
  including queue cancellation and replacement checks. With scripts
  and styles on the [live request path](../oracle/harness/engine-page/live-assets.patch)
  the SDK now captures the image preloads, late stylesheet, shadow
  content and serialized state. A [page-initiated GET](../oracle/harness/engine-page/README.md#page-initiated-document-navigation)
  now replaces the document under browser control. The SDK's
  document-start isolation test passed. A newer fragment push
  invalidates a queued GET. An evaluation queued behind the
  replacement parser stays in its original document.
  A script can also leave its origin on loopback. Compare
  `--case origin-navigation` with Hydrogen r2. The browser filters the
  referrer before the first script and distinguishes a port change
  from a change of site when sending cookies.
  The [cross-site child](../oracle/harness/engine-page/README.md#cross-site-child-navigation)
  trial uses one additional renderer. Check postMessage through a
  child reload and a top-level checkout navigation, then verify
  process teardown on removal. The [screenshot test](../oracle/harness/engine-page/README.md#painting-a-cross-site-child)
  compares clipped child content under a sibling to a local reference.
  Each of the three browsers also matched its empty page after removal.
  The [pointer check](../oracle/harness/engine-page/README.md#input-to-a-cross-site-child)
  delivers trusted click and wheel events to the visible button
  and keeps clipped and covered hits on the parent. Remote keyboard
  input, nested frames and additional children remain open.
  The SDK now [records unapproved image requests](../oracle/harness/engine-page/README.md#pausing-image-requests).
  The browser refuses off-origin parser images even if the client
  continues or supplies a response. The SDK now observes readiness
  across fetch, XHR, timers, custom elements and a socket request.
  Hydrogen, the direct host and the embedded browser all ran
  a dedicated worker with queued messages, a timer, self-close and
  restart. The embedded worker runs in its own process under the
  page memory and syscall limits. All three hosts ran the
  [module worker](../oracle/harness/engine-page/README.md#dedicated-workers)
  with a queued message, one shared import and an asynchronous
  result. The SDK's frame and worker target test passes. Both
  controls and the embedded host also pass the
  [service worker retry](../oracle/harness/engine-page/README.md#worker-requests-and-service-registrations)
  check. Classic and module service workers can install, activate,
  claim the client and reply over a transferred port. The module
  check retries four rejected graphs and verifies one shared import.
  Both worker roles
  use browser-mediated requests. The SDK now blocks the explicit
  HTTP prefix and allows the rest of the origin. The browser also
  passed cancellation, default scope and tab closure checks. A burst
  of 16 service messages arrives in order. The service relay rejects
  a larger batch and reaps the worker without replacing the tab. Keep
  shared registrations, persistence, updates and fetch events open.
  Full history across documents remains open.
  The test launch adapter is private. Keep the full native backend open.

- **D1 and P1 in progress.** The first static page landed at Vanadium
  `92b310a`. Its test shell returns DOM, layout and pixels for simple
  blocks. The [native browser](development.md#native-browser) embeds
  `5db8c4a`, including the shared shaping and raster libraries. Filtered
  page processes run classic scripts and render
  repeated frames. Loopback DevTools can drive independent tabs, load
  HTML data URLs, run main-world document scripts, return primitives
  and bounded object snapshots, and capture PNGs. DevTools preserves
  decimal BigInts returned or thrown in either evaluation mode.
  Shadowdriver's
  generated readiness query returns an object on each of ten tabs. Every window exposes the selected browser identity
  before scripts run. DevTools can override it on a live page and
  subsequent network requests. Document-start scripts see the final
  address after redirects through the document and window. The browser resolves embedded script and style
  requests. Default Roman text at scale one matched Hydrogen in ten full
  frames, including colored ink, wrapping and fractional positions.
  A [network worker](development.md#network-navigation) now runs HTTP/1.1
  and negotiated HTTP/2 on a browser-connected socket. A document can
  share one HTTP/2 connection across four concurrent transfers for the
  same authority. With a local TLS peer the filtered worker delivered
  replies out of order, handled a peer reset and canceled a partial
  response. Another request reused the connection. Failed cancellation
  and an exhausted request budget each released the worker immediately.
  A driver timeout failed the request without a retry. Tests also cover
  GOAWAY, peer closure, a change of authority, HTTP/1.1, no ALPN,
  compressed DATA and a short body. Loopback tests
  cover document interception, redirects, same-origin scripts and styles,
  response bodies, certificate rejection and cancellation.
  `Page.stopLoading` releases
  paused requests and stalled parser reads without replacing the
  current document. The filtered worker decodes
  gzip, deflate, Brotli and Zstandard. Asynchronous same-origin XHR
  GETs return UTF-8 text to page scripts. Up to four transfers can
  overlap in one tab and finish out of order. DevTools can inspect the
  pending page and retrieve response bodies for documents, parser
  scripts, linked stylesheets and XHR. It can inspect a
  3000-level live DOM, query scoped selectors and retrieve attributes
  and HTML. The page reports node and listener counts and JavaScript
  heap usage. DevTools can request collection between script turns.
  Backend node IDs follow document-local keys. Frontend IDs belong
  to an attachment and both kinds expire on reload. Connected subtree
  moves preserve backend IDs and retire removed frontend IDs. DevTools
  delivers ordered attribute, text, comment and move events, including
  edits made in an asynchronous response callback. Overflow invalidates
  every observing attachment and the next document read starts fresh.
  Clients can inspect blocks and wrapped inline fragments before or
  after attaching the DOM inspector. Mouse events and location queries
  use the same fragments. A page retains its layout across scrolling,
  shares one offset between script, input, boxes and paint and clamps both
  axes after a resize or edit. Scripts can change text and comments
  without replacing the node. Wheel input dispatches a trusted event,
  observes cancellation and accumulates fractional motion. The window
  receives readiness, mouse and scroll events. Listener callbacks and
  microtasks run in the page realm.
  Document loads, same-origin subresources and XHR share a bounded
  in-memory cookie jar across tabs. Each redirect selects again.
  Network and Storage commands inspect and edit the same jar. Changes
  made during a Fetch pause apply when the request resumes.
  Document scripts read and write the same jar through the browser.
  Selection uses the final document URL. Scripts cannot read or
  replace HttpOnly entries.
  Page scripts and DevTools share first-party local storage across
  tabs through the browser. An explicit
  [private profile](development.md#native-browser) preserves committed
  writes through restart and interruption. Named property access,
  page storage events and session storage remain open.
  A private memory cache serves fresh GETs for documents, scripts,
  styles and XHR. It checks outgoing cookies and Vary, preserves
  response bodies and honors reload and DevTools cache controls.
  A clear also blocks writes from requests already in flight.
  Stale responses with validators can reuse the body on a matching
  304. A missing or replaced entry forces an unconditional retry.
  Full PNG captures use the measured document extent without changing
  the scroll position or the layout viewport. The inline line breaker
  now accounts for a single 1/64 CSS pixel of rounding at the edge.
  Unknown tags use normal inline flow by default. A live change to
  inherited color updates nested sRGB mixes on a visible block. Check
  rounding when a mix itself supplies the inherited foreground.
  Inspector quads follow individual text nodes, wrapped lines and
  hard breaks across scrolling and text edits. The document box
  remains fixed. Check ink overhangs, collapsed text and break boxes
  against Hydrogen. Continue with detached nodes, isolated worlds,
  command-line bindings, script scrolling and font fallback.
  The initial process tests do not complete the sandbox or its security
  review. The [Shadowdriver crawler](development.md#shadowdriver-crawler)
  completed the local menu journey in repeated release runs. It checked
  all three readiness states and clicked a block. It checked a delayed stock request,
  both response bodies, path-scoped HttpOnly cookies, script writes
  and deletions visible to another tab, live HTML,
  three distinct PNGs, nine other tabs,
  a blocked redirect, cancellation by click and on replacement,
  worker cleanup and reconnect. A second menu puts the button below
  the viewport. The crawler verifies the linked CSS and script
  responses, reveals the button, verifies its quad, clicks
  it and checks the response text in the live DOM at the same scroll
  position. Wheel round trips before and after the menu grows restore
  the button's viewport image without changing full-page captures.
  Only successful orders increment the count in local storage. A
  separate receipt page renders the same count and pixels after a
  browser restart with the private profile.
  Scripts can cancel or reopen a stalled
  XHR without waiting for the old transfer to finish.
  In earlier measurements browser and page anonymous RSS totaled
  13292 to 15336 KiB with one menu tab and 58956 to 64836 KiB with
  ten across four release runs. Other observations were lower
  (9056 to 13056 and 45448 to 51444 KiB). The empty page sample
  varies too. Compare on one build under P4. Keep this passive crawler
  journey separate from conformance. The control page shell cannot
  load Shadowdriver's generated `document_start.js` without JavaScript
  `Set`. The static candidate above passes the instrumented journey.
  The static experiment has since passed the render pool. The
  full SDK and native Grab remain open.

- **Paused 2026-12-22 (owner).** No lane starts without an explicit owner
  instruction. Main is `7d7186b9`, no pull request is open, and
  `lane/webgl2-s1` (`d6b642ac`, pushed) stays unmerged for the reason below.
  Threadripper scratch was trimmed: the unpacked Hydrogen root under
  `.work/tmp/browser-roots`, the ThinLTO cache, linker maps, superseded
  `engine.pre-*.a` archives and the ANGLE and SwiftShader source clones are
  gone. The launch harness unpacks the root again from the artifact store. The
  private engine archive (`.work/tmp/exe-lto/engine.a` and its inputs),
  `.work/tmp/blink-gn-merge` and the local WebGL2 goldens were kept, because
  no published input can rebuild that archive.

- **WebGL2 instanced draws, 2026-12-16.** The [draw box](../boxes/webgl2/README.md)
  at `d6cdc000` covers VAO layouts, attribute divisors, instance order, indexed
  restart and exact pixel readback with two fixed shader programs. The
  [receipt](../boxes/webgl2/acceptance.txt) records 462 seen and 462 holdout
  replies, a fresh 10,000-case comparison against Hydrogen and the analytic
  anchor. The 924 goldens remain local to Threadripper. Assembly integration
  and publication are pending.
  Keep general ESSL 3.00 translation on `lane/webgl2-s1` separate. Its guard
  and renderer disagreed on whether to fold a mutable local passed to
  `sin`, and on signed zero across branches. The draw box exercises the
  existing WebGL rasterizer without adding a second shader interpreter.

- **Resumed 2026-12-15 (owner).** The owner restarted the campaign on Codex lanes, run by the Stuff fleet coordinator on Threadripper only. Codex's cybersecurity filter refuses crypto and WebGL briefs, so those lanes moved to Antigravity (Gemini 4 Neon Medium) per the fleet routing rule; each lane still gets an independent Opus review before it merges.
  - **`key-encoding-2` landed (merge `07537d77`).** PKCS#8 EC import accepts explicit `SpecifiedECDomain` parameters for P-224, P-256, P-384 and P-521 only when every value matches the named curve (BoringSSL's rule, including generator coordinate zero stripping), parses `ECPrivateKey`'s optional `[0]`/`[1]` fields by exact tag and rejects leftover bytes, and re-exports the named curve OID; SPKI stays named-curve-only. TLS 1.2 and 1.3 send `decode_error` (`net::ERR_SSL_PROTOCOL_ERROR`) before chain verification when the leaf's public key is unparseable (P-224, RSA under 512 bits, X25519), finding the SPKI with a lenient walker like `ssl_cert_skip_to_spki`, so a readable key with a malformed extension still fails as `ERR_CERT_INVALID`. Verified at the merge: `cargo test -p tls-client -p cert-verify -p web-crypto`, `make tls-handshake-ml-dsa-anchor` (114/114), `make box BOX=tls-handshake` (122 seen, 54 holdout), `make box BOX=web-crypto` seen, holdout and fuzz, and `make check lint`. Adding the explicit-key pool changed the sampled PKCS#8 holdout set (seed 80521). One anchor run failed once and passed 114/114 on rerun; watch for a flake.
  - **`ct-expiry` landed (merge `1570671b`; `ac58bff6`, `24c19891`).** The pinned CT log list passed Chromium's 70-day timeliness threshold on 2026-12-14 13:39:47 UTC, and live runs confirmed frozen Hydrogen also reports `certificateTransparencyCompliance: "unknown"` since then, so seven `cdp_delivery` expectations, not the verifier, were wrong. Deterministic fixtures now verify at 2026-12-10 through `CertificatePolicy::with_verification_time` and the `test-support`-only `network_role::serve_with_inherited_trust_anchor_at`; `certificate_transparency_compliance_matches_frozen_navigation` compares both transports with Hydrogen at the real time. The HSTS preload snapshot would have expired the same way on 2027-01-06 20:20:02 UTC: `HstsPreloads::with_pinned_time` pins its deterministic tests, and the live preload comparison and the three TLS witnesses now take their expectation from Hydrogen in the same run. Verified at the lane head: `make assembly A=headless-fetch`, `cargo test -p cert-verify -p tls-client -p net-policy`, `make box BOX=tls-handshake` (122 seen, 54 holdout), the live CT and HSTS comparisons, the three witnesses and `make check lint`.
  - **`webgl-validation-r2` landed (merge `318036ac`, int `319007d4`, lane head `e05062a8`).** The redesign matched all 228 review probes. Further rounds fixed the value-check causes, added an arbitrary-program pixel comparison against Hydrogen, and then made interpretation budgeted. Every valid release draw, exhausting or completing, now finishes within 200 ms on Threadripper: the calibration test covers 33 categories, max 43 ms. V15 keeps 4.47x headroom, and exhaustion rolls back atomically. To get there, rounds 11-15 charged, or moved to link time:
    - rasterization and per-pixel coverage, index fetch and the fragment cache;
    - attribute-name scans and by-location entry validation;
    - vertex storage and element index tables;
    - inactive-attribute filtering and builtin slot lookups.
  They also fixed an empty TriangleFan panic and short primitive counts across every draw entry point. Named draws no longer require inactive attributes. Each round got an independent expert review that wrote its own probes, and the last review accepted. Verified at the merge: `make box BOX=webgl` holdout (58/11 diagnostics, 402/402) and seen (511/228, 402/402), `cargo test -p webgl` and `make check lint`. The lane ran `make box-fuzz BOX=webgl`, `make webgl-anchor` (28 readbacks, 7,168 pixels) and 5,000 diagnostics fuzz cases at its head. Open: Blink integration and WebGL2.
  - **`download-cancel` landed (merge `86006805`).** A refused download's body is read only while bytes are ready, then the connection is abandoned with `ERR_CONNECTION_ABORTED` on HTTP/1 and `RST_STREAM(CANCEL)` with session reuse on HTTP/2, as Chromium cancels it. This replaces the earlier 64 KiB / 5 s drain. The read stops once the entry becomes unstorable at `MAX_ENTRY_BYTES` (Chromium also drops entries over cache size / 8), the process transport withholds credit there, and an oversized `206` repair tail is abandoned and refetched in full. How much of a large refused body Hydrogen caches depends on timing (2,097,152 to 3,800,000 bytes observed on 2026-12-15), so the exact witness uses small fixtures and a scripted test covers the large case. The History witness's length-less fixtures no longer race inside Hydrogen. Verified at the integration merge: `make assembly A=headless-fetch`, `make box BOX=downloads` on both lanes, both live refused-download witnesses and `make check lint`. An independent Opus review checked each round.

- **Paused 2026-12-14, lifted 2026-12-15.** Last integrated revision before the pause: `e2a0e37b`.

- **Resumed 2026-12-13.** The owner resumed the campaign the same day it paused and handed coordination to the Stuff fleet coordinator, which runs lanes on Threadripper only. The terms below still hold. The `abi-3` and `webgl` lanes stopped at the pause had pushed no branches; both restart from `origin/main` (`bfcd9860`).
- **Terms.** Use Threadripper (`ssh josh@threadripper`, Alpine x86-64) for campaign coordination. The owner also approved Sentry macOS for builds and qualification on 2026-12-31 and requires all ARM64 emulation there. The owner's 2026-12-12 terms still hold: no performance gates, hosted CI does not block integration (integrate on recorded local verification), lanes run on Threadripper as Codex sessions (owner, 2026-12-15), or as Antigravity sessions when Codex's filter refuses the brief.
- **Fresh checkout.** Run `git fetch origin`, `make setup`, `cargo fetch --locked --target x86_64-unknown-linux-musl`, `scripts/artifact fetch chromium-156.0.8078.79-r2-linux-x86_64-musl.tar.xz`, then `make check lint`. The Blink paths (`compare.sh`, `make assembly A=static-renderer|process-host`, `abi-check`) need the private engine archive in `.work/tmp/exe-lto`. Rebuild it per `oracle/harness/blink-embed/README.md` (Cargo-host ThinLTO route). Unpack the Hydrogen root at `.work/tmp/browser-roots/0103d7fd…/browser`, or point `BLINK_HYDROGEN` at it.
- **Gate set at the pause:** `make assembly A=headless-fetch|static-renderer|process-host`, `compare.sh renderer|static_renderer`, `compare.sh cdp_inventory --probe errors|inspector|dom|scripts|history|input|emulation`, `oracle/harness/sandbox/control.py check`, `make check lint`. All passed on main. `make abi-check A=process-host` exits 2 with 24 known entries.
- **`abi-3` landed (contract 10, decision 23; merge `0fed00ae`).** `make abi-check A=process-host` exits 0 with no outside-census entries across the four traced roles. Decision 23 is implemented: a census-only broker path walk, census seals with read-only maps, `#![no_main]` in every role, and renderer exit on IPC hangup. The launcher now supervises its namespace init and kills a renderer still busy 300 ms after hangup, so an infinite script no longer survives shutdown (0.365 s). Smolith `4617a573` is on `manganese-abi`; Turso `313cbfb801` is on `manganese/abi-open`. HSTS persistence and local download publication keep descriptor-relative `renameat` outside the witness (`docs/oracle.md`). The prepared engine needs the font adapter until it is rebuilt.
- **GPU and utility roles: blocked on owner decision (2026-12-13).** The frozen ABI census (`oracle/frozen/abi/x86_64.txt`) is a union with no role attribution, and both frozen sandbox snapshots contain only renderer and zygote processes, so nothing establishes Hydrogen's GPU, GPU-broker or utility confinement and topology. Resuming needs the owner to authorize capturing role-attributed Hydrogen traces and confinement witnesses for the software GPU, its broker and the utility subtypes, including shutdown, as new frozen evidence.
- **Cargo-only engine archive: blocked on a published input (2026-12-13).** Neither artifact lock supplies the pre-link Blink/V8 objects; the existing `engine.a` already contains ThinLTO selection and symbol rewriting. The plan is in [oracle](oracle.md#cargo-renderer-inputs) (`lane/m8-archive`, `69a42c7c`). Resuming needs a pinned x86-64 musl no-GLib engine bundle (ordered link response, native objects, LLVM bitcode, complete allocator shim, static Expat, matching compiled renderer bridge, provenance digests) published to the registry and pinned in `oracle/release-inputs.lock`. That needs registry credentials and owner approval. The remaining CDP opens wait on it too.
- **`profile-format` offline handoffs landed (merge `b836da30`).** Bidirectional Hydrogen and Manganese reopen now also covers IndexedDB single-key and range rollback, IndexedDB recovery after disk exhaustion, offline `Local State` round-trips and password replacement in Linux basic `Login Data` (`make assembly A=profile-handoff`: 32 passed). Live IndexedDB, service-worker registrations, Cache Storage, OPFS and password autofill need renderer or engine work (they wait on the engine archive). The appliance declares no bookmark workflow. Real signed-in profile and headed qualification need an owner-provided test environment and login workflow. See [oracle](oracle.md#what-remains-for-the-full-m3-profile-format-box).
- **Disk-cache restart regression fixed (same merge).** `abi-3` (`65869e9c`) broke `process_backed_disk_cache_reopens_and_clears_across_restarts`. The broker now keeps the verified cache directory across moves without new grants or uncensused calls, so a displaced directory is left untouched. The full serial `asm-headless-fetch` suite passes (388 passed, 35 ignored), as do the nine Hydrogen disk-cache cases. One unconfirmed `loader_reexec` shutdown timeout was seen once in `make assembly A=headless-fetch` and passed on rerun.
- **`downloads` landed (`cc56a084`, main `cd984e77`).** Both candidate transports match Hydrogen on the tested filename and Content-Disposition cases, live unencoded MIME sniffing through the explicit download policy (ordinary navigation still replies at the response head), Browser download events and terminal History reasons; `make box BOX=downloads` also covers the 12 buffered and streamed upload tests. Open: file inputs, file-backed blobs, page forms and Downloads UI actions, which need Blink bindings. See [oracle](oracle.md#document-downloads).
- **`webgl` box (I12): slices 1 to 3 landed (merges `fed2286b`, `5446eeb4`, `c6befa02`).** On the Rust CPU backend (`crates/webgl`): an ESSL 1.00 interpreter with control flow within the Appendix A limits, user functions and local arrays; perspective-correct interpolation and clipping; points, lines, triangles, strips and fans, indexed or not; general blend, depth, scissor and mask state; NEAREST and LINEAR filtering with wrapping and two texture units. Final acceptance: 402/402 seen, 402/402 holdout, 20,000 fuzz and 7,168 exact anchor pixels against Hydrogen's SwiftShader path ([receipt](../boxes/webgl/acceptance.txt)). Default headless Hydrogen returns no WebGL context, so acceptance runs it with explicit ANGLE SwiftShader switches. The goldens are in the Threadripper store and still need publishing to `manganese/goldens`. Open: full ESSL validation and compile warnings, Blink integration (waits on the engine archive), WebGL2.
- **CDP opens (`cdp-domains` row).** History across profile reopen landed (merge `1f4be5ae`): with `--restore-last-session` the browser restores the selected entry and both directions of history, matching all five Hydrogen `history_reopen` observations. File input, JavaScript dialogs, popups, touch, permissions and extensions each need a Blink-side bridge (file-backed blob service, synchronous modal handoff, browser-owned `CreateNewWindow` targets, trusted touch dispatch, a renderer `PermissionService`, the MV3 runtime), so they wait on the rebuilt engine archive above.
- **Download-test flake fixed (merge `50f3b1cd`).** Fresh Cookies initialization used three durable commits and exhausted the 15-second startup budget under load; the schema is now created in one transaction (20/20 loaded runs).
- **`sandbox` broker coverage landed (merge `cd984e77`).** `oracle/harness/sandbox/control.py check` compares 252 broker access, open and stat decisions and 32,896 syscall decisions against Chromium's broker permission list. `make assembly A=process-host` checks every renderer and network thread for filter mode 2, more filters than the browser, no new privileges and empty capability sets, with seeded negative controls. Runtime policy is unchanged. The frozen snapshots contain no separate network worker, so network namespace parity stays unverified; GPU and utility stay blocked on the owner decision above.
- **`web-crypto` post-quantum landed (`7550cbd8`, merge `922f3959`).** ML-KEM-768/1024, ML-DSA-44/65/87 and MLKEM768-X25519 (Chromium's name; `X25519MLKEM768` is rejected as unrecognized, as in Hydrogen), `encapsulateKey`/`encapsulateBits`/`decapsulateKey`/`decapsulateBits` and `supports()` match live Hydrogen: 3,738 seen, 320 holdout and 1,000 fuzz cases, plus key exchanges in both directions. ML-KEM-768 and the hybrid use the Graviola fork, with the hybrid's combiner checked against the draft's vectors. New dependencies: RustCrypto `ml-kem` 0.3.4 and `ml-dsa` 0.1.2 (neither independently audited) and `p224` 0.13.2. Also fixed: the off-curve P-224 message, and compact (`0x05`) EC points that Hydrogen rejects. PKCS#8 trailing data now matches Hydrogen (merge `37707993`). Open: Hydrogen rejects an RSA SPKI without NULL parameters; Manganese accepts it.
- **`web-crypto` parameters and formats landed (`86d22f8b`, merge `41c2aa32`).** The backend now has a `SubtleCrypto`-shaped API that rejects in Chromium's order with its `DOMException` names and messages. It adds P-521, ChaCha20-Poly1305, `getPublicKey`, `raw-secret`/`raw-public`, wider wrapping, JWK parser and policy rules, and RSA modulus and exponent limits. `make box BOX=web-crypto` matches 2,937 new seen and 400 holdout observations, plus 1,000 fuzz cases per suite. The `Error` enum and JWK types changed (no other crate depends on them). Open: ML-KEM-768/1024, ML-DSA-44/65/87 and X25519MLKEM768 (with `encapsulate`/`decapsulate`), `supports()`, and one message: an off-curve P-224 point gets "different curve" where Hydrogen's message is empty. Web IDL conversion errors belong to the binding.
- **`web-crypto` operations landed (merge `2bbd8b3f`).** The Rust backend adds AES-CTR, AES-KW, ECDSA and ECDH on P-256 and P-384, Ed25519, X25519, RSA-PSS, RSASSA-PKCS1-v1_5 and RSA-OAEP with raw, SPKI, PKCS#8 and JWK where each algorithm allows, plus AES-GCM IV and tag handling, wrapping and UUIDs. `make box BOX=web-crypto` matches 412 seen and 400 holdout Hydrogen observations and 5,000 fuzz cases. New dependencies are the RustCrypto `aes`, `ghash`, `polyval`, `p256`, `p384`, `pkcs8`, `rsa` 0.10, `sec1` and `subtle` crates. Open: Blink and V8 bindings and origin isolation (engine archive), credential persistence, full WPT and adversarial qualification.
- **`storage-service` witnesses landed (merge `4bdcdf87`).** `make box BOX=storage-service` runs the 48-case DOM Storage witness, a quota witness showing over-limit writes keep existing values and leave other origins and tab namespaces writable, and a two-window round-trip that restores a real Hydrogen opener clone with independent Session Storage. Open: live opener cloning and top-level-site partitioning (renderer integration) and storage-pressure eviction (quota-managed storage).
- **`net-policy` HTTPS upgrades and interception landed (`700832ac`, merge `960bdfaa`).** Lane work now runs on Claude Sonnet headless sessions on Threadripper (owner, 2026-12-13: no Codex quota). Over both the in-process and network-process transports, these now match live Hydrogen:
  - Automatic HTTPS upgrades and their interstitial-free fallback to HTTP, after a refused connection, a stalled peer, plain HTTP answering TLS, a bad certificate, a redirect loop, `failRequest` or an unanswered pause.
  - The saved HTTP allowlist exception, when either browser reopens the other's profile.
  - Document `Fetch` interception: `urlPattern` filters, fulfill and fail, redirects, cookies, MIME sniffing and parameter errors.

  The HSTS preload comparison fails no longer, because both browsers now run with upgrades enabled. `make box BOX=net-policy` passes 1149 seen; `make assembly A=headless-fetch` and `make check lint` pass. The four live comparisons are ignored tests and pass when run with `--ignored`. Open:
  - Subresource, frame and response-stage interception, and modified `continueRequest`. A non-`Document` resource-type filter is accepted but never pauses.
  - CSP, and authentication for subresources and frames.
- **Document authentication landed (`fd3ca9c1`, merge `37b90246`).** Server challenges on document navigations (Basic and Digest), `Fetch.authRequired` with `continueWithAuth`, per-realm credential caching, URL credentials and the no-handler case match live Hydrogen on both transports (live witness `document_authentication_matches_frozen_navigation`; the base differed in 29 scenarios per transport). `resume` and `respond_to_auth` return a typed `ResolutionError`, and `FetchError` gains `InvalidAuthCredentials`. Divergences from Hydrogen:
  - Hydrogen sends Basic credentials whose username contains a colon or a control character. Manganese refuses them and answers as `Default`, as RFC 7617 requires; the coordinator kept the check.
  - `Network.*ExtraInfo` events are not emitted.
  - After a wrong-stage command Hydrogen strands the paused request; Manganese keeps it answerable.

  Open: proxy authentication (egress is SOCKS5 only).
  - `appliance-native` and the audio workload: their `Fetch` calls now work, but they navigate from page script, so they wait on renderer integration.
- **`http-cache` disk recovery, eviction and clearing landed (`e05713ec`, merge `80473fa8`).** The disk cache is now limited by bytes alone (32 MiB) and rounds entries up to 256-byte blocks, as Chromium does. The old 256-entry cap let one Manganese write delete 47 of 300 small Hydrogen entries. Crash recovery, eviction order, small-entry survival, the size boundary and clearing now match live Hydrogen in both directions (`disk_cache_` live suite, 9 passed). `make box BOX=http-cache` passes 614 seen and 307 holdout cases plus 20,000 fuzz cases. `make assembly A=headless-fetch` passes 389, and `abi-check A=process-host` stays inside the frozen census.
  - **Host note:** the live suite runs under `unshare -Urn` with loopback up. Container starts on Threadripper change network interfaces, and Chromium then aborts requests with `ERR_NETWORK_CHANGED`.
  - **Index recency landed (`02396836`, merge below).** Manganese now reads and republishes Chromium's index, so both browsers evict in the same order after hits, on both transports (live witness; the base evicted the recently used entry). A read hit now rewrites the index, at a cost proportional to entry count: 4.5 ms at 61,440 entries, 0.17 ms at 1,920. Open: Manganese sets no priority hint on its own documents, and its entry sizes differ from Chromium's index. The in-process transport holds `index-dir` open for each index operation (`a2dbc6e3`), so it cannot be swapped mid-operation.
  - **Frozen-browser anchor:** Hydrogen's `--log-net-log` records cache entry operations, so the old "no hook" reason is wrong. Freezing that evidence touches frozen oracle paths and needs an owner-authorized slice.
- **`serde` advisory cleared (`919f83c1`, merge `c9b795b0`).** `serde_json` is 1.0.157 (RUSTSEC-2026-0650) and `serde` is 1.0.230 (1.0.229 was yanked). The exact pins in five crate manifests moved with them. The vendored `webpkit` lock and the frozen `oracle/build` input locks still name `serde` 1.0.229.
- **`diagnostics` browser-side slice landed (`1acbbe67`, merge `eff1203b`).** The `diagnostics` box is new: a live comparison against Hydrogen. The launcher now:
  - accepts `--trace-startup*`, `--metrics-recording-only` and `--disable-breakpad`;
  - writes the DevTools banner;
  - logs network-process death with its exit status.

  The box passes 6 seen and 8 holdout scenarios. `make assembly A=headless-fetch` passes 425 tests. The comparator skips `__metadata` events and checks the clock only on entry-point and network-process events, because Hydrogen fails the stricter forms. The process-host assembly was not rerun.
- **Launcher contract conformance landed (`c1f4816e`, merge `4739f7ce`).** The launcher ignores unknown switches and loads a trailing start URL (3.5). It exits 0 on SIGTERM with no processes left behind (4.3); a second SIGTERM kills it. It restarts a crashed network service, keeping cookies and the disk cache, and in-flight requests fail as they do in Hydrogen. `process_config.py` now checks that the stale product switches are ignored instead of refused. Seven seen and nine holdout launcher scenarios match Hydrogen and all differ on the base. `make assembly A=process-host` passes. Divergences from Hydrogen:
  - Manganese stops restarting the network service after 16 consecutive restarts that each last under 10 s. Hydrogen showed no limit over nine restarts.
  - Manganese saves cookies set just before SIGTERM; Hydrogen does not.

  The diagnostics box must not run under `taskset`: Hydrogen wrote its timed startup trace in only 6 of 24 pinned runs.
- **MIME sniffing remainder and launcher signals landed (`1def084c`, `1b270be2`, `e6df663b`; merge `e2b85a13`).** Both transports sniff every navigation as Chromium does, including compressed and disk-cached responses. Download responses are cached and replayed, and a non-2xx download fails with `net::ERR_INVALID_RESPONSE`. The downloads box matches 275 seen and 250 holdout sniffing observations per transport. SIGINT and SIGHUP exit 0; diagnostics matches 10 seen and 15 holdout launcher scenarios. Manganese chose two limits not compared with Hydrogen: a denied download of 64 KiB or less is drained for at most 5 s so it is cached (superseded by `download-cancel`), and a held body stops at 1 MiB of compressed bytes. Integration rerun at `41c2aa32`: `make check lint`, `make assembly A=headless-fetch`, `make box BOX=downloads` and the live document-authentication witness pass.
- **Navigation conformance remainders landed (`096a6f4a`…`ec5d9e14`, merge `43417aa8`).** Both transports match Hydrogen on empty responses (MIME type and document), empty 4xx/5xx (`ERR_HTTP_RESPONSE_CODE_FAILURE` then the error page's `loadingFinished`), `Page.stopLoading`, authentication refusals over an HTTPS-upgraded connection, and the History row of a download refused by default (each browser reopens the other's History). Sniffing is now compared over TLS HTTP/1.1 and HTTP/2, which found and fixed Manganese naming ALPN HTTP/1.1 responses `http/1.0`. `make box BOX=downloads` matches 331 seen and 298 holdout per transport. Contract: `NavigationReceiver::recv` returns `PageCommand`, and `DownloadStop` gains `RefusedByPolicy`. Open: Manganese commits no error page; with no download policy Hydrogen installs `.crx` downloads that Manganese refuses; Manganese reads a refused attachment's body, which Hydrogen cancels. **Flaky:** the live witness `refused_download_history_matches_frozen_navigation` failed 2 of 3 integration runs on the Local transport (`http://localhost/unset/closed`: Hydrogen `total_bytes` 8, Manganese 0), a race over how much of a refused body is read.
- **ML-DSA in TLS landed (`275e7e16`, `41fd0dfe`; merge `a353d7a4`).** Live connections offer the frozen signature list, ML-DSA-44/65/87 first, and the `tls-handshake` box now compares the live offer (122 seen, 54 holdout). ML-DSA certificate and `CertificateVerify` signatures verify through the existing `ml-dsa` 0.1.2, which now sits on the server-authentication path; `make tls-handshake-ml-dsa-anchor` matches Hydrogen on 96 `CertificateVerify` cases (it needs the system OpenSSL `python3` first on `PATH`; the buildlib CPython's `rtls` cannot load ML-DSA PKCS#8 keys). A scheme the leaf key cannot sign with sends `illegal_parameter` and a bad signature under a usable scheme sends `decrypt_error`, matching Hydrogen; TLS 1.2 also rejects a leaf its suite or offered groups exclude (merge `37707993`). The `cert-verify` corpus has no ML-DSA chain records (adding them means publishing goldens).
- **Then:** (3.5 switch handling, 4.3 SIGTERM shutdown, network service restart); renderer bindings (`websocket`, `fetch`, `adblock`, `services`) wait on the engine archive.
- **Parked branches.** Each needs the owner to lift the video and AVIF pause before it is retried:
  - `origin/lane/avif` (`4fc62203`): AVIF with the retained AV1 decoder.
  - `origin/lane/video-av1` (`a821775c`) and `origin/lane/video-vpx` (`8f5cff26`): Rust decoder attempts kept as reference only (decision 20).
- **History.** The superseded Status narrative is in [the history](history.md#superseded-handoff-2026-12-13-pause).

## Resume: owner reorientation (2026-11-28)

Owner steering given 2026-11-28, applied as the first work after the kache detour. SQLite is accepted for its declared scope at `7889c68` (receipt `942f051`, `boxes/sqlite/acceptance.txt`; Turso fork `manganese/chromium-sqlite`, snapshot `vendor/turso` tree `f57be745`). Do not replay its retry history or open a generic SQLite-completeness campaign; reopen it only on a regression or a concrete need of a retained consumer.

**R0 — scope amendment and roadmap reconciliation (one bounded slice). Done 2026-11-30 on `lane/r0`.** The requirements and the appliance contract are at manifest version 2 ([decision 17](#decisions)). The toolchain, `.cargo/config.toml`, `scripts/setup-dev` and `make check` are x86-64 only. The golden-box schema no longer requires an arm64 declaration and accepts the receipted specs' legacy `arm64_evidence` key without reading it. `scripts/accept` writes receipt version 2 with `target x86_64-unknown-linux-musl` and integration still pending on `make closure`. This file now has the new Status and the proof levels in Sequence, and its old narrative is in [the history](history.md). The direction as given:

1. *Linux x86-64 only.* The campaign target is `x86_64-unknown-linux-musl`, qualified on native Linux x86-64 against the existing x86-64 appliance/kernel contract. Arm64 leaves the campaign: not an environment request, acceptance prerequisite or release blocker; reintroducing it needs a new owner decision. This authorizes the narrow amendment of the frozen `docs/requirements.md` and `docs/appliance-contract.md`: bump the requirements manifest to the next version after whatever is current, record the decision, regenerate `docs/FROZEN.sha256` through the documented mechanism. Make it consistent across requirements (target, build, qualification, definition of done), the appliance contract (Manganese applicability to the x86-64 appliance), this roadmap (goal, status, sequence, environment requests, acceptance, execution boundary), `docs/oracle.md`, `docs/development.md`, `rust-toolchain.toml`, first-party target configuration and setup/build commands, the golden-box schema and policy tests (the mandatory `arm64_evidence` declaration), and `scripts/accept` plus any report that turns missing arm64 evidence into a pending obligation. Use existing mechanisms; no target-matrix framework. New receipts state x86-64 applicability; removing arm64 must not mark integration or `make closure` passed. Preserve frozen archives, source-oracle inputs, captures, old receipts and vendored portable ARM code with their provenance; do not refreeze Chromium. The x86-64 persona is unchanged: reuse unchanged golden blobs with explicit provenance and regenerate evidence only when its inputs, behavior or applicability change.
2. *Product goal unchanged.* One x86-64 Rust ELF with embedded immutable resources, musl as sole runtime library, the declared toolchain boundary and the musl-dynamic PIE contract (direct and via the musl loader); Cargo-only final builds from pinned vendored inputs; genuine headed and headless operation; retained Blink, layout, V8, inspector, GC/JIT, software graphics, media, CDP and extensions; isolated browser roles, sandboxing, site isolation and existing process/security boundaries; x86-64 persona exactness under the recorded CPU/dispatch conditions; Hydrogen-compatible profiles with bidirectional reopening; existing appliance interfaces and host-owned DNS/egress. Supervisor, compositor, host resolver, VMM and kernel stay environment; QUIC/H3 and conditional transports keep their exclusions. Implementation order and V8-last stay.
3. *Reconcile once.* Exhausting the queued boxes is not exhausting the campaign. Reconcile remaining work against the full requirements and milestone tables. Replace **Status** with a short handoff: active target, current milestone and concrete exit, last integrated accepted revision, active lanes and owned areas, next commands and dependency-ready successors, genuine external blockers, links to evidence and decisions. Move completed review queues, resolved failure chronology, publication incidents and old integration narratives into one linked history document; keep this file the single executable plan and add no other tracker. In the existing tables distinguish evidence for a bounded model, a reusable implementation, proof through a consuming assembly, and completion of the parent capability; accepted boxes stay accepted for their scope, and a partial box never removes its parent requirement. Specifically: tls-handshake is ClientHello-profile evidence, not O01–O03; http2 is initial-profile evidence, not the H2 client/session; headless-fetch is a composition witness, not the M3 exit; the Local Storage profile handoff is not every profile-backed store. Command roles: `make box` is a development lane; `make accept` promotes through the aggregate checks and receipt; `make assembly` proves its named consumer boundary; `make closure` runs after the assembled product and archive. Performance readings do not gate this campaign; correctness failures, hangs, crashes and unusable workflows still do.

**R1 — real x86-64 network-service consumer**, extending `crates/asm-headless-fetch/` toward a reusable API: request + cancellation → SOCKS5 → verified TLS for HTTPS → HTTP/1 or HTTP/2 by ALPN → real headers/body or typed failure → clean cancellation and shutdown, on controlled local fixtures and frozen workloads with `oracle/harness/https/` as reference. In order:
- *A. SOCKS egress:* async fallible connector through Smolith's connector/dialer seams; hostnames resolved remotely by the relay; no direct fallback and no local DNS, including loopback; refusal, malformed replies, partial I/O, cancellation and cleanup exercised; HTTP/1 integrated through it with its qualified wire behavior preserved.
- *B. TLS:* the Laputa Rustls, Graviola, webpki and Smolith TLS stack, consuming the cert-verify policy at the verifier boundary. Building this consumer and improving those forks is the intended work, not a new architecture decision (supersedes the O03 note under the former Next slice, now in [the history](history.md#superseded-handoff)). The browser handshake profile runs in the real Rustls path; current ClientHello evidence becomes tests of that engine. Prove verified HTTPS request and body, certificate and handshake failures, fragmentation, cancellation and shutdown; keep tracking the rest of O03.
- *C. HTTP/2:* Smolith's H2 engine with the qualified profile applied; no second H2 stack. Results come from received frames and protocol state; cover bodies, multiple streams, flow control, cancellation, RST_STREAM, GOAWAY and cleanup against controlled peers, with tests showing that changed peer behavior changes the client outcome. No candidate may copy a fixture's expected result.
- *D. Assembly:* the assembly harness drives the real API; keep the endpoint/lifecycle witness and its negative controls; implement only CDP the current components support; match declared wire, error, event and lifecycle behavior against the oracle. Exit: reusable H1/H2 over SOCKS/TLS with cancellation and cleanup; then record which M3 obligations remain.

**R2 — consume the storage work.** Use the accepted SQLite and LevelDB for real retained stores, extending `crates/asm-profile-handoff/`. Pick the next concrete consumer from the requirements (for example cookies/profile state) and implement its schema, serialization, transactions and lifecycle, proving: Hydrogen writes, Rust reads and changes, Rust flushes and reopens, Hydrogen reopens and observes, recovery preserves committed state. IndexedDB comparator and consumer encoding stay explicit work. A new exact internal-representation comparison needs a named consumer that requires it.

**Keep the campaign moving.** After R1 keep WebSocket client, cookies/cache, Fetch and security policy, storage/profile, downloads, WebCrypto, adblock, relay, diagnostics and service-boundary work visible with dependencies and acceptance. The in-process service witness may precede process-host integration; final network-process isolation still needs IPC, sandbox and platform proof. After each accepted slice pick the next dependency-ready retained requirement; park a blocked slice with its evidence and retry condition and continue; an exhausted local queue is never a reason to stop or jump to closure. One coordinator owns shared manifests, lockfiles, `goldens.lock`, `Makefile`, roadmap state and integration. Integrate accepted lanes promptly, rerun affected checks and witnesses, and push verified changes to `origin/main` (owner, 2026-12-02). Preserve unfinished worktrees. Generic fixes go to the owned project or fork, Chromium policy to thin Manganese adapters, consumed by pinned revision or vendor snapshot. Avoid broad formatting, mass dependency refreshes, toolchain upgrades, performance campaigns and requalification of unchanged components. Each milestone handoff reports usable behavior, integrated revision and evidence, limitations, next action, and external blockers with the work continuing meanwhile.

## Charter

- Decide and keep going. Record a decision only when a later slice depends on it.
- Within the owner's execution grant (Execution boundary), proceed without waiting for approval. A plan does not provide missing permission. Park an item that needs authority outside the grant.
- Park an item when it needs an ungranted irreversible or outside-the-repo action, crosses a roadmap boundary, or has no runnable verification. Publish verified repository changes under the execution boundary.
- Fix egregious problems met on the way, in their own commit: a test that fails once in 20 reruns, and a kache hit rate under 90% on an unchanged rebuild. Record anything else and leave it.
- Parity before optimization.
- Parallel lanes for the disjoint sets named in **Sequence**, serial otherwise, each in a worktree at `.work/wt/<lane>`, following the orchestrate worktree lifecycle.
- Every commit is a Conventional Commit with the workstream as its scope (`ground`, `oracle`, `lanes`, `box`, `assembly`, `contract`, `release`). The item ID belongs in the body. Code comments never cite the roadmap.
- Run the parent steering checkpoint after each accepted slice, on resume, and whenever a slice fails twice.
- A failing slice gets its cause before any retry (root-cause). An attempt is one submission of the slice's acceptance command, made after a stated remediation hypothesis; ordinary red-green iterations in L0 while hill-climbing are not attempts. After 3 failed attempts with 3 distinct hypotheses, park the slice on its branch with the cause and a retry condition, and take the next ready slice.

## Sequence

Every item belongs to the Manganese campaign. Acceptance commands are run on the integrated tree, together with `make check lint`. Items marked *box* own `crates/<id>/` and `boxes/<id>/`. They develop in the `make box BOX=<id>` lanes and are promoted by `make accept BOX=<id>`, which runs the aggregate checks (seen, holdout, fuzz at the declared budget, improvements and the anchor) and writes the receipt. Items marked *asm* own `crates/asm-<id>/`; `make assembly A=<id>` proves their named consumer boundary. `make box` and `make assembly` come from `m1-workspace`. `make closure` runs only after the assembled product and archive exist (`m8-closure`). Every other `make` target an acceptance command names is created by the item that owns it.

**Proof levels.** The *Proven* column of the M2 and M3 tables names the highest level an item has reached. It implies nothing above that level:

1. *Evidence:* `make accept` recorded a receipt for the box's declared seam and corpus. That is evidence for a bounded model of the parent behavior, limited as the cell says.
2. *Implementation:* a reusable crate API that a consumer outside the box adapter calls.
3. *Assembly:* proof through a consuming assembly (`make assembly A=<id>`) at that assembly's named boundary.
4. *Complete:* the parent TODO IDs hold in the assembled product. No item is complete yet.

An accepted box stays accepted for its scope, and a partial box never removes its parent requirement. A dash means the item has not started.

**Disjoint sets.** Box and assembly items within one milestone own disjoint directories and run in parallel. These files are shared and coordinator-owned; lanes propose changes to them and the parent merges serially: `Cargo.toml` (workspace members), `Cargo.lock`, `goldens.lock`, `oracle/capture/series`, `Makefile`, and this roadmap's **Status**. Items in P0, M0 and M1 touch shared harness code and run serially unless the table says otherwise.

J05, J06 and J08 are closed by removal (decision: supervisor and compositor are environment), so they have no item.

### P0 — ground

| ID | TODOs | Owns | Prerequisites | Acceptance |
|---|---|---|---|---|
| `p0-ground` | A15 | Baseline section of this roadmap | none | `sh scripts/setup-dev && make check lint` on the campaign host; record the timings |
| `p0-artifacts` | T13, T14 | `scripts/artifact`, `scripts/artifact-selftest` | `p0-ground` | `make artifact-selftest`: fetch from a `file://` blob base verifies digest and size, a corrupted blob fails, and a name missing from the lock fails |
| `p0-launch` | U01 | `oracle/launch/` | `p0-artifacts` | `make oracle-launch ARCH=x86_64 MODE=headless`: appliance contract 2 to 4 hold for the frozen x86_64 archive (readiness, sandbox witness, `Browser.close` exit within 8 s), and the run writes a JSON report |

### M0 — freeze the remaining evidence

M0 items may add files under `oracle/frozen/<inventory>/` and extend `oracle/frozen/SHA256SUMS`; nothing else in the frozen tree changes. They run in parallel once `p0-launch` is accepted (disjoint `oracle/frozen/<inventory>/` directories and `oracle/probes/<inventory>/` harnesses).

| ID | TODOs | Owns | Prerequisites | Acceptance |
|---|---|---|---|---|
| `m0-workloads` | A02, A08, S12 | `oracle/workloads/clients/`, `oracle/launch/contract` | `p0-launch` | `make contract ARCHIVE=hydrogen-r2-amd64` passes appliance contract 5 to 8 against the oracle itself (excluding 8.2, which is headed, and 8.3, which runs at M8) |
| `m0-cdp-trace` | S02 | `oracle/probes/cdp/`, `oracle/frozen/cdp/` | `m0-workloads` | `make cdp-trace`: the union of methods, events and parameter shapes from every frozen client workload is written to `oracle/frozen/cdp/` and identical across two runs |
| `m0-abi` | B04 | `oracle/probes/abi/`, `oracle/frozen/abi/` | `m0-workloads` | `make abi-census`: the syscall, flag, ioctl, socket-family, `/proc`, `/sys` and `madvise` census of the oracle under every workload is written to `oracle/frozen/abi/x86_64.txt` and identical across two runs |
| `m0-persona` | F16 | `oracle/probes/persona/`, `oracle/frozen/persona/` | `m0-workloads` | `make persona-inventory`: every F16 surface recorded with its comparator class (exact or tolerance with bound); two runs give identical exact surfaces |
| `m0-probes` | K01, L01, M01, R11, A12 | `oracle/probes/capability/`, `oracle/frozen/capability/` | `p0-launch` | `make capability-probes`: WebGL availability and strings per mode, codec answers (`canPlayType`, MSE, WebCodecs, MediaRecorder), XSLT, `chrome.notifications`, Privacy Sandbox interfaces and the global interface and property inventory are recorded, and the proposed-cuts table rows are marked compatible or not from them |
| `m0-census` | A01, A03, A04, A05, A06, A07, A09, A10 | `oracle/probes/census/`, `oracle/frozen/census/` | `m1-source-oracle` | `make census`: GN target, generated-source, link and staged-file graph for `chromium-wayland-release` on x86_64 (A03 to A05), with every node classified per A05 |

### M1 — oracle, golden store and lanes

| ID | TODOs | Owns | Prerequisites | Acceptance |
|---|---|---|---|---|
| `m1-kache-oracle` | T16 | `oracle/capture/kache.patch` | `p0-ground` | `make oracle-gate-a`: the frozen Gate A cache-reuse check passes with kache as `cc_wrapper` and as the rustc wrapper |
| `m1-source-oracle` | T15 | `oracle/Makefile` targets | `m1-kache-oracle` | `make source-oracle`: `oracle/build` produces an x86_64 package revision 2 archive that passes the frozen `test-fast` and `qualify-package.py`; a second run with no input change is an incremental no-op |
| `m1-oracle-equivalence` | U17 | `oracle/probes/equivalence/` | `m1-source-oracle`, `m0-persona`, `m0-probes`, `m0-cdp-trace`, `m0-abi` | `make oracle-equivalence`: the clean rebuild agrees with the frozen x86_64 archive on every M0 inventory and on the frozen `test-fast`, and a capture build with hooks disabled and enabled agrees with the clean rebuild on the enclosing behavior; each discrepancy found is recorded under the rebuild's own identity |
| `m1-workspace` | U15, A11, A13, A14, B01, T01, T02, T03, T06 | `crates/goldens/`, `boxes/selftest/`, `make box`, `make assembly` | `p0-artifacts` | `make box BOX=selftest`: a synthetic box passes with exact goldens; its negative control (a deliberately wrong crate) fails; a scoreboard regression fails; the holdout set is unreadable from the L0 lane; a `box.toml` missing any U15 declaration is rejected; and an oracle harness that disagrees with itself across two runs fails before any candidate is compared |
| `m1-fuzz-lane` | U05 | `crates/goldens/` fuzz runner | `m1-workspace`, `m1-oracle-equivalence` | `make box-fuzz BOX=selftest`: 10 000 differential cases against a prebuilt harness with no divergence, and an injected divergence is reported with a minimized input |
| `m1-zlib` | Q01 | box `zlib` | `m1-fuzz-lane` | `make box BOX=zlib` (Q01): zlib-rs output matches the oracle's zlib inflate and deflate on the corpus, the holdout set and 10 000 fuzz cases, and the anchor check agrees with `CompressionStream` output from the frozen archive |

`m1-zlib` is at *Evidence* for Q01. Its zlib-rs fork is also linked by `devtools-endpoint` (permessage-deflate) and `zip`, but neither consumer calls the `zlib` crate.

### M2 — leaf boxes (*box*, parallel)

| ID | TODOs | Registry start | Proven |
|---|---|---|---|
| `brotli` | Q02 | Laputa rust-brotli | Evidence |
| `zstd` | Q03 | ruzstd | Evidence |
| `compression-misc` | Q04 | snap, lz4_flex as the census requires | Evidence: Snappy LevelDB table blocks only; the census has no LZ4 target, so no LZ4 surface |
| `structured-data` | Q05 | serde_json, quick-xml | Evidence: the frozen-browser level covers strict JSON round-trip and simple XML serialization only |
| `regex` | Q06 | regex | Evidence: the frozen-browser level covers flags `d`+`gimsu` and UTF-16 indices only |
| `numerics` | Q07 | double-conversion port | Implementation: `structured-data` calls the crate |
| `checksums` | Q08 | crc32fast, crc32c | Evidence |
| `zip` | Q10 | Laputa rawzip | Evidence: the frozen-browser level covers DEFLATE entry payloads only; ZIP structure, path decisions and encryption are source-harness only |
| `png` | M03 | img (png 0.18.1) | Evidence: the frozen-browser level covers a narrow color-neutral corpus |
| `jpeg-decode`, `jpeg-encode` | M02 | img, exact with the oracle's libjpeg-turbo | Evidence (both boxes) |
| `webp` | M04 | img (image-webp, webpkit) | Evidence: the frozen-browser level leaves alpha pixels unchecked |
| `gif` | M05 | img | Evidence: the frozen-browser level covers single static frames only |
| `avif` | M06 | img's AVIF container reader with the retained AV1 decoder (decision 20) | Paused by owner; parked on `origin/lane/avif` (`4fc62203`) |
| `jxl` | M07 (conditional on `m0-probes`) | jxl-oxide | Evidence (`lane/jxl`, implementation `f572b74e`, receipt `c1e7d9c4`): the frozen browser decodes `image/jxl` (capability probe), and Chromium 156 ships the Rust `jxl` 0.7.4 decoder, which `mn_jxl` pins; exact on 51 seen, 36 holdout and 20,000 fuzz cases across modular, VarDCT, animation, progressive prefixes, orientation and ICC conversion through `color`; Hydrogen matched seven canvas images and eleven `ImageDecoder` frames. Open: default premultiplied-alpha conversion, `copyTo` RGBA conversion, CMYK, HDR output, consumer integration |
| `bmp-ico` | M08 | img | Evidence: bounded streaming BMP and ICO/CUR, including indexed, RLE and PNG icon frames; the frozen-browser level covers 11 canvas frames and two rejections |
| `color` | M10, M11 | skcms port | Evidence: ICC v2/v4 parsing and pixel transforms (matrix/TRC, LUTs, CMYK, PQ/HLG); the frozen-browser level covers 360 canvas pixels from 12 PNGs |
| `font-sanitize` | H05 | OTS and WOFF2 port | Evidence: in-tree OTS validation of TrueType web fonts with WOFF/WOFF2 decoding; the frozen-browser level covers 8 loads and 2 rejections |
| `shaping` | H01, H02 | Laputa HarfRust, Fontations | Evidence: single-face OpenType runs; the frozen-browser level compares advance widths within 1/64 CSS px |
| `glyph-outlines` | H03 | Skrifa outlines, hinting and metrics, exact with the oracle's FreeType or Skrifa path | Evidence: Fontations TrueType outlines, hinting and metrics, including variable fonts and collections; FreeType system fonts, CFF/CFF2, color and bitmap glyphs are out of range |
| `font-match` | H04, H08 | rust-fontconfig against the frozen configuration | Evidence: normal-width family selection and locale-aware single-character fallback over the frozen 25-face inventory |
| `font-subset` | H06 | write-fonts, skera | Evidence: TrueType SFNT and TTC subsetting with compact or preserved glyph IDs; the frozen-browser level covers 60 Canvas comparisons |
| `url` | F12 | url, idna | Implementation: `profile-cookies` and the profile-handoff witness call the crate's PSL library |
| `encoding` | F13 | encoding_rs | Evidence |
| `protobuf` | P09 | prost | Evidence |
| `cert-verify` | O04, O05 | Laputa webpki | Evidence: the anchor trusts enterprise-policy roots, revocation is through the CRLSet only, and ML-DSA chains verify and match Hydrogen live (merge `a353d7a4`); the box corpus has no ML-DSA chain records |
| `media-demux` | K02, K03 | play's Symphonia | Evidence: WAV, FLAC, MP3 and Ogg; other formats are compared on the probe result only |
| `video-h264` | K05 | retained Chromium decoder (decision 20) | Evidence: seen 72/72, holdout 72/72, 20,000 fuzz, 54/54 frozen-browser frames |
| `video-hevc` | K06 (conditional on `m0-probes`) | removal expected | — |
| `video-vpx` | K07 | retained libvpx (decision 20) | Evidence: seen 48/48, holdout 48/48, 20,000 fuzz, 36/36 frozen-browser frames |
| `video-av1` | K08 | retained dav1d (decision 20) | Evidence: seen 24/24, holdout 24/24, 20,000 fuzz, 18/18 frozen-browser frames |
| `audio-decode` | K09, K10 | play's Symphonia, `ruopus`, `rusty-aac` | Evidence: PCM, FLAC, Vorbis, AAC-LC, MP3 on Chromium's default Symphonia path, and mono/stereo Opus SILK, hybrid and CELT with packet concealment and recovery at every supported frame duration (merges of `lane/audio-decode-2` and `lane/opus-celt`, tip `6344cd40`): 61 seen, 59 holdout, 20,000 fuzz and 31 exact frozen-browser Web Audio digests. The ruopus fixes are play PRs #59 and #60; the CELT inverse transform carries libopus's BSD-3-Clause tables. Open: Opus encoding, browser integration |
| `audio-dsp` | K11 | Chromium Web Audio DSP port | Evidence: gain, mixing, PCM16 normalization, IIR, packed real FFT and streaming sinc resampling; the frozen-browser level covers 72 bit-exact observations |
| `yuv` | K12 | libyuv port | Evidence: strided 8/10/12-bit YUV to RGBA8/BGRA8, crops, rotation, chroma expansion and 8-bit point scaling; the frozen-browser level covers 84 comparisons |
| `codec-licensing` | K19, K20 | records only | Records (`lane/codec-licensing`, `ee3e1df8`): [media licensing ledger](media-licensing.md) covers every retained media implementation and fixture, notice placement in a static archive and the selected implementation per format. Open before archive release: H.264 and AAC patent licensing, per-file terms of extracted Chromium fixtures, the embedded sRGB profile's provenance, license metadata for the FFmpeg-derived `media-demux` port, and the duplicate `png` versions |
| `common-codecs` | B09 | std, existing crates | — |
| `native-support` | Q09 | removal of each native support library by consumer | Partial (merge `8bad1919`): the Blink/V8 witness drops unused Chrome link flags (libffi, libuuid, libudev, libatomic) and a guard rejects their return in direct ELF deps, archive members and the musl startup closure. Inventory in `docs/oracle.md#native-support-libraries`. GLib, GIO, libintl and PCRE2 removed (merge `fcb28dc4`): the witness builds with `use_glib=false` and `use_gio=false` through `prepare-noglib.py`, runs on Chromium's epoll pump, and needs only `libc.musl-x86_64.so.1`; a seeded GLib preload fails the guard. Static libc++, libc++abi and `libgcc_eh` stay as the native engines' retained runtime under decision 19. Open: shipping-binary link qualification and offline native artifact provenance |

### M3 — services on Smolith (*box* unless marked)

| ID | TODOs | Note | Proven |
|---|---|---|---|
| `devtools-endpoint` | S01, S09 | First Smolith slice; survives 100 `/json/protocol` requests (contract 7.3) | Assembly: the appliance CDP client attaches to a target through the browser socket. Both flattened sessions and direct page sockets serve `Page.navigate` and subscribed Network events from actual document loads. Target discovery exposes the committed URL |
| `runtime` | B02 | Smolith task runtime with named sequences | Assembly: `headless-fetch` cancels a fetch with a controlled deadline |
| `http1` | N04 | Wire-exact with the oracle (F16) | Assembly: document requests traverse SOCKS over plain HTTP and verified HTTPS with HTTP/1. The client receives the response status, duplicate header fields and body. The pinned request-wire and cancellation checks run in `headless-fetch` |
| `http2` | N05 | Wire-exact; browser wire profile in Smolith | Evidence for the initial profile only: preface, initial SETTINGS and window, one request's HEADERS priority and HPACK choices, and SETTINGS ACK. The live client is `h2-client` over the Smolith engine (R1 C, `963f6f8`): it applies the settings, dispatches on ALPN and covers bodies, multiplexing, flow control, reset, GOAWAY and cancellation; R1 D matches the source witness's minimal HEADERS fields and priority payload. The normal-cache navigation path matches the frozen browser's complete first HEADERS flags and payload, including its full header set and priority |
| `tls-handshake` | O01, O02, O03 | Browser ClientHello profile and verified TLS over the SOCKS tunnel | Assembly: all 15 suites negotiate and carry application data. The modeled initial ClientHello agrees with the frozen browser and source harness. The remaining O03 scope is listed in Status. Live connections offer the frozen signature list, ML-DSA-44/65/87 first, and the box compares that offer; `make tls-handshake-ml-dsa-anchor` matches Hydrogen on 96 CertificateVerify cases. |
| `websocket` | N07 | Client handshake and messages over ws or verified wss through SOCKS | The scripted box covers 295 seen cases, 338 holdouts, 20,000 fuzz cases and a browser anchor. The live client reuses Smolith framing and the accepted compression codec. `make websocket-live` compares both clients at the same peer. Live tests cover context takeover, certificate rejection and cancellation during fragmented reads and partial writes. The EventSource parser matches seven native events, retained IDs and retry changes. Both candidate transports deliver events before EOF over verified HTTP/1.1 and HTTP/2. The pinned browser and both candidate transports receive six held-body compressed streams before EOF, including ambiguous raw deflate and five stacked gzip layers. Renderer binding remains open. |
| `socks-egress` | N02, N03 | Contract 6 | Evidence for the declared scope: Chromium's SOCKS5 connect job and client socket (accepted at `bb58b59`), with 12 native Hydrogen observations against the scripted connector. Assembly: `headless-fetch` and the http1 candidate dial through it |
| `cookies` | N11 | Chromium `CookieMonster` and `CanonicalCookie` over a scripted store, the HTTP client jar, `document.cookie` and the `profile-cookies` persistence | Evidence for the declared scope: 1012 seen, 507 holdout, 20,000 fuzz and the frozen-browser jar anchor; the `asm-cookies` witness fills the jar from a real HTTP/1 response, sends the selected `Cookie` line, reopens through `profile-cookies` and has Hydrogen read the same cookies. Third-party `network::CookieSettings` policy and the Blink DOM binding are out of domain (N12) |
| `http-cache` | N10 | `net::HttpCache` and `HttpCache::Transaction` over an in-memory `disk_cache` backend and a scripted network | Evidence for the declared scope: 614 seen, 307 holdout and 20,000 fuzz over keying, freshness, Vary, revalidation, ranges, invalidation, eviction, backend faults and restart; the disk format and profile compatibility are P05/P08, network policy is N12, and the disk cache matches live Hydrogen on recovery, eviction and clearing; the frozen-browser anchor (net-log cache events) needs an authorized freeze |
| `net-policy` | N12, N13, N14 | `network::CookieSettings` over scripted content settings | Evidence for the cookie-access subset: pattern precedence, third-party blocking, scheme allowlists, storage access, legacy semantics, session-only and delete-on-exit, exact on 1149 seen, 570 holdout and 20,000 fuzz; CORS response and preflight decisions use the pinned Chromium logic for initiator serialization, credentials and received access-control fields. The live resource service checks CORS responses before returning their bytes. Authenticated dynamic HSTS upgrades document and resource destinations and reopens from either browser's profile. The assembly loads the verified static preload snapshot. Automatic HTTPS upgrades and fallback, the allowlist, document interception and document authentication match live Hydrogen; renderer integration, CSP, subresource authentication, and subresource, frame and response-stage interception remain open |
| `fetch` | N09, N15, N16 | `net::URLRequest` over the real `HttpCache` and `CookieMonster` with a scripted network | Evidence for the network-side request path: redirects and method/body rewrites, referrer policy, credential modes, cache modes, priority, uploads, `Set-Cookie` across hops and cancellation, exact on 524 seen, 261 holdout and 20,000 fuzz; Blink Fetch/XHR bindings, CORS/preflight, service workers, opaque responses, downloads and MIME decoding remain later N09/N15 slices, and the frozen-browser anchor is pending |
| `net-foundation` | N01, N17 | Transport through vendored Smolith; partitioned connection pools | Evidence (merge `4b3202b7`): `make check` step `network-lock` rejects hyper, h2, hyper-util, reqwest, tungstenite, tower and axum in `Cargo.lock`. HTTPS resource sessions isolate HTTP/2 connections and TLS tickets by top-frame site, credentials mode, privacy mode, origin and SOCKS relay. Same-key requests reuse one connection and streamed uploads keep dedicated connections. `network_pool_frozen.py` matches Hydrogen NetLog socket-pool groups. No Smolith change was needed. |
| `sqlite` | P01 | Opens Hydrogen profile databases unchanged (contract 5.3) | Evidence for the declared scope (re-accepted at `55c22b8` after the counterexample correction; 398 seen, 260 holdout, seed-1 fuzz 20,000; the three former fuzz divergences are named seen cases; FTS3/FTS5 excluded). Assembly: `profile-handoff` consumes it for the Cookies store (`crates/profile-cookies`, `aa437bf`), including hot-journal recovery both ways |
| `leveldb` | P02 | Same | Assembly: `profile-handoff` hands Local Storage both ways, which is not every profile-backed store |
| `storage-service` | P03, P04, P07, P10 | Persistent Local Storage and target-scoped Session Storage through the browser worker | Both candidate transports match the 48-case Hydrogen DOMStorage witness. Session values survive navigation in the same target and origin. Opt-in restore preserves supported single-window tab order, selection and history. Both stores enforce the 10 MiB per-area limit. Opener cloning, multi-window restore, partitioning, eviction and renderer integration remain open. |
| `profile-format` | P05, P08 | Hydrogen and Manganese reopen each other's profiles | Assembly for Local Storage, Cookies, the declared IndexedDB and Preferences operations, partitioned History link visits, and dynamic transport-security rules. The first-party Local Storage owner preserves UTF-16 and native profile metadata. Hydrogen confirms IndexedDB interrupted-put rollback. The History witness validates stored URLs and frame origins, rendered visited-link state and rollback recovery. |
| `downloads` | P06 | Browser-context attachment policy and the appliance download share | Assembly for top-level HTTP downloads with explicit DevTools behavior. Both transports reopen raw strong-validator checkpoints across SIGKILL, publish exact files and record completed or shutdown-canceled History. The plain browser handoff works in both directions. Both candidate transports also consume trusted HTTP/1.1 and H2 profiles from the native appliance witness and reject recovery without the anchor. Downloads UI, uploads and final candidate appliance operation remain open. |
| `web-crypto` | O06, O08, O09 | Rust crypto behind browser bindings | Reusable typed backend for raw SHA-2, HMAC, supported AES-GCM and AES-CBC, HKDF-SHA256/384 and PBKDF2 with SHA-256/384/512. The frozen secure-origin fixture matches 15 raw-key observations and 19 AES-GCM and HMAC symmetric JWK observations. Native musl runs known-answer tests. The fixture also matches 22 key-generation and random-value observations using system entropy, 32 HMAC import-length observations, 25 AES-CBC observations and 72 PBKDF2 observations. PBKDF2 covers SHA-1 and SHA-2 and derives AES and HMAC keys. Every algorithm, parameter, format and rejection Chromium registers matches live Hydrogen, post-quantum included (merges `41c2aa32`, `922f3959`), except an RSA SPKI without NULL parameters; browser binding and origin isolation, credential security and full qualification remain open. See [Oracle](oracle.md#symmetric-web-crypto). |
| `adblock` | R03, R04 | `adblock.enabled` from Preferences (contract 5.1) | Assembly uses the locked Hydrogen seed to filter top-level documents. Contract 6.4 still requires live renderer requests |
| `relay-compat` | S11 | Native endpoint with loopback binding and bounded connection and event admission | Live TCP tests cover concurrent sessions, large messages, backpressure, disconnect and reconnect. The appliance relay, client qualification and soak remain open |
| `services` | D03 | GPU and network stay out of process | The musl document launcher re-execs its own ELF as the network child. The roles share only a private control channel for requests and responses. The child uses SOCKS for HTTP and verified HTTPS, and reuses authenticated connections across HTTP/2 streams. The browser handles cache, profile policy and download publication. Native tests cover cancellation, concurrent targets, CORS gates and streamed downloads. Live frozen comparisons cover navigation with Certificate Transparency, idle close, cookie policy and completed response bodies. Renderer binding, the GPU role, sandbox and appliance checks remain open. See [Oracle](oracle.md#network-process-request-witness). |
| `diagnostics` | B10 | Local logs, trace events and histogram samples | Bounded collector with structured logs, histograms and spans. The browser and network role share one monotonic clock and correlate successful, failed and canceled requests. The launcher writes the `--trace-startup` JSON trace with Hydrogen's file lifecycle (Manganese's own startup and request events, not Chromium's), prints the DevTools banner and logs network-process death; `make box BOX=diagnostics` compares these live on 6 seen and 8 holdout scenarios. Launch switches (3.5), SIGTERM shutdown and network service restart are compared live with Hydrogen, including exit status (merge `4739f7ce`). Open: renderer and GPU instrumentation, the effects of ignored headless switches, headed mode and full B10 qualification. See [Oracle](oracle.md#browser-diagnostics). |
| `headless-fetch` (*asm*) | M3 service checkpoint | Serves CDP and fetches through a SOCKS5 relay | Assembly witness for pinned H1 and H2 wire, NetLog, direct and flattened CDP delivery, per-target cancellation and document discovery. Run the checkpoint commands below. |

#### M3 service checkpoint

The checkpoint covers the browser service APIs and their observable CDP, wire,
file and profile behavior. The browser and its execed network child must
serve a committed document, apply resource policy, cancel requests, and
release IPC on shutdown. Both transports must reopen a saved download,
preserve its original GUID and receipt, and retire the checkpoint after
publishing the completed file. Graceful shutdown records a canceled item.
A new download uses a full GET and a new GUID. Resource redirects must reach
their outcome while the old response body is held. Other streams on the H2
connection must remain usable.

Run on native Linux x86-64 musl. Run each comparison with its named oracle
input. Record the candidate revision, oracle artifact digest, exact command,
and any skipped or unavailable proof.

| Evidence | Command and inputs |
|---|---|
| Candidate service and profile integration | `make check lint`, `RUST_TEST_THREADS=1 make assembly A=headless-fetch`, and `make assembly A=profile-handoff`. The assembly runs ordinary Rust tests, including candidate-only paths when no oracle is supplied. |
| Frozen document wire, cookies, bodies, and shutdown | `make https-document-service`, `make https-document-service-idle`, `make https-document-service-cookies`, and `make https-document-service-bodies`. The harness uses the pinned `hydrogen-r2-amd64` archive and the existing HTTPS probe image with Docker. |
| Resource redirects | Run `python3 -B oracle/harness/devtools-endpoint/document_resource_redirect.py "$FROZEN_CHROME" .work/tmp` with the verified Hydrogen executable. Run the candidate held-body and H2 concurrency cases in `make assembly A=headless-fetch`. [Resource redirect evidence](oracle.md#resource-redirects) |
| Cache restart with the native browser | With `MANGANESE_FROZEN_BROWSER="$FROZEN_CHROME"`, run `cargo test --locked --offline --target x86_64-unknown-linux-musl -p asm-headless-fetch --test browser_session disk_cache_`. Also run the `disk_cache_reopens_in_both_frozen_and_candidate_browsers` filter with `-- --ignored`. The TLS restart commands take the verified extracted browser root and the built `document_service` example. [Cache inputs and commands](oracle.md#service-assembly-witness-headless-fetch) |
| Download shutdown, Resume, and native handoff | The assembly runs `downloads_reopen_after_sigkill_and_cancel_on_browser_close` and the file-publication recovery test. Run the ignored `both_transports_resume_a_frozen_hydrogen_download_in_its_profile` test with `MANGANESE_NATIVE_DOWNLOAD_CAPTURE`. Run `both_transports_resume_a_verified_https_download` twice with `MANGANESE_TLS_DOWNLOAD_CAPTURE`, using the trusted H1 and H2 captures. Use the documented appliance witness to create those captures and reopen a candidate profile in Hydrogen. [Download inputs and commands](oracle.md#document-downloads) |

A green assembly with no frozen browser supplies candidate evidence. The
native rows require their named inputs and remain pending when a capture or
runner is unavailable. The checkpoint lets M4 consume the service while the
remaining product requirements stay open.

On 2026-12-02, the frozen document comparisons passed 12 navigation cases,
the idle shutdown check, the cookie case, and six body cases. The profile
handoff passed all 25 tests. The cache restart selection passed eight tests
with the verified executable, including the separately selected ignored
cross-browser case. The download evidence covered orderly Retry in Hydrogen
and explicit Resume from plain, H1 TLS and H2 TLS captures in both candidate
transports. The frozen redirect comparison ran over HTTP/1. The candidate
redirect tests ran over HTTP/1 and H2.

Candidate `eaa6bfc` passed 244 tests in the serial `headless-fetch` assembly.
That command ignored 10 cases. The three required download capture
selections ran separately. Two earlier parallel aggregate runs had six
download or TLS failures between them. All six passed in the serial
qualification. The cause of the parallel failures remains open.

The native oracle archive was `hydrogen-r2-amd64`, SHA-256
`0103d7fded225b8c03883cb82fd15887939facafaba33d75d7831dcb2fa926e7`.

Set `FROZEN_CHROME` to the verified browser executable and `BROWSER_ROOT` to
its containing directory. For the capture-based download checks, run:

```sh
python3 -B oracle/harness/download-restart/witness.py "$BROWSER_ROOT"
python3 -B oracle/harness/download-restart/appliance_abrupt_linux.py "$BROWSER_ROOT" --capture
MANGANESE_NATIVE_DOWNLOAD_CAPTURE="$PLAIN_CAPTURE" \
  cargo test --locked --offline --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test browser_session both_transports_resume_a_frozen_hydrogen_download_in_its_profile -- --ignored --exact
for tls_capture in "$H1_CAPTURE" "$H2_CAPTURE"; do
  MANGANESE_TLS_DOWNLOAD_CAPTURE="$tls_capture" \
    cargo test --locked --offline --target x86_64-unknown-linux-musl -p asm-headless-fetch \
    --test browser_session both_transports_resume_a_verified_https_download -- --ignored --exact
done
```

`PLAIN_CAPTURE`, `H1_CAPTURE`, and `H2_CAPTURE` point to the witness's
resulting `capture` directories. Create the trusted captures with the [TLS
restart witness](oracle.md#document-downloads).

**Remaining M3 service work.** Keep remaining session restore, partitioning, quota management and
eviction with the storage service. The appliance cache lifetime witness covers
one cacheable HTTPS document across browser and container restarts in all four
Hydrogen/Manganese pairings. General cache recovery and eviction remain open. Keep upload
service APIs and remaining download transfer cases with downloads.
Keep the EventSource renderer binding, remaining network policy,
authentication and TLS cases, and the missing Web Crypto operations with
their existing service owners.

| Milestone | Dependency and proof |
|---|---|
| M4 | Use the network service as the first `process-host` consumer. Separate reusable entry points from scripted peers and certificate fixtures at that consumer. Exercise real launch, IPC, shared memory, ABI, broker and sandbox decisions. N8 runs the accepted assembly on the appliance kernel. |
| M5 and M6 | Own graphics, layout, DOM, renderer lifecycle, renderer input, and browser bindings. Bind downloads Retry and Resume, file inputs, forms, and page-driven network and storage at this stage. The unchanged client reaches its first unsupported renderer call, `Emulation.setDeviceMetricsOverride`. Implement renderer-facing responses alongside their underlying behavior. |
| M7 | Retired by decision 18. Engine integration belongs to M6. |
| M8 | Run the complete frozen client workloads against the assembled candidate, including headed and headless modes. Qualify the drop-in appliance archive, relay and soak. |

### M4 — platform, sandbox and IPC (*box* unless marked)

The network service is the first process-host consumer. The real child sets
Linux `NoNewPrivs` and installs a synchronized filter before serving its
inherited IPC channel. Native Linux tests confirm socket, exec and pathname
decisions and continued use of preopened descriptors. The network role
discards unclaimed descriptors across exec. The browser gives socket drain
and child exit one shutdown deadline and reaps a stalled worker. It owns the
trust anchor, profile, cache and download paths. It supplies the anchor over
inherited IPC via a fixed-size shared-memory descriptor. The document service
builds without assembly test support.
The ABI diagnostic compares the network child's completed traces with the
frozen census. The censused `fcntl` operation sets up the IPC socket.
Smol's reactor sends the network child's observed deadlines to `epoll_pwait`.
The IPC and SOCKS byte streams use the censused `read(2)` operation.
The epoll creation and registration calls in the HTTP, verified HTTPS and H2
trace match the census, as do IPv4 relay socket setup and inherited IPC peer
validation. The worker's executor drives epoll on its own thread. Its traced HTTP and verified HTTPS
requests matched all 100 observed ABI entries. The fifteen ordinary network-role
cases, including relay refusal, SIGSYS handler installation, node-link mapping and transferred-portal traffic, matched all 107. A separate external fault test
preserved signal delivery and recorded three entries outside the frozen census.
The worker returns Chromium's broker denial errno for ungranted access checks, symlink reads, watches, legacy stat calls, opens, directory creation, renames and removals. The exact basic `statx` mask triggers the legacy fallback. Broker IPC, positive grants and the complete process-host ABI remain open. Current requests use host-resolved SOCKS names, browser-owned cache and downloads, and an already open NetLog descriptor. The positive path needs a worker-owned resource with a documented grant. [Network process evidence](oracle.md#network-process-request-witness)

| ID | TODOs | Note |
|---|---|---|
| `mojo` | D01, D02, D07 | Mojo wire format and validation against recorded messages. Accepted (merge `cc8a45ca`): bindings envelopes, ordered capability claims, selected Viz and interface-control messages; seen 60/60, holdout 49/49, 20,000 fuzz, frozen-browser anchor matched. Open: full CompositorFrame decoding, general Mojom generation, descriptor lifecycle |
| `sandbox` | D04, D06, D08, D09 | Seccomp-BPF policy accepted by its decisions per syscall, argument class and architecture, plus broker outcomes and negative controls; byte-identical programs are an optional witness. Evidence (`lane/sandbox`, implementation `9a414522`, receipt `07292985`): Chromium's x86-64 renderer, network, GPU and utility policy decisions and selected broker grants matched on 203 seen, 134 holdout, 20,000 fuzz and 32,896 boundary comparisons; a flipped decision fails the differential runner. The frozen renderer and a diagnostic out-of-process network worker showed `NoNewPrivs: 1`, `Seccomp: 2`, permission denials and clean `Browser.close`. Implementation: the `sandbox` crate (`Role::decide`, `Role::filter`, `Grant::permits`) generates the live network worker filter. Open: full broker coverage, installing the renderer, GPU and utility filters in their roles, assembled-product security qualification |
| `linux-abi` | B04, B08 | Inside the frozen ABI census (contract 10) |
| `process-model` | B05, B06, B07, C01, C05 | B06 met for the current headless launcher; B07 partial (merge `08b88661`). Roles have typed launch settings and a single startup preferences snapshot; the launcher ignores stale product switches and remote variation overrides, as contract 3.5 requires; the frozen browser matched the effective NetLog settings, HTTP headers, HTTPS-first behavior and persisted HTTP exception (`oracle/harness/devtools-endpoint/process_config.py`). The network worker needs an absolute image path, starts with loader overrides cleared and survives unlink of the browser image; the browser embeds its DevTools schema and the Blink witness embeds ICU and V8 data. Blink's system libraries were removed under Q09 (`native-support`). C05 IPC slice met (merge `151d51ff`): `services::shared_memory` gives sealed memfd read-only and fixed-extent shared regions; node links and document body pipes check access mode, seals and extent before mapping; the browser rejects replayed response sequences before claiming parcel data; the network worker parses sealed launch payloads and trust bundles in place. Tests cover 20,000 generated ranges, a 512 KiB transfer across exec, seal violations and parcel replay. C01 met for the retained Blink/V8 witness (merge `9f00a9a0`): PartitionAlloc with BackupRefPtr stays inside the native engine; startup checks that `malloc` and Blink buffer allocations land in the BackupRefPtr pool; the link-map guard attributes all 22 allocator symbols to Chromium's shim and rejects seeded `malloc`, `free` and `operator new` providers; first-party Rust uses std/musl, with one test-only observer allocator forwarding to `System`. Disposition in `docs/oracle.md#renderer-allocation-domains`. B05 partial (merge `832fd8eb`): the browser cancels owned DevTools and navigation tasks, releases queued callers, and reaps the network child before joining its file broker; shutdown during SOCKS setup, native body streaming and cookie persistence returns descriptors, role threads and child PIDs to baseline, with seeded-leak controls; a blocked IPC write reaches the shutdown deadline; an accepted cookie write survives shutdown and reopen. B07 inventories the Blink witness's pre-main entries and exit registrations (`docs/oracle.md#process-global-initialization`). Startup bounds (merge `efb2384d`): Cookies and History open under one absolute startup deadline; a held file lease times out at the deadline, the browser joins its startup worker, descriptors, role threads and child PIDs return to baseline, and both stores reopen (process and in-process Cookies, process History). The Blink witness embeds the frozen Fontconfig rules and 25 Noto faces as sealed memfds and sets ICU to UTC; both documents render through direct and musl-loader launches in a `bwrap` root with no traced host font, Fontconfig cache or timezone access (`oracle/harness/blink-embed/isolation.py`). The Turso startup deadline is fork commit `bf7de009` on `manganese/chromium-sqlite`. Open: final product allocator bindings; V8 ArrayBuffer bindings for C05 |
| `ozone-wayland` | J01, J02, J03, J09 | The pinned Tinyland peer checks buffer presentation and release, seat input, wheel source and steps, cursor lifetime, popup placement and dismissal, toplevel focus and clipboard transfers in both directions. Tinyland at `d54fc33` completes sourced Copy and source-less local drags. The pinned peer cancels both. General positioning, other drag actions and headed browser integration remain open. [Peer command and observations](oracle.md#wayland-client-and-seat) |
| `input` | J04, J07 | The kbvm consumer interprets Tinyland's keymap, modifiers and key transitions. The peer fixture checks Cyrillic input and composes é with a test keymap and supplied rules. Held-key repeat matches the pinned headed browser on the A key. Shipping locale rules and browser integration remain open. [Keyboard fixture](oracle.md#wayland-client-and-seat) |
| `process-host` (*asm*) | U04 | Launches sandboxed browser, renderer, GPU, network and utility roles with shared memory and IPC, and shuts down cleanly; contract 4.2 witness and negative controls; `make abi-check A=process-host` shows every observed syscall, flag combination, ioctl and `madvise` advice inside the frozen census (contract 10). The same assembly on the appliance kernel is N8. First slice landed (`lane/process-host`, tip `c4ceb534`). `make assembly A=process-host` launches the browser, the sandboxed network role and the sandboxed Blink renderer from one ELF and loads a real page through SOCKS and Blink. The live tree passes the 4.2 witness, and `Browser.close` reaps it in 0.016 s. It rejects three seeded witness failures (unconfined renderer, missing filter, shared PID namespace) and four malformed-IPC cases. The renderer filter denies profile and network access. Open: `make abi-check A=process-host` reported 64 distinct entries outside the frozen census (browser 53, network 13, renderer launcher 7, renderer 15). `lane/abi-reconcile` (`df9ec650`) brought that to 49 (browser 40, network 10, renderer launcher 6, renderer 13) with no new entries. `lane/abi-2` (`94c68edc`) brought it to 24 (browser 22, network 6, renderer launcher 5, renderer 9) using censused socket operations, `clone` for renderer namespaces, broker descriptor receipt, reactor changes in the Smolith fork (`4617a573`) and no huge-page hint in the Turso fork (`15c18f50`). It did so by moving the reactor's epoll creation to `fcntl(FD_CLOEXEC)`, replacing `FIONBIO` with `fcntl(O_NONBLOCK)` in storage IPC, using plain `read(2)` and open forms, and receiving greetings through the bootstrap reader. "Process-host ABI reconciliation" in `docs/oracle.md` classifies all 64 entries with their sources, Hydrogen's equivalent and the proposed fix or decision. They include Rust std's `MAP_STACK` thread stacks and `SIGSEGV`/`SIGBUS` handlers, `FIONBIO`, `MADV_HUGEPAGE`, memfd sealing, `accept4`, `openat2`, `pidfd_open`, `timerfd_*` and the renderer's `unshare`. GPU and utility roles do not exist yet |

### M5 — graphics and compositing (*box* unless marked)

| ID | TODOs | Note |
|---|---|---|
| `raster-2d` | I01, I02 | Integer solid-color rectangles and clipping reproduce the pinned browser pixels for the overlap page and a 64-case color matrix. A source-constructed 416-byte Chromium paint stream reproduces the overlap page through the Rust decoder. On a transparent destination, Rust replay matches all 256 premultiplied RGBA pixels from a second source-constructed stream. A renderer trace exposes the overlap page’s display-item order and nested drawing commands through LayerTree snapshots. Direct capture of the serialized paint stream, other paint operations and dispatch-specific qualification remain open. [Raster fixture provenance](../oracle/harness/raster-2d/fixtures/provenance.json) |
| `glyph-masks` | H03 | Glyph coverage masks through the Skia-exact text-mask stage; needs `raster-2d` and `glyph-outlines`. Evidence: identity-transform TrueType BW and A8 masks, exact |
| `compositor` | I03, I04, I05, I14 | Evidence (`lane/compositor`, implementation `b8e56339`, receipt `8767222c`): Chromium cc/Viz software composition matched exactly on 69 seen, 48 holdout and 20,000 fuzz cases, covering layer trees, integer transforms, inherited clips and opacity, scrolling, tiled raster playback, render passes, partial damage and zero-brightness filtering; three frozen Hydrogen screenshots matched pixel for pixel and empty damage preserves readback. Open: general filters, scheduling, frame sinks, cross-surface aggregation, shared-image transfer and headed presentation; product integration |
| `webgl` | I06 to I13, I15 to I17 | GPU command buffer to pixels, exact with the oracle's software path |
| `replay` (*asm*) | M5 exit | Captured paint and compositor streams from real pages match Hydrogen's screenshots exactly |

### M6 — renderer integration and content

Blink supplies the DOM, parser, style, layout, paint and Oilpan. V8 supplies JavaScript, Wasm, garbage collection, JIT and inspector behavior. Manganese owns the renderer host and its connections to the Rust services, graphics, input and CDP. Exercise callback lifetime, exception propagation, microtasks and worker shutdown across the actual embedding boundary.

| ID | TODOs | Note |
|---|---|---|
| `navigation` | F07, F08, F09, F10, F11, F15, D05 | |
| `media-pipeline` | K04, K13 to K18 | |
| `svg` | M09 | resvg/usvg components where compatible; live SVG DOM through Blink. Evidence (`lane/svg`, implementation `9ff0bed5`, receipt `e48a15dc`): bounded static SVG images (geometry, paths, strokes, gradients, patterns, clips, masks, opacity, transforms, viewport fitting, software filters) through resvg/usvg 0.45.1 on the Laputa tiny-skia fork, in a rlimit-bounded worker that refuses external references, scripts and nested `<use>`; 51 seen, 31 holdout and 20,000 fuzz cases exact against Chromium's SVG image path; the Blink peer matched all 17 Hydrogen canvas readbacks, the Rust peer ten exactly and seven within per-channel bounds (1 for gradients, 30 for blur, 32 to 40 for antialiased geometry). Open: exact antialiasing, text pixel parity (the optional text path uses rustybuzz rather than the owned HarfRust), the duplicate `png` 0.17 through tiny-skia, consumer integration, live SVG DOM |
| `image-qualification` | M12 | Canvas export, screenshots and animated image timing; needs every M2 image box |
| `text-qualification` | H09 | Real pages, selection, accessibility and screenshots in both modes; needs `glyph-masks`, integrated Blink layout and `font-match` |
| `shell` | R01, R02, R06, R07, R08, R09, B03 | |
| `extensions` | R05 | Extension suite tests (contract 7.6) |
| `cdp-domains` | S02 to S08, S10, S12 to S14 | S02 done under decision 22 (`lane/cdp-inventory`, tip `2c6e061a`): `crates/devtools-endpoint/method-inventory.tsv` gives each of 98 methods a route or pending reason and its source (trace, contract section, requirement, or qualifying test); dispatch on root and flattened sessions refuses everything else with Hydrogen's method-not-found reply (ten error replies byte-exact, `oracle/harness/cdp-inventory/compare.py --probe errors`). E11: the renderer opens fully trusted V8 inspector sessions per CDP attachment and forwards their notifications, also while idle; all four V8 domains matched Hydrogen (`--probe inspector`). S03/S05 renderer slice (`lane/cdp-dom`, tip `35c5fbf2`): the retained Blink inspector agents serve the DOM node commands, Accessibility, `Page.getFrameTree`, isolated worlds and document-start scripts on a fully trusted session, and the browser serves reload and live back/forward history. Hydrogen matched on 19 DOM/AX, 3 script and 15 history observations (`compare.sh cdp_inventory --probe dom|scripts|history`). The pre-started confined renderer gets its frame token at first commit, so the contract 4.2 witness still sees confinement at readiness. S06 slice (`lane/cdp-input`, tip `2ce58ce4`): trusted widget input through Blink's `WebFrameWidget` path (mouse, keys, `insertText`, wheel), device metrics, emulated media, focus, locale, timezone, user-agent overrides (script and request headers), `Log`/`Inspector`/`Memory` enables and `SystemInfo.getProcessInfo`. Hydrogen matched 8 input observations (including user activation) and 9 emulation observations (`--probe input|emulation`). Open: `DOM.setFileInputFiles` (needs a browser-authorized file handoff and a renderer blob service, P06), `Page.handleJavaScriptDialog` (needs a browser-owned handoff for Blink's synchronous dialogs), touch, popup creation, permissions, full screen geometry, CDP history across a profile reopen, subscription replay across renderer replacement, extensions. Bridge changes require rebuilding the private engine archive (`BLINK_ENGINE_ARCHIVE`) |
| `static-renderer` (*asm*) | M6 | First slice done (`lane/static-renderer`, tip `58575833`): Blink's committed frame paints through Rust rasterization and software composition into `Page.captureScreenshot` PNGs with no Chromium patch. Five Hydrogen pages (JS-off block and inline layout, frozen Noto Sans, borders and backgrounds, network-loaded CSS and PNG, opacity, translation, clipping, scripted scroll) matched box models and all 1,536,000 RGBA pixels exactly at 640×480; `make assembly A=static-renderer`. Open: general transforms, more glyph paths, cross-origin and post-load subresources |
| `renderer-integration` (*asm*) | M6 exit | Retained Blink and V8 drive page requests, storage, input and graphics through their production bindings. The WPT subset, extension suite and CDP DOM and Runtime transcripts qualify the assembled renderer. |
| `intl` | H07 | Done for headless JS Intl (`lane/intl` `e8c3be5c`): the retained renderer matched frozen Hydrogen on 21,850 `Runtime.evaluate` observations (792 seen, 1,056 holdout, 20,000 seeded fuzz, two persona defaults) with ICU 78.2 and CLDR 48 and identical ICU data; `oracle/harness/intl/compare.py`. Open: Rust-side i18n consumers, headed mode, broader F16 |

The pinned Chromium production graph builds V8's main engine as source sets.
Its `//v8:v8` group has no standalone archive. The source defines
`//v8:v8_monolith` for a separate configuration with `v8_monolithic=true`,
`is_component_build=false` and `v8_use_external_startup_data=false`. Use an
isolated build output to identify its actual inputs and test independent builds.
The pinned production Chrome link names 1,433 loose Blink objects, 151 Blink
thin archives and seven Blink Rust libraries. The thin archives refer to
7,760 separate member files. The [Blink input inventory](oracle.md#blink-link-inputs)
fingerprints all 9,351 files. Identifying which external dependencies the
embedded renderer needs and reproducing the packaged artifacts remain open.

### M7 — engine rewrites out of scope

Decision 18 retires the Blink and V8 rewrite work, including bridge deletion. M8 follows renderer integration in M6.

### M8 — integration and release

| ID | TODOs | Owns | Prerequisites | Acceptance |
|---|---|---|---|---|
| `m8-browser` | T11, U06 | `crates/manganese/` | M6 renderer integration | `make assembly A=browser`: the full browser passes the M6 assembly goldens |
| `m8-archive` | T04, T05, T07, T08, T12 | `release/` | `m8-browser` | `make archive`: Cargo-only offline build (`cargo build --release --locked --offline --target x86_64-unknown-linux-musl`) produces an archive that the frozen verifier accepts, with the ELF rules of contract 1.4 and 1.8 |
| `m8-contract` | U02, U03, U07, U08, U09, U10, U11, J10 | none | `m8-archive` | `make contract ARCHIVE=<manganese archive>` gives the same results as on the oracle archive for every clause except the improvement clauses, which pass their own absolute assertions (contract, Expected differences): 100 `/json/protocol` requests survived, and the 60-minute soak with no lost CDP session and no unbounded footprint growth |
| `m8-persona` | U16 | none | `m8-archive` | `make persona ARCHIVE=<manganese archive>`: the U16 report shows no unapproved difference from the oracle |
| `m8-closure` | C02, C06, C07, C08, R10, T09, T10, U12, U13, U14 | none | `m8-archive` | `make closure`: T02 to T10, T13, T14 and the remaining U items; two clean builds give identical digests |

### M9 — conditional transport

| ID | TODOs | Acceptance |
|---|---|---|
| `m9-transport` | N06, N08, O07, L02 to L07 | Default outcome: honest unsupported behavior, proved by the capability probes. Implementation only after an owner decision approves a host datagram relay |

### Optimization and polish (after M8)

| ID | Acceptance |
|---|---|
| `opt-loop` | L0, L1 and oracle-lane timings recorded against the P0 baseline; any loop more than 2× its baseline is fixed |
| `opt-browser-log` | Browser timings (startup, workload wall time, footprint) measured against the oracle and logged in the receipts; not gating |

### Close

| ID | Acceptance |
|---|---|
| `close-dead` | No stage-era adapter, bridge or unused crate remains; `cargo machete`-style dependency audit and graph absence proof |
| `close-review` | `ultrareview` over the tree; P1 and P2 findings fixed |
| `close-report` | Final report: closure fields from the requirements for every TODO ID |

## Campaign: native engine

**Scope accepted 2026-12-25.** The owner settled the decisions below and accepted H2 on 2026-12-26. Engine code and builds on Threadripper are authorized from then on. The frozen requirements, the appliance contract and decisions 1 to 23 still describe the paused appliance campaign. They do not bind this one, and requirements version 4 will say so.

### Resume

Everything needed is on Threadripper. The owner's Mac is for reading and small edits only.

| What | Where on `josh@threadripper` |
|---|---|
| This repository | `~/repos/laputa-systems/manganese`, on `main` |
| The engine | `~/repos/laputa-systems/vanadium`, with the pinned V8 and test262 sources in `.work/src` |
| Consumers | `~/repos/extensions`, `~/repos/shadowdriver`, `~/repos/laputa-systems/laputa`, `~/repos/bctl` |
| Hydrogen, the oracle | `scripts/artifact`; see [Oracle](oracle.md) |

1. Read this section, then the engine's `docs/roadmap.md` and `docs/architecture.md`.
2. Check the host with `uptime` and `cpu-slot status`. Other projects share it. Put every build in `agent-admit --memory-max SIZE -- cpu-slot run --cpus N -- ...`; all agents share 24 processors and 32 GB.
3. Run `make check` in both repositories.
4. Continue with the first unfinished step of [Sequence](#sequence-1). Update its row and **Status** in the same change that finishes it.

Leave alone what belongs to the paused appliance campaign: the worktrees `webgl2-s1` and `webgl2-review`, the `lane/*` branches, the stash, and the private engine archive named in Status.

### Goal

A personal browser for the Laputa desktop, the [extension suite](https://github.com/joshuarli/extensions), Shadowdriver and bctl, with a native Rust engine. Chromium 156 is the oracle for the behavior that is kept. It is not the product.

### Why this looks possible

[v8-blood](https://github.com/yvescomputer/v8-blood) ports V8's parser, Ignition, inline caches, builtins, regexps and one optimizing compiler to another language. Its history spans 31 hours. It reports 50,429 of 50,675 test262 tests; nobody here has rebuilt it. What carries over:

- **Order.** An architecture contract and a per-file ledger were in the first commit. Independent tracks (numbers, parsing, regexp, code generation, core) followed, and the first script ran after 4 h 46 min. The compiler came on the second day, after conformance.
- **Staffing.** Every commit that names a session names the same one, with about five branches at a time. It is evidence for strong agents on a few tracks, not for a swarm of weak ones.
- **Speed.** It reports 10.6 times Node's time on warm npm libraries with the interpreter and 1.95 with the compiler. Measure our own browser after correctness before choosing its tiers.
- **Limits.** It has no Wasm, Intl, inspector or V8 C++ API. Retained Blink needs that API and shares V8's garbage collector, so a Rust V8 gives the product nothing without a Rust Blink.

[Hemoglobin](https://github.com/G-man3207/Hemoglobin) is a whole browser written from the web standards, read at `b42e714c` and not built here. It is evidence for the Blink half:

- **Size.** About 245,000 lines without tests: 37,000 for JavaScript, 56,000 for web APIs, 47,000 for CSS and layout. It has no Mojo, compositor process or V8 API.
- **Order.** Shared interfaces and the message protocol landed 43 minutes after the first commit. Work then ran on 43 branches: 1,841 commits in 39 hours.
- **Isolation.** The engine has no system access. Each page runs in a sealed process, and one protocol file lists everything it can ask for.
- **Limits.** It publishes no pass rate for test262 or the web platform tests, and says that some sites fail and nobody has audited its security. It is GPL: take ideas from it, never code, and keep its source out of worker briefs.

### Owner decisions

The owner set the initial scope on 2026-12-25, authorized headless work through B1 on 2026-12-26 and requested the [engine comparison](#engine-selection) on 2026-12-27. Leave Bluetooth to the end.

| ID | Decision | Consequence |
|---|---|---|
| NE1 | Adapt bctl to Manganese as a separate backend (amended 2026-12-29) | Keep direct Shadowdriver support. Run [native appliance qualification](#native-bctl-backend) on each architecture alongside Hydrogen. Preserve VM isolation, mandatory proxy egress and separate profiles. No Chromium archive, switch, ABI or profile compatibility requirement. |
| NE2 | Pages need not see Hydrogen's exact persona (F16) | Report an honest identity and correct rendering. Keep the landed TLS and HTTP/2 profiles, but do not extend them. A signed-in site may treat the browser as a new or unknown one, so the site journeys below gate the release |
| NE3 | No WebGL, PDF viewer or DevTools frontend on the desktop | Laputa's browser proof tests all three today, so it changes. PDFs download. Hydrogen's desktop build stays installable for debugging and WebGL sites |
| NE4 | WebAuthn stays | `navigator.credentials` create and get, with phones over Bluetooth and USB security keys over `hidraw`, and a browser-drawn QR code, PIN and touch prompt. See [Passkeys](#passkeys) |
| NE5 | Build time of the development loop may be worked on before full correctness | For the loop only |
| NE6 | The engine lives in its own repository, `vanadium` (provisional name) | Workers never load this one |
| NE7 | The native browser drops retained Blink and V8. This replaces decision 18 for this campaign | No V8 C++ API and no prototype of it. The Blink witness stays in Git and does not ship here. Standards govern DOM, CSS and layout, including imported implementations. Decision 20, which keeps Chromium's video decoders, is unchanged |
| NE8 | The product is one static executable (2026-12-26). See [Shipping form](#shipping-form) | Replaces requirement T05, a musl-dynamic PIE, for this campaign |
| NE9 | Compare Ladybird reuse before scaling JavaScript work (2026-12-27) | Try an integrated engine behind the existing host first. Preserve shipping requirements and the control during E1 |
| NE10 | Extend the [native Linux desktop](native-requirements.md#native-desktop) to ARM64 (2026-12-29) | Qualify the same desktop contracts on x86-64 and ARM64. Keep the Threadripper host restriction and use ARM64 guests there. Decision 17 still governs the paused drop-in campaign. No ARM64 Chromium or source-oracle build. |

### Native bctl backend

Use one Manganese build per architecture for the desktop and bctl.
Give the appliance stricter authority at startup. Keep the frozen
r2 oracle, clause 7.5 at 3.1 and the [historical drop-in
campaign](#campaign-manganese) separate. Compare the
[Linux Hydrogen inputs](../oracle/harness/engine-closure/hydrogen.md)
at the consumer boundary. No change to a GN option or Chromium
profile can qualify the new image.

1. Select the image explicitly. Launch the verified static PIE directly
   in Reactor as the browser user. Require the same VM, guest relay,
   readiness checks, CDP capability, persistent volumes, clean shutdown
   and recovery. A missing role, budget or syscall is a launch failure.
   Test cancellation, early death and restart with no surviving worker.
2. Require the guest SOCKS5 relay on loopback for every destination,
   including loopback, literals, redirects, subresources, WebSockets
   and workers. Keep name resolution and address policy on the host.
   Test allowed and denied destinations and an unavailable relay.
   No local DNS, fallback route or direct network interface.
3. Use a separate native profile. Keep the Hydrogen volume intact.
   Demonstrate a restart on each backend and a switch back without
   opening, importing or rewriting the other backend's data.
4. Run the original Shadowdriver and appliance workloads on each
   candidate in the VM. Compare per case, including browser-use,
   agent-browser, accessibility, capture, files and reconnect. Report
   identity and unsupported-method differences. A missing capability
   used by a retained workflow blocks migration even if desktop cuts
   would allow it. Resolve that gap in the consumer or the native API
   and replay the workflow. Preserve the original observation.
5. Gate amd64 and arm64 independently. Require qualified resource
   enforcement, confinement and workload parity on both before fleet
   retirement. Keep Hydrogen the production default until promotion.
   Preserve a separately installable, maintained fallback for public
   browsing and a reproducible historical oracle. Never silently
   switch browsers on error.

### What is kept, and who needs it

| Area | Minimum | Consumer |
|---|---|---|
| Modes | Wayland under Tinyland, and headless | Desktop; Shadowdriver |
| JavaScript | All of ECMAScript except shared memory between threads, Intl for en-US, interpreter first, [compiler qualification](#execution-and-the-page-sandbox) if measured sites need it | Every site |
| Workers | Dedicated, shared and service workers | Sites; MV3; Shadowdriver's acceptance test starts all three |
| Wasm | Core plus mutable globals, sign extension, non-trapping conversions, bulk memory and reference types, interpreted at first | Tansu's `defuddle` module declares exactly these |
| DOM and CSS | HTML, shadow DOM, custom elements, CSSOM, adopted style sheets, flexbox, grid, tables, multi-column, transforms, animation, contenteditable, forms, the three observers | Sites; Grab and Onefile capture |
| Graphics | Software 2D raster and compositing over `wl_shm`, SVG, Canvas2D, `OffscreenCanvas` 2D with WebP export, PNG export and screenshots | Tansu, Onefile, Grab |
| Images | PNG, JPEG, WebP, GIF, AVIF, SVG, ICO, BMP | Sites |
| Media | H.264, VP9 and AV1; AAC, Opus, MP3; MP4 and WebM; MSE; ALSA playback; basic Web Audio | YouTube, X, Instagram |
| Network | HTTP/1.1, HTTP/2, TLS, WebSocket, server-sent events, gzip, Brotli, Zstandard, cache, cookies. Direct TCP with DNS or explicit SOCKS5 outside the appliance. Mandatory SOCKS5 inside it | Desktop, Shadowdriver, bctl |
| Storage | Cookies, local and session storage, IndexedDB, Cache Storage, service workers, Web Locks, blobs | Sites; MV3; the ChatGPT Organizer uses Web Locks |
| Sign-in | WebAuthn with phone passkeys and USB security keys (NE4) | Owner; Laputa's mirror signs in with it |
| Shell | Tabs, address bar, history, find, zoom, downloads, permission and login prompts, clipboard, a plain path prompt for uploads, session restore, native ad blocking | Desktop |
| Security | Sandboxed renderers, site isolation, separate network process, same-origin policy, CORS, CSP, CORP, COOP, COEP, certificate checks, bounded resources, durable profiles | Every consumer. Not negotiable |

**Extension APIs.** Unpacked MV3 only, with a module service worker, popup, options page, isolated and main worlds, `activeTab`, optional host permissions and `externally_connectable`:

- `runtime`: `sendMessage`, `connect`, `onMessage`, `onConnect`, `onMessageExternal`, `getURL`, `getContexts`, `getPlatformInfo`, `openOptionsPage`, `lastError`
- `tabs`: `query`, `get`, `create`, `update`, `remove`, `reload`, `onUpdated`, `onRemoved`; `windows.update`
- `scripting.executeScript`; `storage.local` with `setAccessLevel`; `offscreen.createDocument`
- `downloads`: `download`, `search`; `cookies.get`; `notifications.create` drawn by the browser
- `action`: title, badge; `alarms`: `create`, `get`, `onAlarm`; `commands.onCommand`; `permissions`: `request`, `remove`, `contains`
- `webRequest.onSendHeaders`, observing only; static `declarativeNetRequest` header rules

This comes from a source search at extensions `a78826e`. The appliance contract pins the older `5205b197` and lacks `alarms`, `permissions`, `commands`, `tabs.remove`, `tabs.reload` and `downloads.search`.

**CDP.** The methods Shadowdriver's Rust sources send, `Browser.close` for a clean exit, and `Extensions.loadUnpacked`, `getExtensions` and `triggerAction`:

- `Target`: discovery, create, attach, auto-attach, close, and their events
- `Page`: `navigate`, `reload`, frame and lifecycle events, `addScriptToEvaluateOnNewDocument`, `captureScreenshot`, `getFrameTree`, `getLayoutMetrics`, `bringToFront`
- `Runtime`: `evaluate`, bindings, contexts, console and exception events, `runIfWaitingForDebugger`, `getHeapUsage`
- `Network`: request events, bodies, cookies, user agent, cache switch; `Fetch`: `enable`, `requestPaused`, `continueRequest`, `failRequest`
- `Emulation`: device metrics, locale, time zone, `setAutomationOverride`; `Input.dispatchMouseEvent`; `Browser`: `getVersion`, `setDownloadBehavior`, `close`; `Storage.getCookies`
- `SystemInfo`: `getInfo`, `getProcessInfo`; `Memory`: `getDOMCounters`, `forciblyPurgeJavaScriptMemory`

Also implement the [client additions](native-requirements.md#cdp-clients)
from the [Hydrogen trace](native-cdp.tsv). Playwright needs DOM node
resolution, object handles, window and context management, keyboard
input, emulation and lifecycle events beyond the original list.
Keep printing and certificate bypass out of the product.

### What is cut

An absent API is undefined or reports failure as the standard says. It never pretends to work. *Already* marks what the frozen requirements exclude today.

| Group | Cut |
|---|---|
| Fidelity | Bit-exact Skia, FreeType, libyuv and audio-decoder output as a release gate; the persona report; Hydrogen reopening Manganese profiles; Mojo wire format; the syscall census |
| Engine structure | Sparkplug, Maglev, TurboFan and Turboshaft as separate tiers; snapshots and code cache; Torque; pointer compression; concurrent and compacting collection; the V8 C++ API |
| Wasm | SIMD, threads, exceptions, GC, tail calls, memory64, streaming compilation, an optimizing compiler |
| Threads | `SharedArrayBuffer` and cross-thread `Atomics` |
| 3D and GPU | WebGL 1 and 2, WebGPU, ANGLE, SwiftShader, Mesa use, GPU compositing, WebXR (*already*) |
| Documents | PDF viewer, printing and `Page.printToPDF` (*already*), XSLT, MathML layout (it still parses), reader mode |
| Realtime and capture | WebRTC, camera, microphone, screen capture, `MediaRecorder`, all audio and video encoding |
| Media extras | EME and Widevine (*already*), HEVC, WebCodecs, AudioWorklet, speech, picture-in-picture, casting, Media Session, hardware decoding (*already*) |
| Images | JPEG XL, HEIF, TIFF, AVIF encoding |
| CSS extras | Paint, layout and animation worklets; paged media |
| Network | HTTP/3, QUIC, WebTransport, DNS over HTTPS, mDNS, proxy auto-configuration, Kerberos and NTLM, client certificates, Reporting and NEL (*already*) |
| Storage extras | File System Access pickers (the Organizer falls back to a download), OPFS, storage buckets, quota prompts |
| Background | Push, background sync and fetch, web app installation, protocol handlers, launch at login |
| Devices | The web APIs for USB, HID, Serial, Bluetooth, NFC, MIDI, gamepads, sensors, geolocation, battery, wake lock |
| Loading | Prerendering, speculation rules, back/forward cache |
| Extensions | MV2, Chrome Web Store, automatic updates, sync, native messaging, blocking `webRequest`, dynamic rules, side panel, context menus, the management page |
| Debugging | DevTools frontend; the `Debugger`, `Profiler`, `HeapProfiler`, `Tracing`, `Overlay`, `Audits`, `LayerTree`, `Animation` and `WebAudio` domains; WebDriver; WebMCP (*already*) |
| Accessibility | No desktop screen-reader integration. The appliance must qualify the semantic operations its clients use, including the required `Accessibility` calls |
| Accounts | Password manager, autofill, payment, sync, federated sign-in through the browser |
| Google and advertising | Safe Browsing, Translate, component updates, metrics, variations, on-device AI, Topics, Protected Audience, fenced frames, Attribution Reporting (mostly *already*) |
| Platform | X11, GTK, D-Bus, portals, Crashpad (*already*); input methods, until Tinyland offers `text-input-v3` |
| Interface | Themes, settings pages, bookmarks manager, spellcheck, interface languages other than English |

Consequences outside this repository:

- Laputa's browser proof drops WebGL, the PDF viewer, DevTools and the GPU process checks.
- Shadowdriver's `ensure_ublock_origin` loads an MV2 extension. It uses native ad blocking with this browser instead. Its acceptance test drops `Page.printToPDF`.
- Manganese gains four things the appliance never needed: direct TCP with DNS, ALSA output, CJK and emoji fonts, and Bluetooth for passkeys.
- Laputa's kernel needs `CONFIG_HIDRAW` for USB keys, and the Bluetooth firmware of the desktop's adapter for phones. Its roadmap defers Bluetooth until there is a concrete workload. This is one.
- Landed WebGL and exact-pixel code stays in Git, outside the build.

### Requirement map

| Section | Keep | Narrow | Cut |
|---|---|---|---|
| C, D | C05 to C08, D03 to D09 | C03, C04 | C01, C02, D01, D02 |
| E | E01, E03, E06, E07, E12 | E02, E05 (at most one compiler, if sites need it), E08, E13, E14 | E04, E09, E10, E11 |
| F | F01 to F05, F07, F08, F12, F13, F15 | F06, F09 to F11 | F14, F16 |
| G, H | G01 to G05, G07, G09, H01, H02, H04, H05, H09 | G06, G08, H03, H07, H08 | H06 |
| I, J | I05, I14, J01, J02, J04, J07, J10 | I01, I03, I04, J03 | I02, I06 to I13, I15 to I17, J05, J06, J08, J09 |
| K, L, M | K03 to K05, K07, K08, K13, K14, K19, M02 to M05, M09, M12 | K01, K02, K09, K11, K12, K16 to K18, K20, M01, M06, M08, M10, M11 | K06, K10, K15, all of L, M07 |
| N, O | N01, N03 to N05, N07, N09 to N12, N14, N15, N17, O01, O02, O04 to O06, O09 | N02, N13, N16, O03, O08 | N06, N08, O07 |
| P, Q | P03, P06, P07, P09, P10, Q01 to Q03, Q05 to Q08 | P01, P02, P04, P05, P08, Q04, Q09, Q10 | |
| R, S | R03 to R05, R09, S01, S03, S07 to S09, S14 | R01, R06, R08 (WebAuthn), R11, S02, S04 to S06, S10 (memory and process diagnostics), S12 | R02, R07, R10, S11, S13 |

Sections A, B, T and U describe method and build. The
[native acceptance criteria](native-requirements.md#acceptance-by-consumer)
cover their replacements. The clients query process, DOM and heap
counters, so S10 retains these diagnostics. Tracing stays excluded.

### Engine structure

- **No system access.** Engine crates get bytes and give messages. A lint rejects files, network, processes, threads, clock and environment in them; only the embedder has those.
- **One typed protocol.** One module lists every message between a page and the browser process. It is part of the H2 contract and exists before parallel work starts. The browser side treats each message as hostile, and enforces origins, CORS, cookies and storage by what it knows itself.
- **Sealed page processes.** Each is locked to one origin. Frames of other origins, shared workers and service workers have their own. While there is no compiler, the sandbox refuses executable memory.
- **References.** Standards govern semantics. Use V8 for JavaScript compatibility, Hydrogen for retained consumer behavior and [completion](#completion) for acceptance. Ladybird is the first donor to investigate.
- **Browser interface.** The engine draws it as a local page in its own sandboxed process, once it can.
- **Reuse.** Manganese's landed network, TLS, font, image, media and storage crates are the starting point for everything outside the engine.

### Execution and the page sandbox

Use Vanadium's [execution contract](https://github.com/laputa-systems/vanadium/blob/main/docs/architecture.md#execution-tiers)
for JavaScript. Keep the interpreter as the reference and the cold path.
At P4 separate script execution, Wasm, collection pauses, style, layout
and paint from network and startup time. Use the same journeys for both
build compilers. Report memory retained after interaction and after tabs
close. A small static executable alone says little about process memory.

If measured applications need a compiler, evaluate one shared backend
with a quick template tier and a profile-guided optimizing tier. Compare
each with going straight from the interpreter to optimized code. Start
with Forge's existing x86-64 components. Share code generation with Wasm
where practical within the retained Wasm scope. Do not change the excluded
feature list or assume a runtime compiler because Forge builds the browser.
[Qualification](https://github.com/laputa-systems/vanadium/blob/main/docs/roadmap.md#compiler-qualification)
requires differential runs on the frozen cases, including mixed-tier
calls, exits to the interpreter and failed compilation.

**The current page process cannot create executable mappings.** Keep
`mmap` and `mprotect` restricted and page-created memory files
non-executable. The following conditions govern a future proposal at O1.
They do not permit a flag, test exception or change to the live filter.

1. Keep the browser, network role and other origins outside the compiler's
   trust boundary. A compromised page or compiler must gain no access to
   another origin, credentials, files, devices or new system calls.
   A restricted compiler takes bounded, validated input. The browser
   never executes its output. Bind each result to the requesting process,
   document, code version, CPU features and engine build. Reject stale
   results after replacement or shutdown.
2. Give a separate, narrowly authorized installer responsibility for
   validating code and metadata. Check sizes, instruction boundaries,
   branch targets, relocations, permitted runtime entries, stack maps
   and recovery records. No unchecked addresses or executable input from
   a page. A hash, a compiler success or a valid source program alone
   cannot establish that the emitted code is safe.
3. Enforce W^X across aliases and processes. Finish relocations while
   non-executable. Remove all writers and enforce immutability before
   validation of the final bytes and publication as read-only executable
   code. No live patching or transition back to writable memory. Retire
   code only after all active frames and return addresses are clear.
   Enforce byte, time and concurrency limits and discard incomplete work.
4. Prove the kernel enforces the installation boundary even for a
   compromised renderer. [Seccomp](https://www.kernel.org/doc/html/latest/userspace-api/seccomp_filter.html)
   inspects system call arguments. It cannot prove a mapping contains
   approved instructions. [File seals](https://www.man7.org/linux/man-pages/man2/F_ADD_SEALS.2const.html)
   address mutability. Neither authorizes a page to choose executable
   bytes. Require independent review, negative tests and an interpreter
   fallback before any policy change. If containment cannot be shown,
   retain the existing prohibition.

### Application and memory checks

Keep two results side by side. The frozen case IDs measure language and
web coverage. A local Shadowdriver application must separately navigate,
render, accept a real user action, make a delayed request and return a
capture whose content and pixels reflect the response. Include a failed
request, a replacement during a pending request, cleanup and reconnect.
Record each missing operation. Repeat after changes to the page loop,
renderer, network or inspector. Add representative recorded applications
as their prerequisites land. Keep the full SDK, crawler, render pool,
Grab and desktop journeys as release gates.

Sample one and ten live tabs now. Include the initial blank tab and
browser separately. Measure private and file-backed memory, post-close
retention and process count. Inspect shared resources and background
raster state. Repeat with cross-origin frames and 50 and 100 tabs once
supported. Preserve the current 16-page limit and origin isolation.

### Shipping form

**One file.** The browser ships as one static PIE per Linux architecture (x86-64 and ARM64). Browser, network, page and worker processes are the same file, started in different roles and with their own sandboxes. It loads no library and needs no helper program, D-Bus or resource directory. Outside it are only the kernel, the compositor, the devices, and the user's profile.

- **Ours is Rust.** Vanadium is linked in. Its `vsh` is a test tool and does not ship.
- **C code** is limited to the retained video decoders (decision 20): pinned, reproducibly built, statically linked and audited, each with a manifest entry.
- **Fonts and other fixed data are embedded.** Page processes cannot open files, and all processes share the mapped pages. Measure the size with CJK and emoji fonts at P3.
- **Sound** cannot use `libasound`, which loads plugins. P3 settles how to reach the device.

**Runtime.** Crabc is the target. Keep the static musl browser as
the deployment control on each architecture until its Crabc build qualifies.
Run the [paired browser build](../oracle/harness/engine-page/README.md#full-browser-on-crabc)
independently of Shadowdriver, MV3 and desktop completion. Compare the
same admitted scripts, page journeys, renderer limits and consumer suites.
Send reproducible runtime defects to Crabc. Switch when both pass the same
suites and measured performance holds. A release can still use musl.

**Compiler: Forge is the target, LLVM is the control.** Forge replaces the code generator of rustc, not its front end. Strict Forge matched stock Rust here once ([spike](#deferred-spike-qualify-forge-for-manganese)).

- Use it in the build loop from H3 on, if it is faster there.
- For the release, Forge compiles every crate for the target without falling back to LLVM, the standard library included. Build scripts and proc macros are not covered, because they do not ship.
- Keep the LLVM build passing until R1, and choose there. The interpreter's speed under both is part of that choice.
- The collector depends on what the compiler leaves in registers and on the stack. Every test of `js-heap` must pass with each compiler and runtime that may ship.

### Passkeys

The whole ceremony runs in the browser process. The page sends the options, and the browser supplies the origin. The page never sees a device.

**Phone.** This is the hybrid transport of CTAP 2.2, first called caBLE. The browser shows a `FIDO:/` QR code. The phone scans it and sends one encrypted Bluetooth advertisement, which proves that it is near. Everything else goes through a WebSocket to the phone maker's tunnel server, encrypted with Noise. The browser only listens for Bluetooth advertisements. It needs no pairing and no connection, so it needs neither BlueZ nor D-Bus, which Laputa rules out.

| Part | Choice | Reason |
|---|---|---|
| Bluetooth scan | `rustle-ble` 0.1 (MIT or Apache-2.0) | Scans over a raw HCI socket, has no dependencies and parses advertisements. It is new, so audit it. `bt-hci-linux` is the fallback. `btleplug` and `bluer` need BlueZ and D-Bus |
| Pairing protocol | Port from `webauthn-authenticator-rs` 0.6, `src/cable/` (MPL-2.0, 3,800 lines) | Works with Android and iOS by its own account, but has had no cryptographic review. Check it against Chromium's `device/fido/cable`. Its files keep their licence. Do not take the crate, which brings BlueZ and native TLS |
| Encryption | `snow` 0.10 (MIT or Apache-2.0), if it supports the protocol's variant; otherwise the ported code | |
| USB keys | Mozilla's `authenticator` 0.5 (MPL-2.0) | Firefox uses it |
| Tunnel | Manganese's own WebSocket and TLS | |

The scan needs `CAP_NET_RAW`, and bringing the adapter up needs `CAP_NET_ADMIN`. The browser's file must not carry them, since every page process starts from it. Whoever starts the browser, such as Laputa's launcher, opens the Bluetooth socket and hands it over. A role of its own then reads it for one ceremony and returns only advertisements with the two FIDO service identifiers.

These choices come from reading the sources. Nothing has been built or tried with a phone. This is the last part to be built. Until then, `navigator.credentials` is tested with a software authenticator behind the same interface.

### Completion

Qualify five suites on one frozen build.

1. **Desktop journeys:** sign in, browse, play video, download, upload and restart on ChatGPT, GitHub, YouTube, X, Hacker News, Instagram, Letterboxd and Tansu.
2. **Extensions:** the suite's installed-browser tests.
3. **Shadowdriver:** its SDK, crawler, render-pool and Grab capture tests, on the native backend.
4. **Standards.** Pass all admitted test262, mjsunit and Wasm cases. Pass the [web feature contracts](#web-feature-contracts), including Vanadium's `make qualify-web`. Publish the complete WPT canary result for that build.
5. **Security and durability:** isolation, hostile input, permissions, limits, crash and full-disk tests.

Live sites change, so journeys gate a release and never score a worker. Signing in needs the owner's accounts, so that half of the journeys waits for O1. Until then, use signed-out pages and recorded ones.

### Web feature contracts

Judge each retained operation by the standard and a client that needs it.
For example, a wheel event must reach the hit element, obey cancellation,
move the viewport when allowed and leave a full-document capture unchanged.
An event constructor or an isolated paint test cannot establish that.

- **Blocking.** Check the algorithm and its boundaries in the owning crate.
  Replay a representative document through the page shell or browser.
  Verify the effect in the consuming journey, including relevant rejection
  and cancellation paths. Keep the regressions from each accepted change.
  Run Vanadium's `make contracts` for the selected WPT documents. Every
  area must have reviewed coverage of its kept operations before it closes.
  Every Hydrogen and standard case in the pinned targets is applicable.
  The owning unit must pass every such case in its areas. A missing
  harness, failed control or unsupported operation keeps the area open.
  At R1, run [`make native-qualify-web`](../oracle/harness/wpt/README.md#what-gates-the-native-build).
  After local browser contracts it checks the locked engine revision
  and runs [`make qualify-web`](https://github.com/laputa-systems/vanadium/blob/8c4ab60b1a0358e1121b2ebd6ac44b4f1c16a004/docs/page-shell.md#grading-a-page).
  This requires a reviewed contract in each area, every responsible unit
  in the landing ledger and a fresh pass of all applicable cases.
- **Progress.** Count each area in Vanadium's ownership table once.
  Report the number with every applicable case passing and the mean
  of the individual area pass rates, alongside the raw totals. Only a
  complete run gives these measures. A blocked area keeps its weight.
  Neither the mean nor a passing example can close it.
- **Full canary.** Keep the pinned corpus, counts, controls and expected
  results. Run Vanadium's `make web` after shared algorithm or harness
  changes and at qualification. Compare case identities and investigate
  losses. Record unavailable features, failed controls, mismatches,
  crashes and timeouts separately. Cases classified as observations
  stay visible without imposing a required result. Mixed documents
  must report every name. Lost accepted behavior, crashes and false
  successes always block acceptance.
- **Investigation.** Minimize discrepancies in markup, mutation sequences,
  layout or paint. Compare DOM text, geometry, pairs and pixels directly
  when the JavaScript harness cannot run. Promote a reproducer with the
  fix. Never credit one of these probes as a WPT pass.

Report JavaScript conformance, web results and completed application
journeys separately. In this snapshot 173804 requirements use one script
harness. Range and Selection account for 78445 of them. These counts
describe assertions, not the number of independent capabilities.

### Comparison with Ladybird

Compare with [Ladybird](https://github.com/LadybirdBrowser/ladybird) and Chrome. Where the candidate uses Ladybird code, count Ladybird as a shared reference. The standard decides normative behavior. Use Hydrogen for the retained consumers and where the standard leaves room. Resolve a disagreement against the relevant algorithm and the client's actual need. Never decide by majority.

- **Web standards.** From W1, compare matching documents and subtest names with [pinned reports](../oracle/harness/wpt/README.md#comparison). Keep timeouts, incomplete reports and unmatched cases visible. A Ladybird pass missing in Hydrogen is a reason to check the standard. Use [the local replay](../oracle/harness/wpt/README.md#local-browser-contracts) with pinned Ladybird `1f8ec02e` on Threadripper. Compare identical inputs, scripts and document state. Keep raw parser tests separate from browser runs.
- **Speed.** Use the pages of its [web-benchmarks](https://github.com/LadybirdBrowser/web-benchmarks), foremost MicroWeb (about 230 small tests of one operation each) and ReflowBench. Its runner already compares with Chromium without a compiler. Start when D1 can run them. Reserve performance qualification for P4 and use the same pinned build when practical.
- **Benchmark licence.** Neither web-benchmarks nor js-benchmarks states one (checked 2026-12-26). Fetch them at a pinned commit into `.work/`, as the engine does with V8. Never commit their files.
- **Tests.** Prefer page pairs over stored screenshots. Keep applicable upstream regressions with imported code, subject to their own licence and provenance. Keep the pinned web-platform-tests corpus independent.

### Engine selection

The goal is a competitive fleet browser. Keep Chromium's client contracts
where consumers rely on them. Neither Chromium ancestry nor the amount
of code we wrote earns a candidate credit. Start with [Ladybird at the
comparison pin](../oracle/harness/wpt/ladybird.rev). Prefer adapting a
working subsystem with its tests to implementing the algorithms again.

**2026-12-27. Pursue C, the embedded engine.** It ran a complete
consumer journey with Manganese in charge of the browser. Keep the
production browser and its pin intact while proving the shipping form.
Keep experiments under `oracle/` and in Vanadium's test tools.

| Build | What to demonstrate |
|---|---|
| Control | Manganese `3db923bc` with Vanadium `5db8c4a1`. The static release is 31929432 bytes. Debug and release each passed 165 browser tests. The release passed 17 of 19 local pages and the ten-tab crawler. |
| A. Upstream | The [pinned test-web build](../oracle/harness/wpt/README.md) runs the local pages on Threadripper's musl host. Its matching js and test262-runner built. The [LibJS comparison](../oracle/harness/engine-js/README.md) leaves 14 DataView cases with different expectations from the current draft and seven text import cases. Keep all 21 in the denominator. |
| B. Reduced fork | The [packaging experiment](../oracle/harness/engine-closure/README.md) kept all 21 checks with 449872447 regular file bytes, down from 525242079. It removed eight helpers. Direct launch without the zygote closed all 60 traced tasks in two runs. Building without the JS JIT kept all 21 checks and the same test262 result. It reduced the packaged test runtime by 3154144 bytes to 446718303. The Wasm JIT and five services remain. Browser integration is untested on this build. |
| B with its own host | Run [the real Hub](../oracle/harness/engine-host/README.md) with the same pinned Shadowdriver client. An adapter over WebDriver BiDi and three donor patches passed both shared order modes and all four applications. Eight executables and 353635950 regular file bytes covered the resource probes. |
| C. Embedded engine | Keep LibWeb, LibJS, LibGC and LibWasm together behind Vanadium's page protocol. Use Manganese for process launch, origin checks, network, storage, CDP and shutdown. The embedded build passed the ten-tab journey, including a profile restart. |

The [C trial](../oracle/harness/engine-page/README.md) at Vanadium
`406df7b` passed two live exchanges with the existing syscall filter.
It used the system allocator and a hard 384 MiB no-swap charge limit
for the entire group. LibGC reserves terabytes of virtual address
space, so the normal 384 MiB address limit prevents new allocations.
This applies to any build keeping this collector under that limit.
The charge experiment leaves the production policy unchanged.

The same paragraph retained its JavaScript identity, measured 47 px
and reflected a Unicode edit. A click on its right edge missed. A
second click inside hit the element and changed the text. Both events
were trusted. The page acknowledged Stop. Rendering through the
upstream software compositor produced two correct sample frames
outside confinement. The confined Render request tried to create
a thread and timed out. With synchronous recording and local replay,
the confined page returned five sealed frames including text, alpha
blending and a cleared text box.

At Vanadium `2f8aec8`, a test build of the Manganese browser launched
the embedded engine for page processes. A loopback application loaded
through the browser network service. CDP input triggered a trusted
click. While the server held the response, the page remained readable.
The XHR load handler and a microtask updated the DOM and the next
screenshot changed. Both browsers passed the ASCII journey. With
Greek text the control updated the DOM but could not paint the result.
The embedded engine painted both versions.

At Vanadium `c2a849f`, HTTP documents enter the loading state before
parsing. Both builds reported loading, interactive and complete in order.
The trial now returns primitive script results, simple data objects,
heap counts and live DOM snapshots. The select control needed an SVG
stylesheet that requested entropy after confinement. Loading the sheet
during startup let the combined worker match all 19 local pages twice,
including Promise ordering and `document.write`. The control matched 17.
On both builds, replacing the page canceled a pending XHR by request
ID. A cookie from the late response was absent. A normal completion
stored it. The first missing crawler reply was `Viewport`.

At Vanadium `b8f0bc2`, LibWeb supplies layout metrics, element bounds,
scroll offsets, wheel dispatch and whole-document capture. The browser
answers nested requests for cookies, localStorage, stylesheets and
scripts. CSS loading attempted to start a thread after confinement.
The test runs that work on the page thread with deferred completion.
The unchanged crawler passed twice through the browser's CDP interface.
It checked 22 requests, ten tabs, screenshots before and after an
order, a below-fold click, abort, teardown and a persistent profile
after restart. The static release and debug controls also passed.
At the first ten-tab sample the page processes including the blank
page used 115.2 MiB of anonymous RSS against 62.9 MiB for the debug
control. File-backed pages and other processes are separate.

The [release trial](../oracle/harness/engine-page/README.md#release-dependency-and-resource-checks)
needed 292965145 bytes across the static host, dynamic page worker,
49 libraries and two fonts. Withholding LibWeb stopped the worker
at load time. Restoring it gave five sealed frames and a passing
crawler with only those files and the test infrastructure available.
The host still includes the control engine.

Even at the smallest configurable size LibGC reserves a 16 GiB
primitive cage, a 32 GiB guard and a 32 GiB cell region. The parser
reserves another 16 GiB. Keep those guards. The [resource trial](../oracle/harness/engine-page/README.md#renderer-limits)
bounded address growth to 64 MiB after initialization and checked
both accepted and rejected reservations. It limited charges to 64 MiB
per renderer, 256 MiB across renderers and 384 MiB overall without
swap. One ten-tab run peaked at 137 MiB for renderers and 162 MiB
overall. A large collection needed a thread. Running reclamation
synchronously preserved the filter. Exhausting one leaf left both
siblings alive. An independent pool limit forced a kill even below
the individual limit. New tabs worked after both failures. Killing the
browser during a held XHR ended both the page and network worker.
The test launcher removed the empty group. Another crawler run logged
nine limit events without an OOM. The repeat passed at the same caps.
Production budgets, delegation, cold starts and review remain open.

The [direct HTML host](../oracle/harness/html-parser/README.md) runs
the donor tree builder against live Vanadium nodes. The isolated
[Wasm module](../oracle/harness/engine-wasm/README.md) parses 49
binaries and rejects the expected invalid one at validation. It rewrites
owned code and prepares interpreter tables. Budget for that interface
when comparing independent ports with a complete engine.

In the [web sample](../oracle/harness/engine-page/README.md#paired-web-sample)
two fresh processes agreed on every result. C returned ten complete
reports from eighteen scripted documents. All 113 required names
in those reports passed. Four other documents timed out. Four lost
their connection. C met seven of twelve CSS relations, missed four
and lost one connection. The control met one relation and reported
the remaining 29 samples unsupported. This exercises CDP. It grants
no new protected passes or completed areas.

#### Remaining work to ship

| Path | What remains | Decision |
|---|---|---|
| Control | Close 64655 unsupported JS cases and the gaps in the web sample. Integrate donor components across different heaps and DOMs. | Keep as fallback. It already meets the static Rust build and host boundaries. The [direct HTML host](../oracle/harness/html-parser/README.md) is a starting point if individual ports become cheaper. |
| A and B | The direct host can serve the shared client and handles more web content. It still needs the fleet deployment format, browser and extension interfaces, origin and resource checks and equivalent confinement. CDP can move to the fork. | Keep A as a reference. Use B to measure integrated services, starting with images and child documents. Switch hosts if it proves cheaper to meet these requirements in the fork. |
| C | Remove native dependencies, qualify one confined page role, finish the bridge to browser services and review the collector. It already preserves cross-component relationships through the real client journey. | Keep the single-file build as the deployment baseline. Recheck against B as whole services are integrated. Keep the independent control until the replacement qualifies. |

Native dependencies are the biggest uncertainty. In the system
allocator build, the union of Ninja inputs for `LibWeb`,
`compositorservice` and `cargo/build/x86_64-unknown-linux-musl/release/libcompositor_core.a`
includes 961 C++ objects. Of these, 405 are in LibWeb and 147 in
LibWebCommon. This includes build inputs that may never reach the
executable. Inspect the link map before assigning ports. A warm Rust
worker rebuild took 2.75 seconds on two CPUs. Rebuilding the modified
donor bindings and collector took about eight minutes on four CPUs.
These shared-host observations do not compare clean builds. Repeat
cold and edit measurements with the same jobs and cache state at P4.

#### Bringing the engine into the browser

1. **C1, static interpreter.** Use the [same grader](../oracle/harness/engine-js/README.md)
   with a static x86-64 musl PIE. Inventory retained code and data,
   missing symbols and redistribution terms. Check every admitted ID,
   mode and phase against the shell control. Preserve the original
   21 failures as a baseline for the two compatibility changes.
2. **C1, static page.** Link the same runtime into a page role and
   embed its resources. Test without a loader, shared libraries, data
   directory or extra helper. Repeat real input, cancellation, storage,
   the ten-tab crawler, sealed frames and the two independent pressure
   tests. Treat a static link containing C++ as experimental. The
   [shipping contract](#shipping-form) permits C only in the pinned
   video decoders under decision 20. Replace the other C and all C++
   before product use.
   If that amounts to recreating the engine, reopen the decision with
   link evidence and a costed comparison to the control.
3. Keep a single heap and object model. Pin every import, carry
   notices and tests, review local changes and rehearse an upstream
   update. Review the selected collector, FFI and host interfaces
   independently before dispatching implementation units. Keep the
   [Vanadium plan](https://github.com/laputa-systems/vanadium/blob/d71cce346c8ed527b9a98be01bd05540ce745509/docs/roadmap.md#engine-selection)
   synchronized. No protected pass transfers from a shell to a page.
   Use independent browsers and standards to check shared donor code.
4. For P1, budget address growth separately from resident charges.
   Verify delegation, aggregate pressure, browser death, origin changes
   and teardown. Preserve the syscall filter and interpreter policy.
   Manganese still owns CDP, MV3, Tinyland and ALSA. Qualify those
   through their consumers. A second shipping runtime, executable
   memory in a renderer, weaker confinement, new permissions, new
   dependencies and changes to the [requirements](native-requirements.md)
   remain prohibited without a new owner decision.

The [static page link](../oracle/harness/engine-page/README.md#remaining-native-code)
shows which dependency families still constrain the build. Prioritize
an entire library, service or foreign interface by what its removal
simplifies in compilation, confinement and maintenance. Use object
counts to locate callers. Section layout alone can change the count.
Check the donor's progress before starting a port. Keep fleet adapters
separate and replay the [patches](../oracle/harness/engine-page/README.md#rehearsing-an-upstream-update)
when changing the boundary. A shared type or allocator can cross many objects.
Before and after each change run the facade tests, local journeys,
pressure checks, crawler and web sample. Preserve passing IDs and
compare decoded frames. Recheck the shell whenever the runtime changes.

| Order | Ladybird C++ objects in the link | First proof required |
|---|---:|---|
| Host services | 78 | Camera, WebRTC and RequestServer clients removed. Trace the remaining request handle, IPC, HTTP and Fetch users. Keep web Fetch semantics and browser mediation. Require cancellation, cookies and restart to survive with the donor transport gone. |
| Rendering and text | 70 | Use the existing software path without a compositor service. Check the recorded operations against the Rust painter before replacing Skia. Compare the existing shaping and raster stack on the same fonts before removing FreeType and HarfBuzz. Include Unicode and codecs. |
| Media | 19 | Separate audio and media dispatch from the pinned decoder exceptions. Test the kept streams through the browser. |
| Runtime | 91 | Preserve one set of value, heap and root rules through the replacement of AK, Core, threading, platform support, URL, JS and GC glue. Require frozen JS results, stressed collection and lifetime checks at the boundary. |
| LibWeb and LibWebCommon | 418 | Start with one live document from navigation to input, script, style, layout and pixels. Replace native ownership and callbacks around retained Rust algorithms. Retire the six separate facade objects as their last calls move. |

The last row accounts for 3,108,185 bytes of text. It dominates the
uncertainty. Time and review the first complete document conversion
before scaling ports. If the conversion has to replace the donor's
DOM, heap and layout together, revisit C against the control and
the reduced fork with that evidence. Separately inspect native
archives, including OpenSSL, ICU and the C++ runtime. Removing a
service does not establish that its transitive dependencies left
the link. Require a final inventory with license notices, no JIT
code and only the allowed native exceptions. The shipping gate,
compiler checks and independent reviews stay open.

### Sequence

Everything up to O1 runs headless on Threadripper and does not wait for the owner. Finish a step, report it in Status, and go on.

| Step | Result | Needs |
|---|---|---|
| H1 | Engine repository with pinned V8 and test262 sources, unit tables, and a harness that passes its controls | Done 2026-12-25 |
| H2 | Architecture contract for the whole engine, reviewed by a second strong agent | Accepted 2026-12-26 |
| S1 | [Version 4 draft](native-requirements.md), sign-in evidence, client trace on Hydrogen and revised requirement map | Done 2026-12-26. Owner review at O1 |
| H3 | The engine's core runs scripts and test262's helper files, within the build limits | Core gate met 2026-12-26. See Status for helper limits |
| E1 | [Choose the engine](#engine-selection) from compiled comparisons and the cost to ship | C selected 2026-12-27 |
| C1 | [Static interpreter and page](#bringing-the-engine-into-the-browser) with a measured plan to meet the shipping contract | Static link, scoped reviews and first update trial 2026-12-27. Native replacements and shipping review open |
| H4 | A pilot of four worker lanes on 12 builtin units for the independent runtime | Parked. Requires returning to the control and its independent heap review |
| H5, H6 | All admitted test262 cases and mjsunit, then Intl and Wasm | C1 and independent review of the candidate collector and host interface, or H4 if returning to the control |
| W1 | Pinned WPT comparison, feature contracts and the full canary. The page shell returns DOM, layout and pixels. Keep the area ownership table and the regression list with the engine | S1's draft. First protected pairs 2026-12-26. Script control and area coverage open |
| D1 | HTML, DOM, CSS, layout and painting. Experts build a thin page first: parse, style, lay out and paint one static document. Then units per area, as in H5 | H3, W1. First page done 2026-12-26 |
| P1 | Headless browser: page protocol, sandbox, navigation, network, storage, workers and CDP. Shadowdriver's suite passes | D1's first page. Static page process runs 2026-12-26 |
| P2 | Extensions: loading, worlds, the listed APIs. The suite's installed-browser tests pass | P1 |
| P3 | Test the [native desktop matrix](native-requirements.md#native-desktop) through Tinyland, including the browser interface, input, sound, video, downloads and profiles. Replay applicable application and extension journeys headlessly on each corresponding executable | P1 |
| A1 | [Native bctl backend](#native-bctl-backend). Prove opt-in launch, enforcement, rollback and consumer compatibility in Reactor on amd64 and arm64 | Parallel with P1–P3. Gate appliance promotion separately |
| P4 | Speed and memory on signed-out and recorded journeys, against Hydrogen and Ladybird. A recommendation on whether a compiler is needed, with the measurements | P2, P3 |
| R1 | Every completion suite passes on one frozen build in its [shipping form](#shipping-form), except what needs O1. An independent security review of the sandbox, the protocol and the shipping collector | P4 |
| B1 | [Passkeys](#passkeys): Bluetooth, the phone protocol and USB keys, tested without devices as far as possible | R1 |
| **O1** | **With the owner:** sign-in journeys, a phone and a USB key, the desktop by eye and ear, requirements version 4, and the compiler question | B1 |
| R2 | Laputa ships it: its browser proof, kernel options and packages change, and Hydrogen stays installable. The owner approves the release | O1 |

W1, the page protocol and P1 consumer checks continue during C1. Keep the accepted H2 boundaries and regression ledgers in the control.

H3 to H6 are described in the engine's roadmap, the build loop and the pilot's pass mark too. The later steps are a first division, made on 2026-12-26. Split them into units when their turn comes.

P4 provides evidence for the [execution and sandbox decision](#execution-and-the-page-sandbox). Only the owner can approve executable memory in page processes at O1.

**Stop and ask the owner** only if something needs new authority, or if H3 cannot reach the engine roadmap's build limits after one change of layout, or if the pilot fails twice.

## Campaign: Manganese

### Goal

Build the browser that [the requirements](requirements.md) define, prove it against the frozen oracle box by box as [the oracle](oracle.md) describes, and deliver an `x86_64-unknown-linux-musl` archive that satisfies [the appliance contract](appliance-contract.md) for the x86-64 appliance (decision 17). State: **active**, in M3.

### Decisions

**Owner, 2026-11-24.**

1. Requirements are frozen at manifest version 1; the oracle is the production package revision 2 archive per architecture (A01). Manifest version 2 (decision 17) keeps both archives frozen and compares against the x86_64 one.
2. The project is self-contained: Chromium is only the oracle, and nothing depends on the repositories it was frozen from.
3. Develop against the golden boxes, then integrate their consumers from the bottom up. Decisions 18 and 19 define the retained engine boundary.
4. Original order (engine ports superseded by decision 18): tooling and oracle, then leaf libraries, services, platform, graphics, Blink, and V8 last. The V8 inspector and debugger are retained.
5. Nothing reaches the appliance until the assembled browser passes the appliance contract.
6. Persona parity is required (F16).
7. GPU and network services stay out of process in both modes.
8. Hydrogen profiles open unchanged, so SQLite and LevelDB file formats stay.
9. Crash reporting is excluded.
10. A narrow MV3 extension runtime is retained (contract 7.6). WebMCP is excluded.
11. QUIC, HTTP/3, WebTransport and WebRTC transport stay deferred (M9).
12. `chrome` is a musl-dynamic PIE (contract 1.4, 1.8).
13. Drop-in scope is the production appliance images only.
14. Artifacts live in the owner's OCI registry through `stuff`.
15. The campaign runs on an isolated x86_64 Alpine Linux host; the source oracle is x86_64-only.
16. Dogfood and improve owned projects: kache, Smolith, img (in place of zune and other image crates), play's vendored Symphonia, `ruopus` and `rusty-aac` (in place of upstream Symphonia), stuff, and the Laputa forks.

**Owner, 2026-11-28.**

17. Linux x86-64 only. The campaign target is `x86_64-unknown-linux-musl`, qualified on native Linux x86-64 against the x86-64 appliance image and kernel. arm64 is outside the campaign: it is not an environment request, an acceptance prerequisite or a release blocker, and reintroducing it needs a new owner decision. The requirements and the appliance contract record this at manifest version 2. Frozen archives, source-oracle inputs and captures, existing receipts and vendored portable ARM code keep their provenance, and Chromium is not refrozen. The x86-64 persona is unchanged, so unchanged golden blobs are reused with their provenance.

**Owner, 2026-12-02.**

18. Retain Blink and V8. Their Rust reimplementations are outside the roadmap. Continue the surrounding Rust service, platform, graphics and browser work on Linux x86-64 musl. Track the retained engine build, link and packaging boundary before release. The frozen version 2 Rust-purity requirement still excludes these native engines; claiming final closure requires an explicit manifest amendment defining permitted inputs and their transitive closure. The appliance behavior, persona and client comparisons still apply.

**Owner, 2026-12-03.**

19. The final offline Cargo build links pinned static artifacts for the retained Blink and V8 engines into the x86-64 musl PIE. Each artifact requires a reproducible build from pinned sources, patches and tools, a digest, and a manifest explaining each transitive native input and the engine function that needs it. The production Chromium link map is a discovery aid. Each input still needs its own justification. The sole runtime library is musl. The renderer, appliance and persona comparisons apply to the resulting executable. Manifest version 3 records this exception. Its implementation and qualification remain open.
20. Retain Chromium's video decoders (owner, 2026-12-12). The decoders the frozen browser ships for H.264, VP8/VP9 and AV1 (FFmpeg, libvpx and dav1d as its GN configuration selects) are retained native engines under decision 19: pinned static artifacts built reproducibly from pinned sources, each with a manifest entry, linked into the x86-64 musl PIE. Manganese owns the Rust boundary at the media pipeline and qualifies decoded frames against the frozen browser. Rust video decoder ports are outside the roadmap; the parked `lane/video-av1` (rav1d) and `lane/video-vpx` attempts stay as reference. Like decision 18, this needs the Rust-purity manifest amendment before final closure.
21. Keep PartitionAlloc inside the retained engine in the single ELF (coordinator, 2026-12-13, under the owner's run-to-completion grant; follows the C01 disposition in `docs/oracle.md#renderer-allocation-domains`). Linking the Blink and V8 archives into the product binds every `malloc`, `free` and aligned allocation, Rust's included, to Chromium's allocator shim, and every role re-executes that ELF. The product link therefore renames the shim's exported allocator entry points and every engine object's references to them to engine-private symbols. Engine C and C++ code keeps PartitionAlloc with BackupRefPtr; first-party Rust and musl keep musl's allocator in every role. A link-map guard proves both bindings and rejects a seeded leak in either direction. Reversed only by an owner decision authorizing process-wide PartitionAlloc.
22. The S02 CDP inventory is the frozen client trace plus every method the appliance contract or a requirement names plus every method with an existing Hydrogen-qualified handler; everything else gets method-not-found, and the V8 inspector domains stay complete under E11 (owner, 2026-12-13). `docs/requirements.md` is frozen, so this decision rather than S02's text records the rule. The trace alone omits `Browser.close`, which contract 4.3 requires, and commands that qualified features depend on.
23. ABI census conformance mechanisms (owner, 2026-12-13). The appliance kernel implements only the census (contract 10.1), so removing uncensused operations takes priority over the protections they gave, and each protection is replaced with the closest censused mechanism. (a) Broker paths: walk components with `openat(O_NOFOLLOW)` from a pinned directory descriptor, checking device and inode, with no `/proc` lookups. The `RESOLVE_NO_XDEV` mount-crossing check is dropped, as in Chromium's broker. (b) Shared memory and fonts: use only the censused seals (grow, shrink, seal), transfer read-only descriptors and map them `PROT_READ`. Drop `F_SEAL_WRITE` and the `F_GET_SEALS` check; a compromised sender could still mutate bytes after transfer, as in Chromium. (c) Every role skips Rust std runtime initialization (`#![no_main]`), so no `SIGSEGV`/`SIGBUS` handlers or `MAP_STACK` alternate stack are installed. A stack overflow then dies with a plain `SIGSEGV`. (d) The renderer exits when its browser IPC socket hangs up instead of using `PR_SET_PDEATHSIG`.

**Prescribed** (reason; what would reverse it).

- The appliance supervisor and its compositor are environment, not Manganese roles; J05, J06 and J08 are removed. A drop-in replacement cannot fold in the consumer's own processes. Reversed only by an owner decision to change the appliance.
- Manganese archive revisions start at 100, so they never collide with Hydrogen's in names or receipts.
- `oracle/build/` is a verbatim snapshot of the tooling that built the oracle. Pruning it risks a build that no longer matches the oracle.
- The Rust toolchain is `nightly-2026-11-09`, the pin the owned Rust projects share. Executables link with mold.
- An owned-project fix ships in that project, because the point is better owned tooling for every consumer, not only Manganese (owner, 2026-11-25). A fix to a `joshuarli` or `laputa-systems` project is pushed to its default branch once the project's own checks pass, without a pull request. A fix to a third-party project goes on a `manganese/<topic>` branch of its `laputa-systems` fork, pushed, with an `Upstream draft:` issue in the fork. Manganese consumes the pushed revision through its pin: a git `rev`, or a snapshot under `vendor/<project>/` whose `UPSTREAM.md` names the repository, base, branch and pushed commit.
- `/json/protocol` survives repeated requests although the oracle crashed (contract 7.3). It is an expected difference, because a crashing endpoint is not a persona surface.
- A profile Manganese writes must reopen in Hydrogen, so rollback stays safe (contract 5.3).
- Capture hooks are batched: one oracle rebuild per milestone carries every hook that milestone needs.
- A box that stays inexact after 3 attempts is parked with its evidence. The comparator is never relaxed; only an owner decision can change a surface's class.
- Exactness attaches to the observable surface: a box compares exactly only what a page, server or the appliance can observe, and names that surface. The seccomp policy is accepted by its decisions, not its bytes.
- Golden trust follows U17: the frozen archive is authoritative; a rebuild or capture build earns trust through `m1-oracle-equivalence` and each box's anchor check, and keeps its own identity in receipts.
- Every golden, anchor and receipt applies to `x86_64-unknown-linux-musl` (decision 17). Emulated execution is never evidence, because an emulated CPU changes SIMD dispatch.
- The improvement clauses (contract 7.3, 8.3) have absolute assertions; every other contract clause is compared with the oracle.
- Browser performance is measured and logged, never gating, before the optimization phase.
- Perf gates do not constrain this campaign: `perf-gate-ready` readings never limit lane width or hold work, and lanes stay maximized to finish features (owner, 2026-11-26; feature completion outranks host headroom and timing gates; reversed only by an owner decision restoring the gates). Correctness failures, hangs, crashes and unusable workflows still gate (owner, 2026-11-28).
- Every new exact comparison of an internal representation must name the consumer that requires that exactness: a page, a server, an appliance interface, or another implementation reopening a file. Native byte output alone is not a consumer. Already-accepted evidence stays accepted; storage work now favors cross-reader and cross-writer reopen, recovery and semantic evidence over additional CPU-specific reproduction of private database layout (owner, 2026-11-26; reversed only by an owner decision restoring byte-equality scope).

**Delegated** (the executor decides inside the bound and logs only decisions a later slice depends on).

- Order of boxes inside a milestone, and lane width to maximize useful disjoint work.
- A crate's internal design, provided it stays behind its box's protocol and passes the per-crate Cargo purity check (requirements, build policy).
- Corpus composition per box, with at least 30% of items in the holdout set and every conformance suite the box names included.
- Manganese dependencies outside the approved engine closure use permissively licensed Rust. Audit Cargo features and transitive build inputs under T02. Decision 19 describes the separate engine artifact audit. Browser and dependency performance are outside the campaign's acceptance gates.
- Whether a fix belongs in an owned project or in Manganese, following the co-development table in the requirements.

### Baseline

- **Known red:** none.
- **Preflight on Apple Silicon, 2026-11-24:** moved to [the history](history.md#arm64-preflight-provenance) as provenance; its static-PIE segfault is still the evidence behind decision 12.
- **Loop timings, pristine `alpine:3.24` capsules from a fresh clone, privileged with their own dockerd.** Native on the campaign host (32-core Threadripper, Alpine 3.25, 2026-11-25):

  | Step | x86_64 |
  |---|---|
  | `sh scripts/setup-dev`, cold | 15 s |
  | `make check`, cold | 2 s |
  | `make check`, warm | 1 s |
  | `make lint` | 0 s |
  | `sh scripts/setup-dev`, rerun | 0 s |

  `git status --porcelain` is empty after the gates. Reproduce with a privileged `alpine:3.24` container that clones the repository as a uid 1000 user in the `wheel` and `docker` groups and times each step through `su -l`.
- **Campaign host, 2026-11-25.** The host is a shared workstation, not a dedicated machine, so `scripts/setup-dev` is not run on it directly: it would replace the host's own kache build (`kache 1.0.0`; the pin is `2.0.0-rc.2`) and rerun `kache init` for the host's other projects. The host instead has the additive parts (`mold`, the static unwinder alias, the pinned toolchain), and `make check lint` passes there in 2 s with the host's kache. The oracle builder image carries the pinned kache release itself.

### Acceptance

| Deliverable | Command | Passes when | Fails when |
|---|---|---|---|
| Frozen requirements intact | `make check` | Every frozen byte matches its manifest and every step prints `ok` | Any manifest mismatch, broken link, or host-capability failure |
| Oracle runnable | `make oracle-launch ARCH=x86_64 MODE=headless` | Contract 2 to 4 hold for the oracle | Readiness, sandbox or shutdown fails |
| Box development lane | `make box BOX=<id>` (`LANE=holdout`, `make box-fuzz`) | Corpus and holdout exact (or within approved tolerance) and fuzz clean; a development signal, not a promotion | Any golden mismatch, scoreboard regression or fuzz divergence |
| Box promotion | `make accept BOX=<id>` | Seen, holdout, fuzz at the declared budget, improvements and the anchor all pass, and `boxes/<id>/acceptance.txt` is written for the target with integration pending | Source-harness parity not met or an anchor failed; no receipt is written |
| Each assembly | `make assembly A=<id>` | Its named consumer boundary holds and its goldens match | Any mismatch or failed negative control |
| Drop-in archive | `make contract ARCHIVE=<archive>` | Same results as the oracle archive under the same harness | Any contract clause differs outside the expected differences |
| Persona | `make persona ARCHIVE=<archive>` | No unapproved difference | Any unapproved difference |
| Closure | `make closure`, only after the assembled product and archive (M8) | Requirements definition-of-done table holds, including reproducible engine and release digests | Any unapproved native object, extra `DT_NEEDED`, hidden build subprocess or digest drift |

### Needs environment

| ID | Proof | Command the owner runs |
|---|---|---|
| N4 | Appliance acceptance | Build the x86_64 production appliance image from the Manganese archive, then run the appliance's interop, profile-mode, audio-worklet, render-pass, egress, adblock and soak suites |
| N8 | Appliance-kernel platform check | After `process-host` is accepted: run that assembly under the x86_64 appliance kernel (role launch, sandbox, IPC and shared memory, the census's synchronization and mapping operations, clean shutdown). It is a disposable diagnostic fixture, not a shipped image |

N6 was resolved on 2026-12-01 for the corpus in `a7461c6`. The HSTS preload snapshot and license passed public readback on December 2 from OCI generation `593c7d7e24d098cbdc05e3b9`. Each new or changed pin still needs publication and public readback.

N5 was resolved on 2026-12-01. The version 3 Shadowdriver image's 796 tracked inputs matched revision `ee03cdbd33ef3d096ef41d855c8a670444baa4a5`. Both the SDK and crawler passed ten attach/detach cycles with zero live sockets before and after. Clause 7.5 runs the pinned clients with `make contract CLAUSES=7.5` on the selected archive.

N3 (arm64 parity) is withdrawn by decision 17, so it has no row.

### Execution boundary and non-goals

**Authorized.**

- Edit and commit changes in this repository. Push verified integrated changes to `origin/main` after `make check lint` and the applicable focused qualification. The coordinator handles campaign publication.
- Create worktrees under `.work/wt/` and scratch under `.work/tmp/`.
- Fetch pinned inputs by digest or revision: the oracle's source inputs from `oracle/build` locks, crates through `Cargo.lock`, the pinned clients (contract 7.5), the owned projects, and frozen artifacts.
- Run Docker builds and privileged containers on the campaign host.
- Run `scripts/artifact publish` to the `manganese/*` OCI repositories when credentials exist.
- Commit in local clones of the owned projects, following each project's `AGENTS.md`, and push those fixes: to the default branch of a `joshuarli` or `laputa-systems` project after its checks pass, or to a `manganese/<topic>` branch of a `laputa-systems` fork of a third-party project (create the fork with `gh repo fork OWNER/REPO --org laputa-systems --clone=false`), with an `Upstream draft:` issue in the fork.

**Forbidden.**

- Opening issues, pull requests, comments or reviews in repositories outside the `joshuarli` and `laputa-systems` namespaces.
- Publishing artifacts outside the `manganese/*` OCI repositories.
- Signing in to real accounts or contacting live services outside the pinned-input fetch and publication grants above.
- Changing `docs/requirements.md` or `docs/appliance-contract.md` requires an owner-requested Status edit or an owner-authorized amendment with a new manifest version and regenerated `docs/FROZEN.sha256`. Decisions 17 and 19 authorize versions 2 and 3.
- Editing `oracle/build/`, `oracle/frozen/` or `oracle/workloads/` except where an M0 item says so.
- Patching Chromium to call Manganese code.

**Non-goals.** Browser performance parity, size, startup or energy targets; a general-purpose browser; desktop, PDF or printing; Servo, Boa or interpreter-only substitutes; the appliance's diagnostic image; arm64 targets, evidence and builds, including arm64 builds of the source oracle (decision 17).

**Contract changes for the owner.**

- `chrome` is a musl-dynamic PIE.
- No `chrome_crashpad_handler`.
- GPU and network run out of process in headless mode too.
- `/json/protocol` survives repeated requests.
- Archive revisions start at 100.
- The diagnostic image needs its own change (contract, Consumer changes outside scope).
- Manganese delivers only an x86_64 archive; the aarch64 production image is outside its scope (decision 17).

### Reference

| Path | Purpose |
|---|---|
| `scripts/setup-dev` | Alpine bootstrap: packages, Docker, pinned Rust, pinned kache |
| `scripts/check` | `make check` steps |
| `scripts/artifact` | Fetch, verify and publish artifacts by digest |
| `oracle/build/` | Frozen build tooling; `chromium-build` is its driver and `scripts/install-runtime.py` the appliance's verifier |
| `oracle/frozen/` | Frozen evidence and `artifacts.lock` |
| `oracle/workloads/cdp/appliance-native.txt` | The appliance's native CDP methods and events |
| `.cargo/config.toml` | musl-dynamic PIE link flags |

## Later

- File the remaining `Upstream draft:` issues for leveldb-rs `9c32133` and Turso `f7f24ec99e` in their Laputa forks. Replay the empty compressed Zstandard block against the next source oracle before drafting for `7745aae` or reverting it with a regression.

- Move the persona and requirements forward to a newer Chromium: a new manifest version, a new oracle freeze and regenerated goldens.

### Deferred spike: qualify Forge for Manganese

Done on Threadripper on 2026-12-13, at `d04555a8`; the result follows the steps. Keep Forge off the feature-completion path. Run
only on Threadripper (Alpine x86-64), not on Cloud or another host. This is
a Rust backend comparison, not a toolchain migration, native-engine
rebuild, or release gate.

1. Pin a reviewed Forge backend using the
   [fleet setup](https://github.com/laputa-systems/forge/tree/085709f08a917db4427607ecbe5382892ba37033/setup)
   and keep `nightly-2026-11-09` and the existing
   `x86_64-unknown-linux-musl` target. Run the accepted `color` and
   `shaping` fixtures against the same code, flags, and goldens under
   stock Rust and Forge. Disable LLVM fallback for the candidate's Rust
   code and record any stock sysroot inputs separately.
2. If those pass, build the Rust side of the `blink-renderer` launcher
   with Forge. Keep the pinned Blink/V8 and codec artifacts, native
   ThinLTO and allocator/unwinder bindings, mold link, and frozen Hydrogen
   oracle unchanged. Require existing renderer lifecycle and DOM behavior
   to match the stock build, and verify direct and musl-loader startup plus
   the current ELF contract: musl-only dynamic PIE, no new runtime dependencies.
3. Record exact inputs and results; send a minimized compiler case upstream
   if the candidate diverges. Do not relax an oracle, change defaults,
   resume paused media work, or add a performance gate.

Result: strict Forge matched stock Rust everywhere it was compared.

- **Inputs.** Forge release `aaf861b4` was selected by the pinned fleet setup; its backend SHA-256 is `e8e4a2a0…`. The toolchain was `nightly-2026-11-09` (rustc `5b7b37ae`). Candidate builds used `forge build --no-llvm-fallback --unwind --no-host-macros --no-store`.
- **Stock inputs.** Host build scripts and proc macros used stock Rust. The stock target sysroot manifest SHA-256 is `09bd53fb…`, and the renderer link used the pinned stock-derived `host-std.rlib` (`bf14b0a4…`). Both renderer links shared the native ThinLTO archive `938dca3b…` and Hydrogen `0103d7fd…`.
- **Fixtures.** `color` passed 425/413/20,000 under both backends (fuzz seed 1797106089380923719). `shaping` passed 78/59/20,000 under both (seed 1797105368355095868).
- **Renderer.** The `blink-renderer` launcher built with `forge rustc` matched all 14 Hydrogen observations. The resource-lifecycle test passed when run directly and through the musl loader. `bindings.py` and the ELF contract held: a musl-only dynamic PIE whose only `DT_NEEDED` is `libc.musl-x86_64.so.1`.
- **Not a Forge issue.** Full-browser startup through an explicit loader (`ld-musl-x86_64.so.1 ./launcher`) fails with both backends. The network role re-executes `/proc/self/exe`, which then names the loader; musl prints its usage and the browser sees `Connection reset by peer`. Fixed by `lane/loader-reexec` (`71799dbb`): roles re-execute the product image through a descriptor pinned from `/proc/self/exe`, falling back to `argv[0]` only when that names the musl loader, and `tests/loader_reexec.rs` starts the launcher through the loader to CDP readiness and `Browser.close`.

No compiler case was filed because nothing diverged.
