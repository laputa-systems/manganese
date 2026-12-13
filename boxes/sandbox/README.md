# Linux x86-64 sandbox decisions

The four roles use Chromium 156.0.8078.79 policy expressions. The renderer and
utility use their default constructors. The GPU blocks mremap and has a
read-only drirc broker. The network hook enables the syscall filter and file
allowlist with a profile parent. The wire distinguishes broker dispatch from
other traps and preserves errno values and thread termination.

The oracle runs Chromium's policy compiler and verifier. A separate build of
the source harness records the policy DSL's terminal actions and masked
argument comparisons before code generation. Two exports have to agree except
for comparisons with the owning PID. The generator interns common expressions
and writes Rust tables. The crate evaluates the tables and emits classic
seccomp filters independently. Its conformance filters classify traps and need
matching handlers before installation. The live network worker imports its
existing, narrower filter and payloads from the same crate.

The file broker comparison calls Chromium's permission list directly. It
covers access, open and stat for canonical names, with a read-only hosts file
and recursive read/write/create profile grant. It does not execute filesystem
operations, resolve symlinks or model every browser grant. The headless-fetch
assembly separately exercises live filesystem confinement.

On the campaign host, with the pinned source volume and frozen archive
available, use a shared build slot for the following commands.

```sh
export TMPDIR="$PWD/.work/tmp"
mkdir -p "$TMPDIR"
flock /tmp/stuff-build-slot-2.lock make sandbox-rules sandbox-harness
python3 -B oracle/harness/sandbox/check.py
make sandbox-record
git diff --exit-code -- crates/sandbox/src/rules.rs goldens.lock
CARGO_TARGET_DIR="$TMPDIR/target" RUSTC_WRAPPER=kache cargo test --locked --offline --target x86_64-unknown-linux-musl -p sandbox
flock /tmp/stuff-build-slot-2.lock make accept BOX=sandbox
flock /tmp/stuff-build-slot-2.lock make assembly A=headless-fetch
```

The improvement check compares eight argument patterns across the number
range in each role and requires a flipped renderer decision to fail comparison.
The frozen Hydrogen anchor runs the network service out of process for
observation. Normal headless appliance switches place it in the browser.
The probe checks renderer PID nesting, both roles' privilege and filter
status, permission errors after activation in their traced threads and
clean shutdown. A permission error by itself does not identify its source.
The kernel tests in the assembly exercise the network worker's explicit
denial controls.
