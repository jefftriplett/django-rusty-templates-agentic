# Django filter and tag audit

Audited the Python extension at `cfc4da0` on 2026-12-12. The browser build has different coverage. A native parse can still invoke a Django filter, Python node, helper or service at render time.

## Measured handoffs

The unchanged upstream template, loader, admin, contrib and applicable CSP tests passed on Python 3.13.16. The counters cover the runner's main thread. They count calls, so a loop can contribute many calls from one template.

| Django checkout | Passed | Filter dispatches | Whole Django filter calls | Django querystring calls |
|---|---:|---:|---:|---:|
| 5.2 `cae7247` | 4,448 | 210,366 | 117 | 42 |
| 6.0 `52e5ba1` | 4,607 | 212,869 | 112 | 144 |
| 6.1 `6a3b3ca` | 4,794 | 231,929 | 115 | 144 |
| 6.2 development `dab0a5c` | 4,810 | 232,639 | 115 | 144 |
| Total | 18,659 | 887,803 | 459 | 474 |

The 459 recorded calls were `naturaltime` (224), `intcomma` (71), `time` (48), `intword` (32), `date` (24), `truncatechars` (24), `admin_urlquote` (20), `naturalday` (8) and `ordinal` (8). This workload includes mocks and unusual inputs. The ratio of calls to dispatches is about 0.052%. It does not measure time in Python or predict traffic in an application.

Each series recorded 46 full Django parser calls across 19 tests. These use custom tag compilers such as `echo`, `bad_tag`, a counter and `count_render`. See the [per-test parser allowlist](../scripts/django_fallback_allowlist.txt). Individual render fallbacks do not imply a template was parsed by Django.

## Stock filters

A smoke comparison of all 57 built-in filters with one ordinary input each matched Django on all four series. None of those inputs called a whole Django filter. The [dispatcher](../src/parse/filter.rs) and [render implementations](../src/render/filters/) show 32 filters with conditional whole-filter paths. Examples below assume stock registrations. A replacement supplied by a library can use Python regardless of the input.

| Filters | Examples of what can trigger Django |
|---|---|
| `title`, `phone2numeric` | Unmatched title mappings such as Greek iota subscripts, or non-ASCII telephone text |
| `center`, `ljust`, `rjust` | Widths outside the supported integer path or above 1,048,576. The whole-filter path for `center` applies on Django 6+ |
| `pluralize`, `stringformat` | Unsupported count or suffix types, format flags, conversions or values |
| `urlencode`, `urlize`, `urlizetrunc` | Non-ASCII safe-character arguments for `urlencode`, custom string subclasses for link filters or unsupported truncation arguments |
| `striptags`, `truncatechars`, `truncatewords`, `truncatechars_html`, `truncatewords_html` | Unsupported text or length arguments, comments and ambiguous markup. Character truncation can delegate just the truncation step |
| `date`, `time`, `timesince`, `timeuntil` | Unsupported values, comparison dates, format types or timezone behavior |
| `filesizeformat`, `floatformat`, `get_digit` | Custom conversions, large sizes with uncertain rounding, precision over 200, or a position pointing at a minus sign |
| `dictsort`, `dictsortreversed` | Private paths, numeric strings and unsupported index arguments |
| `join`, `slice`, `unordered_list` | Custom separators, unsupported slice arguments, list subclasses or nested generators |
| `escapeseq`, `safeseq` | Values outside the supported iterable path, including missing inputs |
| `json_script` | Timedeltas, aware times, custom subclasses and unsupported key types |
| `random`, `pprint` | Strings for `random` and safe values for `pprint` |

The other 25 have no direct whole-filter fallback in the stock native renderer. They are `add`, `addslashes`, `capfirst`, `cut`, `default`, `default_if_none`, `divisibleby`, `escape`, `escapejs`, `first`, `force_escape`, `iriencode`, `last`, `length`, `linebreaks`, `linebreaksbr`, `linenumbers`, `lower`, `make_list`, `safe`, `slugify`, `upper`, `wordcount`, `wordwrap` and `yesno`. They can still invoke Python object methods or helpers.

**Helper calls.** A bare Unicode domain or a bracketed link can delegate one word to Django's URLizer. HTML character truncation can call `Truncator.chars`, and date formatting can use Django's formatter. Python's `sorted` handles difficult comparisons such as NaN or very large integers mixed with floats. Normal sequence selection and pretty printing use Python's `random.choice` and `pprint.pformat`.

**Loaded libraries.** The six humanize filters, the two localization filters, the three timezone filters and the four language metadata filters have guarded Django paths. Examples include an explicit argument to `intcomma`, a patched clock for `naturaltime`, subclasses, unsupported time zones and unknown language codes. Stock `admin_urlname` and `admin_urlquote` have native paths. Custom key types can send `admin_urlquote` to Django. Other admin filters such as `cell_count` are Python callbacks.

## Template tags

| Tags | What runs in Python |
|---|---|
| `debug` | Rust invokes Django's `DebugNode.render` directly. This call is absent from the tag counter |
| `csp_nonce_attr` (6.1+) | Django's tag function runs as a simple-tag callback |
| `querystring` | Django handles positional mappings, live Django contexts, nonstandard request data, unsupported encodings and complex values. A standard UTF-8 request with supported keyword updates has a Rust path |
| `regroup` | Rust groups the items. A live context or complex expression can use Django's expression resolution |
| `url`, `static`, `cache`, `translate`, `blocktranslate` and aliases | Rust controls rendering and uses Django's resolver, storage, cache and translation services. Language and timezone overrides also use Django services |
| `get_admin_log`, `get_flatpages` | Rust recognizes the tag and invokes Django's token compiler and Python node. These calls bypass the full-parser and tag counters |
| Admin inclusion tags, `paginator_number`, `admin_list_filter`, `add_preserved_filters` | Python functions run under Rust dispatch, including permission checks and database work |
| Custom tags | Simple, simple-block and inclusion tags call Python. Unmarked custom compilers normally trigger Django parsing. Isolated compilers can leave the surrounding template in Rust |

Rust builds the `csrf_token` input from the context. Django can supply the token through a context processor. Ordinary `for`, `if`, `with`, `include`, `extends` and `block` do not inherently require Django parsing. Their contents or referenced templates may still call Python.

The [tag renderer](../src/render/tags.rs), [stock nodes](../src/render/stock.rs) and [stock compiler mapping](../src/parse/stock.rs) cover calls outside the counters. A Python call trace confirmed `DebugNode.render`, positional `querystring` and the 6.1+ CSP callback.

## Reproduce

After building the extension and compiling translations, run the following from the repository root. Omit explicit test labels to retain Django's full default suite, including `template_tests` and `template_loader`.

```sh
for series in 5.2 6.0 6.1 6.2; do
  uv run python scripts/run_django_test_suite.py --django-version "$series" \
    --capture-fallbacks --json-output "results-$series.json"
done
uv run python scripts/profile_filter_handoffs.py --number 1 --repeat 1
uv run python scripts/profile_admin_render.py
```

Use `--django-checkout` with a pristine checkout of the indicated revision for a pinned comparison. Inspect `runtime_handoffs` in each results file. These counters omit calls inside Django's own nodes and some lower-level Python operations.
