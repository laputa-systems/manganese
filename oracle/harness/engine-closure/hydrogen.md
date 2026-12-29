# Hydrogen transfer decisions

The [table](hydrogen.tsv) covers the Linux Chromium inputs for bctl
and Laputa. It identifies work to qualify. A transfer decision gives
no credit toward a passing test. The native build runs no GN.

| Set | Recipe | GN entries | Active patch names |
|---|---|---:|---:|
| H | Frozen Hydrogen r2 headless debug and release, union | 55 | 211 |
| D | Frozen Hydrogen r2 Wayland release | 89 | 217 |
| W | Laputa workstation r3, including the Wayland base | 93 | 219 |

A row can belong to several sets. Of 397 distinct entries, 96 are GN
argument names, conditional DevTools arguments or imports. The other
301 cover the ungoogled series, portablelinux, Alpine, Copium and local
patches, including the desktop adblock crate. A dash marks 39 inactive
records. Count the two shared files under `helium/` that Linux Chromium
actually applies. Separate Helium and macOS products are out of scope.
Use the [r2 source](../../build/SNAPSHOT) and
[r3 source](https://github.com/laputa-systems/chromium-build/tree/2699c8f3834930284a2cda50ed108c44586f1db2)
for exact values, application order and target substitutions.

## Native evidence

**Retained** means an observable requirement survives. Qualify the
behavior below, even where a Chromium switch itself has no purpose.

| Topic | What to check |
|---|---|
| target | Per architecture, inspect one static PIE and run all roles without a loader, helper or resource tree. Exercise startup in the guest. |
| isolation | Verify process roles, resource limits, IPC, executable memory policy and teardown on the actual kernel. Chromium's syscall allowances do not transfer. |
| surface | Test headless and Tinyland input, frame delivery, fonts, script-visible geometry, navigation and popup or tab behavior. NE2 allows honest identity. |
| audio | Play the retained streams through ALSA on the desktop. Only W enables ALSA. |
| codecs | Decode the retained video and audio fixtures and review the decoder closure. The branding flag alone establishes neither. |
| filters | Exercise native request and cosmetic filtering with a pinned offline seed and per-profile choices. Audit inputs before distribution. |
| runtime | Exercise interpreter conformance, Wasm consumers, cancellation and the prohibition on executable renderer allocations. |
| route | Check names, IP literals, redirects, host policy, TLS, HTTP, identity and referrer handling. Block direct traffic and local resolution in appliance mode. |
| profile | Reopen only the selected backend's profile, including storage and history. Exercise clean first run, teardown and rollback. |
| files | Test MIME handling, user-selected paths, upload and download contents and cleanup in the guest. Do not inherit automatic download exceptions. |
| cdp | Verify required method results, events, identity, frames, capture and connection lifetime with real consumers. Keep protocol functionality separate from DevTools UI. |

**Excluded** means the native product omits the facility. Check
link inputs, startup, idle traffic and observable unsupported paths.
These are intended boundaries, including where a Hydrogen profile
still enables a feature.

| Topic | Boundary |
|---|---|
| platform | No Chromium services, Google keys or accounts, default extensions, auto-update, discovery, telemetry, Crashpad, MV2 or PAC. |
| integration | No X11, GTK, Qt, D-Bus, desktop portals, PulseAudio, Kerberos or system font stack in the browser. Qualify retained device I/O separately. |
| hardware | No Chromium GPU or 3D stack, hardware video, DRM, VR, screen capture, WebRTC or general web device APIs. Passkeys use browser-owned devices. |
| print | No printing, embedded PDF viewer or print-to-PDF. Test downloading a PDF. H enables printing and W adds the PDF viewer. |

**Unnecessary** covers Chromium compiler and dependency fixes
(`toolchain`), Chromium-specific preferences, flags and UI
(`chrome`), and unused or superseded patch records (`inactive`).
No Chromium build setting selects Vanadium's compiler or makes an
unreviewed native dependency acceptable.

## Reconcile the inventory

Use a local chromium-build repository containing the workstation
commit and the unmodified archive named by
`.source_inputs.ungoogled` in [inputs.lock](../../build/config/inputs.lock).
From Manganese on Threadripper run

```sh
export TMPDIR="$PWD/.work/tmp"
agent-admit --memory-max 256M --wait 2h -- cpu-slot run --cpus 1 -- \
  python3 -B oracle/harness/engine-closure/check_hydrogen.py \
    ../chromium-build "$INPUTS/$(jaq -r .source_inputs.ungoogled.filename oracle/build/config/inputs.lock)"
```

The check verifies the archive digest, resolves both drivers and their
profile inputs and requires one decision per source and name with the
correct targets. Only `apply`, `not-applicable` and `superseded` are
valid inventory states. Run the script without arguments for input help.
Interrupting it discards the temporary checkout. A reviewer must still judge the transfer itself when
either product changes. The frozen oracle stays at r2.
