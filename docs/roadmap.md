# Roadmap

This is the single plan for this repository: all current and future work, and the handoff for resuming it. Campaigns are sections below, and their items interleave in **Sequence**. "Resume the roadmap" means continue from **Status**.

## Status

- **Active 2026-12-02:** Manganese M3 on native Linux x86-64 musl. The process-backed document launcher matches the frozen navigation, idle, cookie and body fixtures. The full M3 exit and appliance qualification remain open.
- **Last frozen navigation comparison:** `b50dd27` for R1 D, `fd7af6d` for cookies and `8c8dadc` for completed response bodies. At the R1 D exit, the headless-fetch assembly passed all 154 tests with four test threads. `make https-document-service` matched all 12 frozen appliance navigation cases, including the full first H2 HEADERS, TLS details and transfer outcomes. The service reused one authenticated H2 connection for streams 1 and 3. In `make https-document-service-idle`, both implementations answered a PING after document completion and closed the idle connection on `Browser.close`.
- **Document cookies:** `make https-document-service-cookies` compares five requests at two TLS origins with frozen Hydrogen, including path and partition selection, HttpOnly, rejection of a foreign Domain, a cross-site return carrying a Strict cookie, and CDP header visibility. The in-memory service owns a private jar. `NavigationService::start_with_profile` opens `Default/Cookies`; an H2 response followed by browser shutdown and a new H1 connection proves the persistent cookie survives and the session cookie does not. Renderer-initiated requests, subframe policy and DOM bindings remain open.
- **Document HTTP cache:** The service shares fresh complete GETs across targets in the same browser instance. `Network.clearBrowserCache` evicts those entries across pages. An outstanding transfer finishes for its caller and the next navigation fetches it again. Concurrent readers of a fresh cacheable GET share the origin request, including when both navigations start before the headers arrive. Closing the first page preserves the second reader. Both receive the network error on a truncated body. The local CDP integration tests observe a bypass at the TLS origin, replacement by a `no-store` response, and a cookie-dependent `Vary` miss from H1 followed by an H2 cache hit. Reuse preserves the verified chain, status text, protocol and body. The in-memory store uses the accepted HTTP cache freshness, key, header filtering and Vary rules. The same CDP client matched all four cold, warm, bypass and post-`no-store` decisions, exact body bytes and transfer lengths on Manganese and the frozen r2 browser in the production bctl guest. A stale 200 is revalidated with ETag and Last-Modified. Both browsers deliver the stored body and merged fields, accept cookies from the 304, and report its wire length. A separate H2 peer observes the transmitted validator and a subsequent fresh hit. Hydrogen and both Manganese transports reopen complete plain HTTP 200 GETs using Simple Cache, including SHA-256 Vary metadata. A matching cookie reuses the entry after restart. Changing the cookie fetches a replacement that the other browser reuses. The native witnesses check exact bodies, disk-cache flags and origin requests for unencoded and gzip responses. A conditional request after restart keeps the exact gzip bytes through a 304 and the next restart. `Network.clearBrowserCache` removes the stored entry. Hydrogen and the process-backed service reopen trusted HTTPS HTTP/1.1 entries in both directions with the exact certificate chain, body and cache flags. A native gzip HTTP/2 restart preserves the chain and keeps the origin to one stream in both candidate transports. The live plain HTTP sparse path reopens 206 entries, fetches only missing intervals with `If-Range`, and validates the cached prefix before completing a full GET. Both transports and Hydrogen match the five origin requests, the reconstructed body and on-disk bytes. An interrupted HTTP 200 persists its validated prefix and resumes after restart, or replaces it when the ETag changes. Hydrogen and both transports agree on exact bytes, range and validator requests, and a subsequent disk hit. Complete HTTP entries with stacked gzip and deflate or a tagged legacy MD5 Vary digest also reopen across Hydrogen and both transports. Both writer orders also pass for complete trusted HTTPS over HTTP/2 and for unencoded sparse ranges over trusted HTTPS HTTP/1.1. In the two abrupt browser death cases, both transports fetch again after an interrupted body and reopen a completed response with no origin request. Trusted HTTPS HTTP/1.1 truncated entries recover with the expected validator probes or replacement body, preserve the chain, and reopen the completed entry from disk. Range requests advertising identity reject unsolicited gzip 206 responses. After a truncated gzip 200, a fresh GET restores the exact gzip stream for either browser to reopen. See [Oracle](oracle.md).
- **Document downloads:** With an explicit DevTools override, top-level HTTP attachments stream to the appliance share. The frozen guest and the assembly agree on the named file, replacement of an existing file, GUID naming, gzip decoding, denial and preservation of the prior file after a short transfer. A download continues after its originating target closes. Candidate HTTP/2 DATA frames reach the same manager. `Browser.cancelDownload` interrupts a transfer while the peer is waiting. Both browsers preserve the previous destination and accept cancellation of an already completed item. The in-memory manager remembers the last 1,024 terminal GUIDs. A profile-backed manager also restores saved GUIDs. A short HTTP/1.1 transfer recovers under the same GUID through a validated range or a full GET. The frozen peer and candidate agree on five retries and preserve the prior file on exhaustion. Declared media types and content disposition select downloads for PDF, archives, CSV and unsupported applications. The same 21 fixtures check the browser decision and suggested filename. A persistent profile records completed and shutdown-canceled items in the version-70 History database. Both candidate transports resume a retained unencoded HTTP/1.1 download under its original GUID through the browser owner. The isolated Hydrogen and candidate runs resume each other's checkpoints and shares. Content sniffing, renderer-initiated downloads, Downloads UI actions, uploads and final appliance qualification remain open. See [Oracle](oracle.md#document-downloads).
- **CDP response bodies:** `make https-document-service-bodies` compares the body and base64 flag against frozen Hydrogen for UTF-8, invalid UTF-8, Windows-1252, gzip, PNG and an empty body. Network sessions hold independent limits and release the prior document on commit. Disabling Network discards retained data. Subresources, durable cross-process messages and renderer encoding detection remain open.
- **WebSocket:** `make websocket-live` passed on the primary checkout. The frozen browser and the Rust client used the same SOCKS peer over ws and trusted wss. Opening headers, compressed text and binary frames, negotiated extensions and close payloads matched after removing random keys and masks. All eight live transport tests passed. The pinned Smolith producer is `d8d4237`. Full N07 retains its other protocols, policy integration and product bindings.
- **Profile:** `fe99670` passed all 25 profile-handoff tests. Hydrogen writes a link visit from a nonroot document, Rust writes another visit and reopens the version-70 History database, and Hydrogen renders the Rust-written link as visited. Rust and Hydrogen recover separate copies of an interrupted transaction. This proves the top-level link-visit store, with other visit sources, migrations and full P08 still open.
- **CDP relay:** The live DevTools listener binds loopback and admits 128 connections. A slow client that exceeds its queue limit releases its socket and admission slot. Native musl socket tests cover concurrent clients, reconnects, large messages, shutdown after a client disconnects and continued service to a healthy peer during overflow. The appliance relay with host-side leases and the 60-minute soak remain open.
- **Offline adblock:** The service reads the profile toggle and checks document requests against Hydrogen's pinned filter bundle before opening SOCKS. With filtering on, Manganese and Hydrogen both blocked a top-level document. With filtering off, both passed it to the origin. The native Hydrogen reference also matched the appliance no-cors SOCKS check after its filter generation was installed. The Manganese service gives the same no-cors relay counts using a committed document and the pinned seed. Renderer integration, CNAME, local resource substitution, scriptlets, cosmetic rules and binary embedding remain open. See [Oracle](oracle.md#offline-document-adblock).
- **Fetch policy:** Live CDP navigation uses the Fetch referrer rules. The native frozen r2 and candidate produce the same ordered HTTP/1 request headers for the direct and redirect cases, including origin reduction and HTTPS downgrade. The reusable CORS response and preflight checks are integrated at the policy boundary. The live resource service performs preflight over SOCKS and gates response bytes. Its request sequence matches frozen Hydrogen. It also covers negotiated H2, cancellation and cookie credentials. Committed frame and loader IDs now select the resource origin and profile cookie context. Cross-origin no-cors responses are opaque, and the service cancels a pending resource when its page closes. Resource redirects match the frozen wire trace for body rewriting, credential stripping, tainted origins and opaque results. Readable responses expose only the Fetch-permitted fields. HTTP/1 and H2 reject disallowed responses before reading their bodies. The browser worker reuses partitioned preflights, with frozen agreement on repeated, credentialed and max-age-zero requests. Renderer binding and debugger-driven preflight invalidation remain open.
- **Transport security:** Document and resource requests share dynamic HSTS state learned on authenticated HTTPS. Only the upgraded address reaches SOCKS. The candidate's 307 redirect uses the same CDP representation as frozen Hydrogen. HTTP learning is rejected and max-age zero clears the rule. Manganese and Hydrogen reopen each other's version-2 `Default/TransportSecurity` rules. The candidate rejects unreadable transport-security state before any network request and flushes pending changes on browser shutdown. The pinned static table agrees with Hydrogen on native exact-host, suffix and negative-control cases. Automatic HTTPS navigation matches frozen Hydrogen on the default upgrade, fallback, repeat and stalled TLS cases. Both reopen the other's default profile allowance after fallback. Release embedding, strict mode, other storage partitions and preference overrides remain open. See [Oracle](oracle.md#http-strict-transport-security).
- **Network process:** The execed network child handles concurrent documents and committed-document resources, including preflight and CORS decisions before reading the body. The browser owns profile policy, cache validators and download publication. Two documents reuse one verified H2 connection in the child. Resource connections reuse H2 and offer TLS tickets within the same schemeful top-level site and credentials mode. Native checks exercise both boundaries on the wire. Downloads stream through the private channel. Native checks cover progress while the origin is stalled, cancellation, gzip, retry and recovery, and exact saved bytes over TLS with both HTTP/1.1 and H2. See [Oracle](oracle.md#network-process-request-witness).
- **CDP Fetch:** The live endpoint pauses documents before SOCKS and lets the owning session continue them. Top-level Basic and Digest challenges use the same request ID and stop at the response head. The browser supplies credentials on one retry to that origin or delivers the 401 on cancel or default. A shared fixture matches Hydrogen on Basic credential reuse within the origin and directory and revocation after rejection. The Digest fixture matches Hydrogen in nine cases, including MD5, SHA-256, session variants, username hashing and an empty nonce. A separate reuse fixture matches Hydrogen on Digest nonce counts, cancellation before egress, one automatic retry before the stale 401 body and absence of credentials outside the directory. Both transports match seven combined-field Basic and Digest cases. Broader interception and full Network event parity remain open. See [Oracle](oracle.md#document-request-interception).
- **Next:** Qualify streaming content decoding for EventSource. Both candidate transports deliver unencoded events on committed documents through the browser resource policy, reconnect to the final URL with the retained event ID, and cancel on document close or stream drop. Both transports recover the original download from native verified HTTPS captures over HTTP/1.1 and H2. They reconcile an interrupted file publication from its saved digest and History without another origin request. Both transports match four live DevTools streaming cases over unencoded network documents. The unchanged native CDP client enables Page lifecycle events and reaches `Emulation.setDeviceMetricsOverride`. Enabled Page sessions receive `frameStartedNavigating` and `frameStartedLoading` before the first document request, once across redirects. Loader and frame identifiers match the Network domain. The document service publishes lifecycle `init` at commit. Subscribing replays `commit` with the retained loader and timestamp. Renderer milestones including DOMContentLoaded and load, the DOM, network-process sandboxing, complete HTTP cache persistence and the remaining M3 consumers still need integration. The appliance relay and long soak remain qualification gates. Live DevTools endpoint replay matched all 98 seen and 48 holdout cases. The bctl guest supplies a verified r2 browser for loopback document comparisons. The trusted HTTPS cache and native download crash witnesses run in disposable containers with verified network and mount namespaces.
- **TLS:** The candidate and frozen browser completed all 15 forced suites. Graviola `d86c811bd` and Rustls `9ab295979` are pushed and pinned. The initial ClientHello comparison passed twice after tying each captured handshake to the document request. Rustls retains the stapled evidence on the selected session, and both candidate transports report the same verified chain and certificate transparency status after full and resumed TLS 1.2 and 1.3 handshakes. Further resumption and ticket behavior, retained client authentication and the remaining handshake profile stay open under O03. See [Oracle](oracle.md#network-process-request-witness).
- **SQLite regression:** `2bbac57` fixes the premature reader abort on deferred nested schema rollback. The 398 seen cases, 260 holdouts and all 5,436 cases from `make box-fuzz BOX=sqlite SEED=1796086922123610536 CASES=5436` passed. Case 5435 is the original failure. The Rust regression is `crates/sqlite/tests/nested_rollback.rs`.
- **Other open work:** file the owed `Upstream draft:` issues in the leveldb-rs fork at `9c32133` and the Turso fork at `f7f24ec99e`. On the next zstd oracle build, replay the empty compressed-block frame before filing the zstd-rs draft for `7745aae` or reverting it with a regression case.
- **Environment:** N5 is available here. The pinned Shadowdriver SDK passed all eleven workload categories on frozen Hydrogen. The crawler completed its ten fixture captures and released all CDP sockets. Candidate client qualification remains open. [N4 and N8](#needs-environment) remain. N6 is complete for the current lock. Anonymous downloads verified the SHA-256 and size of all 79,135 distinct pinned inputs and outputs. [Artifact recovery](oracle.md#artifact-store) lists the two repair tags.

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
| `websocket` | N07 | Client handshake and messages over ws or verified wss through SOCKS | The scripted box covers 295 seen cases, 338 holdouts, 20,000 fuzz cases and a browser anchor. The live client reuses Smolith framing and the accepted compression codec. `make websocket-live` compares both clients at the same peer. Live tests cover context takeover, certificate rejection and cancellation during fragmented reads and partial writes. The EventSource parser matches seven native events, retained IDs and retry changes. Both candidate transports deliver events before EOF over verified HTTP/1.1 and HTTP/2. Compressed streams and the renderer binding remain open. |
| `socks-egress` | N02, N03 | Contract 6 | Evidence for the declared scope: Chromium's SOCKS5 connect job and client socket (accepted at `bb58b59`), with 12 native Hydrogen observations against the scripted connector. Assembly: `headless-fetch` and the http1 candidate dial through it |
| `cookies` | N11 | Chromium `CookieMonster` and `CanonicalCookie` over a scripted store, the HTTP client jar, `document.cookie` and the `profile-cookies` persistence | Evidence for the declared scope: 1012 seen, 507 holdout, 20,000 fuzz and the frozen-browser jar anchor; the `asm-cookies` witness fills the jar from a real HTTP/1 response, sends the selected `Cookie` line, reopens through `profile-cookies` and has Hydrogen read the same cookies. Third-party `network::CookieSettings` policy and the Blink DOM binding are out of domain (N12) |
| `http-cache` | N10 | `net::HttpCache` and `HttpCache::Transaction` over an in-memory `disk_cache` backend and a scripted network | Evidence for the declared scope: 614 seen, 307 holdout and 20,000 fuzz over keying, freshness, Vary, revalidation, ranges, invalidation, eviction, backend faults and restart; the disk format and profile compatibility are P05/P08, network policy is N12, and the frozen-browser anchor is pending because no hook exposes cache entry operations |
| `net-policy` | N12, N13, N14 | `network::CookieSettings` over scripted content settings | Evidence for the cookie-access subset: pattern precedence, third-party blocking, scheme allowlists, storage access, legacy semantics, session-only and delete-on-exit, exact on 1149 seen, 570 holdout and 20,000 fuzz; CORS response and preflight decisions use the pinned Chromium logic for initiator serialization, credentials and received access-control fields. The live resource service checks CORS responses before returning their bytes. Authenticated dynamic HSTS upgrades document and resource destinations and reopens from either browser's profile. The assembly loads the verified static preload snapshot. Automatic HTTPS upgrades and fallback, renderer integration, CSP, auth and interception remain open |
| `fetch` | N09, N15, N16 | `net::URLRequest` over the real `HttpCache` and `CookieMonster` with a scripted network | Evidence for the network-side request path: redirects and method/body rewrites, referrer policy, credential modes, cache modes, priority, uploads, `Set-Cookie` across hops and cancellation, exact on 524 seen, 261 holdout and 20,000 fuzz; Blink Fetch/XHR bindings, CORS/preflight, service workers, opaque responses, downloads and MIME decoding remain later N09/N15 slices, and the frozen-browser anchor is pending |
| `net-foundation` | N01, N17 | | — |
| `sqlite` | P01 | Opens Hydrogen profile databases unchanged (contract 5.3) | Evidence for the declared scope (re-accepted at `55c22b8` after the counterexample correction; 398 seen, 260 holdout, seed-1 fuzz 20,000; the three former fuzz divergences are named seen cases; FTS3/FTS5 excluded). Assembly: `profile-handoff` consumes it for the Cookies store (`crates/profile-cookies`, `aa437bf`), including hot-journal recovery both ways |
| `leveldb` | P02 | Same | Assembly: `profile-handoff` hands Local Storage both ways, which is not every profile-backed store |
| `storage-service` | P03, P04, P07, P10 | Persistent Local Storage through the browser worker | Assembly: the first-party DevTools path matches Hydrogen's storage key, value, order and event observations and preserves values after restart. Session Storage, partitioning, quotas, eviction and renderer integration remain open. |
| `profile-format` | P05, P08 | Hydrogen and Manganese reopen each other's profiles | Assembly for Local Storage, Cookies, the declared IndexedDB and Preferences operations, partitioned History link visits, and dynamic transport-security rules. The first-party Local Storage owner preserves UTF-16 and native profile metadata. Hydrogen confirms IndexedDB interrupted-put rollback. The History witness validates stored URLs and frame origins, rendered visited-link state and rollback recovery. |
| `downloads` | P06 | Browser-context attachment policy and the appliance download share | Assembly for top-level HTTP downloads with explicit DevTools behavior. Both transports reopen raw strong-validator checkpoints across SIGKILL, publish exact files and record completed or shutdown-canceled History. The plain browser handoff works in both directions. Both candidate transports also consume trusted HTTP/1.1 and H2 profiles from the native appliance witness and reject recovery without the anchor. Downloads UI, uploads and final candidate appliance operation remain open. |
| `web-crypto` | O06, O08, O09 | Rust crypto behind browser bindings | Reusable typed backend for raw SHA-2, HMAC, supported AES-GCM and AES-CBC, HKDF-SHA256/384 and PBKDF2 with SHA-256/384/512. The frozen secure-origin fixture matches 15 raw-key observations and 19 AES-GCM and HMAC symmetric JWK observations. Native musl runs known-answer tests. The fixture also matches 22 key-generation and random-value observations using system entropy, 32 HMAC import-length observations, 25 AES-CBC observations and 20 PBKDF2 observations. SHA-1 PBKDF2, other parameters and formats, browser binding and origin isolation, credential security and full adversarial qualification remain open. See [Oracle](oracle.md#symmetric-web-crypto). |
| `adblock` | R03, R04 | `adblock.enabled` from Preferences (contract 5.1) | Assembly uses the locked Hydrogen seed to filter top-level documents. Contract 6.4 still requires live renderer requests |
| `relay-compat` | S11 | Native endpoint with loopback binding and bounded connection and event admission | Live TCP tests cover concurrent sessions, large messages, backpressure, disconnect and reconnect. The appliance relay, client qualification and soak remain open |
| `services` | D03 | GPU and network stay out of process | The musl document launcher re-execs its own ELF as the network child. The roles share only a private control channel for requests and responses. The child uses SOCKS for HTTP and verified HTTPS, and reuses authenticated connections across HTTP/2 streams. The browser handles cache, profile policy and download publication. Native tests cover cancellation, concurrent targets, CORS gates and streamed downloads. Live frozen comparisons cover navigation with Certificate Transparency, idle close, cookie policy and completed response bodies. Renderer binding, the GPU role, sandbox and appliance checks remain open. See [Oracle](oracle.md#network-process-request-witness). |
| `diagnostics` | B10 | Local logs, trace events and histogram samples | Bounded collector with structured logs, histograms and spans. The browser and network role share one monotonic clock and correlate successful, failed and canceled requests. The process-backed navigation comparison emits 76 local Chrome JSON events across 13 requests without changing the observed navigation results. Renderer and GPU instrumentation, remaining browser diagnostics and full B10 qualification remain open. See [Oracle](oracle.md#network-diagnostics). |
| `headless-fetch` (*asm*) | M3 exit | Serves CDP and fetches through a SOCKS5 relay; matches the oracle's CDP, NetLog and wire captures for the same workloads | Assembly witness for pinned H1/H2 wire and NetLog, direct and flattened CDP delivery, per-target cancellation and document discovery. Run `make assembly A=headless-fetch`. The full frozen workloads and M3 exit remain open |

### M4 — platform, sandbox and IPC (*box* unless marked)

| ID | TODOs | Note |
|---|---|---|
| `mojo` | D01, D02, D07 | Mojo wire format and validation against recorded messages |
| `sandbox` | D04, D06, D08, D09 | Seccomp-BPF policy accepted by its decisions per syscall, argument class and architecture, plus broker outcomes and negative controls; byte-identical programs are an optional witness |
| `linux-abi` | B04, B08 | Inside the frozen ABI census (contract 10) |
| `process-model` | B05, B06, B07, C01, C05 | |
| `ozone-wayland` | J01, J02, J03, J09 | Against Tinyland at the frozen revision |
| `input` | J04, J07 | kbvm |
| `process-host` (*asm*) | U04 | Launches sandboxed browser, renderer, GPU, network and utility roles with shared memory and IPC, and shuts down cleanly; contract 4.2 witness and negative controls; `make abi-check A=process-host` shows every observed syscall, flag combination, ioctl and `madvise` advice inside the frozen census (contract 10). The same assembly on the appliance kernel is N8 |

### M5 — graphics and compositing (*box* unless marked)

| ID | TODOs | Note |
|---|---|---|
| `raster-2d` | I01, I02 | `PaintOpBuffer` to pixels, Skia-exact |
| `glyph-masks` | H03 | Glyph coverage masks through the Skia-exact text-mask stage; needs `raster-2d` and `glyph-outlines` |
| `compositor` | I03, I04, I05, I14 | |
| `webgl` | I06 to I13, I15 to I17 | GPU command buffer to pixels, exact with the oracle's software path |
| `replay` (*asm*) | M5 exit | Captured paint and compositor streams from real pages match Hydrogen's screenshots exactly |

### M6 — Blink and content (*box* unless marked)

| ID | TODOs | Note |
|---|---|---|
| `blink-foundation` | F01, C03 | Oilpan in Rust |
| `html-parser` | F02 | html5lib-tests plus the oracle's own dumps |
| `dom` | F03, F05, F06, F14 | |
| `bindings` | F04, E09 | Against native V8 through the test-only bridge. The bridge's own acceptance: callback re-entry, cross-heap roots and weak wrappers, exception propagation in both directions, microtask checkpoints and worker termination, each with a fixture that fails when the bridge is wrong |
| `css` | G01, G02 | |
| `layout` | G03, G04, G05, G06 | Layout dumps |
| `paint` | G07, G08, G09 | |
| `navigation` | F07, F08, F09, F10, F11, F15, D05 | |
| `media-pipeline` | K04, K13 to K18 | |
| `svg` | M09 | resvg/usvg components where compatible; live SVG DOM through Blink |
| `image-qualification` | M12 | Canvas export, screenshots and animated image timing; needs every M2 image box |
| `text-qualification` | H09 | Real pages, selection, accessibility and screenshots in both modes; needs `glyph-masks`, `layout` and `font-match` |
| `shell` | R01, R02, R06, R07, R08, R09, B03 | |
| `extensions` | R05 | Extension suite tests (contract 7.6) |
| `cdp-domains` | S02 to S08, S10, S12 to S14 | |
| `static-renderer` (*asm*) | M6 | JS-off pages match Hydrogen's screenshots and layout dumps |
| `blink-bridged` (*asm*) | M6 exit | Rust Blink with the V8 bridge passes the WPT subset, the extension suite and CDP DOM and Runtime transcripts |

### M7 — V8, last (*box* unless marked)

| ID | TODOs | Note |
|---|---|---|
| `v8-parser` | E01 | Test262 parse-phase tests, early errors and their exact messages |
| `v8-runtime` | E02 | Tagged values, objects, shapes and builtins; numeric primitives exact (`Math`, number formatting) |
| `v8-ignition` | E03 | Interpreter execution, exceptions, interrupts and microtask order on Test262 and mjsunit subsets |
| `v8-heap` | E06, C04 | Handles, rooting, barriers, weak references, finalization and collection under stress |
| `v8-baseline` | E04 | Baseline compilation and calling conventions on x86_64 |
| `v8-optimizing` | E05, E14 | Safepoints, deoptimization, OSR and tier transitions; outputs equal to the interpreter's |
| `v8-regexp` | E07 | ECMAScript regexp semantics, exact with Irregexp |
| `v8-wasm` | E08 | Wasm spec tests and the JS/Wasm embedding |
| `v8-snapshot` | E10 | Reproducible builtins and snapshot generation |
| `v8-inspector` | E11 | Debugger, profiler and Runtime transcripts |
| `v8-scheduling` | E12, E13 | Termination, workers, SharedArrayBuffer gating; component-reuse boundary |
| `v8` | none | Outer box: the full `d8` behavior on Test262, mjsunit and captured scripts; each unit above leaves it visibly incomplete until all pass |
| `intl` | H07 | Intl output exact with ICU4C |
| `rust-v8` (*asm*) | M7 exit | Rust V8 replaces the bridge in every M6 assembly; the bridge is deleted |

### M8 — integration and release

| ID | TODOs | Owns | Prerequisites | Acceptance |
|---|---|---|---|---|
| `m8-browser` | T11, U06 | `crates/manganese/` | M7 | `make assembly A=browser`: the full browser passes the M6 and M7 assembly goldens |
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
3. Method: golden boxes and hill-climbing first, bottom-up Rust-only integration last.
4. Order: tooling and oracle, then leaf libraries, services, platform, graphics, Blink, and V8 last. The V8 inspector and debugger are retained.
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
- New dependencies: pure Rust, permissive license, no `-sys` or `cc` build, and no native transitive dependency (T02). No performance gate applies to the browser or its dependencies in this campaign.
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
| Closure | `make closure`, only after the assembled product and archive (M8) | Requirements definition-of-done table holds; reproducible digests | Any native implementation object, extra `DT_NEEDED`, hidden subprocess or digest drift |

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
- Changing `docs/requirements.md` or `docs/appliance-contract.md`, apart from Status lines the owner asks for and an amendment an owner decision authorizes with a new manifest version and a regenerated `docs/FROZEN.sha256` (version 2, decision 17).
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

- Move the persona and requirements forward to a newer Chromium: a new manifest version, a new oracle freeze and regenerated goldens.
