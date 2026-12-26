# Static WPT replay

This runner covers standalone HTML documents that use
`testharness.js` and static CSS reference pairs. The reporting hook disables in-page results so that
the runner's own DOM mutations do not affect observers. The server
supplies the pinned scripts, styles and documents over loopback.
It serves the WPT MIME types and the static Content-Type, Cache-Control
and Content-Security-Policy headers supplied by each directory and
file, plus the wildcard access and timing headers on WPT fonts.
It serves complete MP3, MP4 and WebM files for tests of element
attributes. Tests of byte-range requests need a different server.
On Linux, open each path component relative to its parent without
following links. Reopen regular files through `/proc/self/fd` so the
read uses the same file that passed the type check.
Forcing a charset on HTML breaks encoding sniffing.
Tests that need substitutions, generated variants, additional origins,
TLS, server-side handlers or scripts that control a reference capture need a different runner.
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
launch harness with its sandbox disabled. Use the packaged `chromium`
launcher for the archive's fonts. The runner checks the hashes of both
launcher and binary. The network namespace has only loopback. Run only
the reviewed documents at the pinned revision.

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

The first digest in [static.txt](static.txt) covers the WPT
revision, executable digest, document paths, subtest names and numeric
testharness statuses. The second is the SHA-256 of [standard.tsv](standard.tsv).
Any change to the standards decisions requires reviewing the cases and
updating that digest. A passing subtest has status zero. Each run opens
a fresh tab per document and the entire list is run twice with separate
profiles. The captures must agree before the digest is checked.
Missing resources, incomplete harness results, empty documents and
duplicate case names invalidate a capture. Failures stay in the report.
To explore new documents, append their paths relative to the WPT root to
the capture command. This produces a candidate report with no digest
comparison. Review both passes and failures before extending the list.

## Target

Run the same capture with `--target` and change the destination to
`$TMPDIR/wpt.tsv`. This still verifies the complete replay digest. Only
the recorded document list can produce a target. The file starts with
four tab-separated fields, `wpt-v1`, the WPT commit, the Hydrogen binary
digest and the JSON report digest. Each remaining row gives a document
path, the basis for grading and the case name in lowercase hex, four
digits per UTF-16 code unit. This preserves line breaks and unpaired
surrogates.

Require the 10,812 `hydrogen` passes and 35 `standard` cases. Keep the
other 279 names as `observe` so that missing results are visible. The
10,847 required cases are the first target. Two other documents in
`dom/nodes/moveBefore/` crashed a Hydrogen renderer even when run
alone, `dialog-moveBefore-shadow-root.html` and
`moveBefore-display-contents-detach.html`. Neither has a complete
report. Reproduce by passing the path as the sole document argument.

## Reference pairs

Use the same isolation and launch steps. Add `--references` to the
capture command for the reference report or `--references --target`
for the export. Write the latter to `$TMPDIR/wpt-ref.tsv`. During
exploration, supply test HTML paths or directories below `css/`.
Only the selection in [references.txt](references.txt) can be exported.
The first digest pins the JSON report, including the WPT commit,
browser digest, sorted test and reference paths, relations and verdicts.
The second pins [standard-refs.tsv](standard-refs.tsv) in full.

The runner selects one local match or mismatch link per test. It
rejects ambiguous links, scripts, variant or fuzzy metadata and pages
that need a readiness script. Tests and references load in separate
tabs. Each tab uses an 800 by 600 viewport at scale one. After load,
font readiness and two animation frames, a running animation or failed
font invalidates the capture. The browser decodes the PNG into RGBA
before hashing the pixels. The same document must give the same pixels
in both profiles. A match needs equal pixels, a mismatch different
pixels. The exported target contains no Hydrogen image. Vanadium will
render both pages itself.

Three test paths prefixed with `!` are pending because the pinned tree
lacks files they request. The backgrounds case requests
`css/css-backgrounds/resources/blue.png`. The two flexbox documents
request `resources/flexbox.css` relative to the test and reference
directories respectively. Passing the test path alone reproduces the
missing-resource failure. Each exclusion must remove a selected pair.

The four fields on the first line of the export are `wpt-ref-v1`, the
WPT commit, the browser digest and the report digest. The remaining
rows give the test path, grading basis, relation and reference path.
Require the 1,441 Hydrogen passes and 95 additional standard cases.
Keep 44 observations.

## Comparison

