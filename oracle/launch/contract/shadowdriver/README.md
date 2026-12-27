# Shadowdriver in appliance clause 7.5

The active clients are [the Rust SDK and Grab](https://github.com/joshuarli/shadowdriver/tree/31e59198392509062b42a9a7efaf37a7398b8cd9).
The XSH programs drive the form, page, profile and crawler workflows.
The browser runs in the appliance's network namespace. Only the two
local contract endpoints are accepted. The SDK receives its endpoint
on stdin and Grab reads the job's `BCTL_CDP_URL`.

[The transport](transport.rs) uses Shadowdriver's external browser
session, tab, input, event and cookie APIs. A full queue of 64 events
invalidates the session on overflow. The callbacks never wait for XSH
to drain it. Each image build tests that rule and the allowed SDK
operations before installing the client. The transport follows [bctl's form
transport](https://github.com/joshuarli/bctl/blob/8216b0d77/crates/proof/examples/form.rs).
One process stays alive across the initial workload and ten complete
attach/detach cycles. The socket observations include the direct
endpoint and the optional trace proxy. A fresh SDK attachment seeds a
persistent HttpOnly cookie. A second one reads it after the browser
has exited and restarted.

The [launcher](../client_sdk.py) supplies fixtures, starts and stops
the real browser, and grades the observations in the same report
format as the other clients. The trace proxy, fixture server and
contract runner remain Python programs. None imports Shadowdriver.
The crawler still starts a separate Grab for each of ten captures.

## Inputs

Use Threadripper, a local Git checkout at `$HOME/repos/shadowdriver`,
the checkout's pinned Rust toolchain, Kache, the existing Cargo
registries, jaq and the appliance's container tools. The
[exporter](../../../harness/native-shadowdriver/linux/rust-source.sh)
only stages the Rust workspace inputs, generated browser scripts and
the selected client's sources. It removes `py` from workspace
membership before invoking Cargo. The lockfile digest after Cargo
drops the eight Python-only packages is checked separately at each
pin. No retained package changes version. The image builder copies
only the static SDK adapter, Grab and the verified XSH runtime into
the build context.

Use the Linux x86-64 musl [XSH release](https://github.com/laputa-systems/xsh/releases/tag/release-7ba9a9736234a99d5fa9aa6fc1cff44a65c119bd)
and `xsht` from the same revision. [image.sh](image.sh) checks the
runtime SHA-256. Set `MANGANESE_XSH` to the executable or use the
matching binary in the fleet cache. Run these commands from the
repository root.

```sh
export TMPDIR="$PWD/.work/tmp"
mkdir -p "$TMPDIR"
export MANGANESE_XSH="${MANGANESE_XSH:-${SYNC_XSH_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/usr-xsh}/b8b146963e9356b51dd0ef9a4614692f1d0005a3624b58816e9d2f2404d55520}"
p=oracle/launch/contract/shadowdriver
for client in workload profile capture parity; do
    xsht check "$p/$client.xsh" && xsht lint "$p/$client.xsh" || exit 1
done
agent-admit --memory-max 4G --wait 30m -- cpu-slot run --cpus 4 -- \
    make contract CLAUSES=7.5
```

The archive defaults to `hydrogen-r2-amd64`. For an offline Cargo
build, populate the registry caches once, then export
`CARGO_NET_OFFLINE=true`. A new checkout has an empty
`.work/tmp/shadowdriver-appliance` target directory. The image build log
under `clients/images` includes the lock check and binary digests.
On interruption the image builder stops its active process group,
discards the temporary export and exits with the original signal.
Rerun from the beginning. Cargo can reuse its verified objects.
The [frozen manifest](../../../../docs/FROZEN.sha256) protects the
workloads, transport and image recipe. The historical workload tree
retains its own original manifest.

## Historical comparison

Appliance manifest 3 remains reproducible at Manganese
`6b48c3d6b2d595a3011c269921c014e3d1a8d21b`. Only that replay
requires the historical Shadowdriver sources at
`ee03cdbd33ef3d096ef41d855c8a670444baa4a5`, including the Python SDK,
native extension and Python Grab. The old Dockerfile and workload
files remain byte-for-byte under `oracle/workloads`. The current
builder does not read them. Deleting Python at Shadowdriver's tip
does not remove these Git objects. In that revision, `workload.py`
and `profile.py` imported the SDK directly and the Dockerfile installed
`./py` and `./grab`. The crawler consumed the SDK through Python Grab.
Keep historical Git objects available for replay. The separate S1
inventory at Shadowdriver `401a3c99ed3f828f687366df5b3cbdb05b6f4ae2`
also records historical Python tests. The native crawler exports only
the Rust workspace from that revision.

```sh
prior="$PWD/.work/wt/appliance-v3"
git worktree add --detach "$prior" 6b48c3d6b2d595a3011c269921c014e3d1a8d21b
mkdir -p "$prior/.work/tmp"
agent-admit --memory-max 6G --wait 30m -- cpu-slot run --cpus 4 -- \
    env TMPDIR="$prior/.work/tmp" make -C "$prior" contract CLAUSES=7.5
```

Set `BASELINE` and `CANDIDATE` to the two run directories containing
`report.json`. Compare them with the pinned runtime. The comparison
selects only Shadowdriver data with jaq because other clients can
report unsigned `launchHash` values outside XSH's integer range.

```sh
agent-admit --memory-max 768M --wait 30m -- cpu-slot run --cpus 1 -- \
    "$MANGANESE_XSH" "$p/parity.xsh" -- "$BASELINE" "$CANDIDATE"
```

[parity.xsh](parity.xsh) requires every SDK status to be successful.
It checks the actual archive, upload, download, screenshot, persistent
cookie observations, dialog and zero-socket session evidence. It
compares the extracted fixture HTML from each capture, independently
of the two clients' log and database formats. Target identifiers,
cookie expiration times, download GUIDs and PNG byte streams can
vary. The checks use stable observations including the screenshot
dimensions, signature and actual file length against its own receipt.
For additional pixel comparisons, keep both original PNGs. Repeated
runs on Hydrogen can vary at the edges of the form controls.

Run the CDP probe from each checkout with the same archive and
a distinct **scratch** output directory. It uses two runs by default.
The headed extension fixture also needs Tinyland and XKB data under
`/usr/share/X11/xkb` on the host. Do not run the mode that writes the
frozen inventory.

```sh
archive="$BASELINE/archive/chromium-156.0.8078.79-r2-linux-x86_64-musl.tar.xz"
agent-admit --memory-max 4G --wait 30m -- cpu-slot run --cpus 4 -- \
    env CARGO_BUILD_JOBS=4 python3 -B oracle/probes/cdp/run.py \
    --archive "$archive" --output "$TMPDIR/inventory"
```

When host XKB data is missing, extract the signed Alpine
`xkeyboard-config` 2.49-r0 package into scratch and set `launch.XKB`
in the probe process to the resulting `usr/share/X11/xkb` directory
before calling `launch.ensure_compositor()` and running the probe.
The archive used for this comparison had SHA-256
`e49ff30004aa3ba675fbc1629b79d22273b6d919d90cfb4bf80e4291e1c669ee`.

Keep profiles, traces and raw captures in scratch. A successful
appliance comparison does not qualify the native Manganese browser
against the full SDK or the headed extension suite.
