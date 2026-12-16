# Oracle, golden boxes and iteration lanes

This document explains how Manganese proves parity with the frozen oracle and how a change moves from an edit to an accepted box. The rules it implements are in [the requirements](requirements.md) (U15, U16, T15, T16); the order of work is in [the roadmap](roadmap.md).

## Repository layout

| Path | Contents |
|---|---|
| `crates/` | Manganese crates, one per golden box or assembly, in one Cargo workspace on the pinned toolchain (`rust-toolchain.toml`). |
| `boxes/<id>/` | One box spec (U15): `box.toml` with the seam, call protocol version, corpus sources, comparator class and tolerance, and the box's oracle harness sources. |
| `oracle/build/` | The frozen build tooling that produced the oracle archives, unchanged since the freeze. `oracle/build/SNAPSHOT` records its provenance. Python, GN and Docker are allowed here and nowhere else. |
| `oracle/capture/` | Capture patches applied on top of `oracle/build/`'s patch series, behind runtime switches, for golden capture. |
| `oracle/frozen/` | Frozen evidence: the package revision 2 sidecars, manifest, member list and `test-fast` report for x86_64 (`amd64-r2/`) and, as provenance, arm64 (`arm64-r2/`); the M0 inventories; and `artifacts.lock`. |
| `oracle/workloads/` | Frozen workload inputs written for this repository, such as the native CDP inventory. |
| `goldens.lock` | Digests of every corpus item and golden output. |
| `scripts/` | POSIX shell entry points: host bootstrap, artifact fetch and publish, checks. |

The codec and media-fixture license inventory is in [Media implementation and
test asset licensing](media-licensing.md).

## The frozen oracle

The browser-level oracle is the frozen qualified x86_64 archive, not a rebuild. Chromium builds are not reproducible, so a rebuilt `chrome` is a slightly different browser. Its digests are in [the requirements](requirements.md) (A01) and `oracle/frozen/artifacts.lock`.

The source oracle is `oracle/build/` driven on x86_64 only. It compiles harness targets and capture hooks against the identical tree, inputs and options, and it can produce a full archive. That archive is qualified with the frozen `test-fast` and `qualify-package.py`, and stands in for the frozen x86_64 archive if the archive is unavailable. It runs in its own digest-pinned Alpine builder image, so the host needs only Docker, bash and `python3`. The frozen tree and its options never change, so after the first cold build Ninja rebuilds only what a harness or capture hook touches.

The campaign target is `x86_64-unknown-linux-musl` (owner, 2026-11-28; requirements manifest version 2). arm64 is outside the campaign. The frozen arm64 archive and `oracle/frozen/arm64-r2/` stay frozen as provenance, and no proof or receipt waits on arm64.

## Artifact store

Large inputs and outputs never enter git. They are content-addressed blobs in the owner's OCI registry (owner, 2026-11-24): fetched anonymously from `https://oci-blobs.17166969.xyz/sha256/<hex>` and published with `stuff publish oci --layout <dir> --repository <name> --tag <tag>`. The repositories are `manganese/oracle-inputs` (archives, Chromium and toolchain source inputs, builder packages), `manganese/corpora` and `manganese/goldens`. `scripts/artifact fetch` verifies the SHA-256 and size of every download into `$MANGANESE_STORE` (default `$HOME/.local/share/manganese/store`). That store is durable; `.work/` is disposable. Publishing needs `stuff` credentials and the registry's private endpoint. Without them, new blobs stay in the local store and are listed for the owner to publish.

On 2026-12-01 all 79,135 distinct input and output digests in `goldens.lock` at
`a7461c6` passed anonymous hash and size verification. The initial readback found 67,777
blobs available. Two immutable `manganese/goldens` tags restored the missing 11,358.
The manifest for `2026-12-01-n6-a7461c6-v2-p01` contains 100 layers and
`2026-12-01-n6-a7461c6-v2-p02` contains 11,258. Each public manifest matched its
expected digest and size listing, and every added layer passed anonymous download and
rehashing. To recover a single value, use its digest and size from the lock with
`scripts/artifact fetch`. The November numbered tags alone omit pinned values.

## Golden boxes

A golden box wraps one oracle subsystem behind a seam Chromium already has. Seams where Chromium already serializes data come first, because their formats exist and every real page exercises them:

| Seam | Box | Corpus sources |
|---|---|---|
| Pure functions: compression, image and media codecs, color transforms, font sanitizing, shaping and rasterization, URL parsing, text encodings, MIME sniffing, the HTML tokenizer and tree builder, the CSS tokenizer and parser, cookie and header parsing, certificate verification | One box each | Conformance suites (html5lib-tests, WPT data, Wycheproof), Chromium's unit-test data, and the seed corpora of Chromium's in-tree libFuzzer targets, each of which is a ready-made harness entry point |
| CDP messages | DevTools endpoint | A recording proxy between each frozen client workload (appliance contract 7.5) and the oracle |
| NetLog and wire captures | HTTP/1.1, HTTP/2, TLS, cookies, cache | `--log-net-log` and packet captures through a SOCKS5 proxy for the same workloads |
| Mojo messages | IPC wire format and validation | Messages recorded at the oracle's Mojo boundary |
| Seccomp-BPF programs | Sandbox policy per process type | The programs Chromium's policy compiler emits, evaluated as decision tables over syscall, argument class and architecture, plus broker outcomes; byte identity is an optional witness |
| `PaintOpBuffer` | 2D raster (I01) | Paint streams serialized from real pages |
| GPU command buffer | Software WebGL | Command streams from WebGL conformance and real pages |
| Layout and DOM dumps | Style, layout and DOM | Chromium web_tests expectations and dumps from real pages |
| `d8` stdin and stdout | V8 | Test262, mjsunit and captured scripts |

Capture hooks are batched: one oracle rebuild per milestone adds every hook that milestone needs. Existing dump facilities (NetLog, DOM and layout dumps, `PaintOpBuffer` serialization, command-buffer capture, tracing) and in-tree fuzzer targets come first, because they change no core file and so invalidate little of the oracle build.

A box must model the seam's real call protocol, not only its inputs and outputs. That means streaming chunks, pauses for script, re-entrancy, callbacks and threading, traced from Hydrogen running real workloads. A crate that passes coarse goldens but cannot sit behind the real protocol is not done. Subsystems too entangled for a box (DOM, bindings, V8, GC and the event loop) use behavioral oracles instead: WPT and web_tests results, and Test262 through `d8`.

Each box has a ratcheting scoreboard that fails on any regression, a holdout corpus the hill-climbing lane never sees, and a differential-fuzz lane against the live oracle harness. A holdout case that exposes a failure becomes a regression case once fixed, and the holdout is replenished so it stays unseen.

### Comparators

Comparator classes come from F16: exact for anything a page or server can hash, tolerance only where the manifest allows it. Every exact comparison names the observable surface that justifies it. For example, zlib deflate output is exact because `CompressionStream` and `toDataURL('image/png')` expose it, while a cache's internal file layout is compared only through what the browser reads back. `box.toml` also declares the environment inputs that change the answer, the values that legitimately vary and the relationships checked in their place, the orderings that matter, and the expected oracle defects and required improvements with their own absolute assertions (U15). Before a candidate is compared, the oracle harness must agree with itself across repeated runs and processes; a box whose oracle disagrees with itself has a missing environment input.

### Oracle equivalence

Goldens come from rebuilt and instrumented builds, so three builds are tied together (U17):

1. The frozen production archive is authoritative.
2. A clean rebuild from `oracle/build/` must agree with it on every surface the M0 inventories record and on the frozen `test-fast`.
3. Each capture-hook batch must leave the enclosing behavior unchanged with hooks enabled and disabled.

Each box also has an anchor check that ties its harness to the frozen archive through a public surface: for example, decoding a corpus image through the harness and through `getImageData` on the frozen browser. A rebuilt or instrumented oracle carries its own identity in every receipt.

Run `make oracle-equivalence REBUILD=/absolute/path/to/archive.tar.xz` with the archive's `.sha256`, `.acceptance.json` and `test-fast.json` beside it. The report and probe outputs are written under `.work/tmp/equivalence/`; the frozen contract report is cached by the `oracle/launch` tree revision. Persona capture validates the declared wire and debugger relationships before comparing the normalized exact fields. The ignored `test-fast` fields and substitutions are listed in `oracle/probes/equivalence/test-fast-ignored.json` and `test-fast-normalize.json`. The ABI census and CDP trace are compared item by item; a CDP field is keyed by its method or event kind, name, message section and path, and its observed JSON type set must match. Only variability the frozen evidence recorded (`abi/x86_64-unstable.txt`, `cdp/unstable.tsv`) is tolerated. An item the rebuild alone saw in only some of its runs is reported as unresolved: it stays a discrepancy until it is classified, and a rebuild never widens its own tolerance. `oracle/probes/equivalence/selftest.py`, run by `make check`, holds the negative controls. The kache-built rebuild (sha256 `d0f641fb177d63a0afadd9464ac119ca33771183b632c7e349c407246a0453fd`) passes with zero discrepancies. Six further runs of each inventory on the frozen archive classified the two items an earlier rebuild showed once: the frozen archive itself sometimes delivers `Inspector.detached` to shadowdriver-sdk (frozen variability the two-run freeze missed), while `rt_sigprocmask:0=SIG_SETMASK` never appeared in the frozen runs and stays unresolved for that superseded rebuild; the frozen runs also showed `epoll_pwait` flag combinations beyond `abi/x86_64-unstable.txt`.

For a negative control, pass `EQUIVALENCE_ARGS='--inject /absolute/path/to/injection.json'`. The JSON object names `inventory` (`capability` or `persona`), `file` (a JSON filename), and `content` (the replacement evidence object); the driver substitutes it after capture and before comparison.

### Target applicability

Every golden, anchor and receipt applies to `x86_64-unknown-linux-musl` under the CPU dispatch conditions its box records. Golden blobs whose inputs, behavior and applicability are unchanged are reused with their recorded provenance; evidence is regenerated only when one of those changes. Emulated execution is never evidence, because an emulated CPU reports different features and so dispatches different SIMD paths.

Manifest version 1 made every box declare an arm64 evidence path. Version 2 drops that declaration. Each receipt binds its `box.toml` by digest, so the specs accepted before version 2 keep their `arm64_evidence` line byte for byte, and the runner accepts that key and ignores it. New specs omit it. `scripts/accept` writes receipt version 2, which states `target x86_64-unknown-linux-musl` and records integration as pending until `make closure` runs. Version 1 receipts keep their arm64 wording as provenance; it creates no obligation.

## Iteration lanes

Most work happens in L0. Day-to-day work never builds Chromium.

| Lane | What runs | Where and how long | Needs Chromium |
|---|---|---|---|
| L0 goldens | The runner checks one crate against stored goldens and its prebuilt oracle harness, with kache as `RUSTC_WRAPPER` | The campaign host, seconds | Prebuilt harness only |
| L1 live oracle | The holdout corpus and differential fuzzing of one crate against its box's prebuilt oracle harness | The campaign host, minutes | Prebuilt harness only |
| L2 assembly | Rust-only assemblies against their own goldens | The campaign host, minutes to an hour | No |
| L3 contract | A Manganese archive against the appliance contract in containers: the frozen verifier, the launch harness, readiness, sandbox and shutdown, the frozen client workloads and the persona report, compared with the oracle archive under the same harness | The campaign host, from M8 | No |
| L4 appliance | The archive in the appliance's x86_64 production image | Owner-run (**Needs environment**) | No |

The launch harness runs an archive the way the appliance does (appliance contract 2 to 4). It uses a pristine Alpine container, user `browser` with uid 1000, the frozen switches, `/profile` and `/home/browser/Downloads`, and Docker's seccomp profile disabled so the browser can build its own sandbox. On 2026-11-24 it ran the frozen arm64 archive to readiness, with a sandboxed renderer (`NoNewPrivs 1`, `Seccomp 2`, own PID namespace), in 8.4 s. `make oracle-launch ARCH=<arch> MODE=headless` (`oracle/launch/launch.py`) runs it: the frozen verifier extracts the archive (1.7), the browser container has no interface besides loopback, and a sidecar sharing its network and PID namespaces plays the supervisor (`oracle/launch/probe.py`) for readiness, the sandbox witness and `Browser.close`. It checks clauses 1.7, 1.8 and 2 to 4 and writes a JSON report under `.work/tmp/launch/`. Later harnesses reuse it: `launch.open_session` verifies the archive once per digest (the extraction, about 1 GB, is shared read-only under `.work/tmp/browser-roots/<sha256>/`) and starts a browser container, `Session.start_browser` launches the browser with the supervisor's switches plus any extra ones, `Session.sidecar` runs a command in a container that shares the browser's namespaces, and `oracle/launch/cdp.py` is a standard-library CDP client for those sidecars. `oracle/launch/appliance.py` holds the appliance's launch environment and switches in the order the supervisor passes them. For x86_64, `make oracle-launch ARCH=x86_64 MODE=headed` builds Tinyland at the contract revision from the local `~/repos/laputa-systems/tinyland` clone with the pinned Rust toolchain, and mounts it and host XKB data separately from the browser archive. `Session.start_browser("headed")` starts the browser under its remote compositor; the host acknowledges frames and records the last frame as RGBA and the visible frame observed before shutdown in the run directory. The report includes frame dimensions and GPU log lines. The oracle's DevTools HTTP server keeps the connection open after a `Connection: close` response, so the probe reads by `Content-Length`, as the supervisor does.

`make contract ARCHIVE=hydrogen-r2-amd64` runs the profile, egress, CDP, audio and durability checks against the frozen archive; `ARCHIVE` also accepts a local archive with its two sidecars. `CLAUSES='6.4 7.2'` selects a subset. The report and proxy connection evidence are under `.work/tmp/contract/`. A `defect 7.3` result records the frozen Hydrogen `/json/protocol` crash; other archives must survive the repeated requests. The client workloads run in independent sessions and report each supported operation, inapplicable operations with reasons, and observed oracle differences. The extension report records each manifest feature and the loading controls. The extension session is headed, because headless passes `--disable-extensions` (contract 3.2), and adds `--load-extension` and `--disable-extensions-except` as contract 7.6 names. It also adds `--ignore-certificate-errors`, the one switch the appliance never passes: the suite's pages and `externally_connectable` origin need a real https fixture server. That deviation goes once those hosts are served through CDP Fetch interception, as the audio and capability fixtures are. The headed render and long soak are excluded. `make contract-selftest` runs negative controls for the assertions.

kache enters in two places. It is the `RUSTC_WRAPPER` for the workspace. It also replaces ccache as `cc_wrapper` in the oracle build, where the frozen Gate A cache-reuse check and kache's planned Chromium case are its acceptance. Chromium's GN rules call rustc through their own wrapper scripts, so caching the oracle's Rust needs a small capture-series patch that puts kache in front of rustc. Every miss, wrong hit or unsupported compiler invocation found here is a kache ticket, fixed in kache first.

The source oracle is `oracle/build/` with the capture series applied: `oracle/source-oracle tree` copies `oracle/build/` to `.work/oracle/build` and applies each patch named in `oracle/capture/series`, and `oracle/source-oracle PHASE...` runs `chromium-build` phases there for `chromium-wayland-release` on amd64, with `JOBS` defaulting to the host's CPU count. Its builder image is tagged with the digest of the frozen tree and the series, and it uses its own volumes (`manganese-oracle-work-amd64` and `manganese-oracle-cache-amd64`), so it never touches another checkout's Chromium volumes. A prepared source tree records the series digest it was prepared with, and a different series prepares it again. `oracle/capture/kache.patch` installs kache in the builder image, sets `cc_wrapper` and a new `rust_compiler_wrapper` GN argument to it (a Chromium patch, `capture-kache-rustc-wrapper.patch`, makes `rustc_wrapper.py` run rustc through it), and replaces Gate A's ccache hit check with a kache one: an unchanged C, C++ and rustc compile must each be a local hit that restores the same bytes. `make oracle-gate-a` runs the image, source and Gate A phases; with `KACHE_DISABLED=1` the hit check fails.

The kache binaries come from a commit of the owned kache repository named in `oracle/capture/kache.lock` with their digests. `oracle/source-oracle kache` builds that commit from `KACHE_REPO` (default `~/repos/kache`) in a detached worktree and stores the binaries by digest in the artifact store; `tree` stages them into the image's build context, and a build whose digests differ from the lock fails. The image tag covers the lock, but the prepared source does not, so a kache change rebuilds the image and keeps the source and its build output. The image sets `KACHE_CC_PATH_NORMALIZE=0` and `KACHE_RUSTC_PATH_NORMALIZE=0`: kache's default path mapping adds `-ffile-prefix-map`, and any macro prefix map makes clang drop `.` components from `__FILE__` (`-include ../../x.h` becomes `../../x.h` instead of `./../../x.h`), so mapped objects differ from the raw compiler's. With mapping off and kache's default `SOURCE_DATE_EPOCH` handling, sampled objects are byte-identical to the raw compiler's. Gate A's hit check compiles trivial probes, which kache cached even when it passed every real Chromium compile through on unmodeled flags. `oracle/source-oracle` touches `/work/metadata/kache-build-start` before each `build-target` phase, and `kache-report` classifies the kache events since then, gating two figures separately. Coverage counts the C/C++ compiles kache could cache (stored, already stored or hit) and fails above 1% uncached; it measures supported invocations whatever the cache held. `kache-report:warm` also fails when under 99% of the cacheable compiles hit; run it after rebuilding unchanged inputs. A compile whose entry failed to store counts as uncached, because the next build recompiles it.

Measured on the full chrome target at -j32 (2026-11-25, kache 91ae65b, host shared with worker lanes): a cold populate build took 270m49s; a rebuild into an empty out directory took 23m53s with 44,106 of 44,225 cacheable C/C++ compiles hit (99.73%) and 30 of 44,255 passed through (0.07%). Of that rebuild's step time, 64% is hit compiles (0.42 s mean per hit, almost all key computation; on a 598-compile sample kache warms in 7 s where ccache takes 36 s), 34% is generator actions no compiler cache removes, and the ThinLTO link takes 271 s from its cache. The packaged archive needs `build-target:chrome_sandbox` besides `chrome`: `oracle/source-oracle image gate-d build-target:chrome build-target:chrome_sandbox kache-report:warm stage-runtime test-fast package export`. The next rebuild-time lever is skipping the generator actions with an in-place source update instead of re-preparing /work/src.

Rust is cached too since kache c1607aa (2026-11-29, the kache roadmap's CBC-05 acceptance, -j32, out directory moved aside between passes so each pass rebuilds into an empty one):
- **First pass** (cache populated by earlier runs): 44,223 C/C++ hits, 13 misses, no passthroughs; Rust 313 hits, 25 misses.
- **Unchanged rebuild:** 11m20s. Every compile hit: 44,202 C/C++ and 338 Rust, with no misses, passthroughs, skipped compiles, errors or store failures.
- **Cross-check:** `kache stats` over the rebuild's window counts 44,614 eligible compiles and 44,614 hits. That is the 44,540 compiles `kache-report` counted from the `chrome` target's start, plus 74 `chrome_sandbox` hits just before it.

Rust caching needed several kache changes:
- Chromium's host Rust links run through a `--sysroot` wrapper linker on a musl builder, so the libc they read cannot be named by `getconf` or `ldd`. kache records the files the linker reads (`--dependency-file`) and validates them on every hit.
- Relative linker inputs and GN thin archives are keyed by content.

The 14 C/C++ compiles that had been refused as possible header probes are now cached, because kache accepts a probe only when every trigraph and `$` dialect reads it the same way. The index's write-ahead log stays at its 16 MiB limit.

Smolith enters through the first service box, the DevTools HTTP and WebSocket endpoint on h12tiny's server (S01). The frozen client workloads exercise it end to end, and the oracle's `/json/protocol` crash lives there. img and play enter through the M2 image and audio boxes: their native-backed paths are L0 references, and their pure-Rust paths hill-climb to oracle exactness in their own repositories before Manganese pins them.

The http1 box (N04) compares Chromium's HTTP/1.1 client transaction. Its source harness links the network stack from the built oracle tree instead of compiling it: `oracle/harness/http1/build.py` compiles only the harness and base's test support and lets lld load objects lazily from chrome's own link inputs, so a rebuild takes seconds. The certificate verifier the context builder references needs NSS, which the campaign host lacks; the build stubs those NSS functions with ones that abort, and they are never reached because the harness installs its own verifier and the box's records are http only. The harness drives HttpNetworkTransaction over scripted sockets behind the appliance's fixed SOCKS5 proxy. The candidate, `crates/http1`, runs a port of HttpStreamParser, HttpResponseHeaders and the transaction's header and disposal logic inside the vendored Hyper through Smolith's HTTP/1 wire hooks (`hyper::ext::Http1RequestHead` and `hyper::ext::frame_response`). It dials every connection through the socks-egress connector: `client::send` takes an async, fallible dial that receives the request's `Destination`, and the candidate's scripted socket answers the greeting and CONNECT the way the harness's socket does, so both record only the tunneled bytes. The dial's error type is the caller's (`SendError<E>`, `socks_egress::ConnectError` by default), so an HTTPS dial can fail with a TLS result too; the candidate still dials plain HTTP only. `make http1-anchor` sends navigations and a POST through the frozen browser and compares the bytes its SOCKS5 egress receives and its CDP response views with the harness; trusted HTTPS is unavailable, so https-specific behavior has no frozen-browser evidence.

The media-demux box (K02, K03) compares Chromium's FFmpegDemuxer. Its source harness, `oracle/harness/media-demux/harness.cc`, links the oracle tree's own media and FFmpeg objects the way the http1 harness does, runs `media::FFmpegDemuxer` over a complete `media::MemoryDataSource` (the path WebMediaPlayerImpl takes for data: URLs) and reads every enabled stream to end of stream. A record names the demuxer FFmpeg's probe selects; demuxers outside the box's current scope stop there, so the candidate must still reproduce every compiled probe. The candidate, `crates/media-demux`, is a port of the FFmpeg 8 paths those records reach (AVIOContext buffering, the probe, `avformat_open_input`, the wav, flac, mp3 and ogg demuxers, ID3v2 metadata, Xing/Info, VBRI and iTunSMPB tags, the generic, MPEG audio, Opus and Vorbis parsers, the Ogg page CRC and the FLAC frame parser, `avformat_find_stream_info` with the decoder setup it does, timestamp and duration estimation) and of FFmpegDemuxer's track, config and buffer logic; an input that reaches an unported FFmpeg path makes it exit 3 instead of answering. Chromium's tree carries FFmpeg 8.0 (`third_party/ffmpeg/RELEASE`). WAV, FLAC, MP3 and Ogg are in scope. Stream analysis decodes the first FLAC frame because the decoder declares `AV_CODEC_CAP_CHANNEL_CONF`, and the frame header it parses can replace the STREAMINFO channel layout and sample rate; the candidate ports that header path and exits 3 when analysis would decode again after a frame reached subframe decoding, which needs a frame header without a sample rate. FLAC CRC-8 and CRC-16 come from play's Symphonia (`vendor/symphonia`). The fuzz driver skips WAV files whose fmt tag hands the payload to an FFmpeg codec parser (MPEG audio, AAC, FLAC), because WAV-carried codec payloads are outside the record domain. `make media-demux-anchor` plays WAV and unrecognized corpus files as audio/wav, FLAC files as audio/flac, MP3 files as audio/mpeg and Ogg files as audio/ogg data: URLs in the frozen browser and compares MediaError and HTMLMediaElement duration before and after playback. FFmpegDemuxer reads up to 10 s of audio ahead of playback, so for a shorter stream whose duration changes while it is read (no sample frames, an unknown or understated duration) the update can reach the element before the page reads `loadedmetadata`; anchor cases with a changing duration must be longer than that read-ahead. Anchor cases must also decode cleanly, because a decoder failure after metadata is outside the demux surface: Hydrogen decodes FLAC with a Symphonia decoder that rejects STREAMINFO-less streams for missing extra data and fails on frames whose rate or channels differ from STREAMINFO. An MP3 anchor case must probe as mp3 rather than another demuxer, and must be long enough to outlast the read-ahead.

The cert-verify box (O04, O05) compares Chromium's certificate verification decision. Its source harness links CertVerifyProcBuiltin from chrome's link inputs the same way and builds it as the Linux network service does: the compiled-in Chrome Root Store, the builtin CRLSet, the static CT log list with Chrome's CT policy enforcer and require-CT delegate (the oracle tree enables CT by default), verify flags 0, no CertNetFetcher, and InstanceParams trust taken from the record, with `Time::Now` pinned to the record's time. It links without NSS stubs because it uses the Chrome-only system trust store, which equals Linux's store with an empty NSS user database. The corpus is generated in the builder image: `oracle/harness/cert-verify/cases.py` assembles DER in Python and takes every key and signature from the image's `openssl`; the test keys are checked in and serial numbers derive from certificate content, so regeneration reproduces recorded inputs and new cases leave existing ones unchanged. `make cert-verify-record` generates and records the corpus. The candidate, `crates/cert-verify`, is a port of BoringSSL's pki path builder and chain verifier and of CertVerifyProcBuiltin's policy and error mapping; signatures verify through Laputa webpki's `RawPublicKeyEntity` with Graviola, and with RustCrypto only for RSA moduli outside Graviola's 2048 to 8192 bits and for P-521. Its trust data, `crates/cert-verify/data/trust-data.txt`, is what `make cert-verify-trust-data` dumps from the harness: Chrome Root Store version 40 with each root's constraints and enforcement flags, the CT log list timestamp, the CRLSet SPKI block and interception lists, the EV metadata (empty in this build) and the Chrome version that root constraints compare against. It changes only with the oracle, at a new manifest version and oracle freeze: the appliance disables component updates, so the frozen browser never refreshes the root store, CRLSet or CT log list. The crate is also a library: `Verifier::verify`, the trust entries and `verify_handshake_signature` (a CertificateVerify or ServerKeyExchange signature checked with the leaf's key, the curve bound to the scheme in TLS 1.3) are the Rustls verifier boundary `crates/tls-client` calls for each connection's host. `make cert-verify-anchor` serves chains generated at run time over TLS through the appliance's SOCKS5 egress to the frozen browser, which trusts the scenario's roots through the CACertificates, CACertificatesWithConstraints, CAHintCertificates and CADistrustedCertificates enterprise policies written under `/etc/chromium/policies/managed` instead of ignore-certificate-errors, and compares each navigation's net error, CDP CT compliance and verified chain with the harness at the navigation's time.

