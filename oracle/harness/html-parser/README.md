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
Neither experimental host measures production throughput or memory use.
