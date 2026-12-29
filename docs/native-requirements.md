# Native browser requirements, version 4 draft

This draft governs the native build until owner review at O1. The
version 3 appliance and its 3.1 client manifest still govern the
production Hydrogen backend. The native product serves Laputa,
the unpacked extension suite, Shadowdriver and an opt-in
[bctl backend](roadmap.md#native-bctl-backend). The [scope decisions](roadmap.md#owner-decisions),
[minimum capabilities](roadmap.md#what-is-kept-and-who-needs-it) and
[exclusions](roadmap.md#what-is-cut) are part of this draft. A missing
feature must remain absent or fail as specified. It must never report
success for an operation it did not perform.

## Acceptance by consumer

| Version 3 area | Native contract | Evidence required |
|---|---|---|
| A, B, T | One static PIE per Linux architecture starts every role. Embed resources, fonts and Vanadium. Pin and rebuild inputs offline. Only retained video decoders may bring C code. | Inspect each executable, rebuild it and launch it with no helper, dynamic library, resource directory or desktop service. Apply the [toolchain comparison](roadmap.md#shipping-form). |
| C, D | Bound allocations and work. Lock each sandboxed page to one origin before it reads untrusted input. Isolate the network and workers. The browser owns identity and permission decisions. | Exercise cross-origin frames, forged and late messages, navigation, cancellation, allocation failure, process death and restart. Verify that a page cannot open a file or socket, start a process or map executable memory. |
| E | Use the interpreter as the reference for ECMAScript without shared memory, en-US Intl and the listed Wasm features. Preserve the [execution and sandbox contract](roadmap.md#execution-and-the-page-sandbox) for future tiers. | Pass admitted test262, mjsunit and Wasm cases. Exercise Tansu's defuddle module, module workers, async jobs, exceptions and collection under pressure. |
| F, G, H | Parse and render documents, run scripts, lay out text including CJK and emoji, and expose the retained DOM, CSS, editing and worker APIs. | Pass the [web feature contracts](roadmap.md#web-feature-contracts) including `make qualify-web`, Grab and Onefile. Run the full pinned WPT canary and record compatibility gaps. Preserve the bottom of a 3,000-element chain and the last of 2,000 siblings during capture. Verify shadow roots, forms, isolated worlds and observer delivery. |
| I, J, M | Software paint and composition, image decoding, canvas, export, screenshots, input and Wayland over shared memory. | Compare page pairs and screenshots, export real PNG and WebP data and exercise focus, text, mouse and clipboard under headless Tinyland. |
| K, L | Play the listed audio and video formats and MSE. Output through ALSA without plugins. WebRTC is excluded. | Exercise seek, suspend, resume, stream changes and end of playback on recorded media and the signed-out video journeys. Verify sound with the owner at O1. |
| N, O, Q | Direct DNS and TCP or explicit SOCKS5 outside bctl, mandatory guest SOCKS5 in bctl, TLS verification, HTTP/1.1 and HTTP/2, WebSocket, events and compression. Keep existing wire profiles. | Run transport tests and local fixtures for interception, redirects, cookies, cache, certificates, streaming and cancellation. Apply origin, CORS, CSP, CORP, COOP and COEP decisions before delivery. |
| P | Durable native profiles with partitioned storage, cookies, history, session restore, blobs, file transfer, IndexedDB, Cache Storage and Web Locks. | Reopen across headed and headless runs. Test concurrent dashboards, interrupted writes, disk exhaustion, denied file access and worker restarts. No cross-browser profile migration is required. |
| R | Browser-owned shell, permission prompts, ad blocking, unpacked MV3 and passkeys. | Run installed extension tests including archive downloads, action dispatch and the ChatGPT organizer. Verify extension origins, host grants, revocation, external messages and isolated worlds. Run the sign-in tests below. |
| S | Drive tabs, frames, scripts, capture, interception and downloads via CDP. | Run the native SDK, crawler, render pool, Grab and installed extension clients. Test their actual method calls, events, errors, target teardown and reconnect behavior. |
| U | Qualify one immutable build against all [completion suites](roadmap.md#completion). | Record failures as well as passes. A trace identifies required behavior. A successful trace capture alone cannot qualify the product. |

## Native desktop

Qualify x86-64 and ARM64 Linux independently in canonical Laputa.
Run the same ARM64 executable with 4 KiB and 16 KiB pages. Record the
executable and kernel digests and the guest's measured page size for
each run. Exercise all roles and sandbox denials, Vanadium, software
painting to Wayland shared memory, input, clipboard, audio and restart
under Tinyland. Apply the same consumer requirements on both architectures.
Apple qualification requires both distributed and source-built Aurora
kernels at 16 KiB. Keep emulated results separate from hardware evidence.

## Native appliance

Adapt the bctl launcher and image to the static browser. Keep one
executable per architecture with the same desktop and headless code.
Use the [additional guest gates](roadmap.md#native-bctl-backend)
for each of amd64 and arm64 before replacing Hydrogen. A passing
desktop build gives no credit for VM enforcement. The version 3
Chromium-derived appliance and its source oracle remain x86-64 only.

## Sign-in

The browser must handle both registration and authentication. Use a
software authenticator before device tests, including cancellation, refusal,
wrong origin, wrong relying party, timeout and navigation during a prompt.
The trusted browser supplies the origin, prompts the user and owns device
access. A page receives only the WebAuthn result or error. Exercise USB
keys and hybrid phone transport as specified in [Passkeys](roadmap.md#passkeys).
Never put device capabilities on the shared executable.

| Journey | Evidence for including WebAuthn |
|---|---|
| Tansu | `web/ts/app/passkeys.ts` at `2474e363` implements the credential calls. Use a configured relying party. Anonymous loopback operation misses them. |
| Laputa mirror | `mirror/static/js/auth.ts` and `mirror/src/webauthn_handlers.rs` at `fe96e7f7` provide client and server flows. |
| ChatGPT, GitHub, YouTube | [OpenAI](https://help.openai.com/en/articles/20001039-passkeys-to-secure-your-openai-account), [GitHub](https://docs.github.com/en/authentication/authenticating-with-a-passkey/signing-in-with-a-passkey) and [Google Accounts](https://support.google.com/accounts/answer/13548313?hl=en) document passkey sign-in. Account settings determine which flow appears. |
| X | [X documents WebAuthn](https://help.x.com/en/managing-your-account/how-to-use-passkey). Confirm desktop availability on the owner's account. |
| Hacker News, Instagram, Letterboxd | Keep all three login journeys. No desktop passkey requirement was established. [Letterboxd documents TOTP](https://letterboxd.zendesk.com/hc/en-us/articles/15179119712015-Does-Letterboxd-have-two-factor-authentication-for-increased-account-security). |

These are sources for test selection. Only O1 can verify the owner's
actual sign-in paths and hardware. Use local fixtures, signed-out pages
and recordings before then.

## CDP clients

The [trace counts](native-cdp.tsv) cover 10,309 sends of 63 distinct
methods and 5,859 Playwright events of 38 kinds. A dash means the receive side was not recorded.
The count of a method is the number of sends, including operations that
failed. It varies with retries, concurrency and polling. Do not use the
count as a pass threshold. Preserve the [source inventory](roadmap.md#what-is-kept-and-who-needs-it)
even for operations missing from these particular runs, including
`Browser.close`, `Extensions.loadUnpacked`, `Extensions.getExtensions`,
`Storage.getCookies` and `Memory.forciblyPurgeJavaScriptMemory`.

The captures add these requirements to the source inventory.

| Client operation | Additional protocol surface |
|---|---|
| Maintain independent contexts and windows | Browser window lookup and bounds, browser target attachment, target lookup, context creation and disposal, detach and message forwarding |
| Drive a page or extension worker | Isolated worlds, evaluating a function with object handles, releasing handles, file chooser interception, font overrides, focus, media and user agent emulation |
| Find and interact with elements | DOM description, resolution, content quads, scrolling, key events and text insertion |
| Intercept and observe traffic | Fulfilling intercepted requests, setting cookies, request and response extra information, WebSocket and cache events |
| Observe lifecycle and diagnose loss | Log entries, inspector attachment, worker startup, target failure, reload, frame, execution context and exception events |

Two requests need special handling. `Page.printToPDF` failed on Hydrogen
and stays excluded. Shadowdriver must omit it for this backend.
`Security.setIgnoreCertificateErrors` came from the right-click test
fixture. Keep certificate verification on. Give the fixture a trusted
local certificate or use loopback HTTP. Never acknowledge a bypass that
was not performed. Inspector notifications do not require a DevTools
frontend. Target crash and reload events in the passing Onefile trace
are observations, not events the product should induce.

### Reproducing the traces

These steps reproduce the historical S1 inventory. Step 5 uses Python
only from that historical checkout. For the active appliance clients,
see the [manifest 3.1 replay](../oracle/launch/contract/shadowdriver/README.md).
The native crawler uses a separate [Rust export](development.md#shadowdriver-crawler).

Use `scripts/artifact` to verify the x86-64 Hydrogen r2 archive
`chromium-156.0.8078.79-r2-linux-x86_64-musl.tar.xz`. Run on Threadripper
under `agent-admit` and `cpu-slot`. Use fresh profiles and local fixtures.
Keep raw traces in disposable storage. They can include source, cookies,
tokens and document contents. Retain only method names and counts.

1. Export extensions `7e3cbdcbea5af3258c341e2e4e9d81dc7665b992` into
   scratch. Run `pnpm install --frozen-lockfile` and
   `pnpm run build:extensions` with `NODE_ENV` set to production and
   then development. In a private `PLAYWRIGHT_BROWSERS_PATH`, point both
   Playwright 1.64.1 Chromium launch paths (revision 1248) at the package's
   `chromium` launcher. Use `ulimit -s 32768`. The deep Onefile case failed
   with an 8192 KiB stack. Set `DEBUG=pw:protocol`. Run `pnpm run` for
   `test:browser`, `test:browser:chatgpt` and `test:browser:right-click`.
   Extract the JSON objects following `SEND ►` and `◀ RECV` separately
   and keep only `.method` with `jaq -r 'select(has("method")) | .method'`.
2. Export Shadowdriver `401a3c99ed3f828f687366df5b3cbdb05b6f4ae2` into
   scratch. In `src/cdp/connection.rs`, immediately before
   `inner.metrics.message_sent(bytes)` in the successful command write
   branch, emit `eprintln!("S1_SEND {method}");`. Capture only that prefix
   and the method. Set `SHADOWDRIVER_CHROMIUM_BINARY` to the absolute
   path of `chrome` and export the library and font environment from
   `chromium`. Using the wrapper as the executable changes the process
   identity seen by persistence checks.
3. Use `cargo test --locked --no-fail-fast` with one `--test` per target
   and `-- --ignored --nocapture --test-threads=1`. The tabs column
   combines `chromium_tabs`, `chromium_persistence` and `shd56_detach`.
   The crawler column combines `crawler_tabs` and `capture_contract`.
4. For `chromium_acceptance`, set `CHROMIUM_TEST_HEADLESS_ONLY=1`,
   `CHROMIUM_TEST_EXECUTABLE`, a fresh `CHROMIUM_TEST_PROFILE` and
   `CHROMIUM_TEST_EXTENSION` pointing to the unpacked uBlock Origin
   1.72.0 archive verified against `src/ublock.rs`. Keep the original
   result. In a separate trace-only copy omit the PDF request and
   assertion and record the Metal probe's error without requiring macOS
   acceleration. This permits observation after the first failure.
5. Run `make py-deps grab-deps` at the Shadowdriver root, then
   `uv run --locked maturin develop` under `py/`. Use `pytest -q -s` with
   `SHADOWDRIVER_POOL_BROWSER=1` on `test_control_attach.py`,
   `test_smoke.py`, `test_pool_render.py` and `test_async_boundary.py`
   in `py/tests/`. For Grab, copy the verified unpacked tree to
   `$SHADOWDRIVER_CACHE_DIR/extensions/ublock-origin/1.72.0/chromium`.
   In the scratch copy of `grab/tests/conftest.py`, relay only
   `S1_SEND ` lines of captured CLI stderr before returning the result.
   In `grab/` run `pytest -q -s -m "browser and not network and not stress"
   tests/test_browser_contracts.py`. This tap covers calls through the
   CLI fixture. Independently launched processes may have separate logs.

### Reference results

| Trace | Hydrogen result |
|---|---|
| Onefile, ChatGPT organizer, right-click | 19/19, 14/14 and 1/1. ChatGPT ran against its local fixture. |
| Tabs and persistence | 5/7. Two persistence failures concerned identity mismatch and macOS native compatibility. |
| Crawler and capture | 14/16. Pool relaunch returned `PoolClosed` and the finalization fixture lacked its reveal marker. |
| Staged acceptance | 1/2. Printing failed. The separate Linux trace continued through restart, extensions and interception. |
| SDK and render pool | 62/63. The body backlog test expected omissions but saw none, also in isolation. |
| Grab browser contracts | 13/13 with the verified extension directory and a 4 GiB memory limit. A 2 GiB limit killed the run. |

These outcomes describe the reference clients. At P1 and P2, diagnose
failures against the retained contract. Do not turn a reference failure
into a passing expectation for the native browser.