The replay uses [WPT ce7ec4ba](https://github.com/web-platform-tests/wpt/tree/ce7ec4ba11aa2ceac6c330dbde92af3caa1494bc).
The [aligned Ladybird and Chrome runs](https://wpt.fyi/api/runs?run_id=5135407914942464&run_id=6206795929092096) from
2026-12-26 used `b4f5c7411b8847accedc6d6601f376444633c2cf`.
The DOM nodes, HTML parsing, DOM common and constants scripts and
`resources/testharness.js` match between these revisions.

| Area | Documents | Hydrogen 156 | Ladybird 1f8ec02e2e8 | Chrome 159.0.8154.112 |
|---|---:|---:|---:|---:|
| DOM nodes | 254 | 8426/8737 | 7807/8737 | 8402/8737 |
| HTML parsing | 35 | 2386/2389 | 2383/2389 | 2386/2389 |

For each run fetch its `raw_results_url` with `curl --compressed`. Join
`results[].test` without the leading slash and `subtests[].name` to
the replay's document and case names. Require one result per name and
an OK harness status. All names matched. Of the Hydrogen failures,
Ladybird passed 36 and Chrome passed eight.

[The decisions](standard.tsv) list each of the 36 by name. Apply the
following rules when reproducing them.

| Cases | Reason |
|---|---|
| Eight document names | [DOM name validation](https://dom.spec.whatwg.org/#validate-and-extract) splits on the first colon. A later colon can belong to the local name. A prefix needs a namespace. |
| Fourteen processing instruction targets | [DOM initialization](https://dom.spec.whatwg.org/#concept-pi-initialize) uses the [XML Name production](https://www.w3.org/TR/xml/#NT-Name), including its precise Unicode ranges. |
| Three attribute replacements | [Setting an attribute](https://dom.spec.whatwg.org/#concept-element-attributes-set) replaces the existing namespace and local-name match in place. |
| Three document replacements | [replaceChildren](https://dom.spec.whatwg.org/#dom-parentnode-replacechildren) accounts for outgoing children when checking insertion. |
| Three scripts followed by a stylesheet link | [Tree insertion](https://dom.spec.whatwg.org/#concept-node-insert) connects the group before running scripts. The [linked resource](https://html.spec.whatwg.org/multipage/semantics.html#fetching-and-processing-a-resource-from-a-link-element) still needs its response before it has a sheet. |
| One fieldset after reassignment to a slot | [getComputedStyle](https://drafts.csswg.org/cssom/#dom-window-getcomputedstyle) must reflect a later color change on the connected content. |
| One mixed tree | [HTML selector matching](https://html.spec.whatwg.org/multipage/semantics-other.html#case-sensitivity-of-selectors) folds names on HTML elements and preserves case on foreign elements. |
| One reparented custom element | [Parser insertion](https://html.spec.whatwg.org/multipage/parsing.html#appropriate-place-for-inserting-a-node) skips the element if a callback already gave it a parent. |
| One misnested form | [The in-body mode](https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-inbody) pops through the form when parsing template contents. |
| Defer the DOMContentLoaded timer assertion | [The end of parsing](https://html.spec.whatwg.org/multipage/parsing.html#the-end) queues the event after deferred scripts. [Task queues](https://html.spec.whatwg.org/multipage/webappapis.html#event-loop-processing-model) leave a choice between task sources. The test also prescribes ordering against timers. |

## CSS comparison

The same [aligned runs](https://wpt.fyi/api/runs?run_id=5135407914942464&run_id=6206795929092096)
cover all 1,580 selected paths. Compare each entry in the exported list
with the summary at the identical absolute path. Status `P` is a pass.
Every selected path has a pass or fail in both summaries. The eight
test directories and their shared assets match between revisions.
The counts below are whole tests. The earlier tables count subtests.

| Area | Pairs | Hydrogen | Ladybird | Chrome | Additional required |
|---|---:|---:|---:|---:|---:|
| Backgrounds | 373 | 276 | 333 | 283 | 85 |
| Box model | 16 | 16 | 0 | 16 | 0 |
| Cascade | 15 | 14 | 14 | 15 | 1 |
| Color | 241 | 228 | 224 | 228 | 1 |
| Display | 52 | 46 | 45 | 49 | 4 |
| Flexbox | 603 | 588 | 560 | 594 | 2 |
| Positioned layout | 98 | 95 | 43 | 98 | 2 |
| Sizing | 182 | 178 | 171 | 178 | 0 |
| Total | 1,580 | 1,441 | 1,390 | 1,461 | 95 |

[Decisions by test](standard-refs.tsv) lists all 97 Ladybird passes
that Hydrogen missed. Recheck the following rules when the pin changes.

- For 80 SVG backgrounds, calculate the [intrinsic aspect ratio](https://www.w3.org/TR/SVG2/coords.html#IntrinsicSizing)
  from the `viewBox` when the image lacks two absolute dimensions.
  Use it to [size the image](https://drafts.csswg.org/css-backgrounds-3/#background-size)
  for `auto`, `contain` and `cover`. The two deferred `contain--width`
  cases use a 1 to 2,147,483,647 ratio. Their references assume that
  painting a subpixel width produces an entirely blank region. The
  ratio alone does not establish that rounding rule.
- Two rounded rectangles test [the positioning area](https://drafts.csswg.org/css-backgrounds-3/#background-origin).
  Border and content origins have distinct offsets even when a corner
  is clipped. Both `0.2px` tiles have [nonzero dimensions](https://drafts.csswg.org/css-backgrounds-3/#background-image)
  and [repeat](https://drafts.csswg.org/css-backgrounds-3/#background-repeat)
  across the box. For the negative percentage case, the
  [positioning basis](https://drafts.csswg.org/css-backgrounds-3/#background-position)
  is −50px. The [minimum and maximum](https://drafts.csswg.org/css-values-4/#comp-func)
  offsets are −50px and 0.
- The [all shorthand](https://drafts.csswg.org/css-cascade-5/#all-shorthand)
  preserves `direction` and `unicode-bidi`. [currentColor](https://www.w3.org/TR/css-color-4/#currentcolor-color)
  gives each of four border styles the element's green.
- [Box generation](https://drafts.csswg.org/css-display-3/#box-generation)
  suppresses a `display: none` subtree. A `display: contents` element
  contributes children and preserves inheritance in the two flex and
  one inline comparison.
- [Flex line wrapping](https://drafts.csswg.org/css-flexbox-1/#flex-wrap-property)
  still applies when the main axis reverses. A select retains its
  [automatic minimum size](https://drafts.csswg.org/css-flexbox-1/#min-size-auto)
  in a zero-height column.
- Only a top-layer element generates its [backdrop](https://drafts.csswg.org/css-position-4/#backdrop).
  The [absolute containing block](https://drafts.csswg.org/css-position-3/#absolute-cb)
  for the split inline spans the start and end edges in the inline's
  writing direction.
