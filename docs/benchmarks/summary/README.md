# Benchmark summary history

Each JSON file here is one run of `scripts/benchmark_summary.py`, kept so later runs can be compared with earlier ones. The table shows the latest comparison.

The 2026.12.3 run used a different setup, described in [its own section](#2026123). All earlier runs used the same machine (an Apple Silicon Mac), Python 3.15.0 and a release build (`uv run maturin develop --release`). Runs up to `a743f2c` used Django 5.2.17, and the December runs used 5.2.20 unless they say otherwise. Times are µs per call, best of 7. They are synthetic template timings, not HTTP request timings; see [What to expect](../what-to-expect.md) for how to read them.

## Runs

| Run | Commit | Measured | Raw data |
|---|---|---|---|
| 2026.11.3 release | `518b6ff` (2026-11-07) | 2026-11-12 | [2026.11.3.json](2026.11.3.json) |
| `main` after #408 | `33f4eaa` (2026-11-12) | 2026-11-12 | [2026-11-12-33f4eaa.json](2026-11-12-33f4eaa.json) |
| `main` after #428 | `5c9d8aa` (2026-11-13) | 2026-11-13 | [2026-11-13-5c9d8aa.json](2026-11-13-5c9d8aa.json) |
| `main` after #435 | `a743f2c` (2026-11-13) | 2026-11-13 | [2026-11-13-a743f2c.json](2026-11-13-a743f2c.json) |
| 2026.11.6 release | `f156c07` (2026-11-24) | 2026-12-04 | [2026.11.6.json](2026.11.6.json) |
| 2026.12.1 release | `5dffbdf` (2026-12-04) | 2026-12-04 | [2026.12.1.json](2026.12.1.json) |
| `main` after #474 | `fb43ee7` (2026-12-04) | 2026-12-04 | [2026-12-04-fb43ee7.json](2026-12-04-fb43ee7.json) |
| 2026.12.3 release | `8139186` | 2026-12-29 | [2026.12.3.json](2026.12.3.json) |

The four November runs used the `benchmark_summary.py` of their day, with the same scenarios. The three December runs used the script from 2026-12-04, which adds five scenarios; they are compared in [their own section](#december-2026). Django's own timings differ by up to 8% from run to run, so treat a Rusty difference of that size as noise. The table shows Django's from the latest run.

## Rusty across the runs

| Scenario | Django | Rusty 2026.11.3 | Rusty `33f4eaa` | Rusty `5c9d8aa` | Rusty `a743f2c` | Latest vs Django |
|---|---:|---:|---:|---:|---:|---:|
| **Warm, cached loader** | | | | | | |
| tiny template | 5.2 | 1.8 | 0.9 | 0.9 | 0.9 | 6.0× |
| table with filters | 5,501.1 | 436.2 | 332.6 | 347.1 | 328.9 | 16.7× |
| inheritance and includes | 184.3 | 30.2 | 20.0 | 18.8 | 19.5 | 9.5× |
| model-style objects | 1,614.5 | 269.4 | 132.6 | 137.8 | 138.8 | 11.6× |
| tiny template, 30 context keys | 5.2 | 1.8 | 0.8 | 0.8 | 0.8 | 6.2× |
| tiny template, 100 context keys | 5.1 | 2.0 | 0.8 | 0.8 | 0.8 | 6.3× |
| tiny template, 500 context keys | 4.9 | 2.9 | 0.8 | 0.8 | 0.8 | 6.3× |
| urlize on email addresses | 2,633.4 | 267.9 | 238.9 | 132.2 | 127.4 | 20.7× |
| custom simple_tag per row | 311.8 | 186.6 | 44.5 | 45.4 | 41.2 | 7.6× |
| custom filter per row | 326.0 | 64.5 | 45.8 | 47.9 | 45.1 | 7.2× |
| mixed template | 1,819.6 | 534.6 | 253.8 | 252.9 | 245.3 | 7.4× |
| **Load and render, no cached loader** | | | | | | |
| table with filters | 5,699.6 | 448.4 | 357.4 | 345.4 | 353.3 | 16.1× |
| inheritance and includes | 406.4 | 96.8 | 83.9 | 77.9 | 78.3 | 5.2× |
| mixed template | 1,980.2 | 654.5 | 341.3 | 338.8 | 333.5 | 5.9× |
| **Compile only, no cached loader** | | | | | | |
| tiny template | 9.3 | 1.3 | 0.9 | 0.8 | 0.8 | 11.3× |
| table with filters | 108.0 | 5.8 | 4.8 | 5.0 | 4.9 | 22.2× |
| inheritance and includes | 50.2 | 3.6 | 3.2 | 3.2 | 3.1 | 15.9× |
| mixed template | 45.9 | 76.1 | 54.7 | 51.2 | 52.6 | 0.87× |
| **Warm, debug=True** | | | | | | |
| table with filters | 5,504.3 | 420.2 | 327.7 | 319.6 | 325.1 | 16.9× |
| mixed template | 1,923.3 | 532.3 | 252.9 | 246.2 | 256.3 | 7.5× |

Between `33f4eaa` and `5c9d8aa` the work was mostly on matching Django's behaviour (#420–#429). The one scenario that moved beyond noise is `urlize`, which no longer re-checks Django's settings on every call (#428). `{% with %}`, `{% block %}` and several filters also got faster (#423, #428), but these scenarios don't exercise them much.

Between `5c9d8aa` and `a743f2c` (#431–#435) nothing here moved beyond noise. That work made `title`, `striptags`, the HTML truncation filters and `naturaltime` 4–37× faster on non-ASCII text, character references and dates over a day old, which these scenarios don't contain.

Compiling the mixed template is the one scenario where Django is faster. Its custom tag isn't marked as an isolated compiler, so Django's parser compiles the whole template before Rust compiles the native regions. Marking the tag, or listing it in the `isolated_tags` engine option, avoids that.

## December 2026

These three runs were measured one after another on 2026-12-04 with the same script and Django 5.2.20. The five scenarios at the end of the first group are new. They use inputs the earlier scenarios lacked: `None`, missing variables and objects passed to filters, an iterable that isn't a list, HTML with links and character references, built-in tags beside an unmarked custom tag, and a loop after an opted-in custom tag.

| Scenario | Django | Rusty 2026.11.6 | Rusty 2026.12.1 | Rusty `fb43ee7` | Latest vs Django |
|---|---:|---:|---:|---:|---:|
| **Warm, cached loader** | | | | | |
| tiny template | 4.8 | 0.9 | 0.8 | 0.8 | 5.88× |
| table with filters | 5,558.6 | 338.3 | 338.8 | 343.5 | 16.18× |
| inheritance and includes | 188.8 | 18.6 | 18.4 | 18.7 | 10.07× |
| model-style objects | 1,580.5 | 133.2 | 133.9 | 132.1 | 11.97× |
| tiny template, 30 context keys | 5.2 | 0.8 | 0.8 | 0.9 | 6.05× |
| tiny template, 100 context keys | 5.2 | 0.9 | 0.8 | 0.8 | 6.27× |
| tiny template, 500 context keys | 5.1 | 0.8 | 0.8 | 0.8 | 6.08× |
| urlize on email addresses | 2,673.7 | 131.1 | 129.5 | 128.6 | 20.79× |
| custom simple_tag per row | 315.7 | 44.1 | 45.2 | 44.2 | 7.14× |
| custom filter per row | 335.5 | 46.6 | 48.2 | 46.6 | 7.21× |
| mixed template | 1,900.7 | 250.6 | 258.0 | 258.3 | 7.36× |
| filters on blank values and objects | 3,767.0 | 1,257.9 | 288.3 | 285.7 | 13.19× |
| filters on a lazy iterable | 314.8 | 282.4 | 28.2 | 28.5 | 11.03× |
| HTML truncation | 8,656.3 | 7,745.2 | 575.5 | 559.6 | 15.47× |
| mixed template with built-in tags | 1,603.8 | 1,674.7 | 399.3 | 401.4 | 4.0× |
| isolated custom tag | 1,285.0 | 560.4 | 543.0 | 135.1 | 9.51× |
| **Load and render, no cached loader** | | | | | |
| table with filters | 5,742.0 | 350.3 | 364.2 | 367.5 | 15.63× |
| inheritance and includes | 414.8 | 78.6 | 78.9 | 77.2 | 5.38× |
| mixed template | 2,035.2 | 341.7 | 348.7 | 347.3 | 5.86× |
| **Compile only, no cached loader** | | | | | |
| tiny template | 9.9 | 0.8 | 0.9 | 0.9 | 11.23× |
| table with filters | 107.8 | 5.0 | 4.9 | 5.1 | 21.01× |
| inheritance and includes | 53.3 | 3.1 | 3.2 | 3.2 | 16.42× |
| mixed template | 47.5 | 57.5 | 58.6 | 58.0 | 0.82× |
| **Warm, debug=True** | | | | | |
| table with filters | 5,500.8 | 338.4 | 342.6 | 343.7 | 16.01× |
| mixed template | 1,904.0 | 248.5 | 257.5 | 257.1 | 7.41× |

The eleven older scenarios didn't move beyond noise. Four of the new ones ran at about Django's speed, or a third of it, in 2026.11.6, because the filter or tag called Django's Python code for these inputs; 2026.12.1 handles them in Rust (#464, #468, #472). The isolated custom tag scenario moved after the release, when its loop started running on native scopes and Django's own filters stopped becoming Python calls after the tag (#474).

Compiling the mixed template is still the one scenario where Django is faster (#455). The `"isolated_tags": "auto"` engine option changes that. Measured the same day with the option on, on the branch for #455: compiling the mixed template took 39.0 µs against Django's 49.3 (1.28×), rendering it took 204.9 µs (9.2×), and rendering the mixed template with built-in tags took 258.6 µs (6.1×). The other scenarios were within noise. The option is off by default, so the table shows the engine without it.

## Django 6.1

The runs above all used Django 5.2. This one used Django 6.1.4 on the branch for #449 at `1d0df8a` (2026-12-04), with the same machine, Python and script: [2026-12-04-1d0df8a-django-6.1.json](2026-12-04-1d0df8a-django-6.1.json). It is the first run after plain template names started loading natively on Django 6.0 and later (#449).

| Scenario | Django | Rusty | Rusty vs Django |
|---|---:|---:|---:|
| **Warm, cached loader** | | | |
| tiny template | 5.2 | 0.9 | 5.89× |
| table with filters | 5,819.5 | 367.7 | 15.82× |
| inheritance and includes | 187.6 | 18.6 | 10.08× |
| model-style objects | 1,667.0 | 141.8 | 11.75× |
| tiny template, 30 context keys | 5.2 | 0.8 | 6.28× |
| tiny template, 100 context keys | 5.2 | 0.8 | 6.22× |
| tiny template, 500 context keys | 5.2 | 0.8 | 6.26× |
| urlize on email addresses | 2,878.2 | 148.9 | 19.33× |
| custom simple_tag per row | 334.1 | 45.7 | 7.31× |
| custom filter per row | 345.2 | 48.7 | 7.08× |
| mixed template | 1,994.1 | 276.0 | 7.23× |
| **Load and render, no cached loader** | | | |
| table with filters | 5,958.3 | 391.0 | 15.24× |
| inheritance and includes | 429.8 | 85.3 | 5.04× |
| mixed template | 2,077.8 | 415.9 | 5.0× |
| **Compile only, no cached loader** | | | |
| tiny template | 9.7 | 0.9 | 10.86× |
| table with filters | 108.4 | 5.3 | 20.6× |
| inheritance and includes | 50.6 | 3.4 | 14.88× |
| mixed template | 44.5 | 101.3 | 0.44× |
| **Warm, debug=True** | | | |
| table with filters | 5,807.4 | 348.7 | 16.65× |
| mixed template | 1,998.0 | 271.6 | 7.36× |

The results are close to the Django 5.2 run, with one exception. Compiling the mixed template, whose custom tag isn't marked as an isolated compiler, takes about twice as long as on 5.2, so Django is more than twice as fast there (#455).

## 2026.12.3

The published PyPI wheel on Python 3.14.8 and Django 6.1.4, on an Apple M2 Pro, measured 2026-12-29 with the default 50 calls and 7 repeats. The setup differs from the earlier runs, so don't read small differences from them as changes in Rusty. A second run gave speedups within about 6% of these.

| Scenario | Django | Rusty | Rusty vs Django |
|---|---:|---:|---:|
| **Warm, cached loader** | | | |
| tiny template | 5.0 | 0.8 | 6.12× |
| table with filters | 5,602.5 | 345.4 | 16.22× |
| inheritance and includes | 186.8 | 18.6 | 10.03× |
| model-style objects | 1,611.4 | 133.5 | 12.07× |
| tiny template, 30 context keys | 5.0 | 0.8 | 6.14× |
| tiny template, 100 context keys | 5.0 | 0.8 | 6.27× |
| tiny template, 500 context keys | 5.0 | 0.8 | 6.5× |
| urlize on email addresses | 2,714.4 | 143.3 | 18.94× |
| custom simple_tag per row | 325.5 | 45.9 | 7.09× |
| custom filter per row | 339.0 | 45.5 | 7.44× |
| skipped custom node | 6.4 | 0.7 | 8.71× |
| mixed loop with include | 1,201.8 | 90.7 | 13.25× |
| mixed assignments | 165.7 | 48.1 | 3.44× |
| mixed template | 1,995.7 | 194.7 | 10.25× |
| filters on blank values and objects | 3,774.4 | 290.2 | 13.01× |
| filters on a lazy iterable | 317.4 | 28.3 | 11.22× |
| HTML truncation | 8,611.1 | 596.2 | 14.44× |
| mixed template with built-in tags | 1,604.3 | 226.6 | 7.08× |
| isolated custom tag | 1,282.2 | 124.6 | 10.29× |
| **Load and render, no cached loader** | | | |
| table with filters | 5,553.8 | 351.7 | 15.79× |
| inheritance and includes | 405.6 | 78.0 | 5.2× |
| mixed template | 1,990.0 | 225.8 | 8.81× |
| **Compile only, no cached loader** | | | |
| tiny template | 9.5 | 0.9 | 10.88× |
| table with filters | 113.1 | 5.0 | 22.6× |
| inheritance and includes | 52.1 | 3.2 | 16.31× |
| mixed template | 49.1 | 27.0 | 1.82× |
| **Warm, debug=True** | | | |
| table with filters | 5,358.4 | 328.2 | 16.33× |
| mixed template | 1,891.4 | 179.9 | 10.52× |

Rusty is faster in every scenario, including compiling the mixed template. These scenarios don't cover long non-ASCII text, which 2026.12.3 renders slower than Django ([#537](https://github.com/jefftriplett/django-rusty-templates-agentic/pull/537)).

The [realistic page](../realistic-page/2026.12.3.json) from `scripts/benchmark_realistic_page.py`, on the same setup, took 2,544 µs with Django and 223 µs with Rusty (11.4×).

## Adding a run

1. Build a release extension: `uv run maturin develop --release`. The `rusty_version` field of a `main` run comes from the local environment's package metadata, which an editable rebuild doesn't refresh, so identify such a run by its commit.
2. Run `uv run python scripts/benchmark_summary.py --json-output docs/benchmarks/summary/<name>.json` on a quiet machine. Name the file after the release, or after the date and commit for an unreleased `main`.
3. Add the run to the table above and update the comparison.

To measure another Django series, add `--with "django>=6.1,<6.2"` (for example) to `uv run` and put the series in the file name.

To measure an older commit, build it in a separate worktree and run the current script with that worktree's interpreter, so both runs use the same scenarios.
