# HTML parser comparison

This experiment runs three parsers against the same full documents.
The production dependency graph stays unchanged. Run it on Threadripper
from the Manganese checkout, with the WPT source and frozen Hydrogen
archive installed as for [WPT replay](../wpt/README.md).

```sh
export WPT_ROOT="$HOME/repos/laputa-systems/vanadium/.work/src/wpt"
export TMPDIR="$PWD/.work/tmp"
mkdir -p "$TMPDIR"
agent-admit --memory-max 3G --wait 10m -- cpu-slot run --cpus 3 -- oracle/harness/html-parser/linux/run.sh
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
* The five result columns are Vanadium, Ladybird's host tree, its
  projection into Vanadium, html5ever's host tree and its projection.
  A match in a donor's tree can disappear in projection. The bridge
  rejects unsupported node types, changes to published nodes, moves
  and removals. A lost case matched Vanadium before projection.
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
  collection. Inserting text before an already visible table must fail
  explicitly until the bridge can preserve its identity.

## Reproduce the cost comparison

After the regular driver has staged the pinned sources, run from the
repository root. Use a single admitted CPU and check host load before
and after for any absolute timing claim.

```sh
export TMPDIR="$PWD/.work/tmp"
export CARGO_TARGET_DIR="$TMPDIR/html-target"
cd oracle/harness/html-parser
export RUSTC_WRAPPER="$PWD/rustc-probe"
agent-admit --memory-max 1G --wait 10m -- cpu-slot run --cpus 1 -- \
    cargo test -j 1 --locked --offline --release --bin parser-probe \
    cost::allocation_and_cpu -- --ignored --exact --nocapture --test-threads 1
```

The [cost test](linux/cost.rs) accepts a document only when all three
produce the same tree dump and node count. It reports excluded names.
The common set includes 55 of 58 small local inputs. Two additional
documents repeat the same markup 128 and 512 times. Compare the
complete path to a Vanadium tree, including the donor arena and its
projection. There are no scripts, layouts, screenshots or network
requests in a sample.

Each batch gets a new thread and heap before the measurement starts.
Heap teardown and serialization are outside it. The allocation samples
count Rust system allocation and reallocation requests on the parsing
thread, including the full new size for each reallocation. Two counts
must agree. Requested bytes are cumulative, distinct from peak memory
and live heap size. The CPU samples disable counting. The driver
rotates order over nine rounds of eight batches and prints the paired
ratios and raw thread CPU nanoseconds. This experiment measures these
specific Rust adapters. Ladybird uses test strings and both adapters
build a second tree. Neither adapter measures the production browser.

## Donor boundary

[Ladybird](https://github.com/LadybirdBrowser/ladybird/blob/1f8ec02e2e85d75e49e53f60400306f667f28ce9/Libraries/LibWeb/HTML/Parser/Rust/src/parser.rs)
supplies the tokenizer and tree constructor. The host translates
opaque handles to indices in the same arena used by
[html5ever](https://docs.rs/html5ever/0.40.1/html5ever/).
`linux/sources.sh` narrows the upstream workspace without editing donor files.
`rustc-probe` selects Ladybird's test string representation for that
crate only. This removes the C++ flystring dependency for the experiment.
It also compiles unused upstream test helpers. Remove this switch if an
independent production string interface becomes available.

Prefer Ladybird for studying insertion modes and checking recovery.
It preserves the most existing matches in this comparison. A production
port still needs a host with stable live insertion and reparenting,
namespace and template support, bounded allocation, cancellation,
and an audit of licensing, dependencies and update cost. html5ever
offers a safe Rust sink and independent packaging but loses previously
matching search-element cases at this pin. Keep one shipping parser.
Neither adapter justified a switch on cost. At these pins both required
more CPU time and requested more bytes on the common and repeated
inputs. Prefer direct integration of the missing algorithms and
retest after removing the intermediate tree.
