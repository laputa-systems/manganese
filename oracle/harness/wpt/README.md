# Static WPT replay

The first reference covers standalone HTML documents that use
`testharness.js`. Only the test runner's reporting hook is replaced.
The server supplies the pinned scripts, styles and documents over loopback.
Tests that need substitutions, generated variants, additional origins,
TLS, server-side handlers or reference screenshots need a different runner.
They remain in scope wherever the product keeps the feature.

## Replay

Use Threadripper. Put Vanadium beside this repository and run its
`make sources` inside both admission limits. From Manganese, populate
the local store before isolating the browser. The existing launch
harness verifies the archive and sidecars and caches its extraction.

```sh
export TMPDIR="$PWD/.work/tmp"
mkdir -p "$TMPDIR"
agent-admit --memory-max 1G --wait 10m -- cpu-slot run --cpus 2 -- sh -ec '
    name=chromium-156.0.8078.79-r2-linux-x86_64-musl.tar.xz
    for file in "$name" "$name.sha256" "$name.acceptance.json"; do
        scripts/artifact fetch "$file"
    done
'
```

Run the controls and capture. The browser uses the existing headless
launch harness with its sandbox disabled. The network namespace has only
loopback. Run only the reviewed documents at the pinned revision.

```sh
agent-admit --memory-max 3G --wait 10m -- cpu-slot run --cpus 2 -- \
    unshare -Urn sh -ec '
        ip link set lo up
        python3 -B oracle/harness/wpt/test_capture.py
        report=$(mktemp "$TMPDIR/wpt.XXXXXX")
        trap "rm -f -- \"\$report\"" EXIT
        python3 -B oracle/harness/wpt/capture.py --engine ../vanadium >"$report"
        mv "$report" "$TMPDIR/wpt.json"
    '
```

The digest on the first line of [static.txt](static.txt) covers the WPT
revision, executable digest, document paths, subtest names and numeric
testharness statuses. A passing subtest has status zero. Each run opens
a fresh tab per document and the entire list is run twice with separate
profiles. The captures must agree before the digest is checked.
Missing resources, incomplete harness results, empty documents and
duplicate case names invalidate a capture. Failures stay in the report.
To explore new documents, append their paths relative to the WPT root to
the capture command. This produces a candidate report with no digest
comparison. Review both passes and failures before extending the list.

## Comparison

The initial slice used [WPT ce7ec4ba](https://github.com/web-platform-tests/wpt/tree/ce7ec4ba11aa2ceac6c330dbde92af3caa1494bc).
The [aligned Ladybird and Chrome runs](https://wpt.fyi/api/runs?run_id=5135407914942464&run_id=6206795929092096) from
2026-12-26 used `b4f5c7411b8847accedc6d6601f376444633c2cf`.
The DOM nodes, HTML parsing, DOM common and constants scripts and
`resources/testharness.js` match between these revisions.

| Area | Documents | Hydrogen 156 | Ladybird 1f8ec02e2e8 | Chrome 159.0.8154.112 |
|---|---:|---:|---:|---:|
| DOM nodes | 26 | 3452/3452 | 3452/3452 | 3452/3452 |
| HTML parsing | 5 | 48/48 | 48/48 | 48/48 |

For each run, fetch its `results_url` with `curl --compressed`. For each
document look up the path with a leading slash and compare both numbers
in `c` (passes and total) to the replay. The comparison uses counts per
document. Every subtest passed in Hydrogen in this slice, so there are
no Ladybird-only passes to adjudicate. Compare the named subtests in the
raw results when any count differs or Hydrogen has failures.
