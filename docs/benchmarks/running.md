# Running the benchmarks

Build a release extension first with `uv run maturin develop --release`. For results and how to read them, see [What to expect](what-to-expect.md) and the [benchmark history](summary/README.md).

`uv run python scripts/benchmark_summary.py --json-output summary.json` runs a range of scenarios through both Django backends. The scripts below measure individual mechanisms.

`uv run python scripts/benchmark_loop_values.py --json-output results.json`
measures integer loops, text-only loops, repeated variables, and mixed component
loops against Django.
It checks output before timing and covers `from_string`, warm loaded rendering,
and loading plus rendering with explicit cached/uncached loaders and both debug
settings. Build the extension with `uv run maturin develop --release` first.
These are synthetic timings, not HTTP request measurements. Use `--baseline`
with a previous JSON report to fail on regressions above 20%.

Run performance comparisons locally on a controlled machine, using matching
Python dependencies and release builds for both revisions. GitHub Actions runs
correctness checks, not performance comparisons. Correctness tests also reject
full Django Context construction during native loop value formatting.

`uv run python scripts/benchmark_callback_contexts.py --json-output callbacks.json`
measures read-only, mutating, retaining and failing captured callables with small
and large contexts, using flat and scoped templates through `from_string` and
filesystem loaders. Plain string/integer controls include sparse and dense flat
templates so avoiding imports cannot hide a slower native variable path.
A plain `Context(dict)` reads the caller's dictionary lazily. For unbound
contexts with extra layers and up to 64 keys total, including built-ins,
Rust can bind just the referenced values for direct string substitutions
and simple loops over lists or tuples of strings. It checks the values on
each render and keeps the live stack for callbacks, custom mappings, larger
contexts and template signal listeners. Request contexts and subclasses
that override `flatten()` retain their synchronization paths.
Use `--baseline` locally to compare these cases with a 15% regression gate.

`uv run python scripts/benchmark_render_output.py --json-output output.json`
also tracks block and `with` scopes, dense substitutions and loops with small
and large caller contexts built using `Context.push()`.
Each case runs in fresh processes with matching Django controls; use
`--baseline` to check a later revision locally against a 15% regression gate.

`uv run python scripts/benchmark_realistic_page.py --json-output page.json`
renders a realistic page through the `DjangoTemplates` and `RustyTemplates`
backends: a base template with `extends`, 25 included cards, Django `User`
objects, model-style methods, i18n tags and common filters, with and without
a request and seven context processors. Templates live in
`scripts/realistic_page/`. Each case checks output against Django and runs in
fresh processes; `--baseline` applies a 15% regression gate. A separate process
then uses `tracemalloc` to report memory growth across repeated renders and
the memory retained by discarded engines, for Django and Rusty. The run fails
if discarded engines leave GC-tracked objects behind.

`uv run --with psutil python scripts/benchmark_process_memory.py` measures the
whole process, including memory allocated by Rust, which `tracemalloc` can't
see. It repeats renders, compiles, errors, threads and discarded engines, and
fails if Rusty's memory grows in every window after the warm-up. It also
reports the memory each compiled template keeps. Run it locally on a release
build when you change caches, ownership or garbage collection.

To measure inheritance compilation separately from warm rendering and uncached loading plus rendering, run `uv run python scripts/benchmark_inheritance.py`. The benchmark checks output equality and compares Django, native compilation, and the hybrid parser path on a synthetic template; it does not measure application request latency.
