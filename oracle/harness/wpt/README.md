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
The runner requires Linux. It opens each path component relative
to its parent without following links. It reopens regular files through
`/proc/self/fd` so the read uses the same file that passed the type check.
Forcing a charset on HTML breaks encoding sniffing.
A form POST to the [pinned echo service](https://github.com/web-platform-tests/wpt/blob/ce7ec4ba11aa2ceac6c330dbde92af3caa1494bc/FileAPI/file/resources/echo-content-escaped.py)
returns escaped bytes as UTF-8 plain text. Limit requests to 1 MiB.
A missing resource, failed read, unsupported method or failed upload
invalidates the replay, even when the test accepts the error page.
The runner supports a single [WPT body delay](https://github.com/web-platform-tests/wpt/blob/ce7ec4ba11aa2ceac6c330dbde92af3caa1494bc/tools/wptserve/wptserve/pipes.py#L194-L269)
of up to five seconds, for example `?pipe=trickle(d1.25)`. It sends
headers immediately and disables caching unless a file sets its own
cache policy. Other pipelines invalidate the run.
Tests that need substitutions, generated variants, additional origins,
TLS, other server-side handlers or scripts that control a reference
capture need a different runner.
They remain in scope wherever the product keeps the feature.

## What gates the native build

The browser uses the [native contract](../../../docs/roadmap.md#web-feature-contracts).
A short run protects reviewed whole documents and reference pairs.
A closing area must pass all its applicable cases. At release that
rule applies to every area. Vanadium verifies the same target digests,
controls and case names for all three runs. A subtest cannot disappear
from a selected document.
Use Threadripper with the installed [page targets](https://github.com/laputa-systems/vanadium/blob/8c4ab60b1a0358e1121b2ebd6ac44b4f1c16a004/docs/page-shell.md#grading-a-page).

```sh
cd ../vanadium
export TMPDIR="$PWD/.work/tmp"
agent-admit --memory-max 2G --wait 10m -- cpu-slot run --cpus 3 -- make contracts
agent-admit --memory-max 2G --wait 10m -- cpu-slot run --cpus 3 -- make web T="--failures 5547"
```

The second command still exits unsuccessfully for incomplete coverage.
Inspect the control lines before interpreting a score. To qualify the
browser's web surface, use a clean Vanadium checkout at the revision
locked by Manganese. From the Manganese root, run

```sh
export TMPDIR="$PWD/.work/tmp"
agent-admit --memory-max 2G --wait 10m -- cpu-slot run --cpus 3 -- make native-qualify-web
```

This runs the local browser contracts first. The engine checkout
defaults to `../vanadium`. Set `VANADIUM_ROOT` to a pinned worktree
when Vanadium has moved on. The command checks the engine revision
and working tree before and after Vanadium's `make qualify-web`.

Qualification rejects any open area unit or missing contract. It
reruns all Hydrogen and standard cases in the verified exports,
including those outside the development contracts. The full canary
also runs documents with only observations. Read its area summary
alongside the raw totals. Each path and protocol contributes one
pass rate to the mean. Report the number of areas with every applicable
case passing. A failed control gives zero credit in that protocol.
Review each operation and its clients when landing a unit. The browser
journeys remain separate checks.

## Local browser contracts

[local.json](local.json) contains small pages we own. Each entry keeps
the markup, an expression to read at load, the expected string and an
explicit decision about whether Manganese must match it. This catches
integration errors even when a page cannot run upstream testharness.
These cases have their own denominator and never enter the WPT score.

Run from the Manganese root on Threadripper. Both commands build the
debug static PIE and use the frozen Hydrogen archive. The second also
needs a clean [pinned Ladybird](ladybird.rev) checkout with a built
`Build/release/bin/test-web`.

```sh
export TMPDIR="$PWD/.work/tmp"
agent-admit --memory-max 3G --wait 10m -- cpu-slot run --cpus 3 -- make native-contracts
export LADYBIRD_ROOT="$TMPDIR/ladybird-1f8ec02"
agent-admit --memory-max 9G --wait 10m -- cpu-slot run --cpus 6 -- sh oracle/harness/wpt/linux/ladybird.sh
agent-admit --memory-max 3G --wait 10m -- cpu-slot run --cpus 3 -- make native-compare
```

The [build script](linux/ladybird.sh) can start with an empty
directory directly under a physical `.work/tmp`. Reuse that directory
to resume after interrupted repository setup or dependency downloads.
Downloads stay private until verification. A completed extraction
marker allows reuse. Configuration changes replace each file atomically.
Interrupting the builder or qualification script stops its current job
group before cleanup. If a checkout has a revision but appears dirty,
inspect it or use a fresh scratch directory. The builder preserves local
changes. Skip the build command when the executable is already available.
The script checks the source and vcpkg revisions
and refuses changes to either checkout. It needs network access on
first use, the Rust toolchain in our `rust-toolchain.toml`, Clang, CMake,
bubblewrap, Alpine package keys and CPython 3.13 installed through uv.
The package selection follows the host Alpine repositories. Keep
the binary digest with each comparison.

The script extracts signed development packages to scratch and mounts
them over a read-only host for the build. It uses Alpine Ninja for
upstream build rules. Two workarounds live under the ignored `Build`
directory. Drop the libedit port overlay when its build supplies the
ISO feature macros on musl. Drop the forced retry header and signedness
exception when LibCore's Zygote compiles directly against musl. Neither
changes the web engine sources.

Ladybird pins an older Rust compiler than ours. [Shared settings](linux/rust.sh)
select our toolchain and keep the Cargo output layout that Ladybird's
CargoReplay reads. Drop those two Cargo opt-outs and the embedded metadata
setting when the pinned Ladybird supports the new layout. The build reports
deprecated calls without failing on them. Other warnings remain errors.

The runner disables external networking, records executable digests
and uses two fresh runs per browser. Hydrogen and Manganese visit a
loopback server through CDP. Ladybird reads the same bytes in its
Text harness. Its test server, origins and timing differ. Compare DOM
observations here and use separate fixtures for network behavior.
The Ladybird runner writes each observation into a new, empty scratch
expected directory with `--rebaseline`. It cannot change the expected
strings in this repository. A missing result, an unstable observation
or a failed run invalidates the comparison.

Read the per-page JSON before the totals. A null means explicit
unsupported navigation. An exception from the expression has a named
result. The gate fails on any missing required match in Manganese.
An independent disagreement calls for review against the standard
and consumer behavior. Promote an observation by reviewing the
expected value and changing its `required` flag with the fix.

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
a fresh tab per document at 800 by 600 CSS pixels and scale one. Run
the entire list twice with separate profiles. The captures must agree
before the digest is checked.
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

Require the 172,098 `hydrogen` passes and 1,706 `standard` cases. Keep
the other 2,781 names as `observe` so that missing results are visible.
The target has 173,804 required cases. Two other documents in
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

The nine paths prefixed with `!` are pending. The backgrounds case
requests `css/css-backgrounds/resources/blue.png`. The two flexbox
documents request `resources/flexbox.css` relative to the test and
reference directories respectively. Four grid lanes documents request
`resources/pink-image.png` relative to their auto-repeat directories.
These files are missing at those paths. The subgrid case
`line-names-parent-auto-repeat-002.html` crashes the Hydrogen renderer.
Reproduce these failures by passing the test path alone to `--references`.
The other grid case, `grid-lanes-intrinsic-sizing-cols-005.html`, gave
two different pixel hashes across 96 loads in four fresh profiles.
Consecutive screenshots agreed within every page. To check it, repeat
`--references` for this path and compare the two profiles each time.
Each exclusion must remove a selected pair.

The four fields on the first line of the export are `wpt-ref-v1`, the
WPT commit, the browser digest and the report digest. The remaining
rows give the test path, grading basis, relation and reference path.
Require the 2,832 Hydrogen passes and 660 additional standard cases.
Keep 356 observations.

## Comparison

The replay uses [WPT ce7ec4ba](https://github.com/web-platform-tests/wpt/tree/ce7ec4ba11aa2ceac6c330dbde92af3caa1494bc).
The [aligned Ladybird and Chrome runs](https://wpt.fyi/api/runs?run_id=5135407914942464&run_id=6206795929092096) from
2026-12-26 used `b4f5c7411b8847accedc6d6601f376444633c2cf`.
The selected directories, shared DOM and testharness scripts and form
echo endpoint match between revisions. Each pass column counts subtests.
The last column counts extra requirements that Hydrogen failed.

| Area | Documents | Names | Hydrogen 156 | Ladybird 1f8ec02e2e8 | Chrome 159.0.8154.112 | Additional required |
|---|---:|---:|---:|---:|---:|---:|
| DOM nodes | 254 | 8737 | 8426 | 7807 | 8402 | 33 |
| HTML parsing | 35 | 2389 | 2386 | 2383 | 2386 | 2 |
| Abort | 2 | 2 | 2 | 2 | 2 | 0 |
| Collections | 11 | 55 | 54 | 55 | 54 | 1 |
| Events | 85 | 690 | 649 | 679 | 654 | 41 |
| Lists | 5 | 189 | 188 | 188 | 188 | 0 |
| Ranges | 60 | 44651 | 44651 | 44492 | 44651 | 0 |
| Traversal | 17 | 1607 | 1605 | 1607 | 1607 | 2 |
| DOM parsing and serialization | 64 | 3143 | 653 | 1843 | 3053 | 1192 |
| Custom elements | 180 | 4606 | 4489 | 4539 | 4492 | 84 |
| Shadow DOM | 173 | 8717 | 8404 | 8610 | 8406 | 257 |
| Editing | 32 | 10472 | 9508 | 10308 | 9509 | 0 |
| Selection | 68 | 33818 | 33793 | 33747 | 33793 | 1 |
| Intersection observer | 148 | 363 | 342 | 249 | 328 | 2 |
| Resize observer | 34 | 80 | 75 | 62 | 75 | 0 |
| HTML DOM | 186 | 53102 | 52978 | 53064 | 52978 | 63 |
| Forms | 313 | 3801 | 3732 | 3694 | 3745 | 28 |
| Tabular data | 32 | 163 | 163 | 163 | 163 | 0 |
| Total | 1699 | 176585 | 172098 | 173492 | 174486 | 1706 |

For each run fetch its `raw_results_url` with `curl --compressed`. Join
`results[].test` without the leading slash and `subtests[].name` to
the replay's document and case names. Count a pass only for a unique
matching name with a PASS result and OK harness. All Chrome names
matched. Five Ladybird harness errors, eight Ladybird timeouts and
one Chrome timeout get no credit.
One further Ladybird result, `intersection-observer/target-in-detached-document.html`,
lacks one of three names. Count only its reported pass. Of the Hydrogen
failures, Ladybird passed 2,645 and Chrome passed 2,440.

[The decisions](standard.tsv) identify each reviewed failure. The
fields are the decision, document, positions and SHA-256 of the selected
names. Within a document, sort only failures (status one) by Unicode
code point. Count from one and include both ends of each range. Hash
the selected names in order as a compact JSON array, encoded as UTF-8
with non-ASCII characters left literal. Both the report digest and the
name digests must match to export. Adding or renaming a failure can
move positions. Recheck the selection before changing either digest.

To list individual decisions after replay, run this from Manganese.
The last column escapes tabs, newlines and backslashes.

```sh
jaq --from tsv -r --slurpfile report "$TMPDIR/wpt.json" '
    . as [$rule, $path, $spans, $sum] |
    $report[0].documents[$path] | to_entries |
    map(select(.value == 1) | .key) | sort as $names |
    $spans | tostring | split(",")[] | split("-") | map(tonumber) |
    range(.[0]-1; .[-1]) | [$rule, $path, $names[.]] | @tsv
' oracle/harness/wpt/standard.tsv
```

Apply the following rules when reproducing the decisions.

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

### Additional DOM requirements

- Require the 41 [event dispatch](https://dom.spec.whatwg.org/#concept-event-dispatch)
  cases. Invoke capturing listeners before the second pass at the target,
  check propagation on each invocation, and choose one activation target.
  Check the target and callback globals for [activity](https://dom.spec.whatwg.org/#concept-event-listener-inner-invoke).
  Web IDL specifies [operation lookup and exceptions](https://webidl.spec.whatwg.org/#call-a-user-objects-operation)
  for listener objects. Its [legacy platform objects](https://webidl.spec.whatwg.org/#legacy-platform-objects)
  also allow assignments to shadow properties inherited from an HTML collection.
- When a removed ancestor leaves no following node inside the traversal
  root, [NodeIterator](https://dom.spec.whatwg.org/#nodeiterator-pre-removing-steps)
  must move the reference back. This applies during filtering too.
- Require 1,192 parsing cases. [DOMParser](https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-domparser-parsefromstring)
  returns an XML error document for malformed markup and undeclared
  entities. [XML serialization](https://w3c.github.io/DOM-Parsing/#xml-serializing-an-element-node)
  selects the preferred namespace prefix and omits conflicting default
  namespace declarations. For [HTML insertion](https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#html-parsing-methods),
  check the context and allowed parents, including script, template and
  the root element. Apply [Trusted Types](https://w3c.github.io/trusted-types/dist/spec/)
  to the sink and parser options in the specified order. Respect the
  script execution option, the parser's handling of an unclosed script
  and the [sanitizer](https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#sanitizer-api)
  before running custom element constructors.
- Require 257 shadow DOM cases. [Shadow attachment](https://dom.spec.whatwg.org/#concept-attach-a-shadow-root)
  rejects elements outside the HTML namespace. Preserve the retargeted
  click during activation, and [assign slots](https://dom.spec.whatwg.org/#assign-slottables-for-a-tree)
  after a script moves a node.
- For the 84 custom element cases, [HTML constructors](https://html.spec.whatwg.org/multipage/dom.html#html-element-constructors)
  check the definition before reading the prototype. Fall back to the
  constructor's realm. Follow [registry, upgrade and callback rules](https://html.spec.whatwg.org/multipage/custom-elements.html)
  for scoped and per-document registries, cross-realm exception reporting,
  form ownership, disabled state and nested reactions. Check the
  [parser's insertion counter and attribute order](https://html.spec.whatwg.org/multipage/parsing.html#create-an-element-for-the-token),
  [ARIA ownership reflection](https://w3c.github.io/aria/#ariaOwnsElements)
  and [selected content cloning](https://html.spec.whatwg.org/multipage/form-elements.html#the-selectedcontent-element).
- [Selection](https://w3c.github.io/selection-api/#dom-selection-setbaseandextent)
  requires non-null nodes for `setBaseAndExtent`. Both fragmented
  [intersection roots](https://w3c.github.io/IntersectionObserver/#intersectionobserver-root-intersection-rectangle)
  include their second column.

Keep 902 more cases as observations. The 885 editing results use
[legacy commands](https://w3c.github.io/editing/docs/execCommand/)
whose draft does not establish an interoperable requirement. The
[Selection API](https://w3c.github.io/selection-api/) leaves ten bidi
movement results and the exact focus changes in two nested editing
hosts unresolved. Two inline geometry cases depend on font metrics
and a visibility animation sets a wall-clock deadline. The two
fractional zoom tests require more [numeric precision](https://drafts.csswg.org/css-values-4/#numeric-types)
than the CSS rules guarantee.

### Additional HTML requirements

Require 91 of the 127 additional Ladybird passes in HTML DOM and forms.

- The [input interface](https://html.spec.whatwg.org/multipage/input.html#the-input-element)
  reflects the boolean `switch` attribute. The enumerated
  [link destination](https://html.spec.whatwg.org/multipage/semantics.html#attr-link-as)
  includes [module preload destinations](https://html.spec.whatwg.org/multipage/links.html#link-type-modulepreload).
  The [script-like destinations](https://fetch.spec.whatwg.org/#request-destination-script-like)
  include worker and sharedworker. Keep the eight corresponding cases.
  The other 32 results would admit destinations outside either set.
- Keep the [ARIA ownership](https://w3c.github.io/aria/#aria-owns)
  reflection case, updates to [named properties](https://html.spec.whatwg.org/multipage/dom.html#dom-document-nameditem)
  after adoption and the [dataset](https://html.spec.whatwg.org/multipage/dom.html#dom-dataset)
  namespace and ASCII case restrictions. Exclude never-rendered SVG descendants
  from [rendered text](https://html.spec.whatwg.org/multipage/dom.html#the-innertext-idl-attribute).
  `layer` and `nolayer` are [unknown elements](https://html.spec.whatwg.org/multipage/dom.html#htmlunknownelement).
- Require all 28 form cases. Follow [selected content](https://html.spec.whatwg.org/multipage/form-elements.html#the-selectedcontent-element)
  for cloning and updates and [select](https://html.spec.whatwg.org/multipage/form-elements.html#the-select-element)
  for placeholder eligibility, dirtiness and validity after descendant changes.
  Also include [form ownership](https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#association-of-controls-and-forms),
  the [reset event](https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#resetting-a-form)
  in the target's realm and [system colors](https://drafts.csswg.org/css-color-4/#css-system-colors)
  in color input.

Observe the 32 other link cases and four more results. In `access-key-label`,
`s 0` supplies two valid candidates. The user agent can decline to assign
an [access key](https://html.spec.whatwg.org/multipage/interaction.html#access-keys).
Render-blocking cases 030, 032 and 044 depend on the timing of the
[first frame](https://html.spec.whatwg.org/multipage/webappapis.html#rendering-opportunity).
[Blocking rendering](https://html.spec.whatwg.org/multipage/dom.html#render-blocking-mechanism)
does not guarantee a rendering opportunity before a particular element.

### Documents awaiting a complete run

Besides the two original renderer crashes, 39 attempted documents
still lack a valid report. Reproduce with the indicated directory and
basename, adding `.html` to each.

| Directory | Basename | Reason |
|---|---|---|
| custom-elements/registries | scoped-registry-append | Harness error |
| shadow-dom | imperative-slot-removed-slot-focused-host-removal | Renderer crash |
| shadow-dom/declarative/tentative/shadowrootadoptedstylesheets | shadowrootadoptedstylesheets-modulepreload-failure | Intentional missing stylesheets |
| editing | event | Missing quasit |
| editing/other | paste_text_with_text_transform | Harness error |
| editing/other | restoration | Missing a |
| editing/run | createlink-with-selecting-img, insertimage, removeformat | Missing images or link targets |
| intersection-observer/v2 | content-visibility-changes, gap-decorations-dynamic-occlusion | Harness timeout |
| html/dom | reflection-embedded | Missing test-valueOf |
| html/dom/elements/images | bypass-cache-revalidation | Harness timeout |
| html/dom/partial-updates/tentative/fragment | sanitize-default, sanitize-unsafe, src-mime-type, src-non-html-target, src-parser-blocking, src-streaming | Harness timeout |
| html/semantics/forms | historical | Missing isindex-support.txt |
| html/semantics/forms/form-submission-0 | action-encoding, form-data-set-usv, submit-entity-body | Unsupported POST |
| html/semantics/forms/form-submission-0 | form-double-submit, form-double-submit-2, form-double-submit-3, form-double-submit-multiple-targets, form-submit-action, jsurl-navigation-then-form-submit | Missing navigation target |
| html/semantics/forms/form-submission-target | form-target-iframe | Unsupported POST |
| html/semantics/forms/form-submission-target | form-target-request-header, rel-button-target, rel-form-target | Harness timeout |
| html/semantics/forms/the-button-element | button-submit-children, button-submit-remove-children-jssubmit, button-submit-remove-children, button-submit-remove-jssubmit | Missing does_not_exist.html |
| html/semantics/forms/the-input-element | input-submit-remove-jssubmit | Missing does_not_exist.html |
| html/semantics/forms/the-input-element | image-width-height | Profile disagreement |

## CSS comparison

The same [aligned runs](https://wpt.fyi/api/runs?run_id=5135407914942464&run_id=6206795929092096)
cover all 3,849 selected paths. Compare each entry in the exported list
with the summary at the identical absolute path. Status `P` is a pass.
Every selected path has a pass or fail in both summaries. The twelve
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
| Grid | 1,497 | 638 | 1,171 | 641 | 559 |
| Multi-column | 115 | 111 | 74 | 111 | 0 |
| Positioned layout | 98 | 95 | 43 | 98 | 2 |
| Sizing | 182 | 178 | 171 | 178 | 0 |
| Tables | 103 | 94 | 84 | 94 | 2 |
| Transforms | 553 | 548 | 546 | 547 | 4 |
| Total | 3,848 | 2,832 | 3,265 | 2,854 | 660 |

[Decisions by test](standard-refs.tsv) lists all 677 Ladybird passes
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
- With [safe alignment](https://drafts.csswg.org/css-align-3/#overflow-values),
  an oversized grid item falls back to start. A cyclic dependency on
  row sizing takes the [baseline fallback](https://drafts.csswg.org/css-grid-2/#row-align).
  A grid [fieldset](https://html.spec.whatwg.org/multipage/rendering.html#the-fieldset-and-legend-elements)
  and [button](https://html.spec.whatwg.org/multipage/rendering.html#button-layout-2)
  can use the parent's two rows when they span both as subgrids.
- For [grid lanes](https://drafts.csswg.org/css-grid-3/), apply the
  draft's placement order, sizing contributions from auto-placed items,
  dense packing, gaps, alignment and overflow. [Subgrids](https://drafts.csswg.org/css-grid-3/#subgrids)
  share tracks along the grid axis. An auto-placed subgrid still aligns
  with the tracks even when it cannot inherit line names. The stacking
  axis has no grid tracks to inherit.
- In the two grid-axis alignment pairs, the [static position](https://drafts.csswg.org/css-grid-2/#static-position)
  follows the container's content edges. A stretched size container
  can also change which ancestor establishes the containing block.
  Defer 13 pairs that rely on a static position in the
  [stacking axis](https://drafts.csswg.org/css-grid-3/#abspos), which
  the draft leaves open. Defer the two cases using the unsettled
  [grid-lanes-direction](https://github.com/w3c/csswg-drafts/issues/12803)
  syntax. Keep these decisions separate from the Hydrogen results.
- [Table fixup](https://drafts.csswg.org/css-tables-3/#fixup-algorithm)
  preserves spaces between siblings inside a single anonymous cell.
- [Hidden back faces](https://drafts.csswg.org/css-transforms-2/#propdef-backface-visibility)
  create a containing block and stacking context inside a 3D rendering
  context. At a [perspective](https://drafts.csswg.org/css-transforms-2/#perspective-property)
  of 200px, translating the SVG child to −200px halves both dimensions.
  A [singular transform](https://drafts.csswg.org/css-transforms-1/#transform-rendering)
  suppresses the transformed subtree and leaves its sibling visible.
