# Roadmap

This is the single plan for this repository: all current and future work, and the handoff for resuming it. Campaigns are sections below, and their items interleave in **Sequence**. "Resume the roadmap" means continue from **Status**.

## Status

- **Winding down 2026-12-13.** The coordinator is pausing the campaign: no new lanes; `abi-3` and `webgl` are being stopped and parked on their branches.
- **Resumed 2026-12-12; approved only on Threadripper.** The owner resumed the campaign and approved Manganese work only on Threadripper (`ssh josh@threadripper`, the Alpine x86-64 campaign host). Run no Manganese builds, lanes, captures or qualification on another host or in Cloud. The owner directed a race to feature completion the same day: every performance gate is waived (including the Charter's kache hit-rate fix), hosted CI does not block integration (integrate on recorded local verification on Threadripper), and lanes run on Codex rather than native Claude subagents. `.work/` was removed on 2026-12-03, so lanes start from the fresh-checkout sequence below. The accepted product tip `5efb1ce` passed `make check lint` after the SQLite and renderer integrations. Two real document-service navigations with distinct loaders committed to the same Blink frame and matched Hydrogen on URLs, text and bounds. M4–M6 and appliance/persona qualification remain open.
- **Fresh checkout.** Run `git fetch origin`, `make setup`, `cargo fetch --locked --target x86_64-unknown-linux-musl`, `scripts/artifact fetch chromium-156.0.8078.79-r2-linux-x86_64-musl.tar.xz`, then `make check lint` on the supported Alpine x86-64 host. The verified browser archive starts with digest `0103d7fd`. Preserve the external `manganese-oracle-work-amd64` volume; to reconstruct the production GN inputs use `sh oracle/source-oracle image ensure-source build`. Offline engine release inputs still need individual native-object provenance.
- **SQLite and cookie bootstrap.** Receipt `eaa940e` qualifies code `16c2f63` with Turso producer `5682213a32`: 398 seen, 260 holdout, 20,000 fuzz and 20 frozen-browser database comparisons passed. The profile loader bounds rows and metadata before materialization. Resume at the native cookie ownership cutover below. Re-run `make sqlite-harness && make accept BOX=sqlite` when changing the SQLite seam.
- **Cookie ownership.** Native CDP cookie queries landed in `bad3672`. The ownership cutover landed on 2026-12-12 (`lane/cookie-ownership-cutover`, tip `e74aac05`): when the browser has a profile cookie store, the network worker is the production cookie authority for document and resource requests, bootstrapped from the profile in bounded chunks and persisting each ordered change batch before the response head. A process transport without a native network context is refused when a profile is present. The four `https-document-service` comparisons still match Hydrogen. All nine CDP cookie management commands run on the worker-owned store (`85516a7e`, merged in `0b693854`): mutations reply after SQLite acknowledges them, large reads return in bounded chunks, and live resources keep CHIPS when third-party policy blocks unpartitioned cookies. Hydrogen matched 24 CDP observations, including a 160-cookie batch and both cross-site policy modes; the four `https-document-service` comparisons still match. The browser persists worker cookie batches without checking them against the request origin; the owner accepted this on 2026-12-12 because Chromium's network service holds the same authority. The profile store open now times out after 15 seconds and cleanup refuses a second join. Malformed CDP cookie input matches Hydrogen (`lane/cookie-parity`, tip `896c8bb0`): 291 reply-and-store observations across all nine Network and Storage cookie commands, including 178 rejections that leave the worker-owned store untouched, also when the invalid entry follows the first write chunk. Renderer-initiated navigation and `document.cookie` remain unqualified; the latter awaits a shipped Blink/V8 document path wired to the worker store. Browser-session tests are stable under load (`lane/session-flakes`, tip `62a0f4f8`: 20 consecutive loaded runs; the session restore lease now unlocks explicitly so a forked child cannot hold it). Shutdown during in-flight cookie persistence now resolves deterministically (`lane/cookie-shutdown`, tip `7c57dd5e`): acknowledged writes survive reopen, and a batch still queued at the shutdown deadline returns `TimedOut` to its waiter and is discarded rather than written later. Open: an `fsync` already in the kernel can still extend browser cleanup past the deadline.
- **Renderer.** Retained production Blink and V8 now run as a same-ELF renderer role in the Cargo launcher (`lane/renderer-role`, tip `e3ea55d3`, merged in `d5c69282`; `--features blink-renderer`). The browser re-executes itself with `--renderer-role` and an empty environment per committed document, commits the network role's response into the Blink frame, and serves real lifecycle events, `Runtime.evaluate` and live DOM inspection through the retained V8 inspector and Blink DOM agent (`oracle/harness/blink-embed/inspector.h`, no Chromium patch). All 14 Hydrogen observations matched across static and scripted documents, lifecycle order, live DOM mutation, exceptions and promises (`oracle/harness/blink-embed/renderer.py`); renderer shutdown returns descriptors, role threads and child PIDs to baseline with an attached inspector. Decision 21 keeps PartitionAlloc engine-private: the product link replays the witness's live engine members after executable ThinLTO, renames the 32 allocator shim entry points and moves `strdup`, `realpath`, `getcwd` and `vasprintf` results into the engine allocator (`private-libc.c`); `bindings.py` proves both bindings and a single campaign unwinder with seeded negative controls. Renderer confinement landed (`lane/renderer-sandbox`, tip `4c62a47c`). The renderer runs as `--type=renderer` in its own user, network and PID namespaces, with an empty environment, dropped capabilities, `NoNewPrivs: 1`, and the pinned Chromium renderer seccomp filter synchronized across all Blink threads before document delivery (`Seccomp: 2`). A pre-started renderer satisfies the contract 4.2 witness at readiness. `oracle/harness/sandbox/control.py check` matches 32,896 decisions. The open, setuid, unshare and ptrace denial controls pass (`crates/sandbox/tests/renderer.rs`), and sealed font memfds replace font file access (`fopen`/`access` wrappers in `private-libc.c`, removable once the engine accepts font streams). Open: native archive preparation, ThinLTO selection and symbol rewriting run outside Cargo; one renderer process per document; GPU and utility confinement; subresources, compositor and input integration; per-client inspector sessions.
- **Text and cache.** H03 `glyph-outlines` is accepted (`c17e3e95`, merged in `92dc8747`) for the Fontations TrueType scaler: 474 seen, 271 holdout, 20,000 fuzz, and the frozen browser matched 37 Canvas TextMetrics results and 15 Ahem pixel comparisons; FreeType system fonts, CFF/CFF2, color and bitmap glyphs and device transforms remain open. H01/H02 `shaping` is accepted (`aaab9a8d`, merged in `e7e22b23`) for single-face OpenType runs, including complex scripts, emoji, variable fonts and malformed inputs: 78 seen, 59 holdout, 20,000 fuzz, exact source-harness glyph records and frozen-browser widths within 1/64 CSS px. Fallback, Blink integration and pixel qualification remain open. N10/P05/P08 Simple Cache profile handoff (`88ad0f3f`, merged in `b8b30aaf`) passed in both writer orders and both transports for documents and buffered resources, including language and cookie `Vary`, 304, torn-stream and index recovery and 32 MiB eviction; renderer-driven and HTTPS subresource handoff remain unqualified. M2 boxes accepted the same day: `color` (M10/M11, `493909a5`, merged in `52728af1`; 425 seen, 413 holdout, 20,000 fuzz), `bmp-ico` (M08, `a291c9e7`, merged in `75fe4631`; 210 seen, 205 holdout, 20,000 fuzz) and `font-match` (H04/H08, `cd807192`, merged in `e28e5f7e`; 150 seen, 124 holdout, 20,000 fuzz, 13 platform face identities against Hydrogen). Consumer integration remains open for all three. H03 `glyph-masks` is accepted (`994819cd`, merged in `bebc8349`) for identity-transform TrueType BW and A8 masks: 493 seen, 506 holdout, 20,000 fuzz and 34 frozen Canvas alpha images exact. It ports Skia's analytic A8 scan conversion into the Laputa tiny-skia fork; `raster-2d` and the box pin fork revision `5d1e6934`, which lives only on the fork's `glyph-masks` branch (diverged from its `main`; https://github.com/laputa-systems/tiny-skia/pull/2). Keep that branch until it merges and Manganese repins. FreeType, cubic outlines, LCD, color glyphs and general transforms remain open. Also accepted: `font-sanitize` (H05, `dbaa1ad3`, merged in `55c3598d`; in-tree OTS checks after the first attempt's dependency on an unvetted two-week-old crate was rejected; 40 seen, 33 holdout, 20,000 fuzz), `font-subset` (H06, `e83adde8`; 124 seen, 105 holdout, 20,000 fuzz) and `yuv` (K12, `fa4f7f5c`, merged in `6f14f8d3`; 422 seen, 422 holdout, 20,000 fuzz). `audio-decode` (K09/K10, `957fb817`, merged in `eaa36819`) is accepted for PCM, FLAC, Vorbis, AAC-LC, synthetic silent MP3 and initial Opus concealment on play's vendored Symphonia, `ruopus` and `rusty-aac` (30 seen, 28 holdout, 20,000 fuzz, four frozen-browser digests); the Vorbis and AAC fixes use a split-radix IMDCT matching Chromium's FFmpeg arithmetic and are listed in each `vendor/*/UPSTREAM.md` for play. Non-silent MP3 (fixed-point synthesis), ordinary Opus decoding and Opus encoding remain inexact. `audio-dsp` (K11, `bfba42f4`, merged in `b882d7b9`; 354 seen, 354 holdout, 20,000 fuzz) is accepted; Web Audio graph integration remains open.
- **Graphics and sessions.** At `5efb1ce` an instrumented Chromium renderer produced three identical 528-byte serializations of its eight-item display list. Rust replay matched the 16×16 page screenshot pixel for pixel. That capture used diagnostic serialization. `b5bd46ee` (merged in `70120658`) captures ordinary renderer playback and Viz software compositor draws: Rust replay matches four 16×16 Hydrogen screenshots exactly, including translated, clipped and translucent overlapping layers, and three reconstructed tiles match their compositor resources byte for byte (`oracle/harness/raster-2d/compositor/`). Raw Mojo decoding, general multi-tile resource association, arbitrary transforms and partial damage remain open. Multi-window session handoff passed both ways at `86b66ba9` (merged in `6ba464a0`): Hydrogen and process-backed Manganese agree on window membership, bounds and tab selection after a close, a navigation and a new tab, and session updates preserve the existing log prefix. Restore had counted a discarded startup window, which put the second window at 30. Headed presentation and broader profile qualification remain open.
- **Network sandbox broker.** The network worker's file-system requests go to a browser-owned broker (`e2610fe2`, merged in `1df5da34`) that grants Chromium's network configuration reads and `/etc` watches, read/write/create beneath explicit network-context directories (confined with `openat2` beneath-root, no symlinks, no mount crossing) and reads of the trust anchor, which now reaches the worker through the broker; ungranted paths still get `EACCES`. Two broker-reply `recvmsg` flag combinations fall outside the frozen ABI census besides five known Rust startup differences ([evidence](oracle.md#network-process-request-witness)). Review notes: `stat` is granted on every ancestor of a context directory and watches on any prefix of a granted `/etc` file, including `/`; Chromium's policy is narrower. `246bd19b` (merged in `3aa6bf83`) moves download staging, recovery and publication and the NetLog file into the worker through the broker: downloads get a directory grant, NetLog an exact write-only, non-truncating file grant, paths with `//` are refused and renames cannot cross grants. Ancestor `stat` and the `/`, `/etc` watches stay, matching Chromium's network broker policy. The HTTP disk cache is still opened by the browser: worker ownership needs cache construction in `navigation.rs` and broker-compatible index invalidation in `crates/http-cache/src/simple.rs` (its directory-relative unlink is denied). The worker also owns the profile HTTP disk cache through the broker (`d2bd98a8`, merged in `67040960`): the broker pins `Cache_Data` and confines index invalidation; all nine Hydrogen disk-cache cases and the directory-replacement and index-symlink controls pass. Full process-host qualification remains open.
- **Video retained (owner, 2026-12-12).** Decision 20 retains Chromium's video decoders as pinned native artifacts instead of porting them to Rust. They landed in merge `c05ef40d` (lane `8b830fef`). `make video-harness` builds `libmn_h264.a`, `libmn_vpx.a` and `libmn_av1.a` reproducibly in the builder image; `crates/video-frame/archives.sha256` pins them and `make video-static` checks that each is a static musl-only PIE archive. The safe Rust boundary is `video-frame`, with one crate per codec. The earlier Rust attempts are parked on `origin/lane/video-av1` (`a821775c`, rav1d) and `origin/lane/video-vpx` (`8f5cff26`) as reference only.
- **Video and AVIF paused (owner, 2026-12-12).** Start no further video or AVIF lanes: they repeatedly trip the provider content filter. The retained decoders above stay accepted. Unaccepted AVIF work is parked on `origin/lane/avif` (`4fc62203`), including uncommitted AV1 bridge changes. Resume only when the owner lifts the pause.
- **Audio decoding uses play's crates.** By owner direction the `audio-decode` box vendors play's Symphonia, `ruopus` and `rusty-aac` (from `joshuarli/play` `25c3c8e7`) under `vendor/` and fixes them in place, recording each fix in `UPSTREAM.md` for later upstreaming to play; do not fork or re-implement them.
- **Other parked work.** The adblock method fix landed in `0489ed1`. The comparison covers rewrites for GET, HEAD and OPTIONS and preserves the original wire query for POST, PUT and DELETE. `origin/campaign/https-restart` and `origin/campaign/native-consumer` preserve older traces and delivery edits for comparison with main. Historical `origin/lane/*`, `origin/parked/*` and `origin/campaign/*` refs preserve earlier work. Use `git branch -r --no-merged origin/main` to enumerate them.
- **Recovery.** Restore the auto-attach changes on base `5e45290` with `git stash apply origin/archive/manganese-auto-attach-stash`. Restore the detached upload review with `git switch --detach origin/archive/manganese-review-c47ce88`. Extract reviewed probes with `git archive origin/archive/manganese-scratch .work | tar -x`. Its inventory records branch tips and dispositions. The private vacation archive (local captures, registry state, exact binaries and the distinct `d0f641fb` Chromium export) was deleted on 2026-12-12 by owner decision. Its registry copy matched the public registry tag for tag and blob for blob, and every lane checkout matched its pushed branch, so the source lives on those branches and the published artifacts in the `manganese/*` OCI repositories.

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
| `cert-verify` | O04, O05 | Laputa webpki | Evidence: the anchor trusts enterprise-policy roots, revocation is through the CRLSet only, and chains that need ML-DSA are out of range |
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
| `tls-handshake` | O01, O02, O03 | Browser ClientHello profile and verified TLS over the SOCKS tunnel | Assembly: all 15 suites negotiate and carry application data. The modeled initial ClientHello agrees with the frozen browser and source harness. The remaining O03 scope is listed in Status. The box compares the frozen profile, which offers ML-DSA-44/65/87; live connections omit those three until the verifier supports them (fix merged `c1435adf`). |
| `websocket` | N07 | Client handshake and messages over ws or verified wss through SOCKS | The scripted box covers 295 seen cases, 338 holdouts, 20,000 fuzz cases and a browser anchor. The live client reuses Smolith framing and the accepted compression codec. `make websocket-live` compares both clients at the same peer. Live tests cover context takeover, certificate rejection and cancellation during fragmented reads and partial writes. The EventSource parser matches seven native events, retained IDs and retry changes. Both candidate transports deliver events before EOF over verified HTTP/1.1 and HTTP/2. The pinned browser and both candidate transports receive six held-body compressed streams before EOF, including ambiguous raw deflate and five stacked gzip layers. Renderer binding remains open. |
| `socks-egress` | N02, N03 | Contract 6 | Evidence for the declared scope: Chromium's SOCKS5 connect job and client socket (accepted at `bb58b59`), with 12 native Hydrogen observations against the scripted connector. Assembly: `headless-fetch` and the http1 candidate dial through it |
| `cookies` | N11 | Chromium `CookieMonster` and `CanonicalCookie` over a scripted store, the HTTP client jar, `document.cookie` and the `profile-cookies` persistence | Evidence for the declared scope: 1012 seen, 507 holdout, 20,000 fuzz and the frozen-browser jar anchor; the `asm-cookies` witness fills the jar from a real HTTP/1 response, sends the selected `Cookie` line, reopens through `profile-cookies` and has Hydrogen read the same cookies. Third-party `network::CookieSettings` policy and the Blink DOM binding are out of domain (N12) |
| `http-cache` | N10 | `net::HttpCache` and `HttpCache::Transaction` over an in-memory `disk_cache` backend and a scripted network | Evidence for the declared scope: 614 seen, 307 holdout and 20,000 fuzz over keying, freshness, Vary, revalidation, ranges, invalidation, eviction, backend faults and restart; the disk format and profile compatibility are P05/P08, network policy is N12, and the frozen-browser anchor is pending because no hook exposes cache entry operations |
| `net-policy` | N12, N13, N14 | `network::CookieSettings` over scripted content settings | Evidence for the cookie-access subset: pattern precedence, third-party blocking, scheme allowlists, storage access, legacy semantics, session-only and delete-on-exit, exact on 1149 seen, 570 holdout and 20,000 fuzz; CORS response and preflight decisions use the pinned Chromium logic for initiator serialization, credentials and received access-control fields. The live resource service checks CORS responses before returning their bytes. Authenticated dynamic HSTS upgrades document and resource destinations and reopens from either browser's profile. The assembly loads the verified static preload snapshot. Automatic HTTPS upgrades and fallback, renderer integration, CSP, auth and interception remain open |
| `fetch` | N09, N15, N16 | `net::URLRequest` over the real `HttpCache` and `CookieMonster` with a scripted network | Evidence for the network-side request path: redirects and method/body rewrites, referrer policy, credential modes, cache modes, priority, uploads, `Set-Cookie` across hops and cancellation, exact on 524 seen, 261 holdout and 20,000 fuzz; Blink Fetch/XHR bindings, CORS/preflight, service workers, opaque responses, downloads and MIME decoding remain later N09/N15 slices, and the frozen-browser anchor is pending |
| `net-foundation` | N01, N17 | Transport through vendored Smolith; partitioned connection pools | Evidence (merge `4b3202b7`): `make check` step `network-lock` rejects hyper, h2, hyper-util, reqwest, tungstenite, tower and axum in `Cargo.lock`. HTTPS resource sessions isolate HTTP/2 connections and TLS tickets by top-frame site, credentials mode, privacy mode, origin and SOCKS relay. Same-key requests reuse one connection and streamed uploads keep dedicated connections. `network_pool_frozen.py` matches Hydrogen NetLog socket-pool groups. No Smolith change was needed. |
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
| `mojo` | D01, D02, D07 | Mojo wire format and validation against recorded messages. Accepted (merge `cc8a45ca`): bindings envelopes, ordered capability claims, selected Viz and interface-control messages; seen 60/60, holdout 49/49, 20,000 fuzz, frozen-browser anchor matched. Open: full CompositorFrame decoding, general Mojom generation, descriptor lifecycle |
| `sandbox` | D04, D06, D08, D09 | Seccomp-BPF policy accepted by its decisions per syscall, argument class and architecture, plus broker outcomes and negative controls; byte-identical programs are an optional witness. Evidence (`lane/sandbox`, implementation `9a414522`, receipt `07292985`): Chromium's x86-64 renderer, network, GPU and utility policy decisions and selected broker grants matched on 203 seen, 134 holdout, 20,000 fuzz and 32,896 boundary comparisons; a flipped decision fails the differential runner. The frozen renderer and a diagnostic out-of-process network worker showed `NoNewPrivs: 1`, `Seccomp: 2`, permission denials and clean `Browser.close`. Implementation: the `sandbox` crate (`Role::decide`, `Role::filter`, `Grant::permits`) generates the live network worker filter. Open: full broker coverage, installing the renderer, GPU and utility filters in their roles, assembled-product security qualification |
| `linux-abi` | B04, B08 | Inside the frozen ABI census (contract 10) |
| `process-model` | B05, B06, B07, C01, C05 | B06 met for the current headless launcher; B07 partial (merge `08b88661`). Roles have typed launch settings and a single startup preferences snapshot; the launcher refuses stale product switches and remote variation overrides; the frozen browser matched the effective NetLog settings, HTTP headers, HTTPS-first behavior and persisted HTTP exception (`oracle/harness/devtools-endpoint/process_config.py`). The network worker needs an absolute image path, starts with loader overrides cleared and survives unlink of the browser image; the browser embeds its DevTools schema and the Blink witness embeds ICU and V8 data. Blink's system libraries were removed under Q09 (`native-support`). C05 IPC slice met (merge `151d51ff`): `services::shared_memory` gives sealed memfd read-only and fixed-extent shared regions; node links and document body pipes check access mode, seals and extent before mapping; the browser rejects replayed response sequences before claiming parcel data; the network worker parses sealed launch payloads and trust bundles in place. Tests cover 20,000 generated ranges, a 512 KiB transfer across exec, seal violations and parcel replay. C01 met for the retained Blink/V8 witness (merge `9f00a9a0`): PartitionAlloc with BackupRefPtr stays inside the native engine; startup checks that `malloc` and Blink buffer allocations land in the BackupRefPtr pool; the link-map guard attributes all 22 allocator symbols to Chromium's shim and rejects seeded `malloc`, `free` and `operator new` providers; first-party Rust uses std/musl, with one test-only observer allocator forwarding to `System`. Disposition in `docs/oracle.md#renderer-allocation-domains`. B05 partial (merge `832fd8eb`): the browser cancels owned DevTools and navigation tasks, releases queued callers, and reaps the network child before joining its file broker; shutdown during SOCKS setup, native body streaming and cookie persistence returns descriptors, role threads and child PIDs to baseline, with seeded-leak controls; a blocked IPC write reaches the shutdown deadline; an accepted cookie write survives shutdown and reopen. B07 inventories the Blink witness's pre-main entries and exit registrations (`docs/oracle.md#process-global-initialization`). Startup bounds (merge `efb2384d`): Cookies and History open under one absolute startup deadline; a held file lease times out at the deadline, the browser joins its startup worker, descriptors, role threads and child PIDs return to baseline, and both stores reopen (process and in-process Cookies, process History). The Blink witness embeds the frozen Fontconfig rules and 25 Noto faces as sealed memfds and sets ICU to UTC; both documents render through direct and musl-loader launches in a `bwrap` root with no traced host font, Fontconfig cache or timezone access (`oracle/harness/blink-embed/isolation.py`). The Turso startup deadline is fork commit `bf7de009` on `manganese/chromium-sqlite`. Open: final product allocator bindings; V8 ArrayBuffer bindings for C05 |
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
