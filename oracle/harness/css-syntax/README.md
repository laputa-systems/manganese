# CSS syntax comparison

Keep this probe outside the browser workspace. It compares the
[CSS Syntax algorithms](https://drafts.csswg.org/css-syntax/) and
the visible effect of a stylesheet separately.

## Results

* Both [Ladybird](https://github.com/LadybirdBrowser/ladybird/tree/1f8ec02e2e85d75e49e53f60400306f667f28ce9/Libraries/LibWeb/CSS/Syntax/Rust)
  and [cssparser 0.38.0](https://docs.rs/cssparser/0.38.0/cssparser/)
  produced the expected components for all 16 inputs in
  [components.rs](tests/components.rs). The checks cover selector
  token boundaries, escaped identifiers and units, comments, newlines,
  Unicode, bad strings and URLs, custom properties and nested blocks.
  Each adapter walks its donor's component tree or nested parser.
  Unexpected tokens fail the test.
* The cssparser declaration iterator kept a semicolon inside brackets,
  reported a missing colon and resumed at the next escaped declaration.
  Ladybird puts declaration parsing in a separate crate that also pulls
  in graphics and compositing. Neither tokenizer decides selector
  matching, property validity, variable substitution or cascade order.
* [The browser test](tests/browsers.py) checks computed color in a
  fresh document for every [sheet](cases.json). Two runs each of
  Hydrogen and pinned Ladybird agreed with all 26 expectations.
  [Vanadium at 50b16cc](https://github.com/laputa-systems/vanadium/tree/50b16cc99f243aaee3d0c5e6e04878a3f94d9b91/crates/web-css)
  matched six through its [real selector and cascade](tests/cascade.rs)
  and explicitly rejected 20. It has no separate token stream to score
  here. The sheets target a single paragraph. They do not depend on
  ancestors or inheritance. These examples never score as WPT cases.

## Integration cost

The [probe lockfile](Cargo.lock) resolves 17 package versions for
cssparser, 80 for Ladybird syntax and 30 for web-css on Threadripper.
These counts include each root, build dependencies and procedural
macros. The trees overlap. Vanadium already needs the document and
script engine packages. Ladybird's AK and LibWebCommon dependencies
bring in URL, HTTP and IPC code. Its source files carry BSD-2-Clause
notices. cssparser declares MPL-2.0. Review the applicable notices
and file obligations before shipping third-party code.

Prefer cssparser for a future standalone syntax adapter. It offers
declaration recovery with a smaller dependency tree. Keep the existing
production parser in this comparison. Before selecting a dependency,
check that the same declaration stream feeds inline styles, sheets
and feature queries, with the same cancellation and size limits.
Test malformed declarations, comments between identifiers and
escaped names without accepting unsupported properties by accident.
Variables and selector matching still need independent algorithms.

## Reproduce

Start with the [pinned comparison build](../wpt/README.md#local-browser-contracts).
From the Manganese root on Threadripper run the following.

```sh
export TMPDIR="$PWD/.work/tmp"
export LADYBIRD_ROOT="$TMPDIR/ladybird-1f8ec02"
agent-admit --memory-max 3G --wait 10m -- cpu-slot run --cpus 3 -- sh oracle/harness/css-syntax/linux/run.sh
```

The script checks the pin and uses the checkout's test data. It may
extend the sparse checkout to include the upstream CSS tokenizer
fixtures. The probe uses the [HTML comparison wrapper](../html-parser/rustc-probe)
to enable Ladybird's Rust test implementations of AK string functions.
Its standalone feature alone leaves C++ symbols unresolved. Remove
this flag when the standalone feature exports them. Debug and release
must match the same expectations. The browser comparisons use a
loopback-only network namespace.

To count the dependency trees after setup, use the same environment.

```sh
cd oracle/harness/css-syntax
for dep in cssparser libweb_css_syntax web-css; do
    agent-admit --memory-max 1G --wait 10m -- cpu-slot run --cpus 1 -- \
        cargo tree --locked --offline --prefix none --no-dedupe --format '{p}' -p "$dep" >".work/tmp/$dep.tree" || exit 1
    rg -v '^\[' ".work/tmp/$dep.tree" | sort -u | wc -l
done
```