The shared trusted HTTPS fixture (`oracle/harness/https/`) now owns the trust setup and SOCKS plumbing that this anchor used to implement for itself. `fixture.py` exposes `issue`, `spki`, `pem`, `enterprise_policy`, `trust_entries`, `harness`, `expected_view`, `observed_view` and `run`; `sidecar.py` is the single TLS-over-SOCKS5 server and CDP navigation observer mounted into the launch sidecar. A consumer supplies cases (`name`, `host`, `chain`, `key`, optional `path`), an enterprise policy and matching trust entries, and calls `run` with the MGB1 oracle path and either an explicit `pinned_time` (Unix seconds used for every harness `Record`) or `None` (each case uses the navigation's `started` time, which cert-verify needs for its boundary cases). `run` writes the policy to `/etc/chromium/policies/managed/manganese-https-fixture.json` before launch, starts the frozen browser with the appliance's fixed `--proxy-server=socks5://127.0.0.1:1080` and `--proxy-bypass-list=<-loopback>` switches, serves each chain over real TLS on the SOCKS5 CONNECT to `host:443`, and writes `observed.json` and `evidence.json` into the run directory. The consumer-facing interface is: SOCKS bind `127.0.0.1:1080` and target port `443`, recorded as `socks_bind` and each case's `socks_connect.host/port/reply`; the chain as PEM and per-certificate DER SHA-256 in `evidence.chains`; the trust policy and its install path in `evidence.trust_policy` and `evidence.policy_path`, with `ANCHOR_ENFORCED`, `ANCHOR_CONSTRAINED`, `HINT` and `DISTRUSTED_SPKI` entries built by `enterprise_policy` and `trust_entries`; the verification time in each `comparisons[i].pinned_time`; and the comparison fields `error`, `ct` and `chain`, each with the browser view, the harness view and the handshake and SOCKS evidence that produced them. `make https-fixture` builds a canonical one-case fixture under `.work/tmp/https/fixture/` (a `fixture.json` manifest plus chain and key PEM), `make https-fixture-inspect` prints that manifest, and `make https-fixture-witness` drives the source harness and the frozen browser through one successfully verified navigation to `https://verified.https.test/`, asserting `error OK`, an intact three-certificate chain and agreement on error, CT compliance and verified chain. The witness is the reference capture for the http1, TLS-handshake and HTTP/2 boxes; it adds no H2 or TLS client, wire observations or public-root CT success cases.

The tls-handshake box (O03, F16) compares the ClientHello of Chromium's SSLClientSocketImpl::Init under the frozen network-service policy, canonicalized as `boxes/tls-handshake/box.toml` declares. The source harness, `oracle/harness/tls-handshake/harness.cc`, drives BoringSSL with the policy's calls and captures the message through `SSL_CTX_set_msg_callback`. The candidate, `crates/tls-handshake`, runs the real handshake engine: `tls_client::client_hello` starts the Laputa Rustls engine with rustls-graviola under the configuration `tls_client::BrowserTls` uses for real connections, sends the record's host byte for byte in `server_name` through the fork's `with_server_name_indication`, and returns the emitted message for the adapter to canonicalize. Live connections therefore offer the frozen signature list, ML-DSA-44, ML-DSA-65 and ML-DSA-87 first. `cert-verify` verifies ML-DSA certificate and `CertificateVerify` signatures with RustCrypto `ml-dsa`, the latter in TLS 1.3 only. `make tls-handshake-ml-dsa-anchor` serves origins to the frozen browser and to `BrowserTls` and compares net errors and alerts for valid and forged ML-DSA signatures and for a grid of RSA, ECDSA, Ed25519 and ML-DSA leaf keys, signature schemes and TLS versions. Both send `decode_error` before verifying the chain when the leaf key cannot be parsed by TLS (such as P-224, an RSA modulus below 512 bits, or X25519), `illegal_parameter` for a scheme the leaf's key cannot sign with (another key type, another curve in TLS 1.3, an RSA modulus too short for RSA-PSS) and `decrypt_error` for a bad signature under a scheme it can. In TLS 1.2 both also send `illegal_parameter`, before verifying the chain, for a leaf that the cipher suite's authentication or the offered groups exclude. An Ed25519 leaf fails certificate verification with `ERR_CERT_INVALID` and a 512-bit RSA leaf fails with `ERR_CERT_WEAK_KEY` in both (sending `certificate_unknown`). The fork's `ClientHelloProfile` carries the BoringSSL layout: the advertised cipher list, independent X25519MLKEM768 and X25519 key shares, `renegotiation_info` instead of the SCSV, BoringSSL's GREASE values and extension permutation, and its HPKE-free ECH GREASE. `crates/tls-handshake/tests/engine.rs` replays eight seen records against their recorded outputs, and `crates/tls-client/tests/client_hello.rs` checks relationships the canonical form erases: independent key share keys, one GREASE value for the group and its key share, and a per-handshake extension order. ALPS, the trust-anchor-ID extension and GREASE key-share padding are outside the harness and are not sent. The forced-suite matrix (`oracle/harness/https/suites.py` for the frozen browser and `crates/asm-headless-fetch/tests/tls_suites.rs` for Manganese) exercises all 15 suites. Both clients negotiate each selected suite. Manganese verifies the fixture certificate and receives the HTTPS body through SOCKS. For CBC and static-RSA GCM, the peer is OpenSSL. The browser client enables Graviola’s four optional CBC suites and uses Rustls’s separate read and write MAC keys. Graviola’s record crate authenticates TLS 1.2 records with HMAC-SHA1 and AES-128/256-CBC. Its producer tests cover all 256 padding counts, record limits, authentication failure and OpenSSL interoperability. Optimized x86-64 musl objects were inspected before linking. Inspection of the final linked appliance binary remains part of release qualification. `make tls-handshake-anchor` compares the frozen browser's ClientHello through the shared HTTPS fixture with both.

The socks-egress box (N02, N03) compares Chromium's SOCKS5 egress for one destination. Its source harness, `oracle/harness/socks-egress/harness.cc`, links the oracle tree's objects the way the http1 harness does. It resolves the record's URL through ConfiguredProxyResolutionService with the appliance's fixed `socks5://127.0.0.1:1080` and `<-loopback>` rules, answers with a `proxy` line if the result is anything but that proxy, and otherwise runs ConnectJobFactory's SOCKSConnectJob over a scripted relay socket under mock time. The record scripts the relay's TCP connect (accepted, refused or stalled), each write (accepted up to a limit, stalled or reset), the relay's bytes as segments read no faster than requested, and the end (close, reset or hang); it then fast-forwards mock time and may cancel by destroying the job or the tunnel. The response is the job's net error, the tunnel's reads and writes after success, and for each relay connection its address, whether it is closed and every byte it received. The candidate, `crates/socks-egress`, ports SOCKSConnectJob and SOCKS5ClientSocket: one TCP connection to the relay under Chromium's 4-minute connect deadline, a greeting that offers only no authentication, a CONNECT that always carries the destination host as a domain name (IP literals included, so loopback destinations go to the relay too and the guest never resolves a name), reads that take no more than the reply still owes, the 30-second handshake deadline, and failures that end the attempt with no retry and no direct path. `SocksConnector::connect` is its async API, and dropping the future closes the relay connection. The connector is also Smolith's `TcpDialer`, so `ConnectorBuilder::tcp_dialer` runs h12tiny-client's TLS, ALPN and pooling over the tunnel and never consults its `Resolver`. The error a page sees is the job's: `CanFalloverToNextProxy` remaps only `ERR_SOCKS_CONNECTION_HOST_UNREACHABLE`, which SOCKS5ClientSocket never returns, and the fixed proxy list has no fallback. Outside the seam are the socket pool's backup connect jobs and late binding (the pool keeps a cancelled request's connect job running), SOCKS4 and proxy authentication. A native Hydrogen witness matches the connector's scripted seam in 12 cases. It checks DNS and loopback addresses, SOCKS error mapping and held replies, and replays captured HTTP bytes through the candidate tunnel. Full 30-second deadline and appliance relay qualification remain open. [SOCKS live witness](../oracle/harness/socks-egress-live/witness.py)

The websocket box (N07) compares Chromium 156's client WebSocket channel over one scripted `ws` transport per record. Its source harness, `oracle/harness/websocket/harness.cc`, links the oracle tree's net objects the way the http1 harness does and drives `WebSocketChannel` through `WebSocketStream::CreateAndConnectStream` and `WebSocketBasicHandshakeStream`: the opening request, the 101 validation and the frame exchanges, with the socket closing, resetting or hanging under mock time. The candidate, `crates/websocket`, consumes Smolith `h12tiny-web`'s generic `WebSocketClientHandshake` (pushed at `7f47473`) for the exact request head and the 101 validation over a non-`Send` caller-dialed stream, and `laputa-fastwebsockets` for framing and masking; it keeps the channel state machine and `permessage-deflate` codec. After a negotiated `permessage-deflate`, the codec follows Chromium's `WebSocketDeflater`/`WebSocketInflater` rules on the vendored `zlib-rs`: raw DEFLATE, a trimmed `00 00 ff ff` tail, RSV1 only on the first frame of a compressed message, fragments and interleaved control frames, context takeover or reset, the negotiated window bits, 32 KiB output chunks, and a 1002 close for invalid DEFLATE or an unnegotiated compressed frame. Smolith leaves the reserved1 bit to its framing layer; the Chromium policy and the zlib binding stay in Manganese. `make websocket-anchor` drives the frozen browser through an appliance-shaped `ws` fixture and compares the opening request, selected subprotocol, compressed client frames and close result with the source harness. The box is `ws` only: trusted TLS is unavailable to the harness, and `wss` belongs to the tls-handshake and http1 paths. Masked server frames, non-minimal length encodings, record-truncated frames, reserved-control-plus-parser-error combinations and streams beyond the 100-read buffer window are outside the declared domain. The 633 golden payloads are in the local store pending N6 publication.

The cookies box (N11) compares Chromium 156's `net::CookieMonster` and `CanonicalCookie` over one scripted in-memory persistent store. Its source harness, `oracle/harness/cookies/harness.cc`, links the oracle tree's net objects the way the http1 harness does and runs a recorded sequence under mock time: create a cookie from a `Set-Cookie` line for an HTTP or script source (including the rejection reasons), insert it under `CookieOptions` (source scheme, same-site context, top frame, partition and return-excluded), get with inclusion status and order, overwrite, delete, delete-all and reopen. The response carries the stored rows, the inclusion statuses, the request `Cookie` line and the `document.cookie` string. The candidate, `crates/cookies`, ports `CanonicalCookie::Create`, the jar and the access results; `CookieJar` is the HTTP client boundary over the accepted `profile-cookies` store. The 1,012 seen / 507 holdout corpus and the 20,000-case fuzz cover attributes, prefixes, malformed lines, SameSite and secure contexts, partitions, expiry and overwrite rules. `make cookies-anchor` drives the frozen browser's jar and `document.cookie` over a fixture and compares 9 jar cookies and 5 `document.cookie` pairs with the source harness.

The stateful assembly `crates/asm-cookies` drives the accepted `http1` client through `socks-egress` to a scripted loopback HTTP/1.1 peer. Four `Set-Cookie` headers fill the jar, Secure over http is rejected, direct inserts cover Secure, partitioned and expiring cookies, and the next request carries exactly `Cookie: manganese_path=beta; manganese_session=alpha; manganese_domain=gamma`. The profile then closes and reopens through `profile-cookies` (session and expired cookies gone), and the frozen browser reopens it and reads the same cookie rows plus `document.cookie`.

Out of domain: `network::CookieSettings` third-party and blocking policy and the Blink `document.cookie` DOM binding are above the seam and belong to N12; non-ASCII `Domain` attributes abort the frozen net layer and are out of corpus; encrypted on-disk bytes are never compared. The assembly peer covers plain HTTP/1.1 GET on one loopback origin, one response and one follow-up request; TLS, HTTP/2, redirects, DNS, WebSocket schemes, real network policy and cross-site subresource SameSite enforcement are out.

The http-cache box (N10) compares Chromium 156's `net::HttpCache` and `HttpCache::Transaction` over `HttpCache::DefaultBackend::InMemory` (`disk_cache::MemBackendImpl`) behind a recording backend, with `net::HttpTransactionFactory` replaced by a scripted network. Its source harness, `oracle/harness/http-cache/harness.cc`, links the oracle tree's net objects and records the backend operations in order, each network transaction's method, URL and headers, the served status line, headers and body, the cached/network/async flags, and the final stored entries. The candidate, `crates/http-cache`, ports `HttpCache::GenerateCacheKey`, the read/read-write/write/update mode selection, freshness and age, `Cache-Control`/`Expires`/`Pragma`, `Vary`, conditional revalidation and 304 merges, `HEAD`, stored-range service, unsafe-method invalidation, `no-store`, byte budgets with least-recently-used eviction, backend faults and restart. It stores its own compact description bytes, so the cache decisions are compared rather than Chromium's private pickle. The 614 seen / 307 holdout corpus and the 20,000-case fuzz cover the seam. The frozen-browser anchor is pending. CDP's `responseServedFromCache` reports only whether a response came from cache, but Hydrogen's `--log-net-log` output records `HTTP_CACHE_OPEN_OR_CREATE_ENTRY` results, Simple Cache entry hashes, info and data reads and writes, and revalidation request headers. An anchor needs a replay of the scripted cases over a real origin, a mapping from those events to the recorded backend operations, and control of the browser clock for the age-dependent cases. The on-disk format and profile compatibility are P05/P08, network policy and routing are N12, and non-canonical URL canonicalization, multi-range, `If-Range`, 416, sparse or truncated resumption, `No-Vary-Search` and zstd cache compression are outside the declared domain.

The net-policy box's first slice (N12) compares Chromium 156's `network::CookieSettings` over scripted `ContentSettingsForOneType` rules. Its source harness, `oracle/harness/net-policy/harness.cc`, constructs `CookieSettings` directly, applies the record's rule lists, scheme allowlists, secure-origin exceptions and third-party blocking flag, and records each request's setting, third-party allow mechanism, `SettingInfo` patterns and source, privacy setting, the four metadata flags, full and storage access, session-only, SameSite bypass and delete-on-exit; a domain query adds the legacy access/scope settings and semantics. The candidate, `crates/net-policy`, ports the content-settings pattern precedence, third-party blocking, scheme allowlists, storage access, legacy semantics, session-only and delete-on-exit, including the incognito/provider ordering the fuzz found. The 1,149 seen / 570 holdout corpus and the 20,000-case fuzz cover the cookie-access subset. The frozen-browser anchor is pending because CDP and the frozen browser expose no content-settings or policy-decision surface; `Network.getAllCookies` and `Storage.getCookies` report jar contents, not `GetCookieSetting`. CORS, CSP, mixed content, HSTS, referrer policy, CORB/ORB, COEP/CORP, private network access, auth and interception are later N12–N14 boxes; the jar's canonical and selection rules stay in `crates/cookies`; `IsCookieAccessible`, the 3PCD annotation, `GetStorageAccessStatus`, nonced or excluded partition keys, opaque top-frame origins and `SiteForCookies`, `file://` patterns, rule-expiry clock advances and URLs whose GURL and url-crate canonical forms differ are outside this request shape.

The fetch box (N09) compares Chromium 156's `net::URLRequest` over the real `net::HttpCache` and `net::CookieMonster`, with a scripted `net::HttpTransactionFactory` behind the cache and a scripted in-memory persistent store behind the cookie monster. Its source harness, `oracle/harness/fetch/harness.cc`, drives `URLRequest` from start to read or cancel and records the redirect chain, method and body rewrites for 301/302/303/307/308, `Referrer-Policy`, credentials modes, the `LOAD_*` cache modes, priority, byte and chunked uploads, the `Cookie` header the request path attaches, `Set-Cookie` saving across hops, cache entry operations, the served status/headers/body and cached flags, and the net error. The candidate, `crates/fetch`, runs the same path over the accepted `http1`, `http-cache`, `cookies` and `socks-egress` crates; a forward-only mock clock keeps the cache and cookie ordering deterministic. The 524 seen / 261 holdout corpus and the 20,000-case fuzz cover the network-side request path. The frozen-browser anchor is pending because CDP reports only the final response, not URLRequest's redirect, referrer, credential or cancellation decisions. Blink Fetch/XHR bindings, CORS/preflight, service workers, opaque responses, downloads and MIME/charset decoding are later N09/N15 slices; network policy and routing are N12; cache storage/freshness and the on-disk formats are the http-cache and profile-format boxes; SameSite, third-party and schemeful-site cookie decisions stay in the cookies and net-policy boxes, so a record never combines a scheme change with cookies.

### Live cookie management and policy

For live debugger cookie management, run
`python3 -B oracle/harness/https/document_service.py --cookie-management`.
The witness covers Network and Storage reads, writes, deletion, clearing and
parameter failures through flattened sessions and the browser socket. It
compares complete cookie records and errors. It sorts the `Network.getCookies`
array by cookie identity because Chromium emits that method's results from a
hash map. Each malformed input runs against a freshly seeded store. The
witness checks that a rejected command leaves every cookie record intact,
including batches with an invalid entry beyond the worker's first write
chunk. For oversized expiration timestamps, it checks that expiry falls
exactly 400 days after the command's measured start-to-reply window.
The profile-backed candidate serializes cookie management with its
network worker. The browser persists mutation batches before the worker
releases a successful reply. Large all-cookie reads return in bounded IPC
chunks under the same profile row and byte limits used at startup.

Run the same harness with `--cookie-cross-site allow` and
`--cookie-cross-site block` to compare cookie headers at the origin and stored
partition keys. The fixture uses two HTTPS sites and seeds
`profile.cookie_controls_mode` before launch. It observes first-party,
cross-site, and redirected resource requests and a top-level navigation.
The frozen browser issues resources through Fetch and the candidate uses
`NavigationService::fetch_document_resource` on its committed document.
With third-party blocking, the accepted CookieSettings policy grants access
only to the selected CHIPS partition.

### CookieManager request encoding


The generated Chromium 156 `CookieManagerProxy` sends a 400-byte
`GetCookieList` request for the explicit URL, partition and SameSite options
in the cert-verify harness. The ordinary Rust test compares the complete
message except for the per-process trace nonce (bytes 20–23) and the sampled
creation timestamp in the version 3 Mojo header (bytes 48–55).
To repeat the comparison against a fresh proxy capture, run:

```sh
make cert-verify-harness
.work/tmp/cert-verify/oracle --dump-cookie-list-request > .work/tmp/cookie-list-request.mojo
MANGANESE_COOKIE_LIST_REFERENCE="$PWD/.work/tmp/cookie-list-request.mojo" \
  cargo test --locked --offline --target x86_64-unknown-linux-musl \
  -p asm-headless-fetch --lib request_matches_pinned_chromium_proxy
```

## Blink link inputs

Run the inventory against the prepared production output from the repository root.

```sh
mkdir -p .work/tmp
docker run --rm --read-only --network none --memory 384m --cpus 1 \
  --mount type=volume,src=manganese-oracle-work-amd64,dst=/source,readonly \
  --mount "type=bind,src=$PWD/oracle/probes/engine/blink_inputs.py,dst=/blink_inputs.py,readonly" \
  --workdir /source/out/chromium-wayland-release --entrypoint python3 \
  sha256:6ac9e067d7038d17acc4b5f876e0793ad39a334bb9c1d5666ed2f6b7c17c2c02 \
  /blink_inputs.py > .work/tmp/blink-inputs.json
sha256sum .work/tmp/blink-inputs.json
```

The manifest records the production link rule and GN argument file digests,
the ordered inputs under `obj/third_party/blink/`, and the member names in
each thin archive. Every named file has a SHA-256 digest, including each
object stored outside a thin archive. The inventory from the pinned output
has digest `925ef27ae02d34b788eb33352b05fde2d3a8290020410d2f3ccd3749095b7ceb`.
Skia, V8 and other inputs outside the Blink directory need separate accounting
at the embedded renderer link.

### Native support libraries

The observed targets are the Cargo Blink/V8 reference, the three retained
decoder archives and their Cargo test executables, and `network-role-witness`.
The renderer reference links V8 from the production GN graph. The standalone
V8 monolith is still exploratory. The shipping `chrome` link and its runtime
inventory are pending.

| Support family | Evidence and disposition |
| --- | --- |
| GLib, GObject, GModule, GThread and GIO | The renderer GN plan sets `use_glib = false` and `use_gio = false`. The Chrome link edge omits `gsettings`, the GLib signal helper and the GLib Wayland watcher. The renderer's extraction report shows `message_pump_epoll.o` and `wayland_event_watcher_fdwatch.o`. The loader starts the witness with musl alone. |
| libintl and PCRE2 | Both entered the previous startup closure through GLib. Neither appears in the current startup closure. The guard rejects both as shared dependencies and as sources of extracted archive members. |
| libffi, libuuid, libudev, libatomic | The pinned Chrome edge named each of these libraries. Each was absent from the renderer extraction report, corresponding dynamic imports and loader closure. The witness drops all four flags. `libc++`'s extracted `atomic.o` supplies C++ atomic wait support independently of `libatomic`. |
| libmount, libcap, libseccomp, libelf and libbsd | No named provider was extracted and none appears in the renderer loader closure or decoder archive's unresolved ABI. |
| C++ runtime and unwinders | Retain Chromium's static `libc++.a` and `libc++abi.a` and the campaign `libgcc_eh.a` under [decision 19](roadmap.md#decisions). In the renderer extraction report, V8's `heap-layout-tracer.o` selects libc++ `iostream.o` for `std::__Cr::cout` and Abseil selects libc++abi `cxa_guard.o` for `__cxa_guard_acquire`. The campaign Cargo std selects `unwind-dw2.o` for `_Unwind_GetCFA`, which selects `unwind-dw2-fde-dip.o` for `_Unwind_Find_FDE`, through the `libgcc_s.a` alias. None adds a shared dependency. The decoder archives have no C++ ABI imports. Shipping artifact provenance and link qualification remain open. |
| Compiler builtins | The renderer and Cargo witness maps contain Rust's static `compiler_builtins` rlib. The production Clang `compiler-rt` archive is an explicit renderer link input, with no extracted members in the observed Cargo link. |
| System shims | The renderer uses musl for `dlopen` and `dlsym`. Each decoder archive has only musl-provided unresolved symbols, including `__stack_chk_fail`, C/POSIX routines and, for H.264, math functions. `make video-static` verifies that each decoder executable needs only musl. The network-role witness also needs only musl. |
| Other Chrome link flags | The renderer link drops the unused NSS/NSPR, ATK/AT-SPI, D-Bus, xkbcommon, GBM and zlib shared link flags. The pinned static Expat archive is still used for the [Skia consumer](#static-expat-for-the-renderer-reference). |

Rebuild using the [renderer witness recipe](../oracle/harness/blink-embed/README.md).
`blink-host.map` records the final section providers, `extracted.tsv` records
archive members and the symbols that selected them, `undefined-dynamic.txt`
records executable imports, and `loader-libraries.txt` records the musl
startup closure. The link guard rejects unexpected `DT_NEEDED` entries, blocked
archives with extracted members and unexpected loader dependencies. Run its
negative controls with `python3 -B oracle/harness/blink-embed/selftest.py`.
To seed the startup closure with an installed GLib, use the witness built by
the recipe with static Expat:

```sh
mkdir "$TMPDIR/glib-negative"
ln "$BLINK_OUTPUT/blink-host" "$TMPDIR/glib-negative/blink-host"
cp "$BLINK_OUTPUT/extracted.tsv" "$TMPDIR/glib-negative/"
PYTHONPATH=oracle/harness/blink-embed LD_PRELOAD=/usr/lib/libglib-2.0.so.0 \
  python3 -B -c '
from pathlib import Path
import sys
from reference import check_native_support

stage = Path(sys.argv[1])
check_native_support(stage, ["libc.musl-x86_64.so.1"], set(), True, stage)
' "$TMPDIR/glib-negative"
```

The guard must exit 1 and report `libglib-2.0.so.0` as an unexpected renderer
loader dependency.
Runtime `dlopen` paths still need qualification under the shipping launcher.

Run `make video-harness` to rebuild and verify the archive pins. To reproduce
the decoder ABI and link census, run from the repository root after the rebuild:

```sh
export TMPDIR="$PWD/.work/tmp" CARGO_TARGET_DIR="$PWD/.work/tmp/target"
for codec in av1 h264 vpx; do
  llvm-nm --undefined-only "$TMPDIR/video/first/libmn_$codec.a" || exit
  flock /tmp/stuff-build-slot-3.lock cargo rustc --locked --offline \
    --target x86_64-unknown-linux-musl -p "video-$codec" --bin "video-$codec" \
    -- -Clink-arg=-Wl,-Map="$TMPDIR/video-$codec.map" || exit
done
make video-static
flock /tmp/stuff-build-slot-3.lock cargo rustc --locked --offline \
  --target x86_64-unknown-linux-musl -p asm-headless-fetch --bin network-role-witness \
  -- -Clink-arg=-Wl,-Map="$TMPDIR/network-role.map"
llvm-readelf -d "$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/debug/network-role-witness"
```

### Cargo renderer inputs

The locked x86-64 Hydrogen runtime supplies ICU data and the V8 snapshot.
It lacks the relocatable objects and LLVM bitcode needed to repeat the
[executable ThinLTO link](../oracle/harness/blink-embed/README.md#experimental-private-allocator-link).
The local `.work/tmp/exe-lto/engine.a` already incorporates member selection
and allocator renaming. Using it as a Cargo input would skip both steps.

The proposed release input is a self-contained x86-64 musl bundle from the
no-GLib oracle build. Include the ordered link response with relative paths,
all referenced native objects and bitcode (including thin archive members),
the full allocator shim, static Expat and the renderer bridge compiled from
the matching sources and headers. Record source, configuration, toolchain
and member digests. Pin the published bundle in `oracle/release-inputs.lock`
so `scripts/artifact fetch` can stage it before Cargo runs offline.

Cargo would replay executable selection with the renderer and allocator
roots, exclude Chromium's unwinder and rewrite the individual native objects
after ThinLTO. Keep the libc transfer object separate. Check the final
link with `bindings.py` for private engine allocation, musl allocation from
Rust and the single GCC unwinder before running the renderer gates.

### Renderer allocation domains

The x86-64 no-GLib Cargo renderer witness retains Hydrogen's PartitionAlloc
configuration. The generated `partition_alloc/buildflags.h` enables
`USE_PARTITION_ALLOC_AS_MALLOC`, `ENABLE_BACKUP_REF_PTR_SUPPORT` and
`USE_RAW_PTR_BACKUP_REF_IMPL`. The bridge configures the native renderer
allocator after feature initialization and before starting the thread pool
or Blink. It allocates one object through `malloc` and one through Blink's
buffer API and requires both addresses to be in the BackupRefPtr pool.
BackupRefPtr delays reuse of a freed slot while a participating native
`raw_ptr` still holds a reference. The probe checks the pool assignments
for these two allocation paths. Allocations made during early startup can
remain in the original allocator.

| Consumer | Evidence from the no-GLib link and disposition |
| --- | --- |
| C allocator shim and C++ allocation operators | `liballocator_shim.a(allocator_shim/allocator_shim.o)` defines `malloc`, `free`, `calloc`, `realloc`, the aligned C entry points, and C++ scalar and array new/delete overloads. The link map records the live providers. `allocator_shim_default_dispatch_to_partition_alloc.o` supplies the native dispatch and pulls in `liballocator_core.a`. Retain both with the native engine, including aligned and matching sized/aligned deallocation paths. This executable defines public allocator symbols, so libc imports from Rust std in the same witness can resolve to the shim even with musl as the only shared library. |
| Native `raw_ptr`, safety checks and allocator hooks | The extraction report records `libraw_ptr.a(raw_ptr/raw_ptr_backup_ref_impl.o)`, `partition_alloc_support.o`, `advanced_memory_safety_checks.o`, `malloc_dump_provider.o`, and the profiler pulled by Blink's memory inspector. Keep BRP metadata, delayed reuse, security-object allocation and native accounting with the engine. Skia's `SK_USE_PARTITION_ALLOC` wrappers use the native pointer types. Profiler extraction shows availability of the hook code. |
| Blink WTF buffer partition and `FastMalloc` | `libblink_platform_wtf.a(wtf/partitions.o)` and `wtf/partition_allocator.o` cover strings, containers, parser storage and POD arenas. Preserve the isolated buffer root, aligned zero-filled buffer allocation, sized frees and matching arena teardown. With PartitionAlloc as malloc, `FastMalloc` uses the allocator shim and has no separate root in this graph. |
| Blink and gin ArrayBuffer backing stores | Blink's `array_buffer_contents.o` and gin's `array_buffer.o` use separate roots. `gin/v8_initializer.o` links `PartitionAddressSpace::InitConfigurablePool`, placing the configurable pool inside the V8 sandbox. Preserve the sandbox placement, Blink's 16-byte backing-store alignment, zeroed and failure-returning paths, large-allocation support and the corresponding free paths. gin explicitly disables BRP on its backing-store root. |
| gin V8 page and thread-isolated allocators | `libgin.a` extracts `v8_platform_page_allocator.o` and `v8_platform_thread_isolated_allocator.o`. Preserve aligned address-space reservation, commit/decommit and page permissions, including the protection-key-backed root where supported. The ELF imports the POSIX virtual-memory calls from musl. The platform page API needs these operations for its reservations and JIT permissions. |
| Oilpan and V8 heaps | The link selects `cpp-heap.o` and the cppgc `caged-heap.o` and `page-memory.o` objects. The GN graph enables the cppgc cage and compressed pointers, and V8 enables its sandbox and shared pointer-compression cage. Oilpan allocates managed objects in cppgc pages with page-aligned reservations and separate normal and large page paths over the platform page allocator. Preserve it and V8's managed heap, including their roots, barriers, finalizers and allocation lifetimes. Ordinary C/C++ allocations around those heaps still use the shim. |
| First-party Rust | `git grep -n global_allocator -- crates oracle` finds one declaration in `crates/profile-cookies/tests/bootstrap_allocation.rs`. The test forwards to `std::alloc::System` and records allocation sizes to catch materialization of a rejected SQLite payload. Ordinary Rust-owned values use std with musl when linked outside the native witness. Rust ownership and borrowing enforce the lifetime invariant for safe references and owned buffers. At unsafe boundaries, the allocator that creates an allocation continues to own its destruction. The bridge copies bytes into Rust-provided storage and uses call-scoped borrows for callbacks. Keep the native mitigations on the C++ side. |

Use musl directly for general allocation in Rust-owned code. Keep the shim
and custom domains with the retained engine for its native consumers. The
final product link still needs to verify that native allocator bindings
preserve these domains and that ordinary Rust allocations resolve to musl.

Run the [Cargo witness recipe](../oracle/harness/blink-embed/README.md)
against the no-GLib GN output. The allocator guard checks the final LLD map
before publishing the ELF. It requires `malloc`, `free` and ordinary scalar
`operator new` from the pinned Chromium shim and checks every surviving
allocator entry point it recognizes against the same provider. Placement
operators use caller-provided storage and are excluded. The guard's negative
controls run with `python3 -B oracle/harness/blink-embed/selftest.py`.

```sh
llvm-nm -D --defined-only "$BLINK_OUTPUT/blink-host" |
  awk '$NF ~ /^(malloc|free|calloc|realloc|aligned_alloc|posix_memalign)$/'
awk -F '\t' '$2 ~ /allocator_shim[.]o|partitions[.]o|array_buffer_contents[.]o|v8_platform_page_allocator[.]o|caged-heap[.]o|page-memory[.]o/' \
  "$BLINK_OUTPUT/extracted.tsv"
awk '/[[:space:]]+(malloc|free|operator new\(unsigned long\))$/ || /allocator_shim[.]o at /' \
  "$BLINK_OUTPUT/blink-host.map"
```

### Process-global initialization

| Role or component | Initialization and disposition |
| --- | --- |
| Browser and DevTools | Launch settings and profile preferences are passed to the browser service before the navigation thread starts. The DevTools monotonic origin is initialized on first use from the platform clock and shared by Page and Network event timestamps. It opens no files and reads no environment. Cache, cookie, navigation and storage registrations are per-endpoint cells. |
| Services node link | The first browser invitation obtains the broker name from the kernel random source and caches only its 16-byte value. Subsequent links from that broker advertise the same opaque name. Each link owns a separate primary mapping. Parcel fragments borrow their link, router states share only the mapping, and body-pipe descriptors and mappings belong to their producer, grant or receiver. None of these objects owns a peer or executor. |
| Network sandbox and file broker | The execed worker installs the synchronized seccomp filter and its SIGSYS handler before serving requests. The process-lifetime sandbox token records successful installation because Linux cannot remove the filter. The SIGSYS handler's process-lifetime broker descriptor comes only from the private launch channel. It stays valid until worker exit so a concurrent signal handler cannot use a recycled descriptor. The browser owns the broker thread and its stop socket. It reaps the worker before stopping and joining the broker. |
| Executors | The worker installs the caller-driven Smolith reactor with its own epoll descriptor after applying the sandbox. Browser I/O uses Smolith's process reactor. These reactors are process-lifetime cells and see no profile or launcher environment. Endpoint connections, navigation jobs, worker requests and IPC readers belong to their respective local executors. |
| First-party Rust data tables | URL and certificate suffix rules and the font registry parse embedded data. Ogg builds its CRC table from constants. Adblock installs a single resolver backed by the embedded suffix data. Test-only profile-handoff cells cache fixture locations for their test executable. |
| Blink Rust witness | ICU data and the V8 snapshot are embedded constants. The Rust host owns each memfd until it transfers both to the native bridge. The renderer embeds the frozen Fontconfig matching rules and font bytes, keeps the sealed font descriptors for the frame lifetime, and sets the ICU default to UTC. The frame is available to Rust only during the bridge callback. Each commit borrows its URL, MIME, body and lifecycle capture synchronously. |

The no-GLib Cargo witness link has two pre-main initializers. Chromium's
`libc++.a(iostream.o)` constructs the standard streams on inherited descriptors
and registers `std::__Cr::DoIOSInit::~DoIOSInit` with `__cxa_atexit` to flush
them. GCC's `crtbeginS.o` contributes the toolchain frame registration
initializer. The corresponding `.fini_array` contains GCC CRT and
`unwind-dw2-fde-dip.o` frame cleanup. These entries do not load environment
settings or application files. Blink, V8 and the Rust host add no pre-main
entries to this link.

Under GDB with an empty environment, the `--script` launch registered the
standard-stream destructor before the bridge ran and
`SkTMaskGamma<3, 3, 3>::~SkTMaskGamma` from
`SkScalerContextRec::CachedMaskGamma` at document commit. The latter frees the
derived Skia gamma lookup data. No direct `atexit`, TLS destructor registration
or `base::AtExitManager::RegisterTask` call was seen on that launch. The bridge
constructs its own Chromium `AtExitManager` on the renderer stack. This trace
covers the standalone scripted witness.

```sh
awk '/[.]preinit_array|[.]init_array|[.]fini_array/' "$BLINK_OUTPUT/blink-host.map"
llvm-nm -D "$BLINK_OUTPUT/blink-host" | awk '/atexit|__cxa_finalize/'
env -i /usr/bin/gdb -q --args "$BLINK_OUTPUT/blink-host" --script
```

In GDB, set `startup-with-shell off` and enable pending breakpoints on
`atexit`, `__cxa_atexit`, `__cxa_thread_atexit_impl` and
`base::AtExitManager::RegisterTask`. For the C runtime calls, `info symbol $rdi`
identifies the registered function on x86-64.

The [isolated Blink witness](../oracle/harness/blink-embed/README.md) runs both
documents through direct and explicit-loader launches in a private mount
namespace. The launch traces check for attempts to access host fonts,
Fontconfig caches and timezone files. The scripted document checks UTC through
both Intl and Date.

Browser shutdown stops debugger admission and cancels navigation, resources and
downloads. The process dispatcher releases queued requests and finishes accepted
cookie management and active persistence before closing its control writes. The
worker cancels outstanding request tasks at control EOF. The browser shares one
deadline across blocked control writes, control drain, cookie store close and
child reap. During startup, both SQLite profile stores share one absolute
deadline. The storage backend opens regular files with a nonblocking open and
stops retrying a conflicting filesystem lease at that deadline. The browser
joins its startup worker before reporting failure. The isolated lifecycle test
holds a lease across the deadline and uses seeded descriptor, thread and child
controls to check that failure releases ownership and both stores reopen.
The process-global native Blink teardown remains bounded by the lifetime of
the standalone witness process.

### Static Expat for the renderer reference

The renderer link pulls Skia’s JPEG metadata decoder through its paint preview
code. Skia reads XMP metadata with `SkDOM` and `SkXMLParser`. The reference
originally imported eleven Expat functions, including `XML_SetHashSalt16Bytes`.

Build the static Expat candidate with the pinned Chromium builder. The recipe
checks the four translation units, included files and MIT license from
Chromium's Expat revision `a851869e111c06fbcdc89edf639abf5fc2b6deba`.
It uses a fresh output directory and verifies the archive digest before
publishing it there.

```sh
mkdir -p .work/tmp
output=$(mktemp -d "$PWD/.work/tmp/expat.XXXXXXXX")
docker run --rm --pull=never --read-only --network none --memory 384m --cpus 1 \
  --user "$(id -u):$(id -g)" \
  --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly \
  --mount "type=bind,src=$PWD/oracle/harness/blink-embed,dst=/recipe,readonly" \
  --mount "type=bind,src=$output,dst=/output" --entrypoint sh \
  sha256:6ac9e067d7038d17acc4b5f876e0793ad39a334bb9c1d5666ed2f6b7c17c2c02 \
  /recipe/static-expat.sh
sha256sum "$output/libexpat.a"
```

Two builds produced `974dbf03a9239ad4e92372cbc34629fd6abaafd7e95b725f7d1798384b1b1c4b`.
The pinned Skia objects parsed a nested XML element and decoded its attribute
with both the builder’s shared Expat and this archive. The static Skia witness
loaded only musl. The full renderer reference uses the same static archive.

## Wayland client and seat

Run the client against the pinned Tinyland compositor and the input fixture on the campaign host.

```sh
remote_host=$(PYTHONPATH=oracle/launch python3 -B -c 'import launch; print(launch.ensure_compositor())')
crates/ozone-wayland/test-peer.sh "$(dirname "$remote_host")/tinyland" "$remote_host" /usr/share/X11/xkb
```

The peer checks the pixels of two successive buffers and their release and frame events.
The remote host sends pointer and keyboard input through Tinyland. The client observes
the XKB keymap, focus, modifiers, repeat settings, key and button transitions, pointer
motion and scroll. The observer checks cursor pixels and hotspot, then waits for the
cursor to disappear. The peer also opens and dismisses an xdg popup, remaps it and
checks keyboard focus after a second toplevel closes. To exercise clipboard reads,
the remote host replaces a UTF-8 text selection. The client reads both selections
through pipes, rejects a read-only destination and rejects the superseded offer.
For a client-owned selection, a second client requests text and checks the bytes
written by the owner. Clearing the selection delivers cancellation to the owner.
The pointer fixture also checks the source and discrete steps of a wheel event.

The drag fixture uses a separately built Tinyland producer at `d54fc33`. It checks
sourced Copy transfers and source-less motion, local drop, cancellation outside the
origin client, and exclusion of another client. The pinned compositor cancels both
drag types. The compositor pin remains unchanged.

`oracle/harness/wayland-drag/headed.py` drives a draggable element in headed
Hydrogen with Tinyland pointer input. The pinned compositor cancels Chromium's
Wayland data source after `start_drag`; the page sees `dragstart` and `dragend`
without a drop. With producer `d54fc33`, the target sees `dragenter`, `dragover`
and `drop` with the original text. The same-client trace has no Wayland offer
receive, so the payload path is not established as an external transfer. Both
traces show Chromium starting a native Wayland drag.

Run the witness with the verified Hydrogen executable, a Tinyland executable,
the rebuilt remote host and a short absolute scratch path. Use `--expect cancel`
for the pinned compositor and `--expect drop` for the repaired producer:

```sh
python3 -B oracle/harness/wayland-drag/headed.py --browser "$HYDROGEN_CHROME" \
  --tinyland "$TINYLAND" --host "$REMOTE_HOST" --scratch "$SCRATCH" --expect "$EXPECT"
```

Use the same peer binaries with `crates/input-xkb/test-peer.sh` to test the
keyboard consumer. Tinyland supplies its keymap, the A key press and release,
and the repeat settings. The fixture then applies Shift and Caps Lock modifier
states to the observed press and checks the uppercase keysym and text.
The repeat fixture holds the A key until the client receives two repeated
presses. The client processes the compositor's release before reporting another
repeat. On the same peer, headed Hydrogen reported an initial KeyA keydown,
two keydowns with the repeat flag, and a KeyA keyup with the flag cleared.
Run `oracle/harness/input-xkb/repeat.py` with the verified Hydrogen executable,
pinned Tinyland, repeat-capable remote host and a short scratch directory to
capture the DOM events. Tinyland supplies a 600 ms delay and 25 repeats per second. The timer unit test
checks those deadlines and cancellation independently of host scheduling.

## Service-assembly witness: `headless-fetch`

`make assembly A=headless-fetch` runs `crates/asm-headless-fetch`'s tests against the accepted
component crates. An in-test SOCKS5 relay stands in for the appliance's host relay, and the client
side is the real `socks-egress` connector over loopback TCP. It proves these bounded behaviors: the
real DevTools endpoint starts and keeps answering; a real `http1` client fetch reaches the relay
with its destination as a domain name; a fetch to a loopback destination goes to the relay, which
sees `127.0.0.1` as a domain name, and never touches the origin's own socket; a refusing relay
fails the fetch with `ERR_PROXY_CONNECTION_FAILED` and no direct attempt; firing a controlled runtime
deadline during the SOCKS handshake or while the body is in flight cancels the fetch and closes the
relay connection; and the endpoint listener and relay thread stop without a live child or an open
socket. Two negative controls exercise missed cancellation and an unreleased connection.

The appliance's `oracle/launch/cdp.py` client also connects through the browser socket, attaches a flattened
session and navigates to a plain HTTP page and a verified HTTP/2 page. Each reply and its Network events
identify the same document request. The assembly checks the status and the body delivered to the tab.
`make https-page-navigate` drives the frozen browser through success, certificate failure, a reset after
headers, supersession, HTML error documents, 204, 205 and an explicit attachment. The assembly checks
the corresponding page reply and committed URL in target discovery. Full client workloads still require
the DOM, renderer and additional CDP methods.

The H1 wire cases (`tests/wire.rs`) close the request half: each decodes a pinned http1 box record,
builds the same `RequestInfo` and `PreparedRequest`, runs `fetch_prepared` through the real
`socks-egress` connector to a capturing relay, and compares the relay's bytes with the http1 source
oracle's `sent` output. Four cases are exact: `seen-url-00` (plain GET), `seen-random-280` (POST with
a body, caller headers, referrer and cookie), and `seen-upload-chunked-00`/`-04` (empty and non-empty
chunked uploads); a loopback destination goes to the relay as a SOCKS domain name. The H2 case
(`tests/https.rs`) runs the same SOCKS → TLS with ALPN `h2` → `h2-client` path and compares the first
request HEADERS frame with the http2 oracle's: the flags and priority payload agree because
`h2-client::RequestPriority` supplies Chromium's `Spdy3PriorityToHttp2Weight` value and Smolith's
`ext::Priority` hook writes it into the RFC 7540 section 6.3 payload. The engine writes pseudo-headers
as `:method, :authority, :scheme, :path`, keeps a header string literal unless Huffman is strictly
shorter, and the whole encoded block now matches the oracle byte for byte; `h2::decode_headers`
decodes a block for the ordered comparison. The HTTP/2 source witness uses a transaction with
`user-agent` and `accept`. The separate HTTPS navigation entry point uses the frozen
headless browser's normal-cache profile when ALPN selects H2. Its first HEADERS flags and payload
match the browser byte for byte, including HPACK field order, the `priority` header and weight
256. Run `make https-h2-navigation` to capture the browser's first frame through the SOCKS relay.

The HTTPS fetch also matches Chromium's restart after HTTP/1.1 `421 Misdirected Request`.
`make https-misdirected-h2` sends a 421 over the first verified TLS connection, then negotiates
H2 on the second. It checks that the frozen browser opens two SOCKS tunnels, sends H2 HEADERS,
and reports a single final H2 200 in CDP. The assembly's relay test checks that the retry follows
ALPN, replays the navigation path, returns the H2 body's bytes, and closes both client sockets.

The NetLog cases (`tests/netlog.rs`) compare the assembled lifecycle with a normalized `net::NetLog`
capture. The http1 and http2 source harnesses attach a thread-safe observer and render each event as
`type|phase|source-type|source-ordinal|params` under `--netlog`; the assembly publishes the same
vocabulary at its own seams, with values taken from the real request, response, proxy, socket,
TLS and H2 engines. Five H1 cases (four complete, one cancelled) and the H2 witness match every
emitted event and parameter in order (25 to 33 emitted of 51 to 71 oracle events; the omitted events
are the job, pool, resolver and cookie-store layers the assembly does not instantiate). The H2 proxy,
connect and TLS events are named as not comparable because the oracle's scripted socket has no
transport or TLS layer. Two frozen-browser navigations, plain HTTP and verified HTTPS, match 26 and
31 emitted events by type, phase, source and order. The relay also captures each HTTP/1 request.
Its request line and ordered headers match the frozen navigation after removing the two
cache-bypass headers introduced by the capture's `Network.setCacheDisabled`. The assembly sends
the normal-cache, top-level navigation profile. Timings, private source ids and address ports are
normalized away. The H2 `SEND_HEADERS` header list matches the oracle for the pinned source
witness. The cancellation capture runs the hanging `seen-end-length-short-2`
record with the harness's `--cancel=body`, which destroys the transaction with the next body read
outstanding; the assembly tears its fetch down at the same point, so the compared sequence ends with
the same pending `READ_BODY` event. The frozen HTTPS failure captures cover a relay that rejects
SOCKS CONNECT and a peer that sends a fatal TLS `decode_error` alert on each attempt. The assembly
matches its emitted event order and parameters, the number of failing SOCKS or TLS attempts, and
the terminal CDP error text. It releases the failed tunnel before Chromium's one permitted TLS
retry and sends no HTTP request on either failure path. Reproduce these captures with
`make https-netlog-failures`. Chromium's synchronous SOCKS completion can add `net_error=-120`
to the closing `SOCKS5_CONNECT` event. Its asynchronous completion omits that parameter. Both
report the same error in `SOCKS5_HANDSHAKE_READ` and `SOCKS_CONNECT_JOB_CONNECT`.

The CDP `Network` events (`tests/cdp.rs`) compare the same navigation with the frozen browser's own
DevTools trace. The HTTPS sidecar records every `Network.*` message for the document request when the
fixture asks for it, and `oracle/harness/https/network.py` writes the frozen browser's three lines for
the verified navigation; `make https-network` reproduces them. The assembly's `cdp::Cdp` recorder
follows the `NetLog` pattern and publishes `requestWillBeSent`, `responseReceived`, `loadingFinished`
and `loadingFailed` with the request line, status, media type, protocol, cache flag, encoded data
length, net error and cancellation flag. The three captured lines match exactly. `encodedDataLength`
is the encoded HTTP/1 response size (status line, header block and body, 103 octets). The H2
comparison below measures the frame bytes Chromium counts for H2 completion.
Request and response headers, ids, timestamps, frame and loader fields, security
details, extra-info events and `dataReceived` boundaries are outside the comparison. Endpoint
delivery is covered by `tests/cdp_delivery.rs`: a page session sends `Network.enable`, the endpoint
answers `{}`, and the three events arrive as ordered WebSocket text frames, compressed when
permessage-deflate was negotiated; events published before enable are dropped, the queue is bounded,
and the endpoint's frozen-browser corpus is unchanged.

The HTTP/1 HTTPS cases (`tests/https.rs`) run request → SOCKS5 → TLS → HTTP/1: the dial connects through
`socks-egress`, runs `tls_client::BrowserTls::connect` over the tunnel offering Chromium's `h2` and
`http/1.1`, and hands the stream to the client selected by ALPN. Behind the relay, a Rustls server
(the same fork and provider) terminates the tunnel with a fixture PKI in `data/` whose root is trusted
as a CACertificates-style anchor, as `oracle/harness/https/` trusts its roots through enterprise
policy. They prove: a verified request and body over TLS 1.3 and TLS 1.2, with the Chrome cipher list
and SNI on the wire and the destination sent to the relay as a domain name; expired, untrusted and
misnamed chains fail with `ERR_CERT_DATE_INVALID`, `ERR_CERT_AUTHORITY_INVALID` and
`ERR_CERT_COMMON_NAME_INVALID`, the client answering with certificate_unknown and sending no request;
the fixture root is trusted only when configured; an IP-literal host gets no `server_name`;
handshake_failure and protocol_version alerts to the ClientHello map to
`ERR_SSL_VERSION_OR_CIPHER_MISMATCH`, handshake_failure after a ServerHello, other alerts and a
non-TLS answer to `ERR_SSL_PROTOCOL_ERROR`, and a closed tunnel to `ERR_CONNECTION_CLOSED`; 64-byte
records sent seven bytes at a time reassemble; a deadline during the TLS handshake, while awaiting
headers and mid-body cancels the fetch and closes the tunnel; and a response ended by close_notify
completes while the client, like Chromium's SSLClientSocketImpl::Disconnect, closes without sending
one, an unclean shutdown ends a close-delimited body, and close_notify before the declared length is
`ERR_CONTENT_LENGTH_MISMATCH`.

The HTTP/2 cases (`tests/h2.rs` and the h2 case in `tests/https.rs`) run request → SOCKS5 → TLS with
ALPN `h2` → `crates/h2-client`, a request client over the vendored Smolith `h2` engine
(`vendor/smolith/crates/laputa-h2-futures-lite`). `h2_client::Profile` is the one owner of the
measured Chromium 156 connection profile: initial SETTINGS `HEADER_TABLE_SIZE` 65,536,
`ENABLE_PUSH` 0, `INITIAL_WINDOW_SIZE` 6,291,456 and `MAX_HEADER_LIST_SIZE` 262,144 in that order,
with the connection window raised to 15,728,640 by a `WINDOW_UPDATE` of 15,663,105. A frame-level
peer proves the preface, the initial SETTINGS and connection window, and the SETTINGS ACK; response
headers and a body spanning DATA frames; trailers; two streams opened in id order and completed in
the peer's order; a body beyond the 6 MiB stream window that keeps arriving through client window
updates; a peer that ignores the advertised window failing with FLOW_CONTROL_ERROR; a peer
RST_STREAM surfacing as a typed reset while the other stream completes; GOAWAY refusing new and
unprocessed streams while the processed stream finishes; dropping a response mid-body resetting only
that stream with CANCEL; and a controlled runtime deadline during an HTTP/2 response resetting the
stream, sending GOAWAY(NO_ERROR), completing the connection future, dropping the tunnel and
retaining no connection handle. After a completed stream, `make https-h2-idle` probes the frozen
browser's idle connection with an H2 PING, calls `Browser.close`, and checks for EOF without
RST_STREAM or GOAWAY. The assembly's one-shot fetch closes its idle connection the same way
when the fetch ends.

The HTTPS POST entry point sends a fixed-length form body over the protocol selected by ALPN.
`make https-h2-upload` submits a form from the frozen browser's opaque initial document. It records
the ordered HTTP/1 request head in NetLog and captures the first HTTP/2 HEADERS frame and DATA.
The assembly matches both request heads and sends the captured body through verified TLS.
A controlled peer separately withholds H2 stream and connection capacity until it sends
WINDOW_UPDATE, then checks the full payload and END_STREAM on DATA.

`make https-same-origin-form` clicks a form submit button in a verified HTTPS document.
The assembly matches the HTTP/1 head and the ordered HTTP/2 fields, including Origin, Referer,
and fetch metadata for the activated same-origin submission. Chromium reuses the bootstrap
connection, so its HPACK block depends on that connection's history. The comparison uses the
decoded fields on the assembly's fresh connection.

`make https-h2-stream-upload` pins the frozen browser's lengthless streaming POST.
The verified H2 assembly sends the body as flow control permits and ends the request on DATA.
The reader is consumed once. When the tunnel negotiates no ALPN, the assembly reports
`ERR_ALPN_NEGOTIATION_FAILED` before it reads the body.

`make https-h2-errors` pins terminal failures through verified TLS. RST_STREAM(CANCEL),
RST_STREAM(NO_ERROR) and GOAWAY(PROTOCOL_ERROR, last stream 0) before response headers each
report `ERR_HTTP2_PROTOCOL_ERROR`.
Early transport EOF reports `ERR_CONNECTION_CLOSED`. The assembly asserts both numeric
errors and their terminal CDP events. Smolith preserves the distinction between peer EOF and
an actual socket write failure.

`make https-h2-body-errors` supplies DATA and waits for the frozen browser to publish the H2
response before sending the terminal frame. A peer NO_ERROR reset ends the body successfully.
CANCEL and REFUSED_STREAM report a failure after the response with no retry. Invalid DATA padding
produces a local protocol error. In the browser profile, H2 DATA and END_STREAM determine the
body length even when Content-Length differs. The assembly replays all six responses and checks
the terminal CDP event and the body bytes and transfer sizes of successful cases.

`make https-h2-refused` checks a bodyless navigation refused two or three times. Chromium
reopens streams 3 and 5 after stream 1 on the same verified TLS tunnel. Two refusals can
complete on stream 5, while a third reports `ERR_HTTP2_SERVER_REFUSED_STREAM`. The assembly
replays the same sequence, records the actual stream ids in NetLog, and reports one terminal
CDP result.

`make https-h2-http1-required` rejects a bodyless H2 request with HTTP_1_1_REQUIRED
in either RST_STREAM or GOAWAY with last stream 0. The frozen browser opens a new
verified tunnel and negotiates HTTP/1.1 even when the peer prefers H2.
The assembly closes the old attempt, offers only HTTP/1.1 on the replacement, and publishes one
final HTTP/1.1 response in CDP.

`make https-h2-goaway` leaves a bodyless request unprocessed with GOAWAY(NO_ERROR, last stream 0).
The frozen browser and assembly both open a fresh TLS connection for each GOAWAY retry.
The two retries are shared with REFUSED_STREAM. The fixtures cover success after
two GOAWAYs, exhaustion after three, and exhaustion after one refusal followed by two GOAWAYs.
GOAWAY after the peer accepts a stream remains a separate case.

The shared cache probe runs the same CDP navigation sequence on the candidate and a production
bctl guest. The guest image receipt identifies the frozen x86-64 r2 archive and its embedded
Chrome executable matches the SHA-256 in the frozen package manifest. With an isolated
headless session permitting the loopback fixture, run
`python3 -B oracle/harness/devtools-endpoint/document_cache.py --bctl-session NAME`.
The candidate runs it in the `browser_session` assembly tests. Successive page targets load one URL.
The origin receives one GET after a cold and warm navigation, a second GET on DevTools bypass,
and a third after its no-store response. Both endpoints return the origin's body and original
status text, report zero transferred bytes on the hit, and account for the exact response
bytes on the network loads. A second URL expires immediately and supplies an ETag and a
Last-Modified date. Both browsers send the validators, expose the original 200 body with the
304 response's updated headers, accept its cookie, and report the transferred 304 head length.
The next fresh load makes no origin request. A DevTools bypass sends the cookie and omits
both validators. Clearing the cache from a second page evicts the shared representation.
When the origin pauses a response, both browsers acknowledge eviction before the body
finishes. The first page receives the full body and a later navigation contacts the origin.
Concurrent page loads of a fresh response receive distinct loader IDs and use one origin
request. The second page receives headers while the origin holds the body open and can
finish after the first page closes. A short response reports a content-length mismatch
to both readers. A separate case holds the headers until both pages issue their requests.
Add `--lock-timeout` to hold the first response before its headers until the second
page bypasses the lock. Both browsers wait about 20 seconds before starting the
second origin request. A third page reads the first response from cache.

The document service uses Chromium Simple Cache stream files for complete plain HTTP
200 GETs. It uses the top-level site's cache partition
and places the files under `Default/Cache/Cache_Data` in the profile or disk-cache override.
The restart witness reads a Hydrogen entry in Manganese, clears it through CDP, and
writes a new entry that Hydrogen reads. Hydrogen then fetches the cleared URL from the
origin. The witness checks the exact bodies, CDP disk-cache flags and origin request sequence.
For gzip, both browsers keep the exact compressed stream on disk and return decoded
bytes through CDP with the encoded Content-Length. A conditional GET after restart keeps
the compressed stream when the origin returns 304. The next browser reads it as fresh.
Both Manganese transports run the same witness. The network process sends the encoded
stream in frames of at most 64 KiB for eligible disk-backed documents. Cache readback
and retention count the encoded and decoded bytes against the same entry budget. The
bounded decoder also covers single deflate, Brotli and Zstandard codings in unit tests.
The stacked witness applies gzip followed by deflate. Both transports preserve the
complete encoded stream through restart and 304 revalidation and deliver the same
decoded bytes as Hydrogen.
For `Vary`, the cache uses the frozen browser's SHA-256 digest of the selected
request field values, in response order. The persisted entry contains the digest
and the response's field names. An absent field hashes as an empty value, and `*`
never matches. The native cookie witness checks a disk hit after restart, an origin
request after the cookie changes, and a second disk hit on the replacement in the
other browser. Both Manganese transports pass with current SHA-256 metadata and an
entry seeded with the tagged legacy MD5 layout. Replacement entries use SHA-256.
[Chromium Vary metadata](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/net/http/http_vary_data.cc)

#### HTTP disk cache profile handoff

With process transport, the browser broker creates and pins only the cache
directory under the selected root. It resolves each component of
`Default/Cache/Cache_Data` without following symlinks. The component walk
allows mount crossings. Before publishing the grant, a browser child enters
the cache directory, checks its device and inode against the pin and closes
every inherited descriptor except its private broker socket. The child
retains that working directory for entry opens, same-directory renames and
opening the index directory. The broker still checks each request and
uses the resulting descriptors for removal. A timed-out operation kills
and reaps the child. Releasing the grant closes the channel and reaps it.
The network worker owns Simple Cache. The browser sends keys, metadata and
body bytes or sparse ranges over the same bounded storage channel as downloads.
The worker reads, replaces, evicts and clears entries and keeps
`index-dir/the-real-index` by absolute path through the broker. The browser
retains partition selection, validation policy and in-flight coordination.
Local transport keeps the in-process cache and directory-relative index removal.

The plain HTTP process restart test moves the pinned directory after each
candidate startup and puts a decoy at the old path. The broker verifies the
directory when granting access. Reads, clearing and publication continue in
that directory after the move. The broker reaches files inside `index-dir` by
path, so a moved cache directory keeps no index and Chromium restores one from
the entry files. Each shutdown leaves the decoy untouched and
the test restores the original path before reopening. The first response must
survive a restart without an origin request. After clearing, only the second
response survives. The sandbox probe also checks that an index directory
symlink cannot redirect removal.

The committed-document resource API shares the profile disk cache with navigation.
Buffered GETs use the committed document's schemeful partition. Cached responses
go through the current resource access policy, and cache hits do not reapply
`Set-Cookie` or transport-security response side effects. Revalidation merges the
304 before resource access checks and retains the encoded body. The browser
queries the network cookie owner for the resource's SameSite context and partition
when available. The worker checks that snapshot against the outgoing cookie
header before using its validators. A changed snapshot triggers an unconditional
network request.

The Simple Cache backend uses Chromium's age-and-size score and its 95% and 90%
byte watermarks with the service's 32 MiB disk budget. Associated stream files
evict together. There is no entry count limit, and each entry counts in whole
256-byte blocks, as in Chromium. A torn entry
fails the stream checks and an origin refill can replace it.

Last use is kept in Chromium's index, in its format. The network sandbox denies
`utimensat`, so file access times cannot carry it. Manganese trusts an index no
older than the cache directory, as Chromium does, and falls back to access times
otherwise. A cache hit, a write and a removal each republish the index, keeping
Chromium's priority hint for main-frame documents and shared resources. A
recently used entry with that hint scores a tenth as much for eviction.
Mutations remove the index first, so an interrupted one leaves Chromium to
restore it from the surviving streams. Manganese also writes Chromium's `index`
marker file: Chromium would otherwise create it on first open and judge the
index stale. Manganese does not set the priority hint on its own documents.
Publishing rewrites the whole index, so a hit costs time proportional to the
entry count. Manganese sizes an entry by its files, while Chromium's index
counts a header, key and footer for each of three streams until it restores
from disk.
The [frozen profile witness](../oracle/harness/http-cache-profile/witness.py)
exercises the document and resource API in both writer orders and both candidate
transports. It checks the origin sequence and response bodies for two documents,
gzip resources, Vary selection by language and cookie, 304 revalidation, and the
recovery of a torn stream while the index is damaged. In a 32 MiB cache both
writers evict the older of two large entries and keep an older small one. With
either writer, the other browser adds a resource beside 300 small entries without
evicting any, and both count 256-byte blocks when a write reaches the high
watermark. `Network.clearBrowserCache` removes a cached document and resource,
leaves the profile cookie, and the other browser refetches both after reopening.
The recency cases write two large entries, hit the older one again after the
younger one was used, then fill the cache. In every split of writer, hitter and
evictor between the browsers, both evict the younger entry. A further case
checks that Manganese keeps a Hydrogen main-frame document over a newer resource.
[Chromium Simple Cache eviction](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/net/disk_cache/simple/simple_index.cc)

Run the witness with the verified Hydrogen executable. If the worktree path
would exceed Hydrogen's singleton socket limit, give its scratch directory a
short path under `$HOME/.s/`. Chromium aborts requests in flight with
`ERR_NETWORK_CHANGED` when a host interface appears or disappears, as container
starts do. On such a host, run the live cases in a private network namespace by
prefixing the command with
`unshare -Urn sh -c '/sbin/ip link set lo up && exec "$@"' sh`.

```sh
MANGANESE_FROZEN_BROWSER=/absolute/path/to/browser/chrome \
  cargo test --locked --offline --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test browser_session disk_cache_hands_off_documents_and_resources_with_recovery -- --ignored --exact
```

Run all ten disk cache cases with the extracted `hydrogen-r2-amd64` executable.

```sh
MANGANESE_FROZEN_BROWSER=/absolute/path/to/browser/chrome TMPDIR="$HOME/.s" \
  cargo test --locked --offline --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test browser_session disk_cache_ -- --include-ignored --test-threads=1
```

The plain HTTP restart witness launches Hydrogen with `--no-sandbox` on the native host.

The HTTPS restart witness runs the pinned browser with a private trust root in a disposable
container. Both writer orders reuse the same profile and cache. The first load verifies the
certificate over SOCKS. The next load reads from disk with zero transfer bytes and no new
SOCKS connection or GET. Both browsers preserve the body, HTTP/1.1, the TLS version and cipher,
and the exact verified certificate chain. Certificate transparency is `unknown` after restart.
The complete-response witness with `--http2` verifies both writer orders and sees only the
original stream. The candidate's gzip HTTP/2 restart test exercises both internal transports.
The HTTPS disk reader supports complete responses with a zero certificate status and TLS 1.2
or 1.3. Full certificate-detail event parity remains open.
[Chromium response metadata](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/net/http/http_response_info.cc)

```sh
python3 -B oracle/harness/http-cache-tls/witness.py "$BROWSER_ROOT" --candidate "$DOCUMENT_SERVICE"
python3 -B oracle/harness/http-cache-tls/witness.py "$BROWSER_ROOT" --candidate "$DOCUMENT_SERVICE" --candidate-first
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test cdp_delivery an_encoded_h2_document_keeps_its_verified_chain_after_restart
```

Run `python3 -B oracle/harness/http-cache-tls/appliance_lifetime.py "$BROWSER_ROOT" "$DOCUMENT_SERVICE"`
to check the appliance mount lifetime. The writer and reader run inside the appliance
container. Each of the four Hydrogen/Manganese pairings returned the exact HTTPS
document with one origin request across two browser launches. Replacing the
container retained the profile, mounted a fresh `/tmp` and produced a second
origin request. The witness checks that `/tmp/cache` is populated and resides
on a different device from the profile. This case uses HTTP/1.1.

The frozen sparse-range witness starts with a 206, reopens the range on disk, and
fetches a disjoint range. An overlapping request fetches only its missing interval
with `If-Range`. A full GET validates the contiguous cached prefix with `If-None-Match`
and fetches the tail with `If-Range`. The witness checks five origin requests, the
exact response bodies and sparse record offsets, checksums, and bytes. The Rust
Simple Cache codec reads the version-9 sparse file in logical offset order and
accepts the pinned 206 metadata. It publishes stream zero last on replacement.
Both live transports match this origin sequence and serve the exact reconstructed
body. The mixed run starts with a Hydrogen entry, reads and extends it in Manganese,
and completes it in Hydrogen after another restart. DevTools sends the Range header
before or after `Network.enable` and clears it through `Network.disable`. The live
sparse path covers complete unencoded intervals with a strong ETag. Over trusted HTTPS
with HTTP/1.1, the `--sparse` witness verifies both writer orders, the served certificate
chain and the exact network intervals and on-disk bytes. Encoded intervals remain open.
[Chromium sparse file format](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/net/disk_cache/simple/simple_entry_format.h)

```sh
scratch=$(mktemp -d "$PWD/.work/tmp/http-cache-range-XXXXXX")
python3 -B oracle/harness/http-cache-range/witness.py "$scratch" --frozen-browser "$BROWSER/chrome"
MANGANESE_FROZEN_BROWSER="$BROWSER/chrome" \
  cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test browser_session disk_cache_reopens_sparse_ranges_in_both_transports
python3 -B oracle/harness/http-cache-tls/witness.py "$BROWSER_ROOT" --sparse --candidate "$DOCUMENT_SERVICE"
python3 -B oracle/harness/http-cache-tls/witness.py "$BROWSER_ROOT" --sparse --candidate "$DOCUMENT_SERVICE" --candidate-first
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test cdp_delivery a_sparse_https_document_fetches_only_the_missing_interval_after_restart
```

The truncated-response witness closes a cacheable HTTP 200 after 64 KiB of a
256 KiB body. The initial navigation reports `ERR_CONTENT_LENGTH_MISMATCH`, and
the stored stream retains the prefix, full entity length and truncated flag.
After restart, both browsers probe the next byte with `If-Range` and fetch the
tail when the strong ETag still matches. A changed ETag returns the new full body
on the probe. The next restart serves the complete response from disk without an
origin request. Both Manganese transports pass with either writer order and in
candidate-only runs. The execed child sends the prefix over the bounded cache
channel only for an eligible request ending in a content-length mismatch. The
live recovery path covers unencoded responses with `Accept-Ranges: bytes` and
a strong ETag. The trusted HTTPS HTTP/1.1 witness passes both writer orders with
unchanged and changed ETags. Recovery returns the verified chain and the live TLS
details. The final disk hit preserves the chain and reports certificate transparency
as `unknown`. The in-process HTTPS test exercises the same recovery path.

```sh
MANGANESE_FROZEN_BROWSER="$BROWSER/chrome" \
  cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test browser_session disk_cache_recovers_truncated_documents_in_both_transports
python3 -B oracle/harness/http-cache-tls/truncated_witness.py "$BROWSER_ROOT" --candidate "$DOCUMENT_SERVICE"
python3 -B oracle/harness/http-cache-tls/truncated_witness.py "$BROWSER_ROOT" --candidate "$DOCUMENT_SERVICE" --candidate-first
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test cdp_delivery a_truncated_https_document_resumes_with_a_verified_connection_after_restart
```

Add `--changed` to either HTTPS command to replace the ETag and entity on the probe.

The [abrupt browser death witness](../oracle/harness/http-cache-crash/README.md) tests
two kill points on plain HTTP. Both Manganese transports and Hydrogen re-fetch after
the browser dies with the origin held open mid-body. A kill after CDP completes the
response and returns its body leaves an entry that all three paths reopen without
an origin request. Both browsers confirm the same 65,536-byte mid-body prefix
through CDP streaming before the interrupted kill.

The [encoded partial-response witness](../oracle/harness/http-cache-encoded-partial/witness.py)
checks plain HTTP range and restart behavior. A Range request advertises `identity`.
Hydrogen and Manganese reject both a full gzip member and an encoded prefix in an
unsolicited gzip 206 before publishing the response head. Neither creates a cache
entry. The HTTP/2 regression checks the same failure in both Manganese transports.
A truncated gzip 200 reports `ERR_CONTENT_LENGTH_MISMATCH` and leaves no entry.
The next launch sends an unconditional GET, saves the full encoded stream, and
serves the exact decoded entity. Both browsers can read the resulting disk entry.
[Chromium response coding check](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/net/http/http_network_transaction.cc)

### Live document content

For an unencoded network document, `Network.dataReceived` reports bytes as the
transport receives them. `Network.streamResourceContent` returns all bytes received
so far and adds base64 data to later notifications for that DevTools session. The
reply and data notifications follow the order in which the session observes them.
After a truncated transfer, the retained prefix is still readable. A successful
transfer uses `Network.getResponseBody` for completed capture.

Four synchronized cases compare Hydrogen with the in-process and execed network
transports. The execed role waits for the browser to handle the response head,
then sends bounded data frames using the same body it hands to the document
consumer. Compressed, cached and non-document streaming remain open.
[Stream witness](../oracle/harness/network-stream-content/README.md)

```sh
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test browser_session document_content_streams_while_the_origin_connection_is_open
```

### Document downloads

Run `make box BOX=downloads` on Threadripper with the verified Hydrogen root at
`.work/tmp/browser-roots/0103d7fd…/browser` or supplied as `BLINK_HYDROGEN`.
The box starts Hydrogen with a disposable profile and download share and runs the
same CDP fixture through the local and process-backed navigation services. It
checks download identity, event opt-out, terminal progress, file bytes, retry
headers, and History state, interruption reason and byte counts. The documented
bootstrap commands below replay crash checkpoints with native and trusted TLS
profiles.

The `browser_session` download test uses the same CDP and HTTP fixture as the frozen guest.
For the guest run
`python3 -B oracle/harness/devtools-endpoint/document_download.py DOWNLOAD_SHARE --bctl-session NAME`
with its host-mounted downloads directory and access to the loopback fixture.
Use an isolated share: the test replaces `résumé.txt` and `recovered.bin` and leaves a GUID-named file.
Eight attachments exercise named downloads, replacement, gzip with GUID naming, denial, the headless default,
a transfer held open across target closure, a short response whose retry receives 404, and
explicit cancellation while the origin is waiting. The debugger receives a canceled terminal
event before the peer is released. An unknown GUID returns the frozen invalid-parameters
error. Canceling a completed download preserves its file.
The client reads each published file from the share and matches its bytes and final progress.
The assembly decodes compressed transfers from a private staging file before publishing.
The separate HTTP/2 test receives the attachment in two DATA frames.

Five interrupted HTTP/1.1 fixtures compare automatic download recovery in the same client.
The frozen browser and candidate send a byte range and If-Range for a strong ETag or an
old Last-Modified date. A weak ETag causes a full GET. A 206 supplies the missing suffix,
and a 200 carrying a different representation replaces the entire staged file. Both peers
request identity encoding on recovery. Five unsuccessful retries exhaust the budget and
leave the existing file intact.

The persisted History checks cover user and policy cancellation (state 2,
reason 40), a 404 on automatic recovery (state 4, reason 33), and a completed
recovery after a content-length mismatch (state 1, reason 38). The
shutdown checkpoint test separately checks reason 41. A failed explicit Resume
keeps its checkpoint, including when a range response cannot be accepted.

The [download restart witness](../oracle/harness/download-restart/witness.py)
starts Hydrogen with a disposable profile and verifies the bytes already written before
closing it. A clean close removes the partial, leaves a canceled History entry, and
offers Retry after reopening. Retry starts a full GET with a new GUID. In the native
host SIGKILL run, the partial survived and History had no entry at restart. Hydrogen
offered Resume and kept the original GUID, issuing a full GET with identity encoding
when the retained offset was zero or the entity had no strong validator. After a
nonzero offset and strong ETag reached disk, Resume sent `Range` and `If-Range` and
accepted the matching 206 suffix. It made no automatic request in the five-second
observation window.

Run `host_abrupt.py BROWSER_ROOT --hold 12 --mutation short`, `extra` or `alter`
to compare the reopened partial. With a strong ETag and a saved 131,072-byte
offset, a short file triggers a range request followed by a full GET and records
reason 13. Extra bytes beyond the offset are discarded. A changed byte inside
the retained prefix survives when the crash record has no hash. All three runs
kept the original GUID.

The [profile handoff capture](../oracle/harness/download-profile-handoff/capture.py)
collects a native checkpoint from the verified browser extraction. The
`profile-downloads` handoff tests reopen a copy of that database, update a
checkpoint without changing the other shared clients, and let Hydrogen reopen it.
Hydrogen also opens a fresh database created by the Rust owner. The host-run tests
use `--no-sandbox` with isolated profiles and shares.

The `downloads_reopen_after_sigkill_and_cancel_on_browser_close` assembly test
runs the browser owner with each transport. The peer holds the HTTP/1 response after
131,072 bytes. The test waits for the durable checkpoint, checks the file and
checkpoint after SIGKILL, then reopens the database using the Rust owner. A separate
`Browser.close` run removes the partial and checkpoint and writes the canceled
History row before exit, even though the origin is still waiting. It checks state
2, interruption reason 41, the retained total and validators, zero received bytes,
and the original URL chain. Hydrogen reopens the Rust-written row as Canceled with
Retry enabled.

Both candidate transports reopen the canceled profile, reject that GUID through
`NavigationService::resume_download` and send no request. Starting a new
download of the original URL produces a full GET, a new GUID, the exact file
and a completed History row alongside the original canceled row. This uses the
existing service navigation action. The renderer's Retry button remains an M6
binding.

The browser owner exposes `NavigationService::resume_download` for explicit Resume.
The restarted browser copies the checkpoint's original start time, tab URL,
MIME type and original MIME type into History. The witnesses compare these
fields directly with the saved native record.
Both transports preserve the original GUID and issue the expected requests for a
durable strong validator, a zero offset, a weak validator and the three partial-file
mutations. A range request stops at a redirect. A full request follows a same-origin
redirect and records the resulting URL chain. Failed range and unsafe staging-file
attempts leave the checkpoint available. Dropping the waiting call closes the origin
connection and preserves the checkpoint.
[Native redirect witness](../oracle/harness/download-restart/redirect_resume_linux.py)

Before publishing a completed file, the owner synchronizes the staged contents and
stores the final byte count and SHA-256 in the native checkpoint. Retrying after an
interrupted publication checks the saved staging or final file against that digest.
The `a_published_download_is_reconciled_after_the_history_write_fails` test prevents
the History insert after rename, kills the browser, and checks recovery without a
second origin request. It tests both saved filenames and a changed-file control.

`appliance_abrupt_linux.py BROWSER_ROOT --capture` kills the frozen Chromium process
with its verified executable and isolated network and mount namespaces. It copies the
crashed profile and actual `/home/browser/Downloads` share before restarting. Set
`MANGANESE_NATIVE_DOWNLOAD_CAPTURE` to the copied `capture` directory and run
`both_transports_resume_a_frozen_hydrogen_download_in_its_profile` with `--ignored` to
replay it through the candidate. The witness's `--resume-capture` mode reopens a
process-backed Rust capture in sandboxed Hydrogen and resumes its original GUID.
The repeatable Rust capture command is `candidate_checkpoint.py NETWORK_ROLE_WITNESS
process OUTPUT_DIRECTORY --capture`. These interop runs cover an unencoded HTTP/1.1
attachment with a strong ETag. Downloads UI actions, renderer upload bindings
and candidate operation in the final appliance remain open.
[Appliance crash witness](../oracle/harness/download-restart/appliance_abrupt_linux.py)

`tls_appliance_restart_linux.py BROWSER_ROOT --protocol h2 --capture` records a
trusted H2 restart. Use `--protocol http/1.1` for the other TLS transport. The
capture includes its test anchor, served chain and original profile. Set
`MANGANESE_TLS_DOWNLOAD_CAPTURE` to that directory and run
`both_transports_resume_a_verified_https_download` with `--ignored`. Both candidate
transports recover the original GUID and exact file from each native capture. The
origin checks ALPN, Range, If-Range and identity encoding on the resumed GET. The
same peer with the candidate's test anchor omitted fails certificate verification
before any HTTP request and leaves the partial intact. The native and candidate
witnesses use the same controlled peer and its private CA.
[Trusted restart witness](../oracle/harness/download-restart/tls_appliance_restart_linux.py)

At `05cc5e2`, each trusted process run correlated the one submitted Resume
with its native factory start. To compare the request separately, build
`make cert-verify-harness`, save the binary output of
`.work/tmp/cert-verify/oracle --dump-resume-request`, and point
`MANGANESE_RESUME_REQUEST_REFERENCE` at that file when running the
`download_resume_factory_preserves_range_and_fetch_metadata` library test.
The candidate matched all 1,336 bytes of the pinned Chromium serializer's
ResourceRequest. The browser witness explicitly submits the saved GUID.
Driving this operation by clicking Resume in the candidate requires
the downloads UI.

The same fixture compares declared media types and dispositions. It checks the difference
between navigable documents and downloads, explicit filenames on inline PDF responses,
extension selection from a URL with a query, unknown disposition types, HTTP mail archives,
and structured JSON types. It also covers quoted and escaped names, UTF-8 and Latin-1 extended
names, duplicate parameters, percent escapes, and path separators.

Both transports sniff every navigation response as Chromium does, whatever the download
behavior (`mime_sniffing.rs`, ported from `net/base/mime_sniffer.cc`). Unknown or missing
types, `text/plain`, `application/octet-stream`, the XML types and the Office types are
sniffed over at most 1,024 decoded bytes, and the response head waits for the answer, even
for a named attachment. `X-Content-Type-Options: nosniff` and other declared types publish
the head at once. Compressed responses are decoded to fill the window, and downloads still
receive the wire bytes. Cached and revalidated responses are sniffed from their stored
bodies. A download that the browser refuses can still leave bytes in the HTTP cache.
Both transports retain a finished response for replay or a resumable, unencoded prefix
for validation with `Range` and `If-Range`. The amount retained depends on how much data
arrives before cancellation. Manganese reads the available bytes and abandons the response
when the next read would wait for the peer. An abandoned HTTP/2 body resets its stream with
`CANCEL` and leaves the session available for a later request. A download with a non-2xx
status fails the navigation with `net::ERR_INVALID_RESPONSE`.

The box compares these rules live (`document_sniffing.py`) on a seen and a holdout corpus:
the navigation reply, the response MIME type and cache flag, the suggested filename, origin
request counts, whether the head arrives while the body is held, and the History MIME types
of downloads with and without a download policy.
The compressed cases also run over verified TLS with HTTP/1.1 and HTTP/2, and each response's
protocol is compared. The harness's `*.example.io` leaf selects the protocol and case from the
server name, so its small HTTP/2 peer decodes no request headers.
The TLS H2 assembly splits a PDF signature across frames and verifies the filename and bytes.
The frozen build excludes the PDF viewer.

The box also runs the buffered and streamed document-resource upload APIs in both transports.
The buffered test checks the POST body from Hydrogen's form capture, its content type and
length, and the response. The streamed tests use Hydrogen's lengthless H2 capture and cover
preflight, redirect, early response, cancellation, and a sibling request during an open upload.
The live Hydrogen fixture exercises the same form encoding. CDP file selection, file-backed
blobs, page forms and the Downloads UI still need their Blink bindings. Final candidate
appliance operation needs its own qualification. Video and AVIF remain parked under the owner pause.

A download that no policy keeps still leaves a canceled History row with no paths and an
unjudged danger type. Before any `Browser.setDownloadBehavior`, the row names the requested
URL as its tab; afterwards it names the last committed page.
`refused_download_history_matches_frozen_navigation` compares whole rows with Hydrogen over
both transports, then opens each browser's History in the other:

```sh
MANGANESE_FROZEN_CHROME=/absolute/path/to/browser/chrome \
  cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test browser_session refused_download_history -- --ignored --test-threads=1
```

On the old fixture, Hydrogen recorded the same close-delimited response with either zero or
eight total bytes. The History witness now sends enough bytes to sniff the type and
withholds the end of each lengthless or encoded response until the browser cancels it.
It still compares `total_bytes` and the rest of the row exactly.

`refused_download_bodies_match_frozen_navigation` uses a live origin to compare TCP
abandonment, cache hits and range requests on repeat visits, navigation replies, Browser
and Network events, and History rows. It also allows a previously refused download and
checks the published file. Run it the same way as the History test, substituting
`refused_download_bodies`. On Threadripper run both tests with `TMPDIR=$HOME/.s` under
`unshare -Urn sh -c '/sbin/ip link set lo up && exec "$@"' sh …`.

For large refused bodies, the first cache validation offset depends on when
cancellation reaches the body reader. The exact live comparison uses small fixtures
with repeatable offsets.
The scripted HTTP/1 test `an_available_refused_body_is_read_past_two_mebibytes_before_stalling`
verifies that Manganese reads all 3,800,000 ready bytes before it reports abandonment.

Without a download policy Hydrogen does not refuse a `.crx` download: it hands it to its
extension installer, which saves the file under the user's download directory and completes
the row. The invalid packages the harness serves are gone afterwards. Manganese has no
extension installer and refuses the download, recording the extension type only for generic
`application/octet-stream` bytes. Hydrogen also types some other declarations, such as
`foo/bar` and `application/msword`, as extensions; Manganese keeps those as declared.

The `a_reopened_browser_recognizes_the_guid_of_its_completed_download` assembly test starts
two browsers on one profile. The second browser recognizes the completed download after restart
and returns the frozen error for an unknown GUID. For bidirectional profile qualification, set
`MANGANESE_DOWNLOAD_HISTORY_SEED` to a stopped frozen browser's History file and
`MANGANESE_DOWNLOAD_HISTORY_GUID` to a terminal GUID from that profile. The test copies the seed,
checks its GUID, saves a new real download and prints the new profile path and GUID with
`--nocapture`. Put its `Default/History` in a fresh guest profile volume and run
`python3 -B oracle/harness/devtools-endpoint/document_download_history.py --read-only --guid GUID --bctl-session NAME`.
The December 1 comparison preserved all 187 original download rows, their URL chains and all
visit rows. The frozen browser recognized the Rust-written item. New profiles create the 39
application table and index statements from the frozen version-70 schema plus the meta table.

`make https-h2-upload-replay` verifies the same buffered POST bytes across REFUSED_STREAM,
GOAWAY(NO_ERROR) and HTTP_1_1_REQUIRED recovery. The peer records each complete body before
rejecting its HTTP/2 stream. An EOF after the upload reports `ERR_CONNECTION_CLOSED` on the
original connection in both the browser and assembly.

`make https-h2-transfer` captures the frozen browser's terminal CDP `encodedDataLength` and the
response frames that produced it. Chromium counts the final frame of each header block and the
nine-byte frame header plus unpadded payload for each DATA frame. The three pinned replies all
deliver a 40-byte body. A single HEADERS frame yields 111 bytes with plain or padded DATA, while
splitting the block across HEADERS and CONTINUATION yields 105. The assembly replays those exact
frames through verified TLS and uses Smolith's per-stream counts for CDP completion.

The `http2` box remains the source evidence for the initial profile; this client is the live
implementation R1 C adds.

The first witness needed no change to any accepted crate; routing it through `socks-egress` changed
only `http1`'s dial seam. The APIs it consumes:

- `devtools-endpoint`: `Endpoint::start`, `Endpoint::local_addr`, `launch::config`,
  `launch::registry`, `SequenceIds::new`, and `ProtocolSource::Bytes`. No endpoint API was exposed
  or extracted; shutdown is the existing `Drop` behaviour.
- `runtime`: `Deadline::controlled`, `DeadlineTrigger::fire` and `Deadline::wait`. The controlled
  deadline was used as published by the runtime box; no cancellation future or task API was added.
- `http1`: `PreparedRequest::new`, `client::send`, `SendError::Connect`, `Connected`,
  `Response::next_chunk`, `RequestInfo`, `RequestUrl::parse`, `ConnectionVerdict::default` and the
  public `SocketLiveness` trait. The `Spawn` argument of `client::send` is the seam that lets an
  assembly own the connection task; its dial argument is async and fallible and receives the
  request's `Destination`, so the assembly can only dial through the egress connector.
- `socks-egress`: `SocksConnector::new`, `SocksConnector::connect`, the `RelayDialer` trait (the
  assembly's dialer counts and retains relay sockets), `Tunnel`, `Destination` and
  `ConnectError::net_error`; the deadline timer is h12tiny-core's `AsyncIoTimer`.
- `tls-client`: `BrowserTls::new`, `BrowserTls::connect`, `CertificatePolicy::new`, `TrustEntry`,
  `TlsStream::negotiated_protocol`, `NextProto`, `TlsFailure` and `NetError`. The fixture origin uses
  the rustls fork's server side with rustls-graviola directly.
- `h2-client`: `connect`, `Profile`, `RequestPriority`, `Client::request`, `Client::request_with_priority`, `Response::next_chunk`, `Response::trailers`, `Connection`, `Error` and `ErrorKind`. The assembly spawns the connection on
  its own executor and drops a response to cancel its stream.

The shared-file changes are the `Cargo.lock` entries for the assembly, `h2-client`, `socks-egress`
and the vendored h12tiny-client and laputa-h2-futures-lite crates; `Cargo.toml` already includes
`crates/*` as workspace members. The parent integrates lock changes serially.

### Offline document adblock

The document service can load Hydrogen's pinned offline filter bundle through
`NavigationProfile::adblock_seed`. It reads `Default/Preferences`, applies `adblock.enabled`,
selects the default bundled sources and profile overrides, and compiles their desktop rules
using adblock-rust 0.13.2 and the browser's public suffix data. The request path consults the
filter before accessing the cache or opening SOCKS. The top-level witness sees zero relay
requests with filtering on and one origin GET with it off.

Fetch and verify the bundled filter archive named by `adblock_inputs.adblock_filters` in
`oracle/build/config/inputs.lock`. Extract it into an empty directory and point
`MANGANESE_ADBLOCK_SEED` there. Run:

```sh
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test initial_document hydrogen_seed_controls_live_document_egress -- --include-ignored
python3 -B oracle/harness/devtools-endpoint/document_adblock_frozen.py \
  /absolute/path/to/browser/chrome .work/tmp
```

The native Hydrogen r2 witness waits for its first filter generation to be installed.
It verifies the same document decision and checks the appliance no-cors URL against a
loopback SOCKS recorder. The candidate test requests that URL in `NoCors` mode from a
committed document. Both paths send zero ad connections with filtering on and one with
it off. The candidate uses its browser resource service. Contract 6.4 still needs the
renderer Fetch binding. Resource redirects, regional selection, CNAME, scriptlets,
cosmetic filtering and embedding the bundle into the final binary remain open.

### Navigation referrers

The document service applies the accepted Fetch referrer policy to referrers supplied by
`Page.navigate`. The SOCKS origin observes the whole HTTP/1 header sequence, including
`Referer` after `Accept` when policy allows it. The fixture checks same-origin sanitation,
cross-origin reduction, explicit policies, HTTPS downgrade and a redirect that cannot restore
a stripped path. An invalid CDP policy fails before any origin request.

```sh
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test browser_session navigation_referrers_use_the_frozen_wire_policy
probe=$(mktemp -d .work/tmp/navigation-referrer.XXXXXX)
python3 -B oracle/harness/devtools-endpoint/document_referrer.py \
  "$probe" /absolute/path/to/browser/chrome
```

### Cross-origin response checks

`cargo test --locked --target x86_64-unknown-linux-musl -p net-policy --test cors`
exercises Chromium's access checks and parses the received preflight allow lists. The
native Hydrogen r2 witness confirms that a wildcard origin permits omitted credentials,
refuses included credentials, and that a denied preflight prevents the actual request.
Hydrogen permits `Authorization` through the wildcard allow-headers list in the frozen
uncredentialed profile. The same case must name `Authorization` when the Chromium
non-wildcard request headers feature is enabled.

```sh
python3 -B oracle/harness/devtools-endpoint/document_cors_frozen.py \
  /absolute/path/to/browser/chrome .work/tmp
```

The frozen witness runs the renderer Fetch API against loopback origins. The Rust `resource_fetch`
tests drive the same fixture through `fetch_cors_resource`. A denied preflight sends no actual
request. HTTP/1 and H2 reject a disallowed response at the head, including when the origin
leaves its body unfinished. A successful preflight also completes from its head. Separate tests
cover negotiated H2, cancellation during preflight and credentials that control cookie reads and
writes.

`NavigationService::fetch_document_resource` identifies the initiator by committed frame and
loader. It derives the top-level cookie partition and SameSite decision from that document and
shares its browser profile jar. Replacing the document invalidates the old loader. Closing the
page cancels a pending resource and releases its socket. A cross-origin `NoCors` response is
opaque, and `SameOrigin` rejects a cross-origin URL before connecting. Basic and CORS responses
expose the permitted ordered fields and never expose cookie-setting fields. The service uses
default cookie settings. Loading profile content settings, renderer integration and preflight
cache invalidation from debugger controls remain open.

The browser worker reuses successful preflights within the same top-level site, initiator and
canonical request URL. The trace checks repeated requests, a change to included credentials, and
immediate expiry with max-age zero. Cache tests use an explicit monotonic clock. On overflow,
Manganese evicts the oldest ten insertions. Chromium chooses ten adjacent entries at random.

```sh
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch --test resource_fetch
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test initial_document document_resource -- --include-ignored
python3 -B oracle/harness/devtools-endpoint/document_cors_frozen.py \
  /absolute/path/to/browser/chrome .work/tmp --preflight-cache
```

### EventSource

`NavigationService::open_event_source` opens a GET stream for a committed
loader. The document worker applies the resource origin, cookie, redirect, and
transport policies before it accepts a response body. Bounded channels deliver
bytes to the parser as they arrive. Closing or replacing the document, or
dropping the stream, cancels the connection and any pending reconnect.
Manganese limits an unfinished record to 2 MiB of buffered input and closes
the connection when the limit is exceeded.

Run `cargo test --locked --offline --target x86_64-unknown-linux-musl -p
asm-headless-fetch --test initial_document event_source_` for the local and
separate network transports. The relay holds an HTTP/1.1 response open until
the consumer receives a complete event. A reconnect goes directly to the final
redirect URL, carries the UTF-8 event ID and stops at HTTP 204. The tests cover
rejection of a cross-origin stream, cancellation on page close, and delivery
over verified HTTP/2 before END_STREAM, followed by the origin observing a
cancellation reset.

Run `MANGANESE_FROZEN_CHROME=/path/to/verified/chrome python3 -B
oracle/harness/event-source/witness.py` for the frozen browser parser and retry
comparison. It checks the GET headers, events delivered before EOF, the
reconnect IDs, and invalid, reset and maximum retry values. The compressed
fixture checks gzip, deflate, Brotli and Zstd before EOF and across reconnects,
including ambiguous raw deflate and five nested gzip layers. The assembly tests
both transports and an HTTP/2 stream. The renderer binding remains open.

### Resource redirects

The resource service follows redirects on the original document lifetime and deadline. The
loopback trace compares a 302 that turns POST into GET with a 307 that preserves its upload.
Crossing an origin removes `Authorization`. A second origin change taints the request's
origin and sends `Origin: null`. A cross-origin no-cors chain stays opaque when it returns
to the initiator. `SameOrigin` and the error redirect mode prevent the second request.
Manual mode returns an opaque redirect without exposing its location.

The browser applies CORS, cookies, and authenticated HSTS before it decides
whether to read the redirect body. The frozen HTTP/1 witness holds an old body
until Follow, Manual, or Error reaches its result. It repeats the comparison
with a truncated body and checks missing, empty, malformed, and duplicate
`Location` fields.

The local and process-backed candidate tests exercise held and truncated
redirects through HTTP/1 and HTTP/2. One pooled H2 connection carries three
requests. The abandoned redirect resets stream 3 with CANCEL, the follow-up
uses stream 5, and stream 1 delivers its complete body across both requests.

```sh
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test initial_document document_resource_redirects_match_the_frozen_fetch_trace
cargo test --locked --offline --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test resource_redirect_head
python3 -B oracle/harness/devtools-endpoint/document_resource_redirect.py \
  /absolute/path/to/browser/chrome .work/tmp
```

### HTTP Strict Transport Security

The document and resource services share dynamic HSTS rules. They learn the first
`Strict-Transport-Security` field from an authenticated HTTPS response head and apply the
rule before request policy, cache lookup and SOCKS. A plaintext response cannot install a
rule. Tests cover a later HTTPS upgrade, a resource load sharing the document's rule, and
removal with max-age zero.

```sh
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch --test initial_document hsts
MANGANESE_FROZEN_CHROME=/absolute/path/to/browser/chrome \
  cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch --test browser_session hsts -- --test-threads=1
python3 -B oracle/harness/devtools-endpoint/document_hsts.py .work/tmp \
  --frozen-browser /absolute/path/to/browser/chrome
```

The frozen probe uses a preloaded hostname whose connection is refused by the loopback
SOCKS recorder. Its CDP 307, headers and retained loader match the candidate's dynamically
learned upgrade.

With a profile, dynamic rules use Hydrogen's version-2 `Default/TransportSecurity` file.
Learning a rule queues an atomic replacement, and browser shutdown waits for the pending
write. Startup stops before sending requests if the file cannot be read or decoded safely.
The restart fixture learns a rule through verified TLS and observes it after reopening in
Manganese and Hydrogen. For the reverse direction, frozen Hydrogen writes a separate
profile through its network diagnostics page. Manganese reopens that profile and both
directions send only the upgraded destination to their respective loopback SOCKS peers.

The assembly also accepts the pinned Chromium 156.0.8078.79 preload snapshot. The
release-input lock identifies the Chromium source bytes and license. OCI generation
`593c7d7e24d098cbdc05e3b9` passed anonymous digest and size readback for both. The assembly
verifies the digest before loading the table. The frozen browser reports its preload
build time as 2026-10-28 20:20:02 UTC. Both implementations use the 70-day lifetime
from that timestamp. The native comparison covers exact and inherited matches and
negative controls with both browsers' default features. A preloaded host makes one
HSTS redirect and never falls back. A host without a rule is upgraded and returns to
HTTP. The release build still needs to embed the snapshot.

```sh
MANGANESE_HSTS_PRELOAD=$(scripts/artifact fetch transport_security_state_static.json)
export MANGANESE_HSTS_PRELOAD
MANGANESE_FROZEN_CHROME=/absolute/path/to/browser/chrome \
  cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test browser_session hsts_static_preloads -- --ignored --test-threads=1
```

### Automatic HTTPS navigation upgrades

The document service attempts HTTPS for public HTTP destinations on the default
port. It keeps the loader across the two `HttpsUpgrades` redirects and makes a
failed attempt provisional until a response or fallback is chosen. Every network
failure except a local block returns the navigation to the original HTTP URL
without an interstitial, as does a redirect back to an already upgraded URL. The
three-second navigation timer does the same for a stalled TLS peer or a debugger
pause that is never answered. A failed attempt grants the exact host a
15-day allowance and later use renews it. HSTS remains mandatory even when
an allowance exists. The default storage partition uses Chromium's
`profile.content_settings.exceptions.http_allowed` in `Default/Preferences`.
The two browsers reopen each other's allowances and skip the TLS attempt.
An unreadable Preferences file leaves the new allowance in memory and retains
the original file.

A refusal the server sends over a working HTTPS connection is not a fallback
trigger: a failed or canceled authentication, an unsupported scheme, an empty
4xx or 5xx response and a failed attachment all end the upgraded navigation
there. A 407 from the origin is a network failure and returns it to HTTP.
`authentication_after_https_upgrade_matches_frozen_navigation` compares these
over trusted TLS, whose CA and leaf sit beside the harness.
`certificate_transparency_compliance_matches_frozen_navigation` compares live
CDP `certificateTransparencyCompliance` against frozen Hydrogen at the current
wall-clock time over both transports using the same harness CA and leaf.

The frozen comparison covers initial and repeated navigation after a failed
upgrade, a stalled TLS peer, a peer that answers TLS with plain HTTP, an
untrusted certificate, explicit HTTPS, non-default ports, unknown registry
suffixes, a single-label address, loopback and public and reserved addresses.
Both browsers use one loopback relay and send identical address sequences. The
document interception comparison below covers the debugger-failed, redirect-loop
and unanswered-pause triggers. Each comparison runs the in-process and
network-process transports.

```sh
MANGANESE_FROZEN_CHROME=/absolute/path/to/browser/chrome \
  cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test browser_session automatic_https_upgrade -- --ignored --test-threads=1
MANGANESE_FROZEN_CHROME=/absolute/path/to/browser/chrome \
  cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test browser_session automatic_https_fallback_allowance -- --ignored --test-threads=1
MANGANESE_FROZEN_CHROME=/absolute/path/to/browser/chrome \
  cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test browser_session certificate_transparency_compliance_matches_frozen_navigation \
  -- --ignored --exact --test-threads=1
```

### Parallel service checkpoint investigation

Two local musl aggregate logs recorded failures at the service checkpoint.
`service-checkpoint-headless-fetch.log` ended at 13:31:24 UTC on 2026-12-02
and reported a 112.01-second browser-session run. Its failures were
`a_published_download_is_reconciled_after_the_history_write_fails`,
`abandoning_a_resume_closes_the_origin_and_keeps_the_checkpoint`, and
`a_reopened_browser_recognizes_the_guid_of_its_completed_download`.
`service-checkpoint-headless-final.log` ended at 13:40:49 UTC and reported a
7.39-second library run. Its failures were
`navigation_reports_form_body_and_verified_h2_headers`,
`verified_navigation_publishes_the_received_headers_and_failure`, and
`child_streams_verified_https_before_origin_finishes`. The recorded completion
times and durations indicate separate runs, assuming the log timestamps were not
changed later. The similar numbers in panic messages identify test threads and
do not establish that the aggregates overlapped.

The original executables were unavailable and the logs do not identify an exact
source revision. On the nearby committed revision `eaa6bfc`, a bounded run of
the three named library tests and the three named browser-session tests in two
simultaneous processes, using default test parallelism, passed all six. The
library group took 0.20 seconds and the browser group 27.58 seconds. This is a
reconstruction, not a replay of the original artifacts; the original failures'
cause remains open.

### Network process request witness

The musl assembly execs a separate network role with a private inherited Unix socket.
The child owns the configured SOCKS relay and TLS verifier. The parent sends a URL
and receives the response head, then the body over the bounded control channel.
The fork child enumerates `/proc/self/fd` and marks unclaimed descriptors
close-on-exec before the new image starts. Standard input carries the control
socket. Standard output and error retain the launcher's stream setup. The
integration test deliberately passes an open file without close-on-exec,
transfers a real response, and checks that the role discarded the file while
the launcher retained it. The launcher also preserves the exec error channel.

The network assembly's Cargo profiles carry `-Zon-broken-pipe=inherit`. The
browser and worker explicitly ignore SIGPIPE at their process entry so writes
to closed pipes return errors. Before exec, the launcher restores default
dispositions for the twelve signals reset by Chromium's content startup.
The new worker clears its inherited signal mask before installing its sandbox
and starting the reactor. The signal-mask test launches a worker with SIGTERM
ignored and blocked, waits for a successful HTTP response, then sends SIGTERM
and verifies that the browser reaps a child terminated by that signal.
[Pinned content startup](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/content/app/content_main.cc#89)

The role applies Linux `PR_SET_NO_NEW_PRIVS`, installs its seccomp filter,
and selects Smol's level-triggered stream reactor before accepting
control traffic. The filter denies `execve` with `EPERM` and traps
`execveat`. With execution denied, the worker creates its epoll instance
with `epoll_create1(0)`, sets `FD_CLOEXEC` with `fcntl`, and transfers
ownership to Smol. Chromium's fine-grained out-of-process network policy
delegates these execution decisions to its Linux baseline. [Pinned Chromium
baseline](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/sandbox/linux/seccomp-bpf-helpers/baseline_policy.cc)

The process-host test transfers a real HTTP response, reads `NoNewPrivs: 1`
from the child, checks the child's filter count and epoll descriptor flags,
compares the parent's before and after state, and reaps the child. Run it with:

```sh
cargo test --locked --offline --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test network_role network_worker_applies_process_host_policy_before_serving_requests
```

An x86-64 Linux syscall trace observed `PR_SET_NO_NEW_PRIVS` followed by
`seccomp(SECCOMP_SET_MODE_FILTER, SECCOMP_FILTER_FLAG_TSYNC, ...)` in the child.
The frozen ABI census includes both operations. The integration test requires
one additional filter in the child and checks that the parent keeps its
original filter count.

`make assembly A=process-host` samples both the renderer and network worker
at readiness and again after the redirected document loads. Every sampled
thread must have filter mode 2, more filters than the browser, no new
privileges and empty inheritable, permitted, effective and ambient capability
sets. The controls substitute the browser's filter count and set each
capability field in turn. The renderer must also have distinct user, PID
and network namespaces. The frozen headed and headless sandbox snapshots
record a distinct renderer user namespace, filter mode and no-new-privileges.
They contain no separate network worker. The extra checks describe the
candidate launch and do not establish Hydrogen network namespace parity.

With the sandbox oracle prepared, run `make box BOX=sandbox` followed by
`oracle/harness/sandbox/control.py check`. The control compares 32,896
syscall decisions and 252 broker decisions against Chromium. The broker
fixture pairs a read-only hosts file and a recursive profile grant with
seven paths, eight access modes, 27 open combinations and one stat per
path. This checks the permission model. The kernel probes below exercise
the live network broker, including operations outside that fixture.

The child checks the inherited endpoint with `SO_PEERCRED` and a
nonblocking `MSG_PEEK` before turning it over to Smol. A listener can return
credentials, so the peek also checks for a connected endpoint. The check
preserves queued bytes and restores the inherited status flags. The
`services` tests reject a TCP peer, Unix listener, unconnected Unix
socket, and non-socket input. [Linux Unix socket credentials](https://man7.org/linux/man-pages/man7/unix.7.html)

The sandboxed worker creates the IPv4 relay socket with `SOCK_STREAM` and
`IPPROTO_TCP`, sets close-on-exec and nonblocking with `fcntl`, and hands
the socket to Smol for connect readiness and socket-error handling. The
network-role test keeps a relay address bound without listening and verifies
the proxy failure, an untouched origin listener, and clean worker shutdown.

The socket rules port `RestrictSocketForNetworkService` from the pinned
Linux source. The parent continues to own profile policy. The child accepts
ordinary Unix stream sockets and IPv4 or IPv6 TCP and UDP sockets, returns
`EPERM` for Unix datagrams, and traps other socket argument classes. The native
headless launch uses an in-process network service. The candidate uses the
Linux out-of-process policy as its source reference. [Pinned Chromium socket
policy](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/sandbox/policy/linux/bpf_network_policy_linux.cc)

The browser selects profile, cache and download paths. For ungranted paths,
the network worker returns the Chromium
broker's `EACCES` for access checks, readlink, file watches, opens, mkdir,
rename, rmdir and unlink. Other restricted pathname mutations return `EPERM`.
The filter traps `openat2`, file-handle opens and `io_uring` entry points.
The kernel fixture checks access, reads a symlink and adds a watch before
sandbox entry. After entry all three return `EACCES` and an already-open
file still supplies metadata and bytes. The fixture also checks that a directory
descriptor other than `AT_FDCWD` returns `EPERM` for an access check and that
a nonzero `renameat2` flag returns `EINVAL`. Legacy x86-64 `stat` and `lstat`
return `EACCES` for ungranted paths. For `statx`, an exact `STATX_BASIC_STATS`
mask returns `ENOSYS` so callers can fall back. A subset or a mask requesting
additional fields returns `EPERM`. The fixture checks a regular file through
a symlink before sandbox entry and verifies its preopened descriptor afterward.
[Pinned Chromium statx policy](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/sandbox/linux/seccomp-bpf-helpers/baseline_policy.cc#307)

For ordinary `newfstatat` pathname queries the network filter checks the
directory descriptor first (`EPERM` unless it is `AT_FDCWD`), then the flags
(`EINVAL` for bits other than `AT_SYMLINK_NOFOLLOW`). Valid ungranted queries
return `EACCES`. Combining `AT_EMPTY_PATH` with another flag returns `EPERM`.
With exactly `AT_EMPTY_PATH`, the seccomp filter traps the syscall. The
SIGSYS handler copies the first pathname byte through a fresh close-on-exec
pipe. Both ends close before the handler decides the result. A nonempty
pathname returns `EPERM`. An empty string issues `fstat` on the original
descriptor. If the worker cannot allocate two pipe descriptors, the call
returns the allocation error. The fixture checks the preopened file's device,
inode and size, a recently closed descriptor, and an ungranted symlink.
It passes with `process_vm_readv` unavailable. The observed handler operations
are in the frozen census. The fixture deliberately supplies `AT_EMPTY_PATH`,
which the frozen workload did not observe on an incoming `newfstatat` call.
[Pinned descriptor rewrite](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/sandbox/linux/seccomp-bpf-helpers/sigsys_handlers.cc#382). [Network broker commands and grants](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/services/network/network_sandbox_hook_linux.cc#24)
and [broker denial errno](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/sandbox/policy/linux/sandbox_linux.cc#550)

Configured launches queue a filesystem broker invitation (`MGB1` and the
exact anchor path) in the bounded bootstrap and a versioned Unix
`SOCK_SEQPACKET` descriptor on the inherited control stream. The direct
services transport fixtures still queue DER without a broker and receive
no grants. The browser socket owns one broker thread. Dropping the socket
signals cancellation, shuts down the broker channel and joins the thread.
The worker's SIGSYS handler copies paths through pipes and sends a bounded
request with a private reply socket and, for watches, the inotify descriptor.
The browser checks every request and returns a negative errno, result bytes
or an opened descriptor with the caller's close-on-exec semantics. The local
packet encoding uses Linux x86-64 operation numbers and native integers.
The comparison covers Chromium's decisions and descriptor semantics, not
binary interoperability with its broker.

The enabled file allowlist grants read access to `/etc/hosts`,
`/etc/resolv.conf`, `/etc/nsswitch.conf`, `/etc/host.conf`, `/etc/gai.conf`
and their immediate symlink targets. Inotify also covers their leading
directories with Chromium's exact watch mask. Chromium's `CheckIntermediates`
explicitly includes `/` for these watches and for stat on leading directories
of recursive creation grants. A partial component or doubled separator does
not match. Explicit network context
parents grant recursive read, write and creation with file mode 0600 before
umask. The broker pins those directories and refuses symlink and mount
traversal below them. Renames must stay within one grant.
[Pinned permission checks](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/sandbox/linux/syscall_broker/broker_file_permission.cc)

Process navigation grants the existing download share. The worker opens
staging and partial files, reads and writes them, synchronizes checkpoints
and publishes by rename. The browser keeps the download policy, history,
checkpoint database and stream coordination. It uses worker-local file IDs
on a bounded Unix stream supplied with the broker. A missing share gives
no grant. Local navigation uses its own files.

`NetworkRole::start_net_log` grants one write-only path. The worker opens
it through the broker, writes the verifier events supplied through
`log_verifier_event` and finishes the JSON on control EOF. The test checks
the worker and browser descriptor tables and compares both events against
the frozen Hydrogen pair. Direct unbrokered replay separately exercises
Hydrogen's original descriptor transfer.

Manganese adds one exact read-only grant for the broker's `/proc/self/fd/N`
anchor. `NetworkRole::spawn_with_network_files` follows the browser-selected
path once and pins the regular file with `O_PATH`. The caller must keep its
contents stable during startup. Byte-based launches pin a write-sealed memfd
instead. After sandbox entry the worker stats, opens, reads and closes the
anchor before configuring TLS. The verified request returns `secure` with
the fixture root and fails with certificate error -202 with an unrelated root.

```sh
export TMPDIR="$PWD/.work/tmp"
mkdir -p "$TMPDIR"
cargo test --locked -p asm-headless-fetch --lib network_sandbox
cargo test --locked -p asm-headless-fetch --test network_role verified_tls_uses_the_brokered_trust_file
cargo test --locked -p asm-headless-fetch --test network_role brokered_netlog
cargo test --locked -p asm-headless-fetch --test browser_session download -- --test-threads=1
```

The sandbox suite execs the ignored kernel probes. It checks granted and
denied opens and stats, flag handling, access modes, watches, symlink reads,
directory creation, rename and removal. Use the network-role ABI diagnostic
below to trace the ordinary byte-based launch.

The ordinary launcher reads managed `CACertificates` and `AuthSchemes` in
one ordered scan. The bootstrap keeps the positional DER anchor separate
from managed roots, whose name constraints the worker enforces. Run
`python3 -B oracle/harness/https/managed_ca.py /path/to/document_service`
to compare the ordinary launcher with Hydrogen on two trusted roots, an
absent root and a leaf outside its root's permitted DNS names.

General transferable mappings and Mojo handle ownership remain under M4.

Run the kernel decision tests with:

```sh
cargo test --locked --offline --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --lib network_sandbox
```

The other syscall classes, broker decisions, a full ABI trace, and
appliance-kernel qualification remain under M4.

The child preserves the HTTP/1 reason phrase, ordered duplicate fields, negotiated
protocol and verified certificate chain in the head. Fixtures exercise HTTP/1,
verified TLS over HTTP/1 and HTTP/2, and hostname rejection.

`NavigationService::start_with_network_role` connects the in-memory CDP document
witness to that child. The appliance client observes the loader and response head
while the peer still holds the body. It reads the completed body and sends the
learned cookie on the next request. Closing a CDP target cancels its pending relay
connection, after which the same child accepts another request. Browser shutdown
uses one five-second deadline for draining the control connection and waiting
for child exit. The browser terminates and reaps a worker that outlives the
deadline, then reports a timeout. The regression worker closes its control
socket and waits on a separate gate so the test can distinguish EOF from exit.
A stalled target can share the child with another document. The child handles
up to 32 active requests and labels each head, body and terminal response with
its request identity.

The committed-document resource API uses the same child. The browser receives a
head and sends its policy decision before the child consumes the body. A held
preflight body does not delay an allowed resource. A held body with a rejected
CORS head returns the policy error and closes its connection.

`NavigationService::start_with_profile_and_network_role` opens the same profile
stores as the in-process browser. The browser resolves document cache hits,
readers and validators before sending the request to its child. Both browsers
reopen each other's complete plain-HTTP cache entries, including through the
process-backed candidate. The local fixture also covers revalidation, concurrent
readers and clearing the cache during a transfer. Two HTTPS documents reuse one
authenticated HTTP/2 connection inside the child, on streams 1 and 3. The browser
gets the retained TLS parameters and the connection closes on shutdown.

The child streams raw attachment data in frames of at most 64 KiB and waits for
the browser to consume each frame. The browser handles decoding, destination
policy, progress events and atomic publication. The HTTP/1.1 download fixture
exercises progress before EOF, cancellation, target closure during transfer,
gzip, replacement, validated range recovery and retry exhaustion. Separate TLS
fixtures save the same binary attachment over HTTP/1.1 and HTTP/2. Renderer
binding, the GPU worker and production sandbox qualification remain open.

The regular `document_service` launcher re-executes its own ELF in network mode.
The frozen comparison builds this launcher with `--no-default-features`.
The assembly's `test-support` feature provides scripted SOCKS and TLS peers,
certificate fixtures, and the fixture-only `network-role-witness` executable.
Both builds use the same `NavigationService` and `NetworkRole` entry points.
The Linux comparison checks the child executable before making a request and
checks that the child exits on shutdown. `make https-document-service` matches
all 12 frozen navigation cases, including Certificate Transparency, verified
chains, TLS parameters and the first HTTP/2 HEADERS. The `-idle`, `-cookies` and
`-bodies` variants exercise idle PING and closure, five cookie requests, and six
completed response bodies on that same process-backed launcher.

For committed-document resources, the HTTP/2 pool keys connections by the SOCKS
destination, the browser's schemeful top-level site and whether the request
allows credentials. Navigation and standalone resource requests retain their
own connection handling. Both the in-process and process-backed fixtures fetch
one resource from two same-site documents, a different-site document, and with
different credential modes. The relay sees streams `1, 3, 1, 1, 5`.
TLS resumption uses the same partition and a separate Rustls session cache per
entry. With a fresh HTTP/1.1 connection for every request, the observed TLS 1.3
ClientHellos offer a ticket on the second and fifth requests, which return to the
first request's partition. The other site and credential mode have empty caches.

Rustls `9ab295979ebb3f653368e8a1d4ae38e54ef161fe` retains the stapled OCSP
response and TLS SCT list from the full handshake on the selected session.
The candidate reverifies that session's chain and evidence. Both transports
report the same verified chain and Certificate Transparency status after a
full handshake and a confirmed resumption with TLS 1.2 and TLS 1.3. The frozen
trusted fixture observed the same retention with TLS 1.2. The producer tests
verify distinct OCSP bytes for simultaneous sessions and SCT serialization.
They leave a live resumed handshake with a nonempty SCT list open.
[Rustls upstream draft](https://github.com/laputa-systems/rustls/issues/7)

```sh
cargo test --locked --target x86_64-unknown-linux-musl -p services --test channel
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch --test network_role
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch --test browser_session the_network_process_streams_downloads_and_recovers_interrupted_responses
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch --test cdp_delivery process_backed_downloads_publish_verified_http1_and_http2_responses
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch --test cdp_delivery resumed_document_uses_the_authenticated_session_identity
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test initial_document the_network_child_waits_for_cors
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test initial_document h2_resource_connections_respect_the_top_level_site_and_credentials
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test initial_document tls_tickets_are_only_offered_within_the_resource_connection_partition
MANGANESE_FROZEN_BROWSER=/absolute/path/to/browser/chrome \
  cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test browser_session process_backed -- --test-threads=1
```

#### Frozen network invitation

The headed appliance launch puts the network service in a utility process. To
record both ipcz greetings and initial parcels, run the existing ABI tracer against the frozen
archive and extract the messages from that launch's trace directory.

```sh
trace_root="$PWD/.work/tmp/network-invitation"
mkdir -p "$trace_root"
MANGANESE_ABI_TRACE_STRING_BYTES=512 MANGANESE_ABI_TRACE="$trace_root" make oracle-launch ARCH=x86_64 MODE=headed
# Pass the directory containing status and trace.<pid> for this launch.
python3 -B oracle/probes/abi/network_invitation.py --parcels "$trace_root"/manganese-launch-* "$trace_root/messages"
```

Use a fresh trace root for each run and require a passing launch report.
The extractor attributes the utility threads using the ABI census classifier.
It matches the browser's outgoing bytes to the network child's received bytes,
checks the received descriptor backs a successful writable shared mapping,
and pairs the child's greeting with the same socket. It writes the complete
frames, including each run's timestamps and node identifiers.

| Direction | Captured message | Attached handles |
|---|---|---|
| Browser to network | 184 bytes, ipcz message 0, protocol version 0, 3 initial portals | One shared-memory descriptor. The child maps 131072 bytes with `PROT_READ\|PROT_WRITE` and `MAP_SHARED`. |
| Network to browser | 80 bytes, ipcz message 1, protocol version 0, 8 initial portals | None |

Both frames have a 16-byte Mojo channel header and a 24-byte ipcz message
header. The frozen definitions specify how the peers handle different initial
portal counts. [Channel framing](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/mojo/core/channel.h#153)
and [ipcz greetings](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/third_party/ipcz/src/ipcz/node_messages_generator.h#12).

The candidate child sends the 80-byte non-broker greeting on the inherited
socket when attaching with a trust-anchor bootstrap. The browser consumes it
before returning a bootstrapped process handle. It accepts the captured
network profile, rejects attached handles and bounds the entire read to five
seconds. A startup failure drops the process guard and reaps the child.
The services test compares the output with the captured reply after replacing
only the monotonic timestamp and verifies that the next frame remains queued.

The browser queues its 184-byte broker invitation and writable node-link
descriptor before the separate trust-anchor record. One broker name persists
across launches in the browser process. Each link gets a new receiver name
and shared-buffer GUID. The wire comparison allows these identifiers and the
monotonic timestamp to vary. The network child accepts the captured profile
and checks the descriptor count, access mode, regular-file type and size.

The browser initializes the primary buffer with the first allocatable
buffer ID (1), the first dynamic sublink ID (12), the reserved initial
router states and six block allocator free lists. Both processes retain
writable shared mappings after closing the file descriptors. The services
tests walk each free list and observe a counter update through both mappings.
The network-role witness checks the same mapping remains in both processes
after a real request and disappears from the browser on worker close.
[Chromium primary-buffer initialization](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/third_party/ipcz/src/ipcz/node_link_memory.cc#208)
and [block allocator layout](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/third_party/ipcz/src/ipcz/block_allocator.h#82).

Each peer marks its side of the three common initial router states stable.
The five surplus child endpoints report peer closure at sequence length zero.
Bootstrapped network requests and responses carry the existing service payload
in ipcz inline AcceptParcel messages on initial sublink 1. The service checks
the route, node and parcel sequence numbers, frame bounds and absence of
attached handles before delivering the payload.

Network launch payloads and brokered in-memory certificate bundles are mapped
read-only in the worker. The TLS policy owns individual certificate bytes after
parsing. The worker requires a read-only descriptor and Linux seals against
writes, truncation and growth before borrowing bytes from a mapping. A
descriptor opened read-only can still refer to mutable storage, so descriptor
access alone is insufficient. File-backed trust anchors are read as bounded
snapshots.

Node links and document body pipes use fixed-size shared writable regions.
Their receive paths check descriptor access, size and seals before mapping.
Body pipes continue to use atomic ring reads and writes, with credit returned
after the consumer reads a published segment. The services tests exercise the
frozen Hydrogen invitation and body-pipe frames, including a replay of a
consumed fragment. The mode transitions follow the three region types in
[Chromium's POSIX implementation](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/base/memory/platform_shared_memory_region_posix.cc).

Hydrogen’s first broker parcel on sublink 1 is 392 bytes. It carries a
152-byte Mojo payload naming `metrics.mojom.ChildHistogramFetcherFactory`
and transfers a portal without a Unix descriptor. The router descriptor names
sublink 12 and marks its peer closed after one incoming parcel. A separate 184-byte child
parcel on sublink 2 carries 64 inline bytes without a transferred object.
The codec test decodes that second frame and reproduces its header exactly.
To capture the next two broker parcels, repeat the headed launch in a fresh
trace root with `MANGANESE_ABI_TRACE_STRING_BYTES=1024`. Run the extractor
with `--transfers` in place of `--parcels`. It compares all three sends on the
browser end of the invitation socket with the bytes received on the child end.
A 512-byte trace can truncate the coalesced receive before the third parcel.

| Broker node sequence | Receiving sublink | Child-visible operation |
|---|---|---|
| 0 | 1 | Bind the histogram factory receiver. Its peripheral route on sublink 12 has one incoming parcel before closure. |
| 1 | 12 | The 320-byte factory request transfers the fetcher receiver. Its central route on sublink 13 uses a 64-byte router state in the primary mapping. Its former peer will forward one queued parcel on sublink 14. |
| 2 | 14 | The 192-byte frame carries the first fetcher request at parcel sequence zero. The receiver must drain it before retiring sublink 14. |

The worker binds the named histogram factory, consumes its single
`CreateFetcher` call with an absent shared histogram region, and dispatches
`Ping` on the transferred fetcher. The exec witness replays the broker frames
with a fresh request ID, reads the correlated Mojo reply on sublink 13, then
pings that central route again. An ordinary fetch on sublink 1 verifies its
parcel sequence remains independent of the shared node sequence. Sending
another ping on the retired sublink 14 terminates the malformed session.

The broker allocates the 64-byte central router state from the primary
buffer, keeps one counted reference and transfers a second. The worker adopts
the second reference. A request on sublink 1 confirms that the worker has
processed the transfer while the ping remains queued. The broker still sees
the child end unstable. After the queued ping, the broker sees both stable
bits. Clean shutdown before the ping and a protocol error after it both
release the child reference. The final owner returns the block to the shared
pool. Concurrent pool tests hold all 1,483 usable blocks and recover them
after release through the two mappings.

The witness uses inline replies and replays captured messages into the
candidate. A live Hydrogen broker, native route-control messages and
recovery from abrupt child death while the link remains mapped are open.
The next captured broker parcel (node sequence 3) binds
`network.mojom.NetworkService`. It assigns central sublink 15 and forwards
15 queued parcels on sublink 16 before that link can retire.
[Chromium histogram interface](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/components/metrics/public/mojom/histogram_fetcher.mojom)
and [router deserialization](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/third_party/ipcz/src/ipcz/router.cc#710).

#### Frozen NetworkService startup

Run `python3 -B oracle/probes/abi/network_service_bind.py` on native Linux
x86-64 with the headed launch inputs. It opens the verified Hydrogen archive
with startup tracing enabled and records the same run’s network socket. The
32 KiB syscall string limit covers the 23,216-byte CT log list message.
Qualification requires readiness, shutdown, a successful syscall trace and
all 15 in-order parcel payload sizes matching the Mojo dispatch events on one
receiving thread. The script identifies each method by Chromium’s stable
trace hash and decodes the QueryVersion control union. The run directory
contains the bind, each queued parcel, and the interleaved network change
manager call for candidate replay. The two interfaces dispatch independently.

| Parcel sequence | Frozen operation in delivery order |
|---|---|
| 0–3 | SetParams, GetNetworkChangeManager, QueryVersion, AttachNetLogProxy |
| 4–7 | SetUpHttpAuth, ConfigureHttpAuthPrefs, SetGssapiLibraryLoadObserver, UpdateCtLogList |
| 8–11 | SetMaxConnectionsPerProxyChain, ConfigureStubHostResolver, ConfigureSCTAuditing, SetExplicitlyAllowedPorts |
| 12–14 | SetIPv6ReachabilityOverride, SetTLS13EarlyDataEnabled, GetNetworkQualityEstimatorManager |

The execed candidate worker accepts the NetworkService receiver on initial
sublink 1 and consumes its first six calls on the transferred sublink. SetParams
installs the frozen initial connection type, subtype, Linux interface address
map and online links. It adopts both the default URL loader observer and the
system DNS resolver. The witness exercises the captured empty environment.
GetNetworkChangeManager transfers a separate receiver whose first call
binds the associated interface-change listener. The worker then replies to
QueryVersion with interface version zero on central sublink 15. The test
changes the request ID and checks the encoded response, the independently
stable remotes, and the still-decaying NetworkService link.

Live address-change notifications and calls on the observer and DNS resolver
remain open.
The default dynamic HTTP auth preferences list Basic, Digest, NTLM and Negotiate.
The retained challenge handlers implement Basic and Digest.
UpdateCtLogList configures SCT auditing. The frozen verifier’s static trust
data is a distinct consumer. Candidate dispatch for NetworkService parcel sequences 6–14 remains open.
[NetworkService interface](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/services/network/public/mojom/network_service.mojom)

#### Native HTTP auth preferences

Build the document launcher with the adapted network-worker standard library on native
Linux x86-64. Run both comparisons with the headed Hydrogen launch inputs:

```sh
cargo build --locked --offline --target x86_64-unknown-linux-musl -p asm-headless-fetch --no-default-features --example document_service
launcher="$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/debug/examples/document_service"
python3 -B oracle/probes/abi/network_service_bind.py --auth-schemes basic --document-service "$launcher"
python3 -B oracle/probes/abi/network_service_bind.py --auth-schemes digest --document-service "$launcher"
```

To capture the complete native response head, run the Digest comparison with
`--inline-response-head`. Its authenticated origin returns an 8192-byte
`X-Document-Head` field, so Hydrogen carries the Mojo payload inline alongside
the body-pipe handle. The probe matches the ordinal and trace nonce to the
browser's typed OnReceiveResponse dispatch, then checks the status, headers,
MIME type, charset and content length. CDP must report the complete origin header
and return the exact document body for each browser. The origin also sends
`Set-Cookie`, `Set-Cookie2` and `Clear-Site-Data`. Hydrogen strips those
fields from the serialized HTTP header block, and both browsers omit them
from `Network.responseReceived`. The candidate's `DocumentResponseMetadata`
decoder reads the HTTP headers, MIME type, charset and byte counts from the
native callback. The services test
`inline_document_response_transfers_its_head_and_live_body_handle` compares the
candidate's frame to this capture and reads from the transferred pipe.

Both browsers read conflicting AuthSchemes settings in the managed policy directory.
The last filename in lexicographic order determines the scheme. Each browser
navigates through SOCKS to a loopback origin offering Basic and Digest in
separate response headers. The witness checks the CDP challenge, the origin's
authorized retry, and the candidate's same-executable network child and shutdown.
Omitting `--document-service` runs the Hydrogen side alone.

On Hydrogen the managed comparison follows Mojo flow IDs back to the browser
for CreateNetworkContext, CreateURLLoaderFactory and CreateLoaderAndStart.
The protected URL identifies the document loader. Its constructor runs inside
the network child's typed CreateLoaderAndStart dispatch. The factory's loading
flow leads back to its constructor inside CreateURLLoaderFactory. The loader's
own flow leads forward to SendResponseToClient for the same URL. The origin
independently checks the authenticated request. The Digest case uses an 8192-byte query value so Hydrogen sends the document
request inline. Its method and trace nonce match the dispatch for this specific
document. The captured ResourceRequest contains the expected GET and URL. The probe saves
its complete frame as `document-start.bin`, decodes both request-header lists,
and checks each supplied value on the initial origin request and its authorized
retry. The Digest probe also saves the complete initial origin request as
`document-get.http`. The musl library test
`native_document_get_builds_the_frozen_origin_request_byte_for_byte` decodes
the captured Mojo payload and sends its GET through the candidate HTTP/1
transport. The receiving peer compares every byte with the origin capture.
A second request changes one client hint byte and checks that it survives
transport. The Digest probe checks the trusted user activation against
`Sec-Fetch-User` on both origin connections. A candidate regression clears
activation and supplies a conflicting mixed-case header, then verifies that
the HTTP request omits it. Native factory dispatch and client callbacks remain open.
The six supplied fields in the Digest case include the client hints,
Upgrade-Insecure-Requests, User-Agent and Accept. On
the browser-to-child channel, the request arrives on a receiver transferred
by the factory route. That factory route was transferred on the first receiver
of a typed CreateNetworkContext message. These checks derive each central
sublink from the capture. The two intermediate transfers carry shared payloads
whose bytes are absent from the syscall trace. For the owning context, the
comparison decodes the configured user agent and language and checks both
headers on the initial origin connection and its authenticated retry. The run directory contains
`document-factory-transfer.bin`, the frame that transferred the factory receiver.
The Digest run also saves `document-factory-close.bin`. Its RouteClosed frame
names the document factory and gives the sequence length through its last GET.
During candidate startup the browser closes its original factory receiver after
Clone and QueryVersion. The child releases that receiver's shared state and
answers QueryVersion on the surviving clone before serving requests.

The candidate browser allocates service, observer and resolver routes from the
shared ipcz link, binds NetworkService on the initial portal, sends SetParams,
and configures auth with native Mojo messages. It waits for the matching QueryVersion reply
and stable shared router states before serving a document. The launcher uses
default unknown connection information with no initial interface snapshot.
SetParams carries its Mojo payload in a primary shared-memory block and the
observer and resolver descriptors on the socket. The browser keeps ownership
until it writes the frame. The child claims the published length, copies the
payload, and returns the block to its pool. An unavailable block selects the
inline encoding. The worker accepts these shared payloads on router transfers
in 256- through 4096-byte primary blocks. The launcher sends the cloned factory's QueryVersion and receives the reply
in handle-free primary blocks when available. The 112-byte descriptor is the
entire channel frame. The receiver validates the descriptor, consumes the published
payload and returns its block before reading the next frame. Secondary buffers
remain open. The services test reads the
captured Digest factory-transfer frame with a newly allocated payload. It
checks the two router descriptors, exact bytes, invalid extents and block reuse.
The observer and resolver have no active notifications in this slice.
[Chromium managed policy loader](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/components/policy/core/common/config_dir_policy_loader.cc)

The candidate worker accepts SetUpHttpAuth with the frozen empty external
library name and applies subsequent ConfigureHttpAuthPrefs updates. Each
401 response carries the current preferences to the browser. Its document
challenge selector intersects the offered challenges with the scheme list
and checks whether Basic is enabled for plain HTTP. A null list selects the
default handlers. An empty list disables both. The worker rejects origin
pattern exceptions and nonempty enterprise allowlists.

With the adapted worker standard library, run the following checks.

```sh
cargo test --locked --offline --target x86_64-unknown-linux-musl -p asm-headless-fetch --lib managed_http_auth
cargo test --locked --offline --target x86_64-unknown-linux-musl -p asm-headless-fetch --test network_role native_auth_updates
```

The first check exercises the document selector with captured default and
managed parcels. The second changes the policy between two real 401
responses on the same execed worker and checks the preferences delivered
with each head. Default-policy browser-session tests cover CDP and the
origin retry on local and process transports. Live file-policy reload, preemptive credential reuse across a policy change,
and origin exceptions remain open. Kerberos/GSSAPI is excluded by the appliance contract.

#### Native document network context

The launcher sends CreateNetworkContext on its bound NetworkService and transfers
a fresh context receiver. Both interfaces answer QueryVersion on their own routes
before the launcher accepts requests. The context supports one in-memory document
configuration with a user agent and an Accept-Language value. The browser uses
these defaults when preparing document requests for interception and cache lookup.
The child obtains matching defaults from the Mojo message and uses them for
outbound requests. An explicit request header takes precedence. An empty
Accept-Language default omits that header.

`NetworkRole::spawn_with_context` accepts the two header values along with the
existing trust anchor and AuthSchemes. The standard launcher supplies its headless
persona. Trust verification and SOCKS egress still use the launch configuration.
The browser continues to own profile storage and the cache. When the browser has a profile cookie
store, the worker is the cookie authority for document and resource requests: the browser opens
the store once, sends its rows in declared, bounded chunks, and commits each ordered change batch
before the worker publishes the response head. The worker rejects an incomplete or oversized
bootstrap and any owner request that carries a browser cookie line. A network process without a
native network context cannot host this authority, so the browser refuses it when a profile is
present. The worker rejects
unsupported context options, including profile paths and additional interface
handles. The launcher creates one trusted browser URLLoaderFactory on the context
and sends Clone on that factory. The original and cloned receivers answer
QueryVersion with independent parcel sequences and share the same factory and
opaque site. The worker accepts the automatic-isolation browser configuration.
It rejects other process types and settings, including disabled web security.
The candidate omits the optional network observer and network restrictions ID.
The wire comparison uses an inline browser-owned factory in the frozen Digest
capture. The managed document's own factory transfer uses shared memory.
For a canonical initial HTTP(S) navigation, `NetworkContextHeaders::document_get_message`
encodes the URL, redirect chain, caller headers and trusted first-party isolation
into a CreateLoaderAndStart payload. The caller supplies the signed request ID
and attaches the loader receiver and client remote in that order. Frame origins
include the effective port. Cookie sites use the registrable domain and scheme's
default port. The encoder omits optional observers and the header-client option.
Its musl test compares the navigation and isolation bytes against the recorded
Hydrogen request and reconstructs the exact GET received by the origin.
The trusted browser can supply the actual caller headers and activation through
`NetworkRole::start_native_document_with_fields`. The live factory projects
those fields into the service request and checks the rest of the payload against
the first-party request for that target. The execed held-load test observes a
custom header at the origin and checks that an inactive navigation suppresses a
caller-provided Sec-Fetch-User value on a trustworthy origin. A redirect
discards the previous request's cookie selection. A change of origin also
discards its authorization fields. Cookie selection for the next hop belongs
to the profile owner.
On receipt, `DocumentLoaderStart::decode` accepts the candidate's initial GET
and the loader and client descriptors from a decoded parcel table. It checks
the navigation and first-party isolation against the bound context before
returning the request. Its caller owns parcel sequencing and router adoption.
`DocumentGet::fetch` uses the same HTTP and TLS transport as the network worker's
raw GET. The focused test observes the bound user agent and language at both an
HTTP/1 origin and a TLS-verified HTTP/2 origin behind SOCKS.
`NetworkRole::start_native_document` consumes a bootstrapped role and sends a
single initial GET on its cloned factory. The child adopts both fresh endpoints,
dispatches the GET through its configured SOCKS relay and reports network errors
on the client route using OnComplete. Closing the dedicated role cancels a held
load and reaps the child. Run the execed checks with
`cargo test --locked -p asm-headless-fetch --target x86_64-unknown-linux-musl --test network_role cloned_document_factory`
in the adapted build environment. The managed Hydrogen method trace confirms the
OnComplete ordinal and 240-byte payload size. Its shared completion block leaves
the field values unobserved.

For an unencoded, nonredirect cleartext HTTP/1 response, the child sends
OnReceiveResponse as soon as the head is available. The parcel grants the
browser a sealed-size byte pipe and a control portal. The browser's
`NativeDocumentLoad::receive` callback observes the filtered headers, MIME
type, charset and declared length. The producer publishes byte counts and
reuses ring space as reads are acknowledged. The browser checks the sequence
and completion lengths, then checks the final sequence on the loader, client
and pipe closures before returning the collected body. A truncated
transfer reports its network error after the head callback.
The execed tests hold the origin body until the browser observes an 8 KiB
header and compare a 2.2 MB body that wraps the 2 MiB ring. The network-role
ABI diagnostic below also accepts the native transfer and held-load shutdown.
Trace `cloned_document_factory_delivers_filtered_http_head_and_a_body_larger_than_the_pipe`
and `cloned_document_factory_dispatches_before_release_and_shutdown_cancels_the_load`.
For gzip and deflate, the child inflates incrementally into the same ring and reports separate
encoded and decoded body sizes in OnComplete. The execed tests cover decoded
output larger than the pipe and malformed input on a held connection. The
deflate decoder can restart from a bounded prefix when a fragmented raw stream
initially resembles a zlib-wrapped stream.
Other content codings and serialization of individual signed
certificate timestamps remain open. Those response
heads return ERR_NOT_IMPLEMENTED. Detailed transport timing, sniffing and
parsed policy headers remain outside this comparison. Ordinary launcher
navigation still uses the assembly protocol.

Run `python3 -B oracle/probes/abi/network_https_document.py` on native
x86-64 with the frozen launch inputs, and repeat with `--http2`. Add
`--gzip`, `--deflate zlib` or `--deflate raw` to either invocation to
compare the same document under each compression format.
On both protocols Hydrogen preserves the encoded Content-Length and
Content-Encoding in the serialized HTTP headers. Its URLResponseHead
reports an unknown content length and an empty client-side decoder list,
and CDP returns the exact decoded document. This
headless diagnostic disables `NetworkServiceInProcess2` to observe the
real browser/network channel.
The probe traces the document URL to its URLLoaderClient and matches its
response parcel to the Mojo dispatch in the browser. It compares the peer
chain with the certificates sent by the origin and the verified chain with
the CDP result, including the configured enterprise root. The native response
carries SHA-256 public key hashes in verified-chain order, the TLS connection
parameters, handshake type, CT policy result and negotiated ALPN. The H2
header block produces the status line `HTTP/1.1 200` in the native response
alongside the H2 connection identifier. These are reference inputs for the
candidate's native TLS response. The browser-side
`DocumentResponseMetadata::decode` reads ALPN and the optional SSLInfo,
including both certificate paths, the verified public key hashes, the
connection and signature parameters, handshake type and CT policy result.
The musl regression also compares the entire serialized SSLInfo with the
frozen H2 parcel. The execed child builds SSLInfo from the verifier's path and
public key hashes, the authenticated peer identity, and the handshake on that
connection. It reports a certificate failure before sending a response head.

Run the same probe with `--redirect` for the frozen HTTP/1.1 navigation
exchange. The first response advertises 100 bytes and closes after seven.
Hydrogen follows the 302 on the same CDP request and receives the final
document. A long Location and a diagnostic User-Agent place both redirect
messages inline on the browser/network socket. The probe identifies the
client and loader from CreateLoaderAndStart, matches each parcel to its
Mojo dispatch, and checks that the browser's FollowRedirect header updates
appear on the redirected request. The network process also dispatches a
local FollowRedirect with a separate trace nonce. The run directory holds
`receive-redirect.bin`, its serialized `redirect-info.bin` and the browser’s
`follow-redirect.bin`. The Rust codec regression uses the latter two as
`hydrogen-document-redirect-info.bin` and `hydrogen-document-follow-redirect.bin`. Add `--network-witness` to repeat both GETs against the same
origin with the same diagnostic User-Agent. The comparison checks their paths
and browser-supplied headers, the redirect destination, raw response headers,
content lengths, ALPN, peer certificates, and the final response and body.

For these browser-initiated GETs the native child sends OnReceiveRedirect on
the client endpoint and abandons the old transfer. The browser's
`NativeDocumentLoad::receive_with_redirects` callback may cancel and reap
the child or send FollowRedirect on the loader endpoint. The child removes
the listed headers before applying the modified User-Agent and client hints.
The current decision supports the browser's ordinary navigation headers.
URL overrides and CORS-exempt updates remain open. The execed tests exercise
multiple held redirects, cancellation, the 20-request limit and a verified H2
redirect whose stream closes before its body completes. Frozen redirect parcel
comparison currently covers HTTP/1.1.

For the paired comparison, build `network-role-witness` with
`cargo build --locked -p asm-headless-fetch --target x86_64-unknown-linux-musl --bin network-role-witness`
in the adapted build environment. Pass
`--network-witness "$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/debug/network-role-witness"`
to the plain and gzip invocations for each protocol. The candidate receives the same trust root and
repeats the document GET through its execed child against the same origin
configuration. The comparison checks the full body, serialized headers, head
byte count, ALPN, both certificate paths, public key hashes, handshake type,
TLS version and suite, key exchange group, signature algorithm and CT result.
The execed musl test also exercises TLS 1.2. Trace
`cloned_document_factory_streams_verified_https_with_the_negotiated_session`
for the native network ABI comparison. TLS resumption on the native document
client remains unqualified.

The captured start transfers nine endpoints. The loader and client start at
outgoing sequence zero. The other seven resume at one. The services router
decoder preserves that outgoing number, and the child uses it on its first
reply after adoption. It supports opening these routes with incoming sequence
zero. The Digest probe reads the URLLoaderClient index from the inline document
request and follows its router descriptor to the network child's sends.
The managed origin returns a fresh 8,199-byte HTML body on the authenticated
request. The witness reads it back through Network.getResponseBody on each browser
and checks every byte. The first client parcel carries a byte pipe and portal.
The probe checks contiguous subsequent client parcels through completion and
sequenced writes on the transferred body portal. Write notifications occupy
64-byte primary blocks. Their byte counts are absent from the syscall trace.
The probe saves the first and final client frames as
`document-client-head.bin` and `document-client-end.bin`. Their Mojo payloads
are in shared memory and do not appear in the socket capture.

The services crate can create and receive the sealed 2 MiB response body
mapping. The producer transfers a fresh consumer endpoint with the shared
response-head payload and control portal. It writes at most the unacknowledged
ring's remaining space. The consumer reads published bytes, and its four-byte
read counts release the corresponding slots for reuse. The musl services tests
compare the generated frame with Hydrogen's capture, transfer the actual memfd
over a private socket, fill the ring, withhold read credit, and verify the bytes
after reuse. Run
`cargo test --locked --offline --target x86_64-unknown-linux-musl -p services`.
The document launcher still needs to send the response through URLLoaderClient
and carry the byte counts on the live control portal.

Document requests and responses still use the assembly transport. Native
CreateLoaderAndStart, client callbacks, multiple contexts and context updates
remain open.

Run the focused test with the adapted worker standard library on Linux x86-64.
It navigates through CDP with a custom user agent, checks the HTTP/1 request at
the origin, and decodes the H2 HEADERS for a second context with a nondefault language.

```sh
cargo test --locked --offline --target x86_64-unknown-linux-musl -p asm-headless-fetch --test network_role document_context_sets_the_headers_seen_by_http1_and_h2_origins
```

#### Frozen NetLog proxy

Run `python3 -B oracle/probes/abi/network_netlog_proxy.py` with the same
headed Hydrogen archive and tracer inputs. It verifies the browser passes
its open `/profile/events.json` descriptor in StartNetLog immediately before
AttachNetLogProxy, with unbounded size, default capture mode and JSON
format. It follows
Mojo trace flows from message construction to dispatch in each process, and
matches a browser-originated certificate verifier begin/end pair to the
network service's JSON export by source ID, event type, phase, source start
time and event time. The network child sends UpdateCaptureModes to the
browser on the source endpoint. The browser sends AddEntry to the child on
the sink endpoint.

The execed worker accepts a single file grant for unbounded, default-mode
JSON logging. It checks the platform-file trailer and the Mojo parameters,
decodes the browser's client metadata, and streams the proxied certificate
verifier events to the supplied descriptor. Closing the control stream
finishes the JSON document and releases the file. The worker advertises
capture mode 2 when logging and zero otherwise. It accepts in-flight
verifier entries in either case.

To compare a fresh capture, set `MANGANESE_NETLOG_CAPTURE` to the run
directory printed by the probe above and run the following with the
[adapted worker standard library](#network-process-request-witness):

```sh
cargo test --locked --offline --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test network_role native_network_service_writes_proxied_events_to_the_granted_file -- --exact
```

The test passes an open file to the execed worker and compares both events
(including original IDs and timestamps) and the complete clientInfo
dictionary to Hydrogen's export. With the variable unset it replays the
checked-in capture. The candidate exports constants for the verifier
events it supports. Other event types, capture modes, file formats,
bounded logging, and brokered NetLog creation remain open.


and [Mojo trace method names](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/mojo/public/tools/bindings/generators/cpp_templates/interface_definition.tmpl).

#### Network-role ABI diagnostic

Build `--test network_role` with `cargo test --no-run` for
`x86_64-unknown-linux-musl`. Set `TEST_EXECUTABLE` to the integration test
path printed by Cargo and `NETWORK_WITNESS` to the binary that test execs
as its network role. Capture the real HTTP and verified HTTPS requests
on native Linux:

```sh
trace_root="$PWD/.work/tmp/network-role-abi"
mkdir -p "$trace_root/real-network"
strace -f -ff -qq -y --decode-pids=pidns -s 256 \
  -o "$trace_root/real-network/trace" "$TEST_EXECUTABLE" \
  --exact an_execed_network_role_sends_http_and_verified_tls_through_socks
printf '%s\n' "$?" > "$trace_root/real-network/status"
python3 -B oracle/probes/abi/check.py "$trace_root" \
  --executable "$NETWORK_WITNESS" --harness "$TEST_EXECUTABLE" --role network
```

The comparison rejects incomplete or unattributed traces and reports
arguments, paths, ioctls, and syscall names outside the frozen census.

With the filesystem broker and stock campaign Rust std, the ordinary trace
covered 122 entries. Repeating in a fresh trace directory with
`--exact verified_tls_uses_the_brokered_trust_file` covered 118. Both tests
passed and both comparisons exited 1 with the same seven differences.
Five are the stock startup `MAP_STACK` and SIGBUS/SIGSEGV queries and
installations described below. The two additional entries are the blocking
broker reply receives for stat and open, respectively.

```text
recvmsg:1=MSG_CMSG_CLOEXEC;2=MSG_CMSG_CLOEXEC
recvmsg:1=MSG_CMSG_CLOEXEC|SCM_RIGHTS|SOL_SOCKET;2=MSG_CMSG_CLOEXEC
```

Rustix supplies address storage for the reply. The frozen close-on-exec
receives use a null source address and also set `MSG_DONTWAIT`. No new
syscall name was outside the census. These differences remain open for
process-host qualification. [Rustix backlog RSTX-4](https://github.com/laputa-systems/rustix/blob/7646fd4b0a47b83a5282bc0f3f699f182b66f76d/TODO.md#rstx-4--p3--receive-ancillary-data-without-requesting-a-peer-address)
The diagnostic removes the fixture supervisor from the checked role set.
The censused `fcntl` operations replace `FIONBIO` for the inherited control
socket. Smol's explicit reactor startup sends the network child's observed
deadlines through `epoll_pwait`. The same HTTP/1, verified HTTP/1 and
verified HTTP/2 trace reported four fewer out-of-census entries, all
from timerfd creation or arming. The IPC and SOCKS byte streams use
`read(2)` through the Smol readiness registration. This removed the
`recvfrom` entry with flags zero and null address arguments. The
stream reactor registers read and write interest as each waiter arrives.
The same trace matched epoll creation and registration, IPv4 relay socket
setup, and inherited peer validation. Smol lets the network worker's executor
drive the stream reactor directly. The process-host test checks that the
worker serves a request with one thread. The separate Smol helper's timed
`FUTEX_WAIT_BITSET_PRIVATE` entry disappears. The shared-memory bootstrap and
inherited descriptor cleanup use censused operations. The fork and exec launch
and explicit SIGPIPE policy removed the five pre-exec differences. The
request trace found five of 90 entries outside the census. Four signal
combinations and the main thread's alternate-stack `MAP_STACK` mapping
occur in Rust startup after `execve`.
The `worker_runtime_reports_stack_overflow_before_aborting` test uses the process
launcher with SIGBUS and SIGSEGV initially ignored in the fork child. Ignored
dispositions survive exec, so the launcher resets both before entering the new
image. The witness checks that startup enabled the main thread's alternate
signal stack and installed both handlers on it. It exhausts a guarded Rust thread and requires the thread's overflow diagnostic
on stderr and `SIGABRT` in the exit status returned to the parent.

Build the network-role suite with the adapted x86-64 musl standard library
from the repository root. The preparation step checks the pinned signal-handler
source, copies the standard-library source to scratch, and applies
the Manganese fault-handler patch there. Cargo rebuilds the target standard
library and worker offline. The source override is specific to the pinned Cargo
nightly. Keep the prepared source and build directory for subsequent runs.

```sh
export RUSTC_WRAPPER=kache
__CARGO_TESTS_ONLY_SRC_ROOT=$(scripts/prepare-network-stdlib) || exit 1
export __CARGO_TESTS_ONLY_SRC_ROOT
export CARGO_TARGET_DIR="$PWD/.work/tmp/network-role-target"
export CARGO_UNSTABLE_BUILD_STD=std,panic_abort
cargo test --locked --offline \
  --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test network_role --test network_signal_mask -- --include-ignored
```

For M4 launcher qualification, use that same prepared tree and target directory
in the same shell. The toolchain input is the `rust-src` component selected by
`rust-toolchain.toml` (nightly-2026-11-09). The preparation script verifies
the original signal-handler file and applies `toolchain/musl-signal-stack.patch`
to a scratch copy. Cargo compiles that source for the target. Record the source
revision, compiler, Cargo and artifact digests alongside each comparison:

```sh
git rev-parse HEAD
rustc -vV
cargo -Vv
sha256sum rust-toolchain.toml Cargo.lock toolchain/musl-signal-stack.patch
cargo build --locked --offline --target x86_64-unknown-linux-musl \
  -p asm-headless-fetch --no-default-features --example document_service
launcher="$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/debug/examples/document_service"
python3 -B oracle/harness/https/document_service.py --candidate "$launcher" --cookies
```

The comparison prints the supplied ELF's SHA-256 and launches that executable
as both browser and network child. It checks the redirected cookie requests
and that shutdown reaps the child. Network-role tests start a separate witness
executable. Identify that witness and the test executable for their respective
traces; those results alone cannot qualify the ordinary launcher's ABI or signals.

The `network_launcher` integration test takes the ordinary ELF in
`MANGANESE_LAUNCHER` and checks the running worker's executable. Build it with
the same Cargo settings using `--test network_launcher --no-run`. In an isolated
network namespace, run the resulting test executable with `--ignored`. Its
request fixture binds the appliance relay port 1080 and checks a native
document through the factory and body pipe. Its signal fixture checks SIGTERM,
SIGBUS, SIGSEGV and SIGSYS after the worker has acknowledged its factory.
Disable core dumps for this fixture. Trace the request case separately with
the strace and census commands above, selecting the ordinary ELF as
`--executable` and the test executable as `--harness`.

The adapted launcher at the redirect credential fix (4fd15f8), SHA-256
`668c9a2a64367e5a973ea5fba962da0979ff7a1def6dbc6913d7a0c644e4d573`,
matched Hydrogen on the ordinary redirected-cookie comparison. The same ELF
passed the native request, shutdown and four signal checks. Its native request
trace had 106 network ABI entries, all in the frozen census. The ordinary cookie
comparison still used the assembly navigation path. The separate external-fault
trace and appliance-kernel qualification retain their own limits.

At `8a5cd45`, the adapted launcher had SHA-256
`7fcd0cf2ec5e762138204893b1fdf717d227417f15438b7068b1aecb72380a48`.
It matched the ordinary redirected-cookie comparison and passed the native
request, shutdown and four signal checks. The request trace matched all 106
network ABI entries. Ordinary navigation still used assembly requests at this
revision. Run the library test
`network_role::document_lifetime_tests::native_factory_reuses_worker_after_cancellation_and_success`
to exercise concurrent cancellation and repeated native loads with six shared
router blocks available. The test holds the HTTPS sibling’s body until the
stalled HTTP peer observes closure.

At `6864129`, the adapted launcher SHA-256 was
`958a923c5a393505a65485b6598f24f95b70bd305b07da01b62c5e853b2583aa`.
With `MANGANESE_NETWORK_TRACE=1`, the cookie comparison above requires one
worker-side factory start for each ordinary request. All five requests passed
and both origins observed the same cookies as Hydrogen. The browser supplies
delivery mode and its cookie line through a private control message. The
worker takes the URL and request headers from the validated factory call.
Requests outside the supported projection use assembly admission. Ordinary
responses still use assembly delivery.

The three ignored `network_launcher` tests pass in the fixture namespace with
`--test-threads=1`. The native request trace matches all 106 observed entries.
Repeat the trace with `ordinary_launcher_cancels_a_document_and_serves_the_next`
to exercise a stalled and a successful ordinary HTTPS GET on the same identified
worker. All 101 network ABI entries matched. The four external signals retained
their expected termination statuses. The same ELF matched all six
`--bodies` cases and the `--idle` HTTP/2 PING and shutdown comparison on
separate runs. When the two fixtures ran concurrently, Hydrogen's idle
shutdown failed and the response-body fixture's shutdown probe stalled
before launching Python. The latter reproduced CTRS-228. The cause of
the Hydrogen idle failure is still unknown.

At `b01f25e`, the adapted launcher SHA-256 was
`68af89a19bcd2838a24d5d127028ba4ea4aece912c6001b8286a222af61b4005`.
Run the three comparisons separately with `MANGANESE_NETWORK_TRACE=1`
and `--candidate` set to that build. The `--cookies` trace showed three
URLLoaderClient redirect callbacks and two response heads followed by native
pipe reads. Both peers saw matching cookies. All six `--bodies` cases matched
Hydrogen, including an empty response with a native head and no pipe read.
The `--idle` peers acknowledged the HTTP/2 PING and closed the connection
on browser shutdown.

Run the four ignored `network_launcher` tests serially in the loopback fixture
namespace with `MANGANESE_LAUNCHER` set to the same executable. All four
passed, including the ordinary download witness, which checks the published
files, progress, cancellation, retries and native pipe reads. The request
and ordinary cancellation traces observed 106 and 107 network ABI entries
respectively, all within the frozen census. The adapted `network_role`
suite passed all 32 tests. This revision returned an error on an ordinary
response from a fixture certificate with embedded timestamps.

At `f58313d`, native SSLInfo carries complete signed certificate timestamp
entries and verification dispositions. The adapted launcher's SHA-256 was
`42759bb277fc37574f733fcf3db17671187008348330bac33093dd6fadd98381`.
The seventh `--bodies` case uses a locally trusted leaf with the timestamp
list from the public certificate fixture. The previous launcher returned
`net::ERR_FAILED`. This launcher matched Hydrogen on all seven bodies,
the five cookie requests and HTTP/2 idle shutdown. All four launcher and
32 network-role tests passed. The two network ABI witnesses reported 106
and 107 entries with zero outside the frozen census.

The verifier comparison under `oracle/harness/cert-verify/sct_detail.py`
compares entry fields and disposition with the pinned Chromium verifier
and the Mojo representation with its generated serializer. Thirteen cases
passed, including the pinned default that ignores OCSP-supplied timestamps.
The final certificate holdout passed all 812 cases. The 1,484 seen cases
passed before the OCSP correction and contain no OCSP input.

The adapted runtime resets SIGBUS and SIGSEGV at image startup, installs
alternate-stack handlers with Linux `SA_EXPOSE_TAGBITS`, and retains the
dispositions it replaced. For a user-generated fault signal, it restores the
displaced disposition and queues the original signal information to the same
thread. The signal-mask witness sends one signal after a successful HTTP
request and checks the reaped status for both SIGBUS and SIGSEGV. The guarded
stack witness separately requires the overflow diagnostic and SIGABRT.
[Pinned Crashpad signal handling](https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.79/third_party/crashpad/crashpad/util/posix/signals.cc#302)

The stock two-thread exhaustion probe issued two `MAP_STACK` mappings. The
adapted probe issued zero, installed both alternate stacks, identified the
overflowing thread on stderr and terminated with `SIGABRT`. The 16 network-role and two signal-mask
tests passed. The real request trace matched all 100 observed entries in the
frozen census. To trace the fifteen ordinary network-role cases, replace the
`--exact` argument and test name with
`--test-threads=1 --skip worker_runtime_reports_stack_overflow_before_aborting`.
With the network SIGSYS handler, shared node-link mapping and transferred-portal traffic, all 107 observed entries matched, including worker startup and shutdown.
Use the same exported variables with `make https-document-service` for the frozen
navigation comparison.

For the external fault test, trace the `network_signal_mask` test executable
with `--exact --ignored a_single_user_fault_signal_terminates_the_serving_worker`.
Both signals retained the original sender PID, UID and `SI_USER` code on
redelivery. Three of 96 entries fell outside the frozen census: the fixture's
core-file resource limit and the two `rt_tgsigqueueinfo` argument combinations
for user-generated SIGBUS and SIGSEGV. The frozen trace includes other fault
signals. Full process-host and appliance-kernel qualification remain open.

For a focused trace of refused connects, select
`the_network_role_reports_relay_refusal_without_contacting_the_origin`.
Smol arms both directions for the connect waiter, then reads `SO_ERROR`.
Five runs matched the censused `epoll_pwait` results and reported the
expected relay error. The diagnostic clock uses Rustix's `use-libc-auxv`
option to read the image's existing auxiliary vector. The full network-role trace
shows the request timestamps were collected with no `PR_GET_AUXV` or
`CLOCK_MONOTONIC` syscall.

### Process-host ABI reconciliation (B04 and B08)

Run `make abi-check A=process-host` on Threadripper with `BLINK_ENGINE`
pointing at the prepared engine. The baseline at `3a78f51f` had 64 distinct
findings. The revised run had 49, with no new keys. The browser went from
53 to 40, network from 13 to 10, renderer launcher from 7 to 6 and renderer
from 15 to 13. Both runs exited with make status 2 because the checker
rejects any remaining difference. A shared entry counts once in the union
and once per affected role.
The second pass started at `4c080595` with those 49 findings. Its final
process-host trace still failed contract 10.1 (make exit 2).

| Role | Before | After | Entries observed after |
|---|---:|---:|---:|
| Browser | 40 | 22 | 157 |
| Network | 10 | 6 | 129 |
| Renderer launcher | 6 | 5 | 59 |
| Renderer | 13 | 9 | 137 |
| Distinct outside census | 49 | 24 | |

Unprefixed keys are flags. The fourth column gives the closest non-Crashpad operation in
`oracle/frozen/abi/x86_64.txt`. The census records combinations, so it
cannot establish identical intent or guarantee a safe substitution.

For attribution, repeat the baseline witness in the same container with
`strace -k -ff -y --decode-pids=pidns -s 256`, keeping the per-thread traces
outside the temporary profile. Split `-e trace=` across these groups to keep
startup within the readiness deadline.

- `open,openat,openat2,mkdirat,renameat,newfstatat,fcntl,memfd_create,unshare,prctl,pidfd_open,ioctl,getsockopt,setsockopt,socket,socketpair,accept4,timerfd_create,epoll_create1`
- `recvfrom,recvmsg,clock_nanosleep,timerfd_settime`
- `madvise,epoll_ctl` with `--stack-trace-frame-limit=9`
- `mmap,sigaltstack,rt_sigaction,futex` for early runtime frames

These are diagnostic traces. Filtered captures omit process creation and
cannot furnish census counts. Use the unmodified make target for counts.
The caller column abbreviates stack frames and includes source attribution
where musl unwinding stopped. In particular, musl offset `0x698ca` ended
the accept, sleep and stream read stacks. Match the listener and accepted
fd to `async_io::Async::accept` in the following ioctl stack, the 2 ms
sleep to the renderer shutdown loop, and the stream fds to the corresponding
socket pairs. The huge-page calls ended at musl `madvise+0xe` and
`0x67f43`. The Turso attribution is inferred from its arena sizes and
`storage/buffer_pool.rs`. For the runtime, `std::rt::lang_start_internal+0x394`
queries the alternate stack. The SIGBUS and SIGSEGV reset pairs in the
renderer trace precede the new image's startup sequence.

**A** marks entries absent after the second pass. **B** marks the 24
entries removed in the third pass under decision 23. Roles describe
historical observations. The process-host gate checks the union again
on every run.

| Finding | Baseline roles | Caller or trace evidence | Hydrogen operation or gap | Disposition |
|---|---|---|---|---|
| `accept4:1=AF_INET;3=SOCK_CLOEXEC` | browser | CDP accept_loop, accept4 success on loopback | accept(AF_INET) then F_SETFD | A · acceptfrom and F_SETFD |
| `accept4:3=SOCK_CLOEXEC` | browser | CDP accept_loop, accept4 returning EAGAIN | accept on nonblocking listener | A · nonblocking accept |
| `clock_nanosleep:0=CLOCK_MONOTONIC` | browser | Renderer::drop, 2 ms wait between try_wait calls | nanosleep with remaining time | A · nanosleep and deadline recheck |
| `epoll_create1:0=EPOLL_CLOEXEC` | browser | polling::epoll::Poller::new | epoll_create1(0) then F_SETFD | A |
| `epoll_ctl:1=EPOLL_CTL_ADD;3=EPOLLERR\|EPOLLHUP\|EPOLLIN\|EPOLLONESHOT\|EPOLLPRI` | browser | Poller notification eventfd ADD | ADD EPOLLIN | A |
| `epoll_ctl:1=EPOLL_CTL_ADD;3=EPOLLONESHOT` | browser | Poller idle stream and timer ADD | defer ADD until IN or OUT | A |
| `epoll_ctl:1=EPOLL_CTL_MOD;3=EPOLLERR\|EPOLLHUP\|EPOLLIN\|EPOLLONESHOT\|EPOLLPRI` | browser | Poller::modify, eventfd and stream rearm | MOD EPOLLIN or IN plus OUT | A |
| `epoll_ctl:1=EPOLL_CTL_MOD;3=EPOLLIN\|EPOLLONESHOT` | renderer | Blink MessagePumpEpoll::WatchFileDescriptor, fd 5 | ADD IN plus ONESHOT or MOD IN, coordinate rearm in Blink | B · DEL then ADD with the same one-shot event |
| `fcntl:1=F_ADD_SEALS;2=F_SEAL_GROW\|F_SEAL_SEAL\|F_SEAL_SHRINK\|F_SEAL_WRITE` | browser, renderer | WritableRegion::into_read_only and fonts::prepare | size and seal locks only, no equivalent write lock | B · size and seal locks only, read-only transfer |
| `fcntl:1=F_GET_SEALS` | browser, network, renderer | Region::receive and fonts::prepare | no seal query, keep validation | B · check access, regular file and extent, snapshot read-only bytes |
| `fcntl:1=F_SETFL;2=O_LARGEFILE\|O_NOFOLLOW\|O_WRONLY` | browser | Policy::execute clearing NONBLOCK on staging fd | F_SETFL on RDWR only, avoid the toggle on exclusive creation | B · blocking exclusive creation in a private cwd |
| `futex:1=FUTEX_WAIT_BITSET_PRIVATE;4=FUTEX_BITSET_MATCH_ANY` | browser | async_io helper and blocking-1 idle timeout | untimed WAIT_BITSET_PRIVATE, move deadlines to epoll_pwait | A · epoll deadlines and idle worker retirement |
| `getsockopt:1=SOL_SOCKET;2=SO_DOMAIN` | browser | Broker::start checking reply family | SO_PEERCRED identifies peer only, retain family check | B · broker creates the AF_UNIX reply pair |
| `getsockopt:1=SOL_SOCKET;2=SO_TYPE` | browser | Broker::start checking reply type | SEQPACKET creation, no equivalent type query | B · broker creates the SOCK_SEQPACKET reply pair |
| `ioctl:1=FIONBIO` | browser, network | storage, renderer and CDP registration | F_GETFL then F_SETFL with NONBLOCK | A · fcntl on all streams |
| `madvise:2=MADV_HUGEPAGE` | browser | Turso buffer_pool allocation, madvise on 3145728 and 3164160 bytes | anonymous mmap without huge page hint | A · Turso 15c18f50 |
| `memfd_create:1=MFD_CLOEXEC\|MFD_NOEXEC_SEAL` | renderer | renderer::asset, icu and snapshot | add MFD_ALLOW_SEALING alongside NOEXEC_SEAL | A |
| `mmap:0=NULL;2=PROT_READ\|PROT_WRITE;3=MAP_ANONYMOUS\|MAP_PRIVATE\|MAP_STACK` | browser, network, renderer, renderer-launcher | std startup alternate stack, mmap before sigaltstack | private anonymous RW mapping without MAP_STACK | B · C entry skips alternate stack |
| `newfstatat:0=AT_FDCWD;2=S_IFREG` | browser | role_executable::is_musl_loader on ld-musl | open then fstat regular file | A |
| `open:1=O_CLOEXEC\|O_CREAT\|O_EXCL\|O_LARGEFILE\|O_WRONLY` | network | SimpleCache::stage creating todelete files | exclusive WRONLY creation lacks atomic CLOEXEC | A · exclusive create then F_SETFD |
| `open:1=O_CLOEXEC\|O_CREAT\|O_LARGEFILE\|O_NONBLOCK\|O_RDWR` | browser | Turso UnixIO::open_regular_file, Cookies and History journals | RDWR CREATE CLOEXEC, preserve special-file rejection | B · deadline-bound RDWR CREATE in a child |
| `open:1=O_CLOEXEC\|O_CREAT\|O_LARGEFILE\|O_TRUNC\|O_WRONLY` | renderer-launcher | renderer::launch writing uid_map, gid_map and setgroups | open WRONLY on existing proc files | A |
| `open:1=O_CLOEXEC\|O_DIRECTORY\|O_LARGEFILE\|O_NOFOLLOW\|O_RDONLY` | browser | TransportSecurity::open on profile Default | openat AT_FDCWD with identical directory flags | A |
| `open:1=O_CLOEXEC\|O_LARGEFILE\|O_NOFOLLOW\|O_NONBLOCK\|O_RDONLY` | network | simple::read_file on cache entries | NOFOLLOW read lacks NONBLOCK, preserve FIFO protection | A · broker enforces NOFOLLOW |
| `open:1=O_CLOEXEC\|O_LARGEFILE\|O_NONBLOCK\|O_RDWR` | browser | Turso UnixIO::open_file on journal and tshm | RDWR CLOEXEC, preserve special-file rejection | B · deadline-bound RDWR in a child |
| `open:1=O_CLOEXEC\|O_LARGEFILE\|O_PATH\|O_RDONLY` | browser | initialize_role_executable on /proc/self/exe | open RDONLY CLOEXEC | A |
| `openat2:0=AT_FDCWD;2=O_CLOEXEC\|O_DIRECTORY\|O_PATH\|O_RDONLY\|RESOLVE_NO_SYMLINKS` | browser | Broker::grant_cache root pin | openat directory NOFOLLOW covers only final component | B · walk from / with NOFOLLOW |
| `openat2:2=O_CLOEXEC\|O_CREAT\|O_EXCL\|O_LARGEFILE\|O_NOFOLLOW\|O_NONBLOCK\|O_WRONLY\|RESOLVE_BENEATH\|RESOLVE_NO_SYMLINKS\|RESOLVE_NO_XDEV` | browser | Policy::execute on cache staging file | exclusive open, no equivalent resolution constraints | B · exclusive creation inside a verified cwd |
| `openat2:2=O_CLOEXEC\|O_DIRECTORY\|O_PATH\|O_RDONLY\|RESOLVE_BENEATH\|RESOLVE_NO_SYMLINKS\|RESOLVE_NO_XDEV` | browser | grant_cache and context_parent directory walk | directory openat lacks mount confinement | B · NOFOLLOW component walk with identity checks |
| `openat2:2=O_CLOEXEC\|O_LARGEFILE\|O_NOFOLLOW\|O_NONBLOCK\|O_RDONLY\|RESOLVE_BENEATH\|RESOLVE_NO_SYMLINKS\|RESOLVE_NO_XDEV` | browser | Policy::execute on cache entry | NOFOLLOW open lacks beneath and mount checks | B · NOFOLLOW leaf open in a verified cwd |
| `openat:0=AT_FDCWD;2=O_CLOEXEC\|O_LARGEFILE\|O_RDONLY` | browser | Policy::execute reopening /proc/self/fd/10 for shared memory | absolute open RDONLY CLOEXEC | A |
| `openat:2=O_CLOEXEC\|O_LARGEFILE\|O_NOFOLLOW\|O_NONBLOCK\|O_RDONLY` | browser | transport_security::read_state on TransportSecurity | NOFOLLOW open lacks pinned directory and NONBLOCK | B · reject FIFOs and bound the pinned open |
| `prctl:0=PR_SET_PDEATHSIG;1=SIGKILL` | renderer | renderer::serve setting parent death signal | kill(SIGKILL) lacks automatic parent-death semantics | B · IPC EOF and launcher supervision |
| `recvfrom:3=0;4=NULL;5=NULL` | browser, network, renderer | 8-byte read on the std spawn status socket after stream conversions | read on stream descriptors | B · read on the spawn status socket |
| `recvmsg:1=0;2=MSG_DONTWAIT` | browser | network_greeting::receive requesting peer address | receive_chunk with null name, CMSG_CLOEXEC and DONTWAIT | A |
| `recvmsg:1=MSG_CMSG_CLOEXEC;2=MSG_CMSG_CLOEXEC` | browser, network | broker::receive, plain reply | null name with CMSG_CLOEXEC and DONTWAIT, wait for readiness | A · poll and null-name receive |
| `recvmsg:1=MSG_CMSG_CLOEXEC\|SCM_RIGHTS\|SOL_SOCKET;2=MSG_CMSG_CLOEXEC` | browser, network | broker::receive, SCM_RIGHTS transfer | same null-name receive with rights and readiness wait | A · poll and null-name receive with rights |
| `rt_sigaction:0=SIGBUS;1=NULL;2=SA_ONSTACK\|SA_RESTORER\|SA_SIGINFO` | renderer | musl spawn before renderer exec, inherited BUS handler query | query ONSTACK handler with 0x800 | A · direct exec after clone |
| `rt_sigaction:0=SIGBUS;1=NULL;2=SIG_DFL\|0` | browser, network, renderer, renderer-launcher | std startup SIGBUS default query | query installed BUS handler with 0x800 | B · C entry skips handler query |
| `rt_sigaction:0=SIGBUS;1=SA_ONSTACK\|SA_RESTORER\|SA_SIGINFO;2=NULL` | browser, network, renderer, renderer-launcher | std startup SIGBUS handler installation | ONSTACK with 0x800 returning previous disposition | B · C entry skips handler installation |
| `rt_sigaction:0=SIGBUS;1=SA_ONSTACK\|SA_RESTORER\|SA_SIGINFO\|SIG_DFL;2=NULL` | renderer | musl spawn resetting inherited SIGBUS | default with RESTORER only | A · direct exec after clone |
| `rt_sigaction:0=SIGSEGV;1=NULL;2=SA_ONSTACK\|SA_RESTORER\|SA_SIGINFO` | renderer | musl spawn before renderer exec, inherited SEGV handler query | query ONSTACK handler with 0x800 | A · direct exec after clone |
| `rt_sigaction:0=SIGSEGV;1=NULL;2=SIG_DFL\|0` | browser, network, renderer, renderer-launcher | std startup SIGSEGV default query | query installed SEGV handler with 0x800 | B · C entry skips handler query |
| `rt_sigaction:0=SIGSEGV;1=SA_ONSTACK\|SA_RESTORER\|SA_SIGINFO;2=NULL` | browser, network, renderer, renderer-launcher | std startup SIGSEGV handler installation | ONSTACK with 0x800 returning previous disposition | B · C entry skips handler installation |
| `rt_sigaction:0=SIGSEGV;1=SA_ONSTACK\|SA_RESTORER\|SA_SIGINFO\|SIG_DFL;2=NULL` | renderer | musl spawn resetting inherited SIGSEGV | default with RESTORER only | A · direct exec after clone |
| `setsockopt:1=SOL_SOCKET;2=SO_RCVTIMEO_OLD` | browser | storage::Client::new, 10 s receive timeout | poll IN with bounded nonblocking reads | A · bounded nonblocking read |
| `setsockopt:1=SOL_SOCKET;2=SO_SNDTIMEO_OLD` | browser | storage::Client::new, 10 s send timeout | epoll_pwait OUT with bounded writes | A · bounded nonblocking write |
| `sigaltstack:0=NULL\|SS_DISABLE;1=NULL` | browser | std alternate-stack teardown, sigaltstack SS_DISABLE | stack install and query only, process exit frees stack | B · no alternate stack to disable |
| `socket:0=AF_INET;1=SOCK_CLOEXEC\|SOCK_STREAM;2=IPPROTO_IP` | browser | CDP Endpoint::start_inner → TcpListener::bind | AF_INET STREAM IPPROTO_TCP then F_SETFD | A · TCP then F_SETFD |
| `socketpair:0=AF_UNIX;1=SOCK_CLOEXEC\|SOCK_STREAM;2=0` | browser | services channel and Broker::start storage pair | UNIX STREAM then F_SETFD, serialize with exec | A · F_SETFD plus child descriptor sweep |
| `timerfd_create:0=CLOCK_MONOTONIC;1=TFD_CLOEXEC\|TFD_NONBLOCK` | browser | polling::epoll::Poller::new timer creation | epoll_pwait timeout | A |
| `timerfd_settime:1=0` | browser | Poller wait arming timerfd | epoll_pwait timeout | A |
| `unshare:0=CLONE_NEWNET\|CLONE_NEWPID\|CLONE_NEWUSER` | renderer-launcher | renderer::launch before writing namespace maps | clone with same namespaces and SIGCHLD | A · clone and child self-mapping |
| ioctl `FIONBIO` | browser, network | storage, renderer and CDP registration | fcntl NONBLOCK | A · fcntl |
| madvise `MADV_HUGEPAGE` | browser | Turso buffer_pool allocation → musl madvise | omit optional advice in owned Turso | A · Turso 15c18f50 |
| socket `AF_INET,SOCK_STREAM\|SOCK_CLOEXEC,IPPROTO_IP` | browser | CDP TcpListener::bind | AF_INET STREAM IPPROTO_TCP | A · explicit TCP |
| syscall `accept4` | browser | CDP async_net::TcpListener::accept | accept then F_SETFD | A · acceptfrom |
| syscall `clock_nanosleep` | browser | Renderer::drop → sleep for 2 ms | nanosleep | A · nanosleep |
| syscall `mkdirat` | browser | Broker::grant_cache creating Default/Cache/Cache_Data | mkdir lacks directory pin | B · mkdir in a verified private cwd |
| syscall `openat2` | browser | Broker::grant_cache, context_parent and Policy::execute | openat lacks equivalent path resolution | B · walk directories one component at a time |
| syscall `pidfd_open` | browser | async_process::reaper::wait::available probing own PID | wait4 or waitid for owned children, use child notification | A · defer unused process driver |
| syscall `renameat` | browser | Policy::execute publishing staged cache entry | rename lacks pinned parents | B · rename within the pinned cache directory |
| syscall `timerfd_create` | browser | Poller::new monotonic timer | epoll_pwait | A |
| syscall `timerfd_settime` | browser | Poller wait rearming timer | epoll_pwait | A |

The third pass starts at `6c4f4cf7`, which already includes both earlier
lanes. A passing trace observed 135 browser entries, 118 network entries,
51 renderer launcher entries and 127 renderer entries. All four sets
were subsets of the frozen census. Scheduling can change the totals.
Run the unmodified make target above, followed by
`make assembly A=process-host`, `oracle/harness/sandbox/control.py check`
and both `oracle/harness/blink-embed/compare.sh` modes (`renderer` and
`static_renderer`). The Smolith reactor snapshot is pinned at
`4617a573` on the durable `manganese-abi` branch.

The census allows `openat` with DIRECTORY and NOFOLLOW only at AT_FDCWD.
A fork child walks one component at a time in a private cwd.
Before operating in a directory it checks the device and inode of the
opened cwd against the retained descriptor. The child cannot change
the browser's cwd. Exclusive creation rejects existing links. Other opens
use NOFOLLOW. The broker uses no procfs paths to resolve grants. The
process-host witness checks that the cache child is a direct browser
child with the configured cache cwd and one socket after navigation. Its
syscalls count toward the browser census. A
same-filesystem bind mount is no longer excluded. The broker uses
`rename` for same-directory staging. Three paths outside this witness
still use `renameat`. Cross-directory broker moves need two directory
pins. HSTS updates to `TransportSecurity` and local download publication
each rename within one directory. Their publication routines use the
open directory descriptor directly and can still publish if the parent
has moved. One-shot file tasks require the directory to remain at its
original path. The retained cache cwd survives moves. The original grant boundary
and symlink controls remain in force.

For Turso startup (`313cbfb801` on `manganese/abi-open`) the browser
opens each file in a child and receives the
descriptor over a Unix socket. It kills and reaps a blocked opener at the
database deadline. The opener uses ordinary RDWR with optional CREATE.
Turso rejects non-regular files before locking. TransportSecurity and
cache reads reject FIFOs and bound the open even if a file changes type.
The process witness retries a disappearing helper during enumeration and
still requires one browser, one network process and the confined renderer.

The browser creates each Unix seqpacket response pair and sends its reader
to the next requester before accepting the request. Only the broker can
choose the response destination. The descriptor also routes concurrent
replies without a lock in the SIGSYS handler. The storage stream is
delivered once on request. Both ends reject excess rights and truncation.

Region producers lock grow, shrink and further seals. A receiver checks
access mode, regular-file type and extent. It copies a PROT_READ mapping
before lending Rust slices. A retained writer may change the bytes during
that copy. The renderer replaces writable font descriptors with read-only
ones before confinement. The external witness checks the three seals and
each descriptor's access mode. The private linker adapts the old archive's
font-only WRITE request until the bridge is rebuilt.

The shared C entry checks standard descriptors, consumes musl argv and
installs SIGPIPE policy. It skips Rust startup and cleanup, so a stack
overflow can terminate with plain SIGSEGV. The private link keeps std's
fork and exec error propagation, resets SIGPIPE to default with a null
restorer, and reads the spawn status socket with read. Blink rearms a
one-shot input watch with DEL followed by ADD.

The browser shuts down IPC and waits for the launcher. The launcher
watches for hangup without reading the renderer's requests. It gives
the renderer 300 ms to return on EOF, then sends SIGKILL to its still
unreaped child (PID 1 in the renderer namespace) and reaps it. Both
process-host gates check ordinary shutdown and repeat the navigation
with an infinite JavaScript evaluation. The witness waits for the
renderer main thread to consume 100 ms of user CPU time before sending
`Browser.close` and checks the entire tree against the eight-second limit.

### Network diagnostics

`MANGANESE_NETWORK_TRACE=1 make https-document-service` runs the frozen
navigation comparison and saves the candidate's trace in `network-trace/events.json`
under the run directory. The collector accepts up to 4,096 records of at most
256 payload bytes and counts rejected records. Each record includes the process
and thread IDs, a request ID scoped to the control connection, and a timestamp
from Linux `CLOCK_MONOTONIC`. The browser and its child share that clock. The
diagnostic channel carries request milestones without URL, header or body data.

The launcher emits Chrome JSON instant events in timestamp order on stdout after
shutdown. The comparison checks both process IDs, event order, stable request
identity and the payload shape. A separate integration test correlates canceled
and completed requests with the actual relay and browser outcomes. Renderer and
GPU instrumentation remains open. [Chrome JSON trace format](https://perfetto.dev/docs/getting-started/other-formats#chrome-json-format)

### Browser diagnostics

```sh
export BLINK_HYDROGEN=/absolute/path/to/extracted/browser
make box BOX=diagnostics
make box BOX=diagnostics LANE=holdout
```

Both lanes run Hydrogen and the `document_service` example with the same
switches, scenario by scenario, and require equal observations. `witness.py`
compares the trace file, the DevTools banner, the error lines and the exit
status. `launcher.py` compares [launch and shutdown](#launch-and-shutdown). The
box has no fuzz lane.

`--trace-startup=CATEGORIES --trace-startup-format=json
--trace-startup-file=PATH` writes a Chrome JSON trace, mode 0600, that replaces
any file at `PATH`. `--trace-startup-duration` follows Hydrogen:

| Value | The file is written |
| --- | --- |
| Positive seconds | When they expire, or at `Browser.close` if that comes first |
| Absent, `0` or negative | At `Browser.close` |
| Not a number | After 5 seconds, or at `Browser.close` if that comes first |

SIGTERM before the write leaves no file. A file that cannot be written logs one
`ERROR` line and the browser keeps running. The launcher rejects other trace
formats, category patterns (`*`, `-name`) and a missing
`--trace-startup-file`, where Hydrogen writes a protobuf trace. It also rejects
a launch that sets both `--trace-startup` and `MANGANESE_NETWORK_TRACE=1`.

The trace holds browser startup steps under `startup` and the request
milestones of the browser and network processes under `toplevel`. It does not
reproduce Chromium's scheduler, Mojo or renderer events. As in Hydrogen, the
network process is named only when `toplevel` is recorded.

The browser prints `DevTools listening on ws://…` to stderr after startup.

#### Launch and shutdown

The launcher takes Chromium's switch syntax: one or two leading dashes, the last
occurrence wins, and `--` ends the switches. It ignores switches it does not
know, which includes most of the appliance's headless list. Those switches have
no effect yet, including `--force-prefers-reduced-motion` and
`--hide-scrollbars`, which a renderer has to honour. It refuses to start when
ignoring a value would change what the launch asked for: a relay that is not a
numeric loopback SOCKS5 address, a proxy bypass list other than `<-loopback>`,
`--ozone-platform=wayland`, a zero or unreadable DevTools port, a relative
profile or cache directory, a start URL that is not `about:blank`, HTTP or
HTTPS, and `--restore-last-session` with an HTTP or HTTPS start URL.

SIGTERM, SIGINT and SIGHUP shut down as `Browser.close` does, and the browser exits
0, whether the signal reaches the browser alone or its process group. A second
delivery of the same signal kills it. Hydrogen's SIGTERM path does not commit
cookies set in the last 30 seconds; Manganese commits them on all three signals.

When the network process dies, the browser logs `Network service crashed or was
terminated, restarting service.` and starts another, and tries again if the
replacement fails to start. It waits longer, up to one
second, each time a replacement dies within ten seconds, and gives up after 16
such restarts in a row, so a process that cannot stay up does not restart without
end. A
navigation still waiting for its response fails with `net::ERR_ABORTED`, a
response cut off in its body fails with `net::ERR_FAILED`, and committed
persistent cookies and the disk cache carry over.

The reference runs without the appliance's `NetworkServiceInProcess2` feature
in this comparison, so it has a network process to kill. The comparison does not
read page titles, which need a renderer.

### Document request interception

The live DevTools service pauses a top-level document at the request stage for
`Fetch.enable` with no patterns or with `urlPattern` globs. `Fetch.continueRequest`
continues it unchanged, `Fetch.fulfillRequest` answers it and `Fetch.failRequest`
fails it. The `Fetch.requestPaused` event follows `Network.requestWillBeSent` and
carries its Network ID when the session enabled Network. An attached session owns
its pause. Disabling Fetch or detaching that session lets the request continue.
The native test checks that SOCKS stays untouched until continuation and confirms
the continued URL on the wire using both transports.

A fulfilled response follows the network path for redirects, MIME sniffing and
`Set-Cookie`, which the network role stores when it owns the cookie jar. It does
not install HSTS or enter the cache.

The frozen comparison runs one scenario list in Hydrogen and in Manganese over
both transports and requires equal Network and Fetch event traces, response
bodies, cookies, parameter errors and SOCKS destinations. It covers the URL
wildcards, fulfilled redirects and headers, every `errorReason` class, and
interception of an upgraded navigation.

```sh
MANGANESE_FROZEN_CHROME=/absolute/path/to/browser/chrome \
  cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test browser_session document_interception -- --ignored --test-threads=1
```

Only document navigations started by the browser pause. Subresources, frames,
page-initiated navigations, response-stage patterns and modified
`Fetch.continueRequest` fields remain open. The first two need renderer
integration, which the frozen `appliance-native` and audio workloads also need.

A server's Basic or Digest 401 on a document navigation is handled before the
body is read, in the order Chromium's `HttpAuthController` uses:

1. Renew a stale Digest nonce, once per request.
2. Drop the rejected identity from the cache.
3. Send the URL's own `user:password`, once.
4. Send the cached identity for the same origin, scheme and realm.
5. Ask the session that paused the request with `handleAuthRequests`.

`Fetch.authRequired` reuses the interception ID and request metadata from the
first pause, and fires again after every rejected answer. `CancelAuth` delivers
the 401 document. `Default`, `Fetch.disable`, a detached session and a navigation
with no handler fail with `net::ERR_INVALID_AUTH_CREDENTIALS` after
`Network.responseReceived`, as headless Hydrogen does; such a failure does not
return an HTTPS-upgraded navigation to HTTP. An unsupported scheme delivers the
401 document. A 407 from an origin fails with `net::ERR_UNEXPECTED_PROXY_AUTH`;
the only egress is SOCKS5, so there is no HTTP proxy to authenticate to.

Credentials stay in browser memory, shared by every page. A request in a
challenged directory sends them before any challenge, unless its URL names a
user. The browser keeps at most 20 realms and 10 paths per realm. As Hydrogen
does, a URL carrying credentials appears as written in CDP events and in
navigation history; the request line, cookies and the disk cache never see them.
[Chromium authentication cache](https://raw.githubusercontent.com/chromium/chromium/156.0.8078.79/net/http/http_auth_cache.h)

`oracle/harness/devtools-endpoint/document_auth.py` runs one scenario list in
Hydrogen and in Manganese over both transports and requires equal Network and
Fetch event traces, response bodies, command errors and origin `Authorization`
fields:

```sh
MANGANESE_FROZEN_CHROME=/absolute/path/to/browser/chrome \
  cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test browser_session document_authentication -- --ignored --test-threads=1
```

The older witnesses under `oracle/harness/http-auth/` and the TLS fixture in
`cdp_delivery` still cover protection-space reuse and an authorized retry while
the origin holds the 401 body open.

Known differences from Hydrogen:

- Manganese refuses a username containing a colon, and control characters in
  either field, and treats that answer as `Default`. Hydrogen sends them.
- A wrong-stage command returns Hydrogen's error, but Hydrogen then answers
  every further command for that request with `Invalid state for
  continueInterceptedRequest` and leaves it paused. Manganese keeps the pause
  answerable.
- The `Network.*ExtraInfo` events are not emitted.

Subresource, frame and `EventSource` challenges neither send cached credentials
nor raise `Fetch.authRequired`; that needs renderer integration.

The Digest fixture runs through the same request-pause and challenge path. It
checks MD5, SHA-256, both session variants, username hashing, the default
algorithm, legacy no-qop fallback, Digest selection over a separately offered
Basic challenge, and empty-nonce rejection. It verifies the Authorization
response at each origin, including the canonical path and query, and checks
that client nonces differ across requests. SHA-256 uses the pinned Graviola
provider. RustCrypto `md-5` is used for the legacy MD5 protocol variant.
The reuse fixture checks the nonce count on subsequent requests within the
challenged directory. Closing a paused target before egress leaves that count
untouched. The origin holds a stale 401 body open until the browser retries
with the replacement nonce and count 1. The following request uses count 2.
Requests outside the protection space carry no Digest header. Both transports
match the pinned browser.
[Chromium Digest handler](https://raw.githubusercontent.com/chromium/chromium/156.0.8078.79/net/http/http_auth_handler_digest.cc)

```sh
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test cdp_delivery fetch_pause_requires_the_owning_session_before_socks_egress
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test cdp_delivery basic_authentication_retries_without_consuming_the_challenge_body
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test browser_session basic_credentials_stay_in_their_protection_space
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test browser_session digest_credentials_match_the_frozen_browser_at_the_origin
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test browser_session digest_reuse_renews_a_stale_nonce_before_reading_its_body
LD_LIBRARY_PATH="$BROWSER/lib" python3 -B oracle/harness/http-auth-digest/witness.py \
  "$BROWSER/chrome" --reuse
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test browser_session combined_authentication_fields_offer_only_their_first_challenge
```

The [combined-field witness](../oracle/harness/http-auth-combined/README.md) matches
Hydrogen in both transports. Within one field, the first scheme determines the
challenge offered to DevTools. A later field can supply a valid fallback. The
witness also checks quoted commas and the Basic or Digest authorization on the wire.

### Empty responses and stopped navigations

A 4xx or 5xx response whose decoded body is empty fails the navigation with
`net::ERR_HTTP_RESPONSE_CODE_FAILURE` after `Network.responseReceived`, and no
history entry or document replaces the previous one. Hydrogen then loads its
error page under the same request and reports `Network.loadingFinished`;
Manganese reports that event with no encoded bytes.

`Page.stopLoading` before the response commits ends the navigation with
`net::ERR_ABORTED`: the request reports `Network.loadingFailed` as canceled, the
frame stops loading, and only then is the command answered. After the commit the
command is answered first, the frame stops loading, the request reports no
terminal event and the partial document stays. A download keeps running.

`oracle/harness/devtools-endpoint/document_outcomes.py` compares these cases
with Hydrogen over both transports:

```sh
MANGANESE_FROZEN_CHROME=/absolute/path/to/browser/chrome \
  cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test browser_session document_outcomes -- --ignored --test-threads=1
```

Known differences from Hydrogen:

- Hydrogen commits an error page for every failed navigation: it emits
  `Page.frameNavigated` for `chrome-error://chromewebdata/`, adds a history
  entry for the failed URL and returns the page from `Network.getResponseBody`.
  Manganese commits no error page.
- Hydrogen serves a fresh cached 4xx from disk. Manganese stores only 200
  responses.
- When an error response holds back its body, Hydrogen publishes
  `Network.responseReceived` at the head and Manganese at the first body byte.
- A chunked empty 401 delivered by `CancelAuth` to a debugger commits, because
  its body is never read. A declared length of zero fails as Hydrogen does.
- `Page.frameStoppedLoading` is emitted only for a stopped navigation.
- The renderer commits the declared media type, not the sniffed one.

### Symmetric Web Crypto

The backend uses the pinned Graviola provider for SHA-2, HMAC and AES-GCM's
96-bit IV and 128-bit tag path. It uses RustCrypto AES and GHASH for the other
IV and tag sizes that Hydrogen accepts. AES-GCM authenticates before releasing
plaintext. Keys retain their usage and extractability settings.

The native Hydrogen fixture runs Web Crypto on a secure loopback origin and
compares 15 observations with the Rust backend, including a rejected authentication
tag. Another 19 observations exercise symmetric AES-GCM and HMAC JWK import and
export, including algorithm mismatches, key operations, and extractability checks.
The Rust API takes dictionary fields after Web IDL conversion. The Rust tests also
use standard known-answer vectors. Key generation uses system entropy. The frozen browser matches 22 observations
of usages, lengths, extractability and the `getRandomValues` byte quota. The Rust
byte-storage API relies on the binding to validate the JavaScript array type.
Another 32 observations match HMAC raw and JWK import with a bit length, including
masking unused bits, exported keys and signatures.
AES-CBC uses the pinned Graviola provider and PKCS#7 padding. The native fixture
matches 25 observations of 128-bit and 256-bit keys, raw and JWK input, key generation,
usage checks, ciphertext, and rejected IVs, lengths and padding. AES-192 import and
generation return the same `OperationError` as the frozen browser.
Raw HKDF and PBKDF2 keys derive bits and AES-CBC, AES-CTR, AES-GCM, AES-KW or HMAC
keys. SHA-2 uses Graviola HMAC. SHA-1 uses the RustCrypto SHA-1 primitive already
used by Graviola's TLS-CBC component and RustCrypto HMAC. The original PBKDF2 fixture compares 72 generated
observations with Hydrogen, including all four PBKDF2 hashes, supported key targets,
multiple output blocks, empty inputs, and rejection rules for lengths and usages.
The box lanes extend this coverage to HKDF with all four hashes, the remaining KDF
targets, AES-CBC and AES-GCM wrapping, GCM authentication failure with each tag size,
and the version and variant bits of `crypto.randomUUID()`. Native musl tests anchor
the extra AES-GCM and HKDF parameters to NIST SP 800-38D and RFC 5869 vectors.

The AES-CTR and AES-KW box lanes run the same input cases through native Hydrogen
and the Rust backend. They compare ciphertext and wrapped bytes, successful
unwrap, usage and extractability checks, generation metadata, and raw and JWK
round trips. The CTR cases exercise counter rollover without changing the nonce
prefix and reject inputs that would reuse a counter block. The KW cases include
malformed lengths and invalid integrity checks. Hydrogen rejects 192-bit keys
for both modes. Native musl tests anchor the primitives to NIST SP 800-38A and
RFC 3394.

The same lanes compare Ed25519 signing and verification and X25519 agreement,
including partial-bit output and AES key derivation. The fixtures exercise raw
public, SPKI, PKCS#8 and JWK import/export with malformed DER, mismatched JWK
public coordinates and low-order X25519 peers. Native musl tests use the RFC
8032 and RFC 7748 known answers.

The P-256, P-384 and P-521 ECDSA/ECDH lanes compare raw compressed and uncompressed
points, SPKI, PKCS#8 and JWK, including strict DER boundaries, compressed points
inside PKCS#8 and invalid private/public combinations. Hydrogen verifies signatures made by Rust and
Rust verifies signatures made by Hydrogen for SHA-1 and SHA-2. ECDH compares
derived bits and AES keys byte for byte. The native tests anchor verification
with RFC 6979 and check the P-384 generator's shared x-coordinate.

The RSA lanes cover RSA-PSS, RSASSA-PKCS1-v1_5 and RSA-OAEP for SHA-1 and SHA-2,
including PKCS#8, SPKI and two-prime JWK round trips. Both implementations
consume the other's signatures, ciphertexts and wrapped keys. The corpus
checks label mismatches, PSS salt boundaries, malformed DER, altered CRT
coefficients and invalid key-generation parameters. Raw RSA keys have no
Web Crypto format. Hydrogen caps generation at 8192 bits and accepts imported
RSA public moduli up to 16,384 bits. Native musl tests replay the test-only
RSA anchors from Hydrogen.
`make box BOX=web-crypto LANE=record-rsa-anchors` emits a fresh test key and
its observations using the same secure loopback origin.

`subtle_crypto` exposes the `SubtleCrypto` operations over a `CryptoKey`. Each
operation rejects in Chromium's order and returns an `Error` with Hydrogen's
`DOMException` name and message. The last box lane runs the same step programs
through `script.js` in Hydrogen and through `examples/script_parity.rs`, and
compares every result, name and message exactly. It drops the content of random
keys and signatures and compares their shape. The programs cover import, export
and generation for every supported algorithm and key format, usage and
extractability rules, JWK members including those reachable only through
`unwrapKey`, cipher parameters, HKDF and PBKDF2 lengths and derived key types,
AES, HMAC, ChaCha20-Poly1305, P-521 and RSA limits, `getPublicKey`, `wrapKey`
and `unwrapKey`.

The post-quantum algorithms are ML-KEM-768, ML-KEM-1024, MLKEM768-X25519 and
ML-DSA-44, -65 and -87, with `encapsulateKey`, `encapsulateBits`,
`decapsulateKey`, `decapsulateBits` and `SubtleCrypto.supports()`. A private key
is its seed. ML-KEM-768 is Graviola's. ML-KEM-1024 is the RustCrypto `ml-kem`
crate and ML-DSA the `ml-dsa` crate. Both are pure Rust and state that nobody has
audited them; `ml-dsa` has had advisories for timing and verification faults,
fixed before the pinned version. The hybrid KEM, which Graviola does not offer,
is composed in `mlkem768_x25519.rs` from Graviola's ML-KEM-768, X25519 and
SHA-3. Known answers come from NIST ACVP, Wycheproof and the hybrid draft's
vectors, in `tests/data/post-quantum-vectors.json`.

`post_quantum_cases.py` adds their step programs, a `supports()` matrix and EC
keys on a curve other than the requested one. Encapsulations and signatures are
randomized, so the box also has each implementation decapsulate and verify what
the other just produced.

The stand-in for the script binding converts arguments and adds the
`Failed to execute` prefix that Blink puts on exceptions thrown before a promise
exists. Rejections that Web IDL raises, such as a missing dictionary member, are
the binding's and are not compared.

An unwrapped JWK is parsed with the JSON extensions Chromium allows: a byte
order mark, comments, `\x` escapes and unescaped line breaks in strings.

A PKCS#8 import reads the version, which must be zero, the algorithm identifier
and the private key, and ignores whatever else the outer SEQUENCE holds, whether
or not it is DER. Bytes after that SEQUENCE, inside the algorithm identifier or
inside the private key are a `DataError`, and RSA parameters must be NULL.
Export encodes the key again, so the ignored bytes are not kept. An EC key that
arrived with a compressed public point is exported with one.
`pkcs8_cases.py` covers these rules.

An SPKI import accepts one parameter encoding for each key type: NULL for RSA,
the named curve's OID for EC, and no parameters for Ed25519, X25519, ML-KEM and
ML-DSA. Anything else is a `DataError`, including omitted RSA parameters and a
curve spelled out as explicit parameters. `spki_cases.py` covers these rules.

A PKCS#8 EC private key also accepts explicit `SpecifiedECDomain` parameters
matching P-224, P-256, P-384 or P-521 (in the outer `AlgorithmIdentifier` or the
inner `ECPrivateKey` `[0]` parameters, with optional cofactor `1`, optional
unvalidated seed BIT STRING, leading-zero-padded `a`/`b`, and uncompressed
generator), matching BoringSSL's `EC_KEY_parse_parameters`. Re-exporting writes
the canonical named curve OID; mismatched explicit curves (including P-224)
report the different-curve `DataError` after validating the key. `pkcs8_cases.py`
covers these rules.

Blink and V8 bindings and origin isolation wait on the engine archive. Credential
persistence and full Web Crypto WPT and adversarial-corpus qualification remain open.

```sh
MANGANESE_FROZEN_CHROME=/absolute/path/to/browser/chrome \
  python3 -B oracle/harness/web-crypto/compare.py
MANGANESE_FROZEN_CHROME=/absolute/path/to/browser/chrome \
  python3 -B oracle/harness/web-crypto/compare_pbkdf2.py
export BLINK_HYDROGEN=/absolute/path/to/browser
make box BOX=web-crypto
make box BOX=web-crypto LANE=holdout
make box-fuzz BOX=web-crypto
cargo test --locked --target x86_64-unknown-linux-musl -p web-crypto
```

## Bidirectional storage witness: `profile-handoff`

`make assembly A=profile-handoff` runs `crates/asm-profile-handoff`'s profile tests against
the accepted `leveldb` crate, the `profile-cookies` cookie store, the `profile-indexeddb` IndexedDB
store, the `profile-preferences` Preferences store and the frozen x86_64 archive.
`oracle/harness/profile-handoff/session.py` copies a profile
into or out of an appliance-shaped `Session`, starts the browser with the frozen switches, and runs
`sidecar.py` through CDP. The `write` and `read` modes navigate to `https://profile.test/` through
`Fetch.enable` and write or read Local Storage and IndexedDB. The `cookie-write` and `cookie-read`
modes set and read cookies and print one normalized line per cookie from `Storage.getCookies` plus
the page's `document.cookie`; `cookie-read` copies the closed profile back out so Rust can reopen
what the browser left. The `idb-write`, `idb-read` and `idb-append` modes write, read, or read and
then extend IndexedDB through the page's API and print one normalized line per database, object
store, index, record and live index entry, in the order the page's cursors return them;
`idb-append` copies the closed profile back out. The `preferences` mode launches the browser on a
copied profile and copies the closed profile back out, so the test can inspect what Hydrogen
rewrote after a Rust edit. No live service is contacted, every session is
bounded by `Browser.close` plus a 300 s `timeout` wrapper, and the tests run one browser session at
a time.

### Local Storage over LevelDB

The four steps and the control are:

1. `step1_frozen_browser_writes_a_profile_the_rust_reader_opens`: the browser writes two Local
   Storage values, a delete and an IndexedDB record; the Rust reader opens the resulting Local
   Storage database, reads the values, the `VERSION` key and the delete, and sees the IndexedDB
   directory still present.
2. `step2_rust_changes_state_flushes_and_reopens_it`: Rust changes one value, deletes another and
   adds a third in a synchronous `WriteBatch`, flushes, closes and reopens the database, and reads
   the same changed state.
3. `step3_frozen_browser_reopens_the_manganese_written_profile`: the frozen browser reopens that
   profile and observes the changed Local Storage values, the deletion and the original IndexedDB
   record.
4. `step4_interrupted_write_recovers_for_both_readers`: Rust writes a further value, the active
   write-ahead log is cut short by 16 bytes, and both the Rust reader and the frozen browser reopen
   on the previously committed state instead of a fresh profile.
5. `negative_control_incompatible_value_breaks_the_browser_reopen`: Rust writes the same text as
   raw bytes without Chromium's type byte; the Rust reader sees the bytes, but the browser's
   reopen fails its expectation. A sensitivity check writing the compatible encoding to the same
   key makes that expectation pass, so the control detects a compatibility break rather than an
   unavailable browser.

The observable Local Storage encoding the consumer had to match is a key of
`_<origin>\0\x01<name>` and a value with either type byte `0x01` followed by one Latin-1 byte per
character, or type byte `0x00` followed by UTF-16LE code units; `VERSION` holds `"1"`. Using UTF-8
after `0x01` passes for ASCII but mangles non-ASCII text in the browser, so step 3 asserts the exact
changed string including a lambda. Internal database byte layout is not compared: the evidence is
cross-reader and cross-writer reopen, semantics and recovery, as the owner's storage rule requires.

The Local Storage assembly consumes the reusable `profile-local-storage` owner. Its atomic
operations preserve JavaScript UTF-16 code units, canonical first-party HTTP and HTTPS storage
keys, and per-area metadata. A separate native witness reads two Hydrogen-written origins,
writes a third, and has Hydrogen reopen the profile. It checks lone surrogates and isolates
clears and mutations to one origin. Partitioned and opaque storage keys remain open.

The live browser worker also owns Local Storage for attached DevTools targets. It accepts
the canonical first-party storage key or origin of the committed frame. Mutations reply
before publishing events to enabled sessions at the same origin. An unchanged set and
a missing removal emit no event. The browser matches Hydrogen's key order by maintaining
mutation order over the pinned hash table and rebuilding it from encoded keys when it
opens the database. Both transports pass the 48-case DevTools witness. A separate service
restart reads back the exact lone surrogates written through DevTools. Partitioned
areas and renderer bindings remain open.
[DOM Storage witness](../oracle/harness/dom-storage/witness.py)

```sh
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test browser_session local_storage_commands_resolve_the_committed_origin_and_broadcast_to_it
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test cdp_delivery devtools_local_storage_reopens_persistent_values_after_browser_restart
```

With `--restore-last-session`, the document service reads the latest
`Default/Sessions/Session_*` log and the corresponding tab namespaces in
the profile's Session Storage database. On clean shutdown it preserves the
existing commands and the first-write marker, then appends supported changes.
An ordinary launch preserves the prior session log. Use the profile with one
browser at a time. Manganese restore clients coordinate with an advisory lock
and detect changes to the saved log. Hydrogen uses its own profile ownership
mechanism.

To reproduce the live handoff, point `MANGANESE_FROZEN_BROWSER` at the verified
Hydrogen executable and run the following test. Set `MANGANESE_SESSION_SCRATCH`
to a directory on the filesystem under test. The fixture starts with both a
populated session and a valid empty session, reopens each in Manganese twice,
and checks the restored URL, UTF-16 storage and back navigation in Hydrogen.

```sh
cargo test --locked --offline --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test browser_session restored_session_storage_crosses_the_hydrogen_boundary -- --ignored --exact
```

The `restored_selected_tab_is_observable_and_saved_across_hydrogen` test
uses the same command with `--ignored --exact`. Hydrogen selects the first
of two loaded tabs. Manganese restores both in order, activates the second
and closes. Hydrogen reopens with the second tab visible.

Run the live storage-service box with `BLINK_HYDROGEN` pointing to the extracted
Hydrogen `browser` directory. The box runs the DOM Storage and per-area quota
witnesses against Hydrogen and both Manganese transports, then runs the
bidirectional multi-window handoff. Run on Threadripper with loopback available.

```sh
CARGO_BUILD_JOBS=8 /usr/bin/flock /tmp/stuff-build-slot-2.lock taskset -c 0-7 \
  unshare -Urn sh -c 'ip link set lo up && exec make -j8 box BOX=storage-service'
```

Keys and values count two bytes per UTF-16 code unit. At the 10 MiB limit,
an oversized insertion or replacement receives CDP success and emits no change
event. The full area retains its value and accepts a write after the entry
shrinks. A separate Local Storage origin and a separate same-origin Session
Storage tab can still write while the area is full. Their values survive
clearing the previously full area. The earlier reference-page comparison also
checked the JavaScript quota exception in Hydrogen.

The session reader also applies Chromium's front, back and range navigation prune
commands. On a new navigation after Back, the writer appends a range prune
before the new entry. To compare the saved history, set
`MANGANESE_FROZEN_BROWSER` and run:

```sh
cargo test --locked --offline --target x86_64-unknown-linux-musl -p profile-sessions \
  --test hydrogen hydrogen_restores_replaced_forward_history -- --ignored --exact
```

Hydrogen saves a tab with forward history. Manganese branches from its selected
entry. After restart, Hydrogen's `Page.getNavigationHistory` returns the original
page and the new current page in order. The ordinary musl document launcher
also passed this comparison using an HTTP origin. Run `history.py BROWSER PROFILE
capture http://127.0.0.1:PORT/` against a local HTML server. Mount that profile
at `/profile`, start the launcher with `--restore-last-session` and forward its
SOCKS requests to the server. Once the restored document commits, enable
`Network` on its target, navigate to `/third`, wait for `Network.loadingFinished`
and close the browser. Run the same script with `verify` in place of `capture`.
The launcher requested `/first` and `/third`, in order, and Hydrogen reopened
the latter with the former as its previous history entry.

The headless multi-window handoff starts with Hydrogen writing two windows
with two tabs each. One tab comes from `window.open` and inherits a copy of its
opener's Session Storage. Manganese restores the window IDs, tab order, storage
namespaces, selection and geometry. It closes one tab, navigates the cloned tab,
updates its UTF-16 storage independently of its opener, and adds an empty tab.
Hydrogen reopens the resulting two windows with the expected membership,
bounds, visible tabs, Session Storage values and the cloned tab's navigation
history. Both Manganese transports run the handoff and check that a new window
after restore uses position 30. The DOM Storage witness also checks that
page-scoped `Target.createTarget` creates a tab with no opener or inherited values.
Set `MANGANESE_FROZEN_BROWSER` to the verified executable and run in a
loopback-only network namespace on the supported host:

```sh
unshare -Urn sh -c 'ip link set lo up && exec "$@"' sh \
  cargo test --locked --offline --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test browser_session hydrogen_and_manganese_restore_each_others_session_windows \
  -- --ignored --exact --nocapture
```

Live opener cloning in Manganese requires the renderer's `CreateNewWindow`
handoff so the browser can resolve and clone the opener's namespace. Top-level
site partitioning needs committed child frames and a browser-owned mapping from
frame identity to storage key. Storage-pressure eviction, buckets and
persistence grants depend on the quota-managed stores and their usage and
permission protocols. Those paths remain open.

The capacity witness drives 140 ordinary document navigations after restoring a
Hydrogen profile, then checks every retained entry and the selected index in
Hydrogen. Run it in an isolated network namespace, with a short `TMPDIR` under
the repository's `.work/tmp`, and pass the verified browser and musl launcher:

```sh
unshare -Urn sh -c 'ip link set lo up; exec python3 -B oracle/harness/session-storage/capacity.py "$1" "$2"' sh "$MANGANESE_FROZEN_BROWSER" "$MANGANESE_LAUNCHER"
```

The comparison retained `/90` through `/139` in order and selected `/139`.

The Local Storage owner consumes the public `leveldb::open_db`,
`leveldb::ChromiumOptions`, `leveldb::engine::{DB,
ReadOptions, WriteBatch, LdbIterator}` and the existing `DB::get_with_options`, `DB::write`,
`DB::flush_background_work`, `DB::close` and iterator methods. The IndexedDB store added one
option: `ChromiumOptions::comparator`, a `leveldb::Comparator` that is `Bytewise` by default or
`Custom` with a function that makes a `leveldb::engine::Cmp`; a function rather than a shared
comparator keeps `ChromiumOptions` `Send` and `Sync`. `engine_options` installs it, so `open_db`,
`destroy_db`, `repair_db` and `rewrite_db` honor it. The box binary sets `Bytewise`
explicitly, so its behavior is unchanged, and `make box BOX=leveldb` still passes every seen case.
`crates/leveldb` already had a library target, so the store depends on it directly.

### Cookies over SQLite

The consumer is `crates/profile-cookies`, a port of Chromium 156's `SQLitePersistentCookieStore`
backend (`net/extras/sqlite/sqlite_persistent_cookie_store.cc` and
`sqlite_persistent_store_backend_base.cc`) onto the accepted sqlite box adapter: its
`sql::Database` and `sql::MetaTable` port over the Turso fork. `crates/sqlite` now exposes a
library target (`src/lib.rs`) with `sqlite::database`, `sqlite::engine`, `sqlite::meta_table` and
`sqlite::sql_value`; `profile-cookies` depends on it by path and no longer compiles the adapter
files through `#[path]`. The box binary and the library share those modules, `chromium_config`
stays private, and the box was re-accepted for the split (receipt revision `eb1d9e3`). The store
also uses `aes` and `sha2`, which were already in the lockfile. The jar that consumes this store is `crates/cookies`, described under the cookies box below.

What the frozen browser writes, observed in its profile and matched by the store:

- The file is `Default/Cookies`, opened without exclusive locking, in TRUNCATE journal mode with
  4096-byte pages. The meta table holds `version` 24, `last_compatible_version` 24 and
  `mmap_status` -1, and the schema text is version 24's `cookies` table and
  `cookies_unique_index`.
- With `--password-store=basic`, os_crypt uses its POSIX key provider. `value` is an empty TEXT
  and `encrypted_value` is a BLOB of `v10` followed by AES-128-CBC with a fixed IV of 16 spaces,
  PKCS#7 padding and the PBKDF2-HMAC-SHA1(`peanuts`, `saltysalt`, 1) key, over the SHA-256 of
  `host_key` followed by the value. Encryption is deterministic, so a unit test reproduces a
  ciphertext the browser wrote byte for byte.
- Times are microseconds since 1601-01-01 UTC, with 0 as null. A session cookie has
  `expires_utc`, `has_expires` and `is_persistent` all 0.
- `priority` is 0 to 2, `samesite` -1 to 2 (3 reads as unspecified), `source_scheme` 0 to 2,
  `source_port` -1 or 0 to 65535 (anything else reads as -2) and `source_type` 1 to 3 (0 reads as
  other). Cookies set through `Storage.setCookies` and through `Set-Cookie` on a
  `Fetch.fulfillRequest` response are recorded as source type 3; `document.cookie` records 2.
- An unpartitioned cookie stores an empty `top_frame_site_key` with `has_cross_site_ancestor` 1. A
  partitioned cookie stores the serialized top-level site and its ancestor bit, and both are part
  of the unique index.
- The browser persists session cookies but does not restore them: the next open deletes rows with
  `is_persistent != 1` and loads only persistent rows.

The store's lifecycle follows the backend. `CookieStore::open` creates the directory, opens the
database, initializes the meta table, razes and refuses a database whose compatible version is
newer than 24, migrates version 23 by re-encrypting every value behind the host-key hash, deletes
and recreates any older version, creates the schema, groups the stored hosts by registrable domain
and deletes session rows unless session cookies are restored. `load` reads each group with
Chromium's statements. A row that has both a plaintext and an encrypted value, an encrypted value
without crypto, a value that does not decrypt or a missing hash prefix fails its whole group, and
the group's rows are deleted. A `top_frame_site_key` that is not a serialized site deletes only the
rows that carry it. `add`, `update_access_time` and `delete` queue operations keyed by the
cookie's strictly unique key: a delete supersedes earlier operations, consecutive access-time
updates collapse, the first operation reports `Batch::Scheduled` so the caller can commit after
`COMMIT_INTERVAL` (30 s), and the 512th commits at once. A commit runs every queued operation in
one transaction and reports each failed operation, as Chromium does. `flush`, `close` and drop
commit what is queued.

The six cookie cases are:

6. `cookie_step1_frozen_browser_writes_cookies_the_rust_store_loads`: the browser writes eight
   cookies through `Set-Cookie`, `document.cookie` and `Storage.setCookies`, covering HttpOnly,
   every SameSite and priority value, both source schemes, a non-default path, a domain cookie, a
   partitioned cookie, a session cookie and a second site. Every row reached the database
   encrypted with `v10`. The Rust store's decoded cookies equal the browser's own
   `Storage.getCookies` view less the session cookie, which the Rust open deletes as Hydrogen's
   does.
7. `cookie_step2_rust_changes_cookies_flushes_and_reopens_them`: Rust deletes one cookie, replaces
   the HttpOnly cookie's value as a delete and add that keep its creation time, updates an access
   time, and adds a partitioned HttpOnly cookie and a non-secure-scheme domain cookie. It commits,
   closes and reopens, and every column, times included, is unchanged; the new rows are encrypted
   as Hydrogen's are.
8. `cookie_step3_frozen_browser_reopens_the_rust_written_cookies`: the frozen browser reopens that
   profile. Its `Storage.getCookies` view equals the Rust view exactly, and `document.cookie` holds
   exactly the script-visible cookies. Rust then reopens the profile the browser closed and finds
   the same cookies.
9. `cookie_step4_interrupted_commit_recovers_for_both_readers`: after the step 2 changes,
   `src/bin/interrupted-commit.rs` opens the store and commits one delete and 400 large additions
   under `ulimit -f`. The kernel kills it with `SIGXFSZ` while it writes the database, after the
   rollback journal is complete. The test requires that death, a journal that starts with
   SQLite's journal magic, and a database file that already differs from the committed one. The
   Rust store and the frozen browser each open a copy of that crash image, roll the hot journal
   back, and show exactly the committed cookies.
10. `cookie_negative_control_unhashed_value_breaks_the_browser_reopen`: Rust inserts a row
    encrypted without the host-key hash, as version 23 wrote it. The Rust store reports a hash
    failure and drops the `profile.test` group. The browser must not observe the cookie and
    shows the same surviving cookies as the Rust store. The compatible encoding of the same cookie
    in a sibling profile is observed.
11. `cookie_negative_control_unix_epoch_expiry_breaks_the_browser_reopen`: Rust inserts a row
    whose times count from the Unix epoch. The browser treats it as expired in 1657 and does not
    observe it, while the Windows-epoch encoding in a sibling profile is observed with its exact
    expiry.

The browser-facing evidence compares each side's cookie API: CDP `Storage.getCookies`,
`document.cookie` and the Rust `load`. Three checks read the stored representation, each because
the API view cannot show it. Steps 1 and 2 require `v10` values with an empty plaintext column,
because the browser also loads plaintext rows, so only the row shows a writer that stopped
encrypting as Hydrogen does. Step 1 counts the session row before and after the Rust open, because
session cookies never appear in an API view after a reopen. Step 4 checks the journal magic and the
changed database file so that the recovery is decisive. The crate's own tests compare the schema
text and meta rows with the browser's, because the backend's migration reads them. Database pages
are not compared.

Where the store differs from the backend, or leaves work to other components:

- The registrable domain that groups hosts and validates partition sites is supplied by the
  caller through `StoreConfig::registrable_domain` (Chromium's `GetDomainAndRegistry`).
  `StoreConfig::new` supplies `manganese_url::private_domain_and_registry`, the URL box's
  PSL-backed query, and the profile-handoff witness and the Hydrogen adapter construct their
  configuration with it; the field stays a `fn(&str) -> &str` so the seam remains injectable.
- `CanonicalCookie::IsCanonicalForFromStorage` belongs to the cookie jar (N11), so the store does
  not delete non-canonical rows. An out-of-range priority, which Chromium's backend treats as
  unreachable, and non-UTF-8 text fail the row's group instead. Partition sites with a scheme
  other than http or https are treated as invalid.
- The adapter installs no SQLite error callback, so corruption does not raze and poison the
  database as `DatabaseErrorCallback` does. `LoadCookiesForKey` priority loads, `DeleteAllInList`
  and `SessionCleanupCookieStore` are not ported.

### IndexedDB over LevelDB

The consumer is `crates/profile-indexeddb`, a port of Chromium 156's IndexedDB LevelDB backing
store (`content/browser/indexed_db/indexed_db_leveldb_coding.cc`, `instance/leveldb/backing_store.cc`
and `indexed_db_leveldb_operations.cc`) with the value envelope of Blink's
`SerializedScriptValue` and V8's `ValueSerializer`. It opens
`Default/IndexedDB/https_profile.test_0.indexeddb.leveldb` through `leveldb::open_db` with
Chromium's IndexedDB options: paranoid checks, Snappy, a 10-bit Bloom filter, 80 open files, a
4 MiB write buffer, reused logs and the `idb_cmp1` comparator. The comparator decodes each key's
«database, object store, index» prefix and orders by meaning, as `Compare` does: simple global and
database metadata types compare equal beyond their type byte, scopes keys compare bytewise, names
compare by UTF-16 code unit, encoded keys order Number < Date < String < Binary < Array with
numbers by value, index rows order by index key, sequence number and primary key, and two keys
that cannot both be decoded compare equal. Like Chromium's, it never shortens table separators. The
store adds no dependency beyond `leveldb`.

What the frozen browser writes, observed in its log and matched by the store:

- The MANIFEST names `idb_cmp1`. Global metadata holds schema version 5, the data format version
  `(16 << 32) | 21` (V8 format 16 inside Blink format 21), the maximum database id and, at
  «0, 0, 0, 50, 0», the scopes metadata `08 01` (version 1). Database names are keyed by the origin
  identifier `https_profile.test_0@1`.
- The page's version-change and read-write transactions run as LevelDB scopes that write an undo
  log under «0, 0, 0, 50, 2, …» and scope metadata under «0, 0, 0, 50, 1, …»; a later batch deletes
  both once the scope has committed.
- Object stores get ids from 1 and indexes from 31, the first id after `max_index_id` 30. A record
  is «database, store, 1, key» → varint version then the value; its exists entry
  «database, store, 2, key» holds the version as an `Int`; each index row is
  «database, store, index, index key, 0, primary key» → varint version then the encoded primary
  key. `LAST_VERSION` advances with each put, and an auto-increment store's
  `KEY_GENERATOR_CURRENT_NUMBER` with each number key.
- A value is `FF 15 FE`, a zero trailer offset and size (twelve bytes), `FF 10` and the V8 payload.
  A two-byte string is preceded by a padding byte when its tag would otherwise start the UTF-16
  code units at an odd offset from the start of the envelope.
- An overwrite that changes an index key leaves the old index row in place; readers keep only rows
  whose version equals the record's.

The store's lifecycle follows the backing store. `BackingStore::open` writes the scopes metadata
if it is absent and refuses another version. It rolls back scopes that still hold locks before
exposing the store or reading its schema version. It validates the undo log and applies each
operation in reverse sequence order. Range deletion uses bounded, synchronized batches and
retains its undo record until the range is empty, allowing an interrupted rollback to repeat.
Committed scopes awaiting cleanup do not block opening. The store requires schema version 5,
refuses a data format newer than `(16, 21)` and raises an older one, as `Initialize` does.
`database_names` and `database` read the database, object store and index metadata as
`GetDatabaseNamesAndVersions`, `ReadObjectStores` and `ReadIndexes` do. `records` and
`index_entries` iterate in comparator order and skip stale index rows. A `Transaction` reads its own
writes; `put`, `add` and `delete` follow `PutOperation`, `PutRecord`, `PutIndexDataForRecord` and
`DeleteRange` for one key: a new version per put, the exists entry, an index row per index key
(each distinct element for a multi-entry index), unique-index checks that drop the stale rows they
meet, generated keys and the key generator update. `commit` writes every change as one synchronous
`WriteBatch`; dropping the transaction aborts it. `flush`, `compact` (the whole range, as
Chromium's compaction task does) and `close` finish the lifecycle.

The value codec reads and writes only the shapes of Blink format 21 and V8 format 16 that the
witness uses: `undefined`, `null`, booleans, numbers (`I` for 31-bit integers, `N` otherwise,
including `-0`), one-byte and two-byte strings, dates, dense arrays without extra properties, and
plain objects whose keys are strings that are not array indices. Everything else is declined with a
typed `ValueError` instead of being misread: blob-wrapped and Snappy-compressed values (both used
for values over 64 KiB), a non-empty trailer, other wire versions including the legacy single
envelope, object back-references, sparse or holey arrays, maps, sets, regular expressions,
primitive wrappers, BigInts, array buffers and views, errors and every Blink host object. Records
with blobs, files or handles (a blob entry row) are declined with `StoreError::ExternalObjects`.
String keys and values must be well-formed UTF-16. The decoder is stricter than Blink: Blink also
reads a bare V8 payload, taking its `FF 10` for a version-16 envelope and the rest for V8's legacy
format, where the store reports `ValueError::UnsupportedBlinkVersion(16)`. The encoder matches
the browser's bytes for the shapes the unit tests pin, but not always: V8 writes every element of a
double array as `N`, where Rust writes `I` for the integral ones, and both readers decode the same
numbers.

The seven IndexedDB cases are:

12. `idb_step1_frozen_browser_writes_records_the_rust_store_reads`: the page creates the
    `handoff-records` database with an inline-key `notes` store and its non-unique, unique and
    multi-entry indexes, an out-of-line `mixed` store with number, date, string, binary and array
    keys, and an auto-increment `counter` store, and writes fourteen records of every supported
    value shape in one read-write transaction. The Rust dump of databases, stores, indexes, records
    and live index entries equals the page's dump line for line, order included.
13. `idb_step2_rust_changes_records_flushes_and_reopens_them`: one Rust transaction overwrites a
    note with new index keys, deletes a note, adds a note with a repeated tag and a non-ASCII title,
    replaces, deletes and adds records under every key type in `mixed`, and adds a generated and an
    explicit key to `counter`. Rust commits, compacts the database into tables, closes and reopens.
    The reopened dump equals the committed one, the records equal a model of the changes in
    IndexedDB key order, the new index rows are live and the overwritten and deleted rows are stale.
14. `idb_step3_frozen_browser_reopens_the_rust_written_records`: the frozen browser reopens that
    profile and its dump equals the Rust dump exactly, read from the Rust-built tables. Its next
    generated `counter` key is 11, after Rust's explicit key 10. Rust then reopens the profile the
    browser closed and finds the browser's addition after its own records.
15. `idb_step4_interrupted_commit_recovers_for_both_readers`: after the step 2 changes,
    `src/bin/interrupted-idb-commit.rs` commits one delete and 400 puts of 2 KiB strings under
    `ulimit -f`. The kernel kills it with `SIGXFSZ` while it appends the batch to the log. The test
    requires that death and a log that grew by more than 4 KiB. The Rust store on a copy and the
    frozen browser on the crash image both show exactly the committed state, with the deleted note
    still present.
16. `idb_negative_control_bytewise_comparator_breaks_the_browser_reopen`: the committed records are
    rewritten into a fresh database whose tables are ordered by a bytewise comparator that carries
    the `idb_cmp1` name. The browser opens it and answers, but its dump is not the committed state
    (one run kept 20 of 35 lines). The same rewrite ordered by `idb_cmp1`, in a sibling profile, is
    observed exactly.
17. `idb_negative_control_little_endian_string_key_breaks_the_browser_reopen`: Rust writes a record
    whose string key holds UTF-16LE code units. The browser files it under another key, as the Rust
    reader does, and never under the intended one; the big-endian encoding in a sibling profile is
    observed under the intended key.
18. `idb_negative_control_big_endian_string_value_breaks_the_browser_reopen`: Rust writes a
    two-byte string value with big-endian code units, the order IndexedDB keys use, where V8
    values use the host's little-endian order. The browser reads another string, as the Rust reader
    does, and never the intended one; the little-endian encoding in a sibling profile is observed.

The browser-facing evidence compares each side's IndexedDB API: the page's object store and index
cursors, `indexedDB.databases()` and the store metadata, against the Rust `records`,
`index_entries` and `database`. Four checks read the stored representation, each because the API
cannot show it. Step 1 checks that a bytewise open is refused and reads the schema and data format
versions, because the page never sees them. Step 2 requires a written table, because otherwise
step 3 would read only the replayed log and never a Rust-built table. Step 4 checks the signal and
the log growth so that the recovery is decisive. The crate's own tests use bytes the browser
wrote: they read a one-record database built from the browser's rows and re-encode its database
name key and value byte for byte. They also check the two-byte string padding and Chromium's
`ComparisonTest` key order. Table pages are not compared.

The [scope recovery witness](../oracle/harness/indexeddb-scope-recovery/witness.py)
adds an interrupted put to a copy of a Hydrogen-written profile. Hydrogen and
the Rust owner restore the same prior version and exact records. A copy without
the undo record retains the interrupted version. Rust tests cover malformed
records, delete and range undo, and resuming partially completed range deletion.
`make assembly A=profile-handoff` also exercises delete and range undo against
Hydrogen. The assembly copies a Hydrogen profile with a persisted undo log for
one single-key delete and one half-open range delete, each covering the record
and its existence entry. An image without undo retains all four added records.
Each reader rolls back the first three and preserves the record at the exclusive
end of the range. Both readers reopen the profile recovered by the other.

The same assembly places an IndexedDB store on a private 2 MiB tmpfs, first
with Hydrogen's records and then with Rust-written changes. The Rust writer
confirms disk exhaustion before attempting the next batch. The batch reports
an I/O error, and Hydrogen and Rust both reopen the exact committed records
after the space is released. This probes the backing store's full-disk path.
The candidate launcher still needs the live IndexedDB bridge to qualify
renderer-visible errors on a full appliance profile.

### Preferences

The consumer is `crates/profile-preferences`, which reads and writes Chromium's `Default/Preferences`
JSON and exposes the appliance's nested `adblock.enabled` flag (contract 5.1) without collapsing an
absent or wrongly typed value into `false`. An absent file is an empty object, as the supervisor
treats it; an existing malformed file is a typed JSON error and is never silently replaced. A save
serializes the whole document to a hidden sibling, flushes and fsyncs it, renames it over the
target and fsyncs the directory; a symlink at the target path is replaced rather than followed, and
the target's mode is kept. Every key and value the reader does not interpret is preserved. The
accepted JSON stack's object map is sorted, which matches the key order in the Hydrogen-written
file.

The six cases are:

19. `preference_step1_frozen_browser_writes_preferences_the_rust_reader_opens`: the browser writes
    the profile; the Rust reader's document equals every key and value of the file, and the
    unmerged `adblock` flag is `Missing`.
20. `preference_step2_rust_toggles_saves_and_reopens_the_document`: Rust sets the flag, saves,
    reloads and sees the flag with every other key and value unchanged, the file mode kept and no
    temporary sibling; a second toggle to false reopens.
21. `preference_step3_frozen_browser_reopens_the_rust_written_preferences`: the frozen browser
    reopens the Rust-written profile, keeps `adblock.enabled: true` and every original key, and
    may add its asynchronously initialized `helium.adblock` regional defaults. It rewrites
    session/bookkeeping values (`in_product_help`, `profile`, `protection`,
    `schedule_to_flush_to_disk`, `sessions`) among the other keys; Rust then reads the browser's
    rewrite.
22. `preference_step4_interrupted_write_preserves_the_original_for_both_readers`: the stopped writer
    leaves a staged temporary file before the rename; the target still holds the original bytes,
    the Rust reader still sees `Missing`, and the frozen browser opens the profile with the staged
    file present.
23. `preference_negative_control_malformed_and_truncated_files_lose_the_document`: the Rust reader
    reports a typed JSON error for a malformed and for an in-place-truncated file; the frozen
    browser opens the malformed profile and replaces it with a clean document, so the control
    separates Manganese's refusal from Hydrogen's reset.
24. `preference_negative_control_wrong_types_are_not_coerced`: absent is an empty object, a
    non-object `adblock` and a non-boolean `enabled` are reported as `WrongType`, and
    `set_adblock` refuses a non-object instead of discarding it.

The browser-facing evidence is the reopened profile: Hydrogen's own Preferences parser accepts the
Rust-written file and its rewrite keeps the toggled key, while the five rewritten values show why
byte equality is not the consumer. The [document adblock witness](#offline-document-adblock)
exercises the live toggle. Contract 6.4 still requires the candidate's renderer no-cors path.
The crate reads the whole document into the accepted JSON stack and refuses files outside JSON.

### Local State

The appliance allows a browser-owned `Local State` JSON object at the root of
the profile. `profile_preferences::LocalState` reads it as an optional file and
can republish the entire document atomically during an exclusive offline handoff.
It preserves the file mode and all decoded keys and values, including those
Manganese does not use. An absent file stays absent, and a malformed or non-object
document produces a typed error and retains the original bytes. Ordinary browser
startup does not need to rewrite this file.

`make assembly A=profile-handoff` opens a Hydrogen-written `Local State`, adds a
fixture key to test forward compatibility, and republishes it through the Rust
writer. Hydrogen starts on that profile, retains the fixture key and profile
order, and updates its browser bookkeeping. The Rust reader opens the rewrite.

### Device Login Data

`profile-login-data` opens an existing Linux `Default/Login Data` database with
schema version 43 and compatible version 40. The offline owner looks up one HTML
credential by exact sign-on realm and username. It refuses an ambiguous match
and an unsupported password encoding. A password replacement updates only the
encrypted password and its modification time in one SQLite statement, guarded
by the old row identity and value. It uses the existing basic POSIX `v10` codec
without the cookie-specific domain hash. This is legacy format compatibility
for the appliance's `--password-store=basic` launch switch.

`make assembly A=profile-handoff` asks the frozen Hydrogen password manager to
save a synthetic device credential. Rust reads the saved password and replaces
it. Hydrogen opens that database and its password manager reads the changed
Unicode password. Rust reopens the Hydrogen result. The native probe reports
boolean observations and keeps the fixture passwords out of command arguments
and output. The witness also checks exact realm matching and absence of the
replacement plaintext on disk.

This API is for offline handoff. Live password saving and form filling still
need a renderer form protocol and browser-side credential selection. The account
store, desktop key providers, database creation and migrations are outside the
qualified schema and provider.

### What remains for the full M3 `profile-format` box

- Live IndexedDB needs a renderer factory and transaction bridge to the browser's storage owner.
  Version changes, generated inline key injection, external objects and their blob journals, and
  the remaining structured clone values need that boundary before they can be qualified in the
  candidate launcher. The offline LevelDB owner covers the schema-5 operations above. Older
  schemas, the alternate SQLite backend, comparator-equivalent key encodings, corruption sidecars
  and background tombstone cleanup have no fixture in the declared profile handoff.
- Service-worker registrations and Cache Storage need a worker provider and browser store binding.
  The current engine bridge constructs an invalid service-worker network provider. File System
  Access/OPFS and partitioned storage buckets, quota, eviction and persistence grants also need the
  renderer-to-browser storage and permission protocols (P03 and P04).
- The [HTTP disk cache](#http-disk-cache-profile-handoff),
  [download checkpoint](#document-downloads), and [session restore](#local-storage-over-leveldb)
  handoffs have dedicated bidirectional witnesses. Their remaining workflow and backend gaps stay
  with their respective owners.
- The frozen requirements exclude bookmarks from appliance use. P08 makes a bookmark owner
  conditional on a workflow that needs it. A retained bookmark workflow would require an owner
  decision and an appliance witness.
- A real signed-in profile and the headed/headless appliance transition still require the owner's
  qualified environment and a login workflow with test credentials. Synthetic cookie and device
  password handoffs cover storage operations. Form save and autofill need the renderer form bridge.
  Password account storage, WebAuthn, and desktop key providers require a retained workflow and
  corresponding evidence before broadening the Linux basic device-store qualification.
- The P05 inventory includes auxiliary databases that the declared handoff does not open, such as
  Favicons, Top Sites, Shortcuts, Web Data, Account Web Data, Login Data For Account, Network Action
  Predictor, Trust Tokens, DIPS, Affiliation Database, ServerCertificate, `WebStorage/QuotaManager`,
  `declarative_performance_observer.db` and `heavy_ad_intervention_opt_out.db`. It also includes
  the LevelDB stores `shared_proto_db`, Sync Data, Site Characteristics, BudgetDatabase and the
  commerce databases. A declared consumer and representative native fixture would be needed to
  qualify updates to any of these stores. The profile-format golden-box corpus and scoreboard also
  remain open under the frozen-evidence rules.

## Moving one box to parity

1. Write `boxes/<id>/box.toml` and the box's harness, build the harness in the oracle lane, and record goldens for the corpus and a separate holdout set.
2. Start the crate from the registry default, or from a mechanical port where no candidate is exact.
3. Hill-climb in L0 until the scoreboard is exact, or within the box's approved tolerance.
4. Run L1 on the holdout set and under differential fuzzing. Merge only when both are clean.
5. Feed the crate into the next assembly.

## Box runner reference

`boxes/<id>/box.toml` uses one top-level key per declaration. The runner accepts
basic double-quoted strings without escapes and decimal integers. It rejects
unknown, duplicate, empty and omitted keys. `seam`, `streaming`, `reentrancy`,
`callbacks`, `threading`, `corpus_sources`, `environment`,
`varying_relationships`, `ordering`, `oracle_defects`, `improvements` and
`anchor` describe the U15 contract. For an inapplicable declaration, write
`none: ` followed by a reason. A present defect or improvement includes its
absolute assertion after `assert: `. Present varying values include their
relationship check after `check: `. `wire_version` is `1`.

`comparison` is `exact` or `tolerance`; `observable_surface` names the output's
observable surface. The tolerance class also needs `tolerance_bound`, a
nonnegative finite decimal encoded as a string. Tolerance compares a single
finite UTF-8 number by absolute difference. A legacy `arm64_evidence` string,
kept by specs accepted before requirements manifest version 2, is accepted and
ignored; new specs omit it (see Target applicability). `holdout_percent` is an integer from 30 to 99. `oracle` and `candidate` name
executable paths relative to the repository root. The selftest spec is a
complete example.

`goldens.lock` has one whitespace-separated row per corpus item: box ID, lane
(`seen` or `holdout`), item ID, input SHA-256, input byte count, output SHA-256
and output byte count. The runner reads the blobs from `sha256/<digest>` under
`MANGANESE_STORE`, defaulting to `~/.local/share/manganese/store`. It validates
each loaded blob's length and digest and refuses a holdout input that is also a
seen input or output. Outputs may coincide across the sets: small output spaces
(an empty checksum, a shared error response) make that unavoidable, and an
unseen input still tests the candidate. The actual holdout share must meet the spec. The
synthetic selftest generates its blobs in a temporary store under `.work/tmp`.

Protocol version 1 begins with the four bytes `MGB1` on both stdin and stdout.
Each request and response is a four-byte big-endian length followed by that
many bytes, at most 2^32-1 bytes. A peer returns one response for each request, in
order, and writes diagnostics only to stderr. EOF closes the request stream.
The golden runner starts a fresh process for each item and sends one request. It runs
the oracle twice in separate processes for every item and checks all oracle
results before starting any candidate. Oracle output must equal the recorded
golden even for a tolerance comparator.

Run `make box BOX=<id>` for L0 or `make box BOX=<id> LANE=holdout` for L1.
L0 loads seen blobs only, then applies Linux Landlock before invoking either
adapter. The sandbox permits read and execution of the adapter binaries and
runtime libraries but denies access to the blob store. L0 fails closed when
Landlock is unavailable. Every adapter run, in every lane and in fuzzing, gets an empty private
directory named by `GOLDENS_SCRATCH` under `.work/tmp/goldens-scratch/` for working files it writes
and reads back, such as a database it reopens; L0 permits reading that tree, which never overlaps
the store, and the runner removes it. L1 loads holdout blobs and runs the same oracle and
candidate comparisons. Run `make box-fuzz BOX=<id>` for L1 differential
fuzzing against the prebuilt oracle named by the spec. Build the harness beforehand. The lane starts one
oracle and one candidate and sends each a stream of requests. `SEED` selects a
decimal u64 seed; otherwise the runner chooses and prints one. `CASES` defaults
to 10000 and must be a positive integer; the runner validates both before it
starts any generator or driver. On divergence the runner minimizes byte removals and prints the seed,
zero-based case index, input and outputs, and saves the input as
`.work/tmp/fuzz-<box>-<seed>.bin`. `INJECT=1` selects the selftest injected
candidate as a negative control.

When the oracle disagrees with itself on an input, the runner asks it six more times. In the seen
and holdout lanes, a spec whose `varying_relationships` is `none: ...` fails with an oracle
self-disagreement as before; a spec that declares a varying relationship passes the item only when
the recorded golden is among the oracle's answers. In fuzzing, a difference on which the oracle is
stable is a divergence and is minimized as above; when the oracle varies, the case passes only if the
spec declares a varying relationship and the candidate gave one of the oracle's own answers, the
input is saved as `.work/tmp/fuzz-<box>-<seed>-variation<index>.bin`, and the run fails once such
cases exceed 1% of `CASES`. A varying oracle never excuses an answer the oracle itself did not give.

Every adapter response, in the seen and holdout lanes and in fuzzing, must arrive within
`PEER_TIMEOUT_SECS` (default 300) and announce at most `PEER_MAX_OUTPUT` bytes (default 1 GiB). An
adapter that hangs, exits early, frames its output wrongly, writes an unrequested record or exits
nonzero fails the run with its stderr. Each adapter runs in its own process group, which is killed
when the run stops, so no helper it started survives. A fuzz failure of any kind saves the request in
flight as `.work/tmp/fuzz-<box>-<seed>-case<index>.bin` and prints it with the oracle's and
candidate's paths and SHA-256 digests.

Each spec declares `fuzz = "bytes"` or `fuzz = "corpus"` and an integer
`fuzz_max_len` from 1 to 1048576. The bytes generator chooses random lengths
and bytes. The corpus generator also requires `fuzz_seeds`, a space-separated
string of seen item IDs in `goldens.lock`. It mutates those inputs with bit
flips, insertions, deletions, splices and truncations. Holdout items cannot be
used as seeds.

A box whose wire records carry structure that byte mutation would only break declares `fuzz = "driver"` and `fuzz_driver = "<executable>"` instead, with no `fuzz_max_len`. The runner starts the driver with `FUZZ_ORACLE` and `FUZZ_CANDIDATE` naming the two programs, the validated `SEED` and `CASES`, and `FUZZ_RESULT` naming a file the driver must write with `seed=`, `requested=` and `completed=` lines; a run passes only when the driver exits zero and that file reports every requested case completed for the given seed. The driver may run for `FUZZ_TIMEOUT_SECS` (default 86400). Drivers generate their records and hand them to `oracle/harness/fuzzdriver.py`, which runs both peers under the same deadlines and output budget, compares the responses, preserves the request in flight and writes the result. The zlib box's driver, `oracle/harness/zlib/fuzz.py`, mutates seen deflate inputs and invalid streams and samples the declared level, window, memLevel, strategy and flush matrix.

`boxes/<id>/scoreboard.toml` records version 1 and the set of passing seen
items. A previously passing item that fails is a regression. Run
`make box BOX=<id> LANE=ratchet` to atomically record newly passing items;
ordinary runs do not update the scoreboard. `make box BOX=selftest` runs the
framework's synthetic acceptance cases. `make assembly A=<id>` runs the named
assembly crate's tests; each assembly owns its golden comparisons.

`make cdp-trace` records the frozen client, extension, native automation and audio CDP exchanges through a loopback proxy and reduces them to the sorted inventory in `oracle/frozen/cdp/`. String values are recorded as types, and event counts are omitted.

### Page lifecycle events

Run `python3 -B oracle/harness/devtools-endpoint/page_lifecycle.py --bctl-session NAME`
against a frozen guest with loopback access. The local origin serves one HTML document.
The probe checks that the new loader emits init, DOMContentLoaded and load for the
original frame. Enabling lifecycle events twice after load replays the same stored
timestamps. Live and replayed DOMContentLoaded timestamps can differ.

### WebGL ESSL validation

The `webgl` box diagnostic surface (MGB1 prefix `252`) compares vertex compile,
fragment compile and program link status, `getError`, and exact UTF-8 info log
text against frozen Hydrogen with ANGLE SwiftShader. Its scope is single-error
sources: multi-error diagnostic recovery and ordering are outside the box
contract. Seen, holdout and fuzz diagnostic inputs stay within single-error
sources.
