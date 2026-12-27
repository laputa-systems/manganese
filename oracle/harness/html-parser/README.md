# HTML parser comparison

This experiment runs three parsers against the same full documents.
Ladybird runs twice, once with an intermediate tree and once with
[direct callbacks](src/direct.rs) into the live Vanadium document.
The production dependency graph stays unchanged. Run it on Threadripper
from the Manganese checkout, with the WPT source and frozen Hydrogen
archive installed as for [WPT replay](../wpt/README.md).

```sh
export WPT_ROOT="$HOME/repos/laputa-systems/vanadium/.work/src/wpt"
export TMPDIR="$PWD/.work/tmp"
mkdir -p "$TMPDIR"
agent-admit --memory-max 2G --wait 10m -- cpu-slot run --cpus 3 -- oracle/harness/html-parser/linux/run.sh
```

The Linux driver uses a loopback network namespace, process groups and
BusyBox timeout with a five-second kill grace period. It fetches pinned sources into scratch, runs Ladybird's Rust
parser tests, compares debug and release reports byte for byte and
tests the project fixtures in two clean Hydrogen profiles in a loopback
namespace. Use absolute paths. The first run needs Git and Cargo network
access and the same local tools as WPT replay, plus kache and jaq.
Use only the pinned inputs. The hosts assume trusted fixtures.
Interrupting the driver discards partial reports. Run it again to
repeat the comparison. For individual files use `parser-probe dom`
or `parser-probe dat` with `--` before a filename starting with a dash.
The program validates all filenames before emitting rows. Use
`parser-probe --help` for examples.

## Reading the reports

