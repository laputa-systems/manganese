# Roadmap

This is the single plan for this repository: all current and future work, and the handoff for resuming it. Campaigns are sections below, and their items interleave in **Sequence**. "Resume the roadmap" means continue from **Status**.

## Status

- **Winding down 2026-12-03 for vacation.** At `f58313d`, ordinary GET navigation consumes native URLLoaderClient heads and redirects and reads response bodies from the shared data pipe. The adapted launcher matched Hydrogen on cookies, seven response-body cases including a certificate with embedded timestamps, and HTTP/2 idle shutdown. All four launcher tests passed, including streamed downloads and cancellation. The request and cancellation traces matched all 106 and 107 observed network ABI entries respectively. [Commands and ELF identity](oracle.md#network-process-request-witness)
- **Request lifetime.** With six shared router blocks free, one worker cancels a stalled HTTP load while an HTTPS sibling finishes and handles successive redirect cancellation, tunnel failure and success. A separate test closes the worker with all 32 request slots occupied. The factory validates the request fields, including referrer and cache policy.
- **Download recovery.** At `05cc5e2`, both trusted HTTP/1.1 and HTTP/2 restart fixtures correlated their single submitted strong-validator Resume request with a native factory start, recovered the original GUID and verified the published file. Both recorded zero factory starts at `e3a9323`. The downloads UI remains an M6 consumer. [Capture and source comparison](oracle.md#document-downloads)
- **Network and cache.** The native redirect comparisons and the Hydrogen preference guard landed through `15644f1`. All four Hydrogen/Manganese cache writer and reader pairings reused the cached HTTPS body on browser relaunch and fetched it again on a fresh appliance tmpfs. At `c30217a` the headless-fetch assembly and four ordinary launcher checks passed. The native request and cancellation traces had 106 and 107 entries within the frozen network ABI census. [Cache lifetime comparison](../oracle/harness/http-cache-tls/appliance_lifetime.py)
- **Cache crash recovery.** For a disk-backed navigation, the browser publishes `Network.loadingFinished` after the cache writer finishes. After a forced two-second rename delay and an immediate browser kill, both local and process-backed navigation recovered the full 262,144-byte document on restart with just one origin request. Run the [crash witness](../oracle/harness/http-cache-crash/witness.py) with `--complete` for each candidate transport.
- **Streamed uploads.** Both the local service and the separate network worker stream HTTP/2 document request bodies after preflight. Hydrogen and both candidate routes hold an early successful response while the upload remains open. Closing the peer with unread bytes on its TCP socket produces a reset (−101). Draining the socket before closing produces a closed connection (−100). Both fixtures wait for the early response before sending the first upload chunk, then decrypt a copy of the socket bytes to verify the HTTP/2 DATA payload. Run `make https-h2-stream-upload` for the browser comparison. The renderer Fetch binding remains open.
- **Cookie ownership.** The test worker bootstraps from a profile larger than 4 MiB, commits changes through a dedicated SQLite thread before exposing the response head, and reloads the saved cookie in a fresh worker. A failed acknowledgement withholds the head. In worker tests, factory redirects and buffered or streamed resource responses share that jar. The next request sees each accepted cookie after persistence. The staged browser cache uses the worker’s native CookieManager reply to select cookie variants. If a cookie changes before dispatch, the worker rejects the stale selection before contacting the origin. A retry omits the old validator. Three consecutive changes terminate the request. The ordinary launcher still uses the browser-owned jar. Downloads, cookie-management commands and full lifecycle comparisons remain part of the cutover.
- **Next.** Finish the cookie ownership transition, including private header and delivery decisions for cache and downloads. Hydrogen reopens the tab selected in Manganese, preserves a new navigation after Back, and restores the final 50 entries after 140 browser-initiated navigations. Multi-window restore and renderer storage bindings remain open.
- **Limits.** The standalone native response consumer supports filtered heads, redirects and body pipes. Cookie observations for native responses use a private subscription. The six historical parallel failures passed in a reconstruction and their cause remains open. Broker grants, the external-fault trace with three ABI differences, full process-host acceptance, N8 and final appliance qualification remain open. [Parallel investigation](oracle.md#parallel-service-checkpoint-investigation)
- **Retained engines.** A Rust caller linked the production V8 objects, loaded the pinned external snapshot and exercised JavaScript values, exceptions, microtasks, recovery and teardown. The PIE loaded only musl. The offline Cargo release still requires reproducible static Blink and V8 inputs, the internal V8 snapshot and the integrated renderer (decisions 18 and 19). [Reproduce the V8 run](../oracle/harness/v8-embed/README.md)
- **Blink document host.** A Rust host passes pinned ICU and V8 snapshot descriptors to Blink, commits an HTML navigation with JavaScript disabled, and reads the parsed element text. In the same Blink frame, JavaScript mutates the parsed node. The host checks the immediate value and mutation observer payload, catches a JavaScript exception and verifies recovery. Direct and explicit musl-loader execution returned `Blink document` with JavaScript disabled and `JS mutation λ` with it enabled. This one-shot reference uses Chromium's Rust runtime and GLib. The release still needs the offline Cargo link, the musl-only closure and a renderer connected to the browser. [Reproduce the Blink run](../oracle/harness/blink-embed/README.md)
- **Navigation into Blink.** The document service passes the final URL after redirects, the response MIME type and the body to a Rust-hosted Blink frame in the integration harness. Two consecutive navigations in one target, with distinct loader IDs, committed into the same live Blink frame. Both matched Hydrogen on document URL, base URI, text and element bounds. [Reproduce the comparison](../oracle/harness/blink-embed/README.md)
- **Earlier parked edits.** The scripts on `parked/https-download-restart-native` landed at `a1069dc`. Current HTTP/1 and HTTP/2 fixtures also check download history and range recovery. The HTTPS resource observer on `parked/resource-stream-ipc` landed at `cb65fc2`. Both transports delivered compressed HTTP/2 events before END_STREAM in the integrated EventSource suite.
- **Historical branches.** The following branches preserve earlier service work with divergent or patch-equivalent history. Their nearest matching behavior on main is the qualification baseline. Reopen a branch only when its named slice needs missing code or evidence, compare its delta and requalify before integration.
- Cache witnesses: `lane/cache-crash-witness`, `lane/encoded-disk-cache`, `lane/https-disk-witness`, `lane/https-h2-cache-witness`, `lane/https-sparse-witness`, `lane/sparse-cache-witness`, `lane/stacked-cache-witness`, `lane/truncated-cache-witness`, `lane/vary-disk-witness`.
- Download and cache snapshots: `parked/winddown-20261202/download-appliance-abrupt`, `parked/winddown-20261202/download-complete-hash`, `parked/winddown-20261202/download-history-cancel`, `parked/winddown-20261202/download-profile-context`, `parked/winddown-20261202/download-redirect-resume`, `parked/winddown-20261202/download-restart-witness`, `parked/winddown-20261202/encoded-partial-cache-candidate`, `parked/winddown-20261202/encoded-partial-cache-witness`, `parked/winddown-20261202/https-truncated-witness`, `parked/winddown-20261202/profile-downloads`.
- Other detached-lane snapshots: `parked/winddown-20261202/combined-http-auth`, `parked/winddown-20261202/dom-storage-endpoint`, `parked/winddown-20261202/dom-storage-witness`, `parked/winddown-20261202/event-source-stream`, `parked/winddown-20261202/network-stream-content-witness`, `parked/winddown-20261202/web-crypto-aes-modes`, `parked/winddown-20261202/web-crypto-hmac-import-length`, `parked/winddown-20261202/web-crypto-pbkdf2`.
- Service and platform branches: `lane/event-source-compressed-native`, `lane/indexeddb-scope-recovery`, `lane/local-storage-enumeration`, `lane/local-storage-key-order-independent`, `lane/m4-network-process-host`, `lane/network-extra-headers`, `lane/network-stream-content-endpoint`, `lane/profile-local-storage`, `lane/resource-redirect-head`, `lane/resource-redirect-native`, `lane/socks-live-anchor`, `lane/tls-resumption-evidence`, `lane/web-crypto-generate`, `lane/web-crypto-jwk`, `parked/event-source-compression-20261202`.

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
| `avif` | M06 | img's AVIF container reader with K08 | — |
| `jxl` | M07 (conditional on `m0-probes`) | jxl-oxide | — |
| `bmp-ico` | M08 | img | — |
| `color` | M10, M11 | skcms port | — |
| `font-sanitize` | H05 | OTS and WOFF2 port | — |
| `shaping` | H01, H02 | Laputa HarfRust, Fontations | — |
| `glyph-outlines` | H03 | Skrifa outlines, hinting and metrics, exact with the oracle's FreeType or Skrifa path | — |
| `font-match` | H04, H08 | rust-fontconfig against the frozen configuration | — |
| `font-subset` | H06 | write-fonts, skera | — |
| `url` | F12 | url, idna | Implementation: `profile-cookies` and the profile-handoff witness call the crate's PSL library |
| `encoding` | F13 | encoding_rs | Evidence |
| `protobuf` | P09 | prost | Evidence |
| `cert-verify` | O04, O05 | Laputa webpki | Evidence: the anchor trusts enterprise-policy roots, revocation is through the CRLSet only, and chains that need ML-DSA are out of range |
| `media-demux` | K02, K03 | play's Symphonia | Evidence: WAV, FLAC, MP3 and Ogg; other formats are compared on the probe result only |
| `video-h264` | K05 | OxideAV H.264 | — |
| `video-hevc` | K06 (conditional on `m0-probes`) | removal expected | — |
| `video-vpx` | K07 | OxideAV VP8/VP9 | — |
| `video-av1` | K08 | rav1d-safe | — |
| `audio-decode` | K09, K10 | play's Symphonia, `ruopus`, `rusty-aac` | — |
| `audio-dsp` | K11 | Chromium Web Audio DSP port | — |
| `yuv` | K12 | libyuv port | — |
| `codec-licensing` | K19, K20 | records only | — |
| `common-codecs` | B09 | std, existing crates | — |
| `native-support` | Q09 | removal of each native support library by consumer | — |

### M3 — services on Smolith (*box* unless marked)

| ID | TODOs | Note | Proven |
|---|---|---|---|
| `devtools-endpoint` | S01, S09 | First Smolith slice; survives 100 `/json/protocol` requests (contract 7.3) | Assembly: the appliance CDP client attaches to a target through the browser socket. Both flattened sessions and direct page sockets serve `Page.navigate` and subscribed Network events from actual document loads. Target discovery exposes the committed URL |
| `runtime` | B02 | Smolith task runtime with named sequences | Assembly: `headless-fetch` cancels a fetch with a controlled deadline |
| `http1` | N04 | Wire-exact with the oracle (F16) | Assembly: document requests traverse SOCKS over plain HTTP and verified HTTPS with HTTP/1. The client receives the response status, duplicate header fields and body. The pinned request-wire and cancellation checks run in `headless-fetch` |
| `http2` | N05 | Wire-exact; browser wire profile in Smolith | Evidence for the initial profile only: preface, initial SETTINGS and window, one request's HEADERS priority and HPACK choices, and SETTINGS ACK. The live client is `h2-client` over the Smolith engine (R1 C, `963f6f8`): it applies the settings, dispatches on ALPN and covers bodies, multiplexing, flow control, reset, GOAWAY and cancellation; R1 D matches the source witness's minimal HEADERS fields and priority payload. The normal-cache navigation path matches the frozen browser's complete first HEADERS flags and payload, including its full header set and priority |
| `tls-handshake` | O01, O02, O03 | Browser ClientHello profile and verified TLS over the SOCKS tunnel | Assembly: all 15 suites negotiate and carry application data. The modeled initial ClientHello agrees with the frozen browser and source harness. The remaining O03 scope is listed in Status. |
| `websocket` | N07 | Client handshake and messages over ws or verified wss through SOCKS | The scripted box covers 295 seen cases, 338 holdouts, 20,000 fuzz cases and a browser anchor. The live client reuses Smolith framing and the accepted compression codec. `make websocket-live` compares both clients at the same peer. Live tests cover context takeover, certificate rejection and cancellation during fragmented reads and partial writes. The EventSource parser matches seven native events, retained IDs and retry changes. Both candidate transports deliver events before EOF over verified HTTP/1.1 and HTTP/2. The pinned browser and both candidate transports receive six held-body compressed streams before EOF, including ambiguous raw deflate and five stacked gzip layers. Renderer binding remains open. |
| `socks-egress` | N02, N03 | Contract 6 | Evidence for the declared scope: Chromium's SOCKS5 connect job and client socket (accepted at `bb58b59`), with 12 native Hydrogen observations against the scripted connector. Assembly: `headless-fetch` and the http1 candidate dial through it |
| `cookies` | N11 | Chromium `CookieMonster` and `CanonicalCookie` over a scripted store, the HTTP client jar, `document.cookie` and the `profile-cookies` persistence | Evidence for the declared scope: 1012 seen, 507 holdout, 20,000 fuzz and the frozen-browser jar anchor; the `asm-cookies` witness fills the jar from a real HTTP/1 response, sends the selected `Cookie` line, reopens through `profile-cookies` and has Hydrogen read the same cookies. Third-party `network::CookieSettings` policy and the Blink DOM binding are out of domain (N12) |
| `http-cache` | N10 | `net::HttpCache` and `HttpCache::Transaction` over an in-memory `disk_cache` backend and a scripted network | Evidence for the declared scope: 614 seen, 307 holdout and 20,000 fuzz over keying, freshness, Vary, revalidation, ranges, invalidation, eviction, backend faults and restart; the disk format and profile compatibility are P05/P08, network policy is N12, and the frozen-browser anchor is pending because no hook exposes cache entry operations |
| `net-policy` | N12, N13, N14 | `network::CookieSettings` over scripted content settings | Evidence for the cookie-access subset: pattern precedence, third-party blocking, scheme allowlists, storage access, legacy semantics, session-only and delete-on-exit, exact on 1149 seen, 570 holdout and 20,000 fuzz; CORS response and preflight decisions use the pinned Chromium logic for initiator serialization, credentials and received access-control fields. The live resource service checks CORS responses before returning their bytes. Authenticated dynamic HSTS upgrades document and resource destinations and reopens from either browser's profile. The assembly loads the verified static preload snapshot. Automatic HTTPS upgrades and fallback, renderer integration, CSP, auth and interception remain open |
| `fetch` | N09, N15, N16 | `net::URLRequest` over the real `HttpCache` and `CookieMonster` with a scripted network | Evidence for the network-side request path: redirects and method/body rewrites, referrer policy, credential modes, cache modes, priority, uploads, `Set-Cookie` across hops and cancellation, exact on 524 seen, 261 holdout and 20,000 fuzz; Blink Fetch/XHR bindings, CORS/preflight, service workers, opaque responses, downloads and MIME decoding remain later N09/N15 slices, and the frozen-browser anchor is pending |
| `net-foundation` | N01, N17 | | — |
| `sqlite` | P01 | Opens Hydrogen profile databases unchanged (contract 5.3) | Evidence for the declared scope (re-accepted at `55c22b8` after the counterexample correction; 398 seen, 260 holdout, seed-1 fuzz 20,000; the three former fuzz divergences are named seen cases; FTS3/FTS5 excluded). Assembly: `profile-handoff` consumes it for the Cookies store (`crates/profile-cookies`, `aa437bf`), including hot-journal recovery both ways |
| `leveldb` | P02 | Same | Assembly: `profile-handoff` hands Local Storage both ways, which is not every profile-backed store |
| `storage-service` | P03, P04, P07, P10 | Persistent Local Storage and target-scoped Session Storage through the browser worker | Both candidate transports match the 48-case Hydrogen DOMStorage witness. Session values survive navigation in the same target and origin. Opt-in restore preserves supported single-window tab order, selection and history. Both stores enforce the 10 MiB per-area limit. Opener cloning, multi-window restore, partitioning, eviction and renderer integration remain open. |
| `profile-format` | P05, P08 | Hydrogen and Manganese reopen each other's profiles | Assembly for Local Storage, Cookies, the declared IndexedDB and Preferences operations, partitioned History link visits, and dynamic transport-security rules. The first-party Local Storage owner preserves UTF-16 and native profile metadata. Hydrogen confirms IndexedDB interrupted-put rollback. The History witness validates stored URLs and frame origins, rendered visited-link state and rollback recovery. |
| `downloads` | P06 | Browser-context attachment policy and the appliance download share | Assembly for top-level HTTP downloads with explicit DevTools behavior. Both transports reopen raw strong-validator checkpoints across SIGKILL, publish exact files and record completed or shutdown-canceled History. The plain browser handoff works in both directions. Both candidate transports also consume trusted HTTP/1.1 and H2 profiles from the native appliance witness and reject recovery without the anchor. Downloads UI, uploads and final candidate appliance operation remain open. |
| `web-crypto` | O06, O08, O09 | Rust crypto behind browser bindings | Reusable typed backend for raw SHA-2, HMAC, supported AES-GCM and AES-CBC, HKDF-SHA256/384 and PBKDF2 with SHA-256/384/512. The frozen secure-origin fixture matches 15 raw-key observations and 19 AES-GCM and HMAC symmetric JWK observations. Native musl runs known-answer tests. The fixture also matches 22 key-generation and random-value observations using system entropy, 32 HMAC import-length observations, 25 AES-CBC observations and 72 PBKDF2 observations. PBKDF2 covers SHA-1 and SHA-2 and derives AES and HMAC keys. Other parameters and formats, browser binding and origin isolation, credential security and full qualification remain open. See [Oracle](oracle.md#symmetric-web-crypto). |
| `adblock` | R03, R04 | `adblock.enabled` from Preferences (contract 5.1) | Assembly uses the locked Hydrogen seed to filter top-level documents. Contract 6.4 still requires live renderer requests |
| `relay-compat` | S11 | Native endpoint with loopback binding and bounded connection and event admission | Live TCP tests cover concurrent sessions, large messages, backpressure, disconnect and reconnect. The appliance relay, client qualification and soak remain open |
| `services` | D03 | GPU and network stay out of process | The musl document launcher re-execs its own ELF as the network child. The roles share only a private control channel for requests and responses. The child uses SOCKS for HTTP and verified HTTPS, and reuses authenticated connections across HTTP/2 streams. The browser handles cache, profile policy and download publication. Native tests cover cancellation, concurrent targets, CORS gates and streamed downloads. Live frozen comparisons cover navigation with Certificate Transparency, idle close, cookie policy and completed response bodies. Renderer binding, the GPU role, sandbox and appliance checks remain open. See [Oracle](oracle.md#network-process-request-witness). |
| `diagnostics` | B10 | Local logs, trace events and histogram samples | Bounded collector with structured logs, histograms and spans. The browser and network role share one monotonic clock and correlate successful, failed and canceled requests. The process-backed navigation comparison emits 76 local Chrome JSON events across 13 requests without changing the observed navigation results. Renderer and GPU instrumentation, remaining browser diagnostics and full B10 qualification remain open. See [Oracle](oracle.md#network-diagnostics). |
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
| `mojo` | D01, D02, D07 | Mojo wire format and validation against recorded messages |
| `sandbox` | D04, D06, D08, D09 | Seccomp-BPF policy accepted by its decisions per syscall, argument class and architecture, plus broker outcomes and negative controls; byte-identical programs are an optional witness |
| `linux-abi` | B04, B08 | Inside the frozen ABI census (contract 10) |
| `process-model` | B05, B06, B07, C01, C05 | |
| `ozone-wayland` | J01, J02, J03, J09 | The pinned Tinyland peer checks buffer presentation and release, seat input, wheel source and steps, cursor lifetime, popup placement and dismissal, toplevel focus and clipboard transfers in both directions. Tinyland at `d54fc33` completes sourced Copy and source-less local drags. The pinned peer cancels both. General positioning, other drag actions and headed browser integration remain open. [Peer command and observations](oracle.md#wayland-client-and-seat) |
| `input` | J04, J07 | The kbvm consumer interprets Tinyland's keymap, modifiers and key transitions. The peer fixture checks Cyrillic input and composes é with a test keymap and supplied rules. Held-key repeat matches the pinned headed browser on the A key. Shipping locale rules and browser integration remain open. [Keyboard fixture](oracle.md#wayland-client-and-seat) |
| `process-host` (*asm*) | U04 | Launches sandboxed browser, renderer, GPU, network and utility roles with shared memory and IPC, and shuts down cleanly; contract 4.2 witness and negative controls; `make abi-check A=process-host` shows every observed syscall, flag combination, ioctl and `madvise` advice inside the frozen census (contract 10). The same assembly on the appliance kernel is N8 |

### M5 — graphics and compositing (*box* unless marked)

| ID | TODOs | Note |
|---|---|---|
| `raster-2d` | I01, I02 | Integer solid-color rectangles and clipping reproduce the pinned browser pixels for the overlap page and a 64-case color matrix. A source-constructed 416-byte Chromium paint stream reproduces the overlap page through the Rust decoder. On a transparent destination, Rust replay matches all 256 premultiplied RGBA pixels from a second source-constructed stream. A renderer trace exposes the overlap page’s display-item order and nested drawing commands through LayerTree snapshots. Direct capture of the serialized paint stream, other paint operations and dispatch-specific qualification remain open. [Raster fixture provenance](../oracle/harness/raster-2d/fixtures/provenance.json) |
| `glyph-masks` | H03 | Glyph coverage masks through the Skia-exact text-mask stage; needs `raster-2d` and `glyph-outlines` |
| `compositor` | I03, I04, I05, I14 | |
| `webgl` | I06 to I13, I15 to I17 | GPU command buffer to pixels, exact with the oracle's software path |
| `replay` (*asm*) | M5 exit | Captured paint and compositor streams from real pages match Hydrogen's screenshots exactly |

### M6 — renderer integration and content

Blink supplies the DOM, parser, style, layout, paint and Oilpan. V8 supplies JavaScript, Wasm, garbage collection, JIT and inspector behavior. Manganese owns the renderer host and its connections to the Rust services, graphics, input and CDP. Exercise callback lifetime, exception propagation, microtasks and worker shutdown across the actual embedding boundary.

| ID | TODOs | Note |
|---|---|---|
| `navigation` | F07, F08, F09, F10, F11, F15, D05 | |
| `media-pipeline` | K04, K13 to K18 | |
| `svg` | M09 | resvg/usvg components where compatible; live SVG DOM through Blink |
| `image-qualification` | M12 | Canvas export, screenshots and animated image timing; needs every M2 image box |
| `text-qualification` | H09 | Real pages, selection, accessibility and screenshots in both modes; needs `glyph-masks`, integrated Blink layout and `font-match` |
| `shell` | R01, R02, R06, R07, R08, R09, B03 | |
| `extensions` | R05 | Extension suite tests (contract 7.6) |
| `cdp-domains` | S02 to S08, S10, S12 to S14 | |
| `static-renderer` (*asm*) | M6 | JS-off pages match Hydrogen's screenshots and layout dumps |
| `renderer-integration` (*asm*) | M6 exit | Retained Blink and V8 drive page requests, storage, input and graphics through their production bindings. The WPT subset, extension suite and CDP DOM and Runtime transcripts qualify the assembled renderer. |
| `intl` | H07 | Verify observable Intl output against the frozen browser. |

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

N5 was resolved on 2026-12-01. The frozen Shadowdriver image's 796 tracked inputs matched revision `ee03cdbd33ef3d096ef41d855c8a670444baa4a5`. Both the SDK and crawler passed ten attach/detach cycles with zero live sockets before and after. Clause 7.5 runs the pinned clients with `make contract CLAUSES=7.5` on the selected archive.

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
