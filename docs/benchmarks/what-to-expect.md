# What to expect

> The timings on this page predate 2026.12.3. For current ones, see the [2026.12.3 run](summary/README.md#2026123).

How much faster Rusty renders depends on what your templates do. Templates made of loops, variables, built-in filters, inheritance and includes run in Rust and are several times faster than Django. Work that stays in Python runs at Python speed: your own tags and filters, model methods, and some inputs that are handed to Django. Rusty also has costs Django doesn't, so a few cases are slower.

Except for the separate mixed-template measurements below, these numbers come from `scripts/benchmark_summary.py` and `scripts/benchmark_realistic_page.py`. They were measured on an Apple Silicon Mac with Python 3.15, Django 5.2.17 and a release build. Times are per render, best of 7 runs, and both engines produce the same output in every case. They are synthetic template timings, not HTTP request timings. Your own numbers will differ, so measure your own pages (see [Measuring your own project](#measuring-your-own-project)).

## Where it is faster

Warm renders with the cached loader, which both backends use by default when you don't set `loaders`.

| Scenario | Django | Rusty | Speedup |
|---|---|---|---|
| Realistic page: `extends`, 25 included cards, `User` objects, i18n tags, a request and 7 context processors | 2,903 µs | 402 µs | 7.2× |
| Table, 200 rows: `title`, `lower`, `date`, `floatformat`, `default`, `truncatechars`, `cycle`, `if` | 5,564 µs | 429 µs | 13.0× |
| Inheritance: `extends`, `block.super`, 20 includes | 190 µs | 29 µs | 6.5× |
| 200 model-style objects: properties, methods, related attributes | 1,612 µs | 263 µs | 6.1× |
| `urlize` on 200 email addresses | 2,519 µs | 245 µs | 10.3× |
| `intcomma` on 200 integers (`{% load humanize %}`) | 1,007 µs | 115 µs | 8.7× |
| Tiny template, two variables | 5.0 µs | 1.8 µs | 2.7× |
| Tiny template, 100 context keys | 4.6 µs | 1.8 µs | 2.5× |
| Tiny template, 500 context keys | 4.6 µs | 2.7 µs | 1.7× |

Built-in filters in a loop gain the most. Each filter is 7–17× faster than Django's. This includes the `{% load l10n %}`, `{% load tz %}` and `{% load i18n %}` filters, and printing dates, times and `Decimal`s. Keys the template never reads cost almost nothing, because a context `dict` is read lazily. Python attribute access and method calls still run in Python, which is why model-heavy templates gain less than plain data.

Compiling is also much faster, which matters for the first request after a deploy and for development without the cached loader:

| Compile only | Django | Rusty | Speedup |
|---|---|---|---|
| Table template | 108 µs | 5.3 µs | 20× |
| Inheritance page | 50 µs | 3.6 µs | 14× |
| Tiny template | 9.1 µs | 1.2 µs | 8× |

## Mixed templates and Python callbacks

Rust parses custom tag bodies by default and calls the registered Python compiler.
When a dictionary supplies the context, a skipped custom node can avoid creating
a Django context altogether. A callback that keeps a reference to the context
can observe later bindings, so those scopes stay live.

These measurements use Python 3.13, Django 5.2.20 and local release builds on
Apple Silicon. Each time is the mean of two runs of
`scripts/benchmark_summary.py --number 60 --repeat 7`, using the best of seven
batches per run. We reversed the build order for the second run. Renders use the warm cached loader.
The last column compares Django with the updated Rusty build.

| Scenario | Django | Rusty before #514 | Rusty after #514 | Speedup vs Django |
|---|---:|---:|---:|---:|
| Custom node in a skipped branch | 6.1 µs | 5.5 µs | 0.8 µs | ~7.6× |
| Custom node followed by 200 includes with a loop counter | 1,230 µs | 153 µs | 93 µs | 13.2× |
| Custom node followed by `regroup` and `firstof` | 161 µs | 156 µs | 44 µs | 3.7× |
| Custom node followed by 200 rows of filters | 2,024 µs | 201 µs | 197 µs | 10.2× |
| Custom `simple_tag` on every row | 326 µs | 45 µs | 47 µs | 7.0× |
| Custom filter on every row | 347 µs | 49 µs | 49 µs | 7.1× |

The small differences for custom tags and filters varied between runs. In a
separate check with eight runs per build, both changed by less than 1%.

Compiling the mixed template with the custom node and filters took 27.4 µs
in Rusty and 49.2 µs in Django. A compiler that explicitly requires the full
Django parser takes a different path. See [custom tag compilers](../custom-tags.md).

## Where Python still does the work

- **Inputs handed to Django.** A few filters hand unusual input to Django, which then runs at Django's speed. For example, `urlize` leaves non-ASCII words to Django's `urlizer`, and on Django 6.0+ also `www.` links while `URLIZE_ASSUME_HTTPS` is off. [Compatibility](../compatibility.md#what-is-ported) lists these fallbacks.
- **Python callbacks.** Custom tags and filters run in Python. Each call goes from Rust into Python and back, so the callback's own work isn't any faster.

## What to expect in production

A template speedup only shortens the part of a request spent rendering. Database queries, view code, middleware and serialization don't change. If rendering takes a fraction *p* of a request and becomes *s* times faster, the whole request becomes `1 / ((1 − p) + p / s)` times faster:

| Rendering share of the request | 3× faster templates | 6× faster templates | 10× faster templates |
|---|---|---|---|
| 10% | 1.07× | 1.09× | 1.10× |
| 25% | 1.20× | 1.26× | 1.29× |
| 50% | 1.50× | 1.71× | 1.82× |
| 75% | 2.00× | 2.67× | 3.08× |

Pages that do little else besides rendering gain the most: large lists, tables, reports, sitemaps and feeds. API views, and pages dominated by database queries, gain little.

Things that affect what you will see:

- **Keep the cached loader.** Both backends wrap their loaders in it unless you set `loaders` yourself. Without it, every render reads and compiles the template, though Rusty compiles native templates much faster.
- **Check which templates are native.** `engine.explain_template(source)` reports `native`, `hybrid` or `unsupported` and the first blocker; see [Inspecting templates](../fallbacks.md#inspecting-templates). Measure compilation and rendering separately for hybrid templates.
- **Hot custom tags and filters stay in Python.** If profiling shows one custom filter or tag dominating, moving its work into the view, or using a built-in, gains more than the engine can.
- **Database queries triggered from templates** take the same time with either engine, for example a lazy queryset first evaluated in `{% for %}`.
- **Memory.** In `benchmark_realistic_page.py`, after the first window, Rusty's traced Python memory grew 1.5–4 KB per window, about the same with 200 or 1,000 renders per window. So it isn't growing with each render. Django's grew under 1 KB. A discarded Rusty engine retains less Python memory than Django's (about 1,000 vs 1,400 bytes). `tracemalloc` doesn't see Rust's own allocations, so `benchmark_process_memory.py` measures the whole process: memory levelled off in all ten scenarios, and a compiled 1.8 KB template kept about 18 KB in Rusty and 73 KB in Django.

## Measuring your own project

Profile real requests first, for example with Django Debug Toolbar or `cProfile`, to see how much time goes to rendering. Then compare the two backends on your own templates and contexts. Switch `BACKEND` between `django.template.backends.django.DjangoTemplates` and `django_rusty_templates.RustyTemplates`, then time `get_template(name).render(context, request)` for the pages you care about. Use a release build (the published wheels are release builds), and compare on the same machine, with the same data, one after the other.

Run the bundled scenarios with:

```bash
uv run maturin develop --release
uv run python scripts/benchmark_summary.py --json-output summary.json
uv run python scripts/benchmark_realistic_page.py --json-output page.json
```

Run performance comparisons locally, not in CI. Shared CI runners are too noisy for timing.