* The [tokenizer tests](https://github.com/html5lib/html5lib-tests/tree/c5495c539ca8a79c3c5107f5f14010bcff9a35d5/tokenizer)
  contain 6,820 cases, expanded into 7,046 runs by initial state.
  Compare coalesced characters, comments, doctypes and tags, including
  attributes and the self-closing flag. The four XML coercion cases
  are separate. Four non-scalar inputs remain visible but fall outside
  the common UTF-8 interface. The report scores emitted tokens only.
  It does not score error codes or locations.
* The test reads the private token module and entity table from the
  exact Vanadium Git revision in the manifest. It exercises the Data
  state. The other five states have no standalone entry point there.
  Its sole doctype variant represents a bare HTML doctype. Other
  names, public IDs and system IDs produce an unsupported result.
  A Vanadium start tag discards its self-closing bit, so such outputs
  miss when the fixture expects the flag. Ladybird and html5ever
  accept all six states. When a fixture specifies the last start tag,
  seed Ladybird by consuming that tag before switching states. For
  html5ever use the corresponding tokenizer option.
* Of the 7,046 runs, Vanadium matched 5,707, differed on 62 and could
  not run 1,273, in addition to the four non-scalar inputs. Ladybird
  matched 7,014 and html5ever matched 7,013. Neither lost a Vanadium
  match. Both miss the 28 processing instruction cases. Only html5ever
  differs on the empty input in the CDATA section state. The token
  comparison alone gives little reason to favor one donor over the
  other. Live tree behavior and integration cost matter more.
* Each WPT tree construction row has a file and one-based case index.
  A fragment needs a context node. An explicit scripting mode needs
  its own driver. Both stay visible as separate, ungraded rows. Other
  rows compare expected tree dumps, including namespaces, attribute
  order after sorting, text boundaries and template contents. They
  do not grade parse errors, tokenizer states or browser conformance.
* The six result columns are Vanadium, Ladybird's host tree, its
  projection into Vanadium, html5ever's host tree, its projection
  and Ladybird writing directly into Vanadium.
  A match in a donor's tree can disappear in projection. The bridge
  rejects unsupported node types, changes to published nodes, moves
  and removals. Each loss list identifies native matches missed by
  that adapter. The direct column reports the first rejected operation.
  Direct DOM errors keep Vanadium's typed cause. The report uses
  `dom-limit` for an exhausted budget or invalid index and
  `dom-unsupported` for an unsupported feature. Neither implies a
  failure while publishing a script checkpoint.
* For each of the 58 local documents, compare Vanadium serialization
  with Hydrogen's inert parse and separately with the navigated DOM.
  Static adapters do not run scripts from these documents. Navigation
  can legitimately produce a different result. Investigate differences
  against [HTML parsing](https://html.spec.whatwg.org/multipage/parsing.html)
  and retained behavior.
* The live probes alone run scripts. They use Vanadium's own VM, DOM
  bindings and garbage collector. At a parser pause, expose the prefix,
  execute the inline script, then resume. Two consecutive writes and a
  nested script verify synchronous visibility before the outer script
  returns. Earlier object identity and attribute changes must survive
  collection. The two projections explicitly reject inserting text before
  an already visible table. The direct path handles it and also inserts a
  nested element there synchronously during a write. Scripts check the same
  table, original script child, updated attribute, siblings and live child list.

## Direct host results

These controls use the same 1,725 graded full documents, 206 fragments,
42 scripting-mode exclusions and 58 local pages. To reproduce the historical
control, run the driver from Manganese commit
`2b7aa15d4b60e7ad37546d75bca66c4be03cb5b1` with its original manifest
and lockfile. That checkout pins Vanadium `320f47a`. This checkout pins
`38344ee`, which includes native table insertion. Use a separate checkout
and scratch directory for each.

| Host | WPT tree matches | Hydrogen inert matches | Hydrogen navigation matches |
| --- | ---: | ---: | ---: |
| Historical native | 709 | 51 | 49 |
| Current native | 740 | 53 | 51 |
| Current Ladybird projected | 1,261 | 54 | 52 |
| Current html5ever projected | 1,256 | 54 | 52 |
| Current Ladybird direct | 1,180 | 54 | 52 |

The two fresh Hydrogen profiles agreed. The direct path gains
`table-markup-25` over current native for both comparisons. Both miss
four select-scope cases and, on navigation, `select-markup-08` and
`table-markup-29`. Debug and release agreed on all token, tree, live
and serialization reports. The tree TSV SHA-256 was
`425bf0798229ddba5f6897d379784f2791adda4b7a2fe806f4e5070b40ab2d73`.

The direct path has 89 mismatches and 456 rejections. Of the 81 matches
lost versus projected Ladybird, 53 require reparenting, 15 require removal,
10 encounter foreign elements absent from the final projected tree and
three append to closed elements. Two of these three match native Vanadium,
`tests3.dat:3` and `webkit01.dat:36`. Both add a style element to a
closed head after a comment or whitespace has been appended to its parent.
At `38344ee`, `Tree::append` targets the current open element.
`Tree::insert_before_table` requires an open table, including for
`InsertionPoint::AppendTo`. Neither input has a table. The host reports
`reopen` because it needs a parser operation to append to a closed parent
while preserving its later siblings and the open path. `Index::move_before`
requires a completed document. Adoption-agency recovery during parsing still
needs a live move operation. Other rejections cover 210 more namespace
cases, 124 templates and 41 unrepresentable doctypes.

## Reproduce the cost comparison

After the regular driver has staged the pinned sources, run from the
repository root. Use a single admitted CPU and check host load before
and after for any absolute timing claim.

```sh
export TMPDIR="$PWD/.work/tmp"
export CARGO_TARGET_DIR="$TMPDIR/html-target"
cd oracle/harness/html-parser
export RUSTC_WRAPPER="$PWD/rustc-probe"
agent-admit --memory-max 2G --wait 10m -- cpu-slot run --cpus 3 -- \
    cargo test -j 3 --locked --offline --release --bin parser-probe \
    cost::allocations_only -- --ignored --exact --nocapture --test-threads 1
agent-admit --memory-max 1G --wait 10m -- cpu-slot run --cpus 1 -- \
    cargo test -j 1 --locked --offline --release --bin parser-probe \
    cost::allocation_and_cpu -- --ignored --exact --nocapture --test-threads 1
```

The [cost test](linux/cost.rs) accepts a document only when all four
produce the same tree dump and node count. It reports excluded names.
The current common set includes 57 of 58 small local inputs, excluding
`table-markup-25`. The historical three-way control included 55.
Two additional
documents repeat the same markup 128 and 512 times. Compare the
complete path to a Vanadium tree, including the donor arena and its
projection where used. There are no scripts, layouts, screenshots or network
requests in a sample.

Each batch gets a new thread and heap before the measurement starts.
Heap teardown and serialization are outside it. The allocation samples
count Rust system allocation and reallocation requests on the parsing
thread, including the full new size for each reallocation. Two counts
must agree. Requested bytes are cumulative, distinct from peak memory
and live heap size. The CPU samples disable counting. The driver
rotates order over twelve rounds of eight batches and prints the paired
ratios and raw thread CPU nanoseconds. This experiment measures these
specific Rust adapters. Ladybird uses test strings. Only the projected
adapters build a second tree.

The release allocation-only test on Threadripper gave the following
repeatable request counts and cumulative requested bytes. Each cell
shows requests / bytes. The direct host saves allocations versus
projected Ladybird but still exceeds native on all three inputs.
These samples establish no speed or peak-memory result.

| Workload | Native | Ladybird projected | html5ever projected | Ladybird direct |
| --- | ---: | ---: | ---: | ---: |
| 57 pages, 767 nodes | 4,742 / 681,748 | 10,179 / 1,116,570 | 5,704 / 1,028,296 | 8,445 / 802,174 |
| 128 rows, 645 nodes | 4,821 / 959,394 | 11,799 / 1,371,914 | 4,859 / 1,307,072 | 9,713 / 1,013,194 |
| 512 rows, 2,565 nodes | 19,106 / 2,212,730 | 46,828 / 3,858,146 | 19,152 / 3,602,968 | 38,590 / 2,421,538 |

## Donor boundary

[Ladybird](https://github.com/LadybirdBrowser/ladybird/blob/1f8ec02e2e85d75e49e53f60400306f667f28ce9/Libraries/LibWeb/HTML/Parser/Rust/src/parser.rs)
supplies the tokenizer and tree constructor. The projected host translates
opaque handles to indices in the same arena used by
[html5ever](https://docs.rs/html5ever/0.40.1/html5ever/).
The direct host reserves the next creation key for a single pending
token and resolves stable handles to current positions on demand. It
uses the document's own child lists and appends to the open path or
inserts before an open table and into its preceding subtree. It publishes
open ranges before running script. Losing the current insertion point
or encountering an unsupported callback rejects the document before
the next script. No source from the donor is vendored here.
`linux/sources.sh` narrows the upstream workspace without editing donor files.
`rustc-probe` selects Ladybird's test string representation for that
crate only. This removes the C++ flystring dependency for the experiment.
It also compiles unused upstream test helpers. Remove this switch if an
independent production string interface becomes available.

Prefer Ladybird for studying insertion modes and checking recovery.
It preserves the most existing matches in this comparison. A production
port still needs general live insertion and reparenting,
namespace and template support, bounded allocation, cancellation,
and an audit of licensing, dependencies and update cost. html5ever
offers a safe Rust sink and independent packaging but loses previously
matching search-element cases at this pin. Keep one shipping parser.
The historical measurements found that both projections consumed more
CPU time and requested more bytes than native. Measure direct CPU cost
separately before using speed in an engine decision.
