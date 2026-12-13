# Cache recovery after abrupt browser death

Run with a fresh scratch directory and the extracted pinned Hydrogen browser:

```sh
mkdir -p .work/tmp/cache-crash
python3 -B oracle/harness/http-cache-crash/witness.py .work/tmp/cache-crash --frozen-browser /path/to/browser/chrome
```

The origin sends a 65,536-byte prefix of a cacheable 262,144-byte response with a strong ETag and holds the connection open. CDP streaming confirms the exact prefix before the harness kills the browser's newly created process group. The restart uses the same profile and cache. It checks the full response body, the disk-cache flag and every origin request; it also writes a snapshot of the target stream and a JSON record in the scratch directory. Pass `--complete` with a different fresh scratch directory to kill after CDP reports the full transfer complete.

On the pinned x86-64 r2 browser, two interrupted runs left a Simple Cache v5 stream with the prefix and no stream footer. Each restart sent an unconditional GET, returned the exact full entity and reported `fromDiskCache=false`. One completed run left a finalized stream; the restart sent no new request and reported `fromDiskCache=true`. These observations cover these two kill points, not every possible crash timing or persistence outcome. The interrupted case supports a safe miss for this unfinalized entry; it does not establish that all partial entries may be discarded.

The Rust integration test runs both cases with the in-process and execed network
transports. It confirms the same flushed prefix through CDP streaming as Hydrogen
before the interrupted kill. The candidate leaves no stream in this case and
restarts with an unconditional GET.
After a completed response, both candidate transports reopen the finalized stream
without reaching the origin.
With `MANGANESE_FROZEN_BROWSER` set, the test instead runs both handoffs: one
browser is killed and the other reopens the profile, in each order.

```sh
cargo test --locked --target x86_64-unknown-linux-musl -p asm-headless-fetch \
  --test browser_session disk_cache_recovers_after_browser_death_in_both_transports
```

To exercise the interval between writing the staging file and renaming it into
place, run the completed-response case with a delayed rename on Linux. The
browser and its worker run under the same trace. Each restart must report a
disk hit, the original 262,144 bytes and a single origin GET across both runs.

```sh
scratch=$(mktemp -d "$PWD/.work/tmp/cache-rename.XXXXXXXX")
export WITNESS="$PWD/.work/tmp/target/x86_64-unknown-linux-musl/debug/network-role-witness"
cat > "$scratch/slow-cache" <<'SH'
#!/bin/sh
exec strace -qq -f -o "$TRACE" -e trace=rename,renameat,renameat2 \
  -e inject=rename,renameat,renameat2:delay_enter=2s "$WITNESS" "$@"
SH
chmod +x "$scratch/slow-cache"
mkdir "$scratch/local" "$scratch/process"
TRACE="$scratch/local.trace" python3 -B oracle/harness/http-cache-crash/witness.py \
  "$scratch/local" --candidate "$scratch/slow-cache" --complete
TRACE="$scratch/process.trace" python3 -B oracle/harness/http-cache-crash/witness.py \
  "$scratch/process" --candidate "$scratch/slow-cache" --complete --separate-process
```
