# Inspecting templates and measuring fallbacks

## Inspecting templates

`engine.explain_template(source, template_name=None)` reports `mode` (`native`, `hybrid`, or
`unsupported`) and the first native compilation blocker. For a tag blocker it
includes `reason`, the complete `tag` token, its UTF-8 byte `span` (start, length),
and its one-based `line`. Version-specific variable syntax reports no tag
location. Inspection loads tag libraries but does not compile a Python fallback
tree or render the template; a native report does not imply zero Python callbacks.

Inspection stops at a custom compiler without running it. Use
`capture_fallbacks()` during actual compilation to see whether Django parsed
the full template. The [third-party library survey](third-party-templates.md)
compares static inspection with actual parser calls for 784 templates.

`template.nodelist` exposes Django nodes for inspection. Building that tree
can run custom compilers again. Rendering a native template uses the compiled
Rust nodes and does not request the inspection tree.

## Measuring Python fallbacks

Use `capture_fallbacks()` around the synchronous work you want to measure.
Include compilation to count parser handoffs, or compile before the scope
to measure warm rendering. The report is populated when the scope exits,
including on exceptions.

```python
from django_rusty_templates import Engine, capture_fallbacks

template = Engine().from_string("{{ name|title }}")
with capture_fallbacks() as report:
    template.render({"name": "alice"})
    template.render({"name": "ᾼ"})

print(report["dispatch"]["filter"])  # 2 filter evaluations
print(report["filter"]["title"])     # 1 call to Django's title filter
```

Run `uv run python scripts/profile_filter_handoffs.py` with a release build to compare warm renders of 100 values against Django. It checks output first, captures handoffs in a separate render and prints JSON with median timings in microseconds. The workloads include multilingual text, malformed HTML, sequence and numeric filters, and localized numbers and dates. Use `--number 1 --repeat 1` for a quick parity check.

Run `uv run python scripts/profile_admin_render.py` to profile the admin index, user list and change form with 50 synthetic users in an in-memory database. It reports Python helper calls, handoffs and database queries during template rendering. Django still handles permissions, ORM access, URL resolution and preserving query parameters.

Only observed counters appear. Each scope counts nested work on its own
thread, including renders from other engines. Keep the scope on one thread
and avoid spanning an `await`. Reports contain operation names and counts.
They omit template source, context values and filenames.

| Category | What it counts |
|---|---|
| `dispatch` | Filter evaluations through Rust's filter dispatcher, including callbacks and fallbacks |
| `parser` | Full Django parser calls (`django`), Python custom compilers (`custom_compiler`) and Django node lists built for custom bodies (`body_inspection`) |
| `token_compiler` | Calls to Django to compile `get_admin_log` and `get_flatpages` |
| `filter`, `tag` | Whole Django filter calls, `querystring` fallbacks and Django renders of `debug`, `get_admin_log` and `get_flatpages` |
| `helper` | Selected smaller calls such as `regroup.expression` (once per grouping operation), `urlizer.word`, `Truncator.chars`, `dateformat`, `sorted`, `random.choice` and `pprint.pformat` |
| `callback` | External filters, simple and inclusion tags, and Python nodes called by Rust |
| `service` | URL reversal, static URL, cache lookup and translation operations |
| `format` | Calls to Django's `render_value_in_context` from variable and `firstof` rendering |
| `context` | Context exports, the subset exported for test signals (`signal_export`), and input flattening at render entry |

These counters measure selected call sites. They exclude arbitrary Python
object methods, Python calls inside Django's own nodes and some lower-level
helpers. A filter can make multiple helper calls. Subtracting the categories
from the dispatch total cannot establish how much time Rust spent rendering.

To measure the upstream suite, add `--capture-fallbacks --json-output results.json`
to `scripts/run_django_test_suite.py`. The `runtime_handoffs` field aggregates
the runner's main thread. The separate `fallbacks` field still drives the
per-test parser allowlist.
