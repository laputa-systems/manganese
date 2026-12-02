# Cache recovery after abrupt browser death

Run with a fresh scratch directory and the extracted pinned Hydrogen browser:

```sh
mkdir -p .work/tmp/cache-crash
python3 -B oracle/harness/http-cache-crash/witness.py .work/tmp/cache-crash --frozen-browser /path/to/browser/chrome
```

The origin sends a 65,536-byte prefix of a cacheable 262,144-byte response with a strong ETag and holds the connection open. CDP streaming confirms the exact prefix before the harness kills the browser's newly created process group. The restart uses the same profile and cache. It checks the full response body, the disk-cache flag and every origin request; it also writes a snapshot of the target stream and a JSON record in the scratch directory. Pass `--complete` with a different fresh scratch directory to kill after CDP reports the full transfer complete.

On the pinned x86-64 r2 browser, two interrupted runs left a Simple Cache v5 stream with the prefix and no stream footer. Each restart sent an unconditional GET, returned the exact full entity and reported `fromDiskCache=false`. One completed run left a finalized stream; the restart sent no new request and reported `fromDiskCache=true`. These observations cover these two kill points, not every possible crash timing or persistence outcome. The interrupted case supports a safe miss for this unfinalized entry; it does not establish that all partial entries may be discarded.
