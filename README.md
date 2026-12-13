# Django Rusty Templates (Agentic)

Django Rusty Templates (Agentic) is a fork of [Lily's Django Rusty Templates library](https://github.com/LilyFirefly/django-rusty-templates), an experimental reimplementation of Django's templating language in Rust. This fork began as an agentic attempt to try out the idea, exploring compatibility, performance, and shared server/browser templates.

The distribution is named `django-rusty-templates-agentic` to respect the original project's PyPI namespace. It is intended as a drop-in replacement while upstream develops: Python imports remain `django_rusty_templates`, and the Django backend remains `django_rusty_templates.RustyTemplates`. Lily and the upstream contributors retain credit for the original library; see [LICENSE](LICENSE).

Template compatibility is tested against Django 5.2, 6.0, 6.1, and the development version (Django's `main` branch, which will become 6.2). Django 6 requires Python 3.12 or newer. Supported templates, including `extends` and `block`, compile and execute inheritance in Rust in both debug modes. Rust manages block overrides, `block.super`, inheritance history, render state, and block scopes; ordinary variables read native context storage. Python contexts are exported at callback, signal, loader, and unsupported-template boundaries. A compatibility bridge preserves mixed native/custom-template inheritance. Partial templates and fully custom Python tag compilers use Django's parser/node interoperability layer. In both debug modes, mixed templates compile supported loops, conditions, variables, includes, URLs and standard helper tags into Rust regions. Opaque custom nodes execute against the original live Django Context at explicit AST boundaries; mixed inheritance keeps its Django block protocol. In debug mode, errors inside a region report the failing token of the full template, as Django does. On the development version, `{% now %}` format variables and filters also render natively. Block tags can span several lines there too, as Django 6.2 allows, and the transitional `allow_multiline_tags` engine option turns that off. See [CONTRIBUTING.md](CONTRIBUTING.md) for local conformance checks.

To measure inheritance compilation separately from warm rendering and uncached loading plus rendering, run `uv run maturin develop --release` followed by `uv run python scripts/benchmark_inheritance.py`. The benchmark checks output equality and compares Django, native compilation, and the hybrid parser path on a synthetic template; it does not measure application request latency.

## Goals

* 100% compatibility of rendered output.
* Error reporting that is at least as useful as Django's errors.
* Improved performance over Django's pure Python implementation.

## Versioning

Releases use calendar versioning: `YYYY.MM.INCR`, with the increment starting at `1` each month. The current package version is `2026.12.1`.

To release, run `just release-prepare` from a clean `main` checkout. It uses
[bumpver](https://github.com/mbarkhau/bumpver) to pick the next version, updates
`bumpver.toml`, `Cargo.toml`, `Cargo.lock`, and this version notice, commits the
bump on a release branch, pushes it, and opens a PR. Extra arguments go to
`bumpver update`; for example, `just release-prepare --set-version 2026.11.1`.
Once the PR passes checks and is merged, switch to `main` and run `just release`.
This pulls the merged version and pushes an annotated tag, triggering the wheel
builds and PyPI publishing in GitHub Actions. Check the **Build wheels** workflow
for completion.

## Installation

Install the published package from [PyPI](https://pypi.org/project/django-rusty-templates-agentic/).

With [uv](https://docs.astral.sh/uv/), create a virtual environment if you don't already have one, then install:

```sh
uv venv
uv pip install django-rusty-templates-agentic
```

Or with pip in your Python environment:

```sh
pip install django-rusty-templates-agentic
```

Because both distributions provide the same Python package, uninstall the original before installing this fork in an existing environment:

```sh
uv pip uninstall django-rusty-templates
uv pip install django-rusty-templates-agentic
```

Or with pip:

```sh
pip uninstall django-rusty-templates
pip install django-rusty-templates-agentic
```

For a source installation from GitHub:

```sh
uv pip install git+https://github.com/jefftriplett/django-rusty-templates-agentic.git
```

Or with pip:

```sh
pip install git+https://github.com/jefftriplett/django-rusty-templates-agentic.git
```

Or install from a local checkout:

```sh
git clone https://github.com/jefftriplett/django-rusty-templates-agentic.git
cd django-rusty-templates-agentic
```

Then run `uv pip install .` (after `uv venv` if needed) or `pip install .`.

Prebuilt wheels are used when available for your platform and Python version. Installing from a source distribution or checkout requires a [Rust compiler](https://rustup.rs/). To switch back to upstream, uninstall `django-rusty-templates-agentic` before installing the original distribution. Your imports and backend setting stay the same.

## Usage

Add an entry to your [`TEMPLATES` setting](https://docs.djangoproject.com/en/5.2/ref/settings/#std-setting-TEMPLATES) with `"BACKEND"` set to `"django_rusty_templates.RustyTemplates"`:

```python
TEMPLATES = [
    {
        "BACKEND": "django_rusty_templates.RustyTemplates",
        ... # Other configuration options
    },
]
```

### What is ported

**Ported to Rust:**

* **Built-in tags.** All of Django's built-in tags (`defaulttags` and `loader_tags`), including `querystring`, `partialdef` and `partial` on the Django versions that have them.
* **Built-in filters.** All 57 of Django's built-in filters.
* **Template loaders.** Custom Django loaders can supply templates through `get_template_sources()` and `get_contents()`, including inside the cached loader. Rust compiles the returned source. Loader classes that only implement a custom `get_template()` need the source methods to work with this engine.
* **Stock libraries.** The tags from `{% load i18n %}`, `{% load l10n %}`, `{% load tz %}`, `{% load static %}` and `{% load cache %}`, and the filters from `{% load l10n %}` (`localize`, `unlocalize`), `{% load tz %}` (`localtime`, `utc`, `timezone`), `{% load i18n %}` (`language_name`, `language_name_local`, `language_name_translated`, `language_bidi`) and all of `{% load humanize %}` (`intcomma`, `intword`, `ordinal`, `apnumber`, `naturalday`, `naturaltime`). The admin URL filters `admin_urlname` and `admin_urlquote` handle common model names and primary keys in Rust. A library that registers its own filters under these names keeps them.
* **Admin and flatpages tags.** The admin's inclusion tags (`submit_row`, `result_list`, `pagination`, `admin_actions`, the object tools and the rest), `get_admin_log` and `get_flatpages` compile natively, so the admin's change form, change list and index pages no longer fall back to Django's parser. Their functions and queries still run in Python, with the live context.

See [Inspecting templates](#inspecting-templates) for parser decisions and the [filter and tag audit](docs/filter-tag-audit.md) for runtime fallbacks measured across Django 5.2 through 6.2 development.

**Not ported.** These run Django's Python code for every call:

| Library | Filters and tags | Notes |
|---|---|---|
| `django.contrib` | Admin simple tags and filters such as `cell_count` | The two stock admin URL filters have native paths. See [Django contrib apps](#django-contrib-apps). |
| Your project | Custom filters and tags | See below. |

Custom filters run in Python and are called as Django calls them: `is_safe`, `needs_autoescape` and `expects_localtime` are honoured, and quoted string arguments arrive as `SafeString`. `simple_tag` and `inclusion_tag` tags are called from Rust. Custom compilers normally trigger hybrid parsing. [Isolated compilers](#isolating-custom-tag-compilers) let Rust keep parsing the surrounding template.

**Native parsing with Django calls.** These tags use Django services or Python implementations during rendering.

* `url` uses the URL resolver, `static` storage, `cache` the cache, and `translate`/`blocktranslate` translations.
* `debug` calls Django’s `DebugNode.render`. `csp_nonce_attr` (Django 6.1+) calls Django’s tag function. `querystring` handles standard UTF-8 QueryDicts and Django 6 plain dictionaries in Rust. It delegates implicit live contexts, custom mappings and unsupported values or encodings to Django.

**Ported, with fallbacks for unusual input.** Some built-in filters hand only that input to Django, where Python or Django behave differently between versions:

* `title` handles contextual Greek sigma, sharp s, Latin titlecase digraphs and Latin and Armenian ligatures in Rust. Greek iota subscript mappings and some other Unicode case mappings still use Django.
* `urlize` and `urlizetrunc`: bare Unicode domains, Unicode email addresses, hosts requiring Unicode normalization, and links with `[` or `]` still use Django. Rust handles common multilingual HTTP(S) and `www.` links.
* `truncatechars_html` and `truncatewords_html` use Django for comments, `<script>`-like elements, a bare `<`, a `<` inside an attribute value, numeric references to control characters and unfinished `&` references. A quoted `>` in an attribute is handled in Rust.
* `striptags`: HTML with comments, `<script>`-like elements, loosely formed tags, or a reference without its `;`.
* `json_script`: `timedelta`s, aware `time`s, subclasses of the JSON types and keys that aren't strings or ints.
* `stringformat`: flags and conversions beyond `s d i x X o f F e E`, and values other than numbers, strings, `Decimal`s and objects printed with `%s`.
* `floatformat`: values that aren't plain numbers or decimal strings, and precisions above 200.
* `dictsort` and `dictsortreversed` use Django for private paths, numeric strings and index arguments outside the signed 64-bit range. Rust sorts arbitrary-size integer keys. Python handles comparisons involving NaN, custom objects or floats mixed with integers outside ±2⁵³.
* `unordered_list` uses Django for nested generators and list subclasses.
* `date`, `time` and the date formatter: values that aren't `date`, `time` or `datetime` objects (an empty string and `None` are native), and time zones other than `datetime.timezone` and `ZoneInfo`.
* Printing values (`{{ value }}`): non-finite or very long `Decimal`s, exponent values beyond Django's 200-digit fixed-point limit, and subclasses of `int`, `float`, `Decimal`, `date`, `time` and `datetime`.
* `localize` and `unlocalize`: the same numbers, `str` subclasses, and `unlocalize` of dates.
* `localtime`, `utc` and `timezone`: `datetime` subclasses and tzinfos without an offset.
* The `humanize` filters: unsupported subclasses, non-boolean localization arguments to `intcomma`, `intword` above 2⁵³, and replacements for the humanize clock that are outside the `datetime` class hierarchy.
* `language_name*` and `language_bidi`: codes that aren't plain strings, and codes `get_language_info` rejects.

Missing variables, `None`, QuerySets, generators, model instances, lazy translations and `Decimal`s don't count as unusual: the filters that accept them handle them in Rust.

The WebAssembly engine supports a smaller subset; see [its documentation](dtl-browser/README.md).

### Django contrib apps

Every template that ships with `django.contrib` and `django.forms` compiles natively, without falling back to Django's parser. Some of their tags and filters still call Python.

| App | Rusty support | Checked with Django's tests |
|---|---|---|
| `admin` | All templates native. The inclusion tags and `get_admin_log` execute Python functions or nodes. `add_preserved_filters`, `paginator_number`, `admin_list_filter` and `cell_count` also call Python. Rust handles common `admin_urlname` and `admin_urlquote` calls ([#492](https://github.com/jefftriplett/django-rusty-templates-agentic/pull/492)). | `admin_views`, `admin_changelist`, `admin_inlines`, `admin_widgets`, `admin_filters`, `admin_utils` |
| `admindocs` | All templates native. | `admin_docs` |
| `auth` | All templates native. | `auth_tests` |
| `flatpages` | Rust recognizes `get_flatpages` and calls Django’s compiler and node. | `flatpages_tests` |
| `humanize` | All six filters native. | `humanize_tests` |
| `sitemaps` | All templates native. | `sitemaps_tests` |
| `syndication` | Feed title and description templates render with Rusty. | `syndication_tests` |
| `messages` | No templates or tags; the context processor works. | `messages_tests` |
| `django.forms` | All form and widget templates native. | `forms_tests` |
| `gis`, `postgres` | Their widget templates compile natively, but nothing has rendered them yet. Their test suites need GDAL and PostgreSQL. | Not yet |
| `contenttypes`, `redirects`, `sessions`, `sites`, `staticfiles` | No templates or template tags. `{% static %}` comes from `django.templatetags.static` and is native. | `contenttypes_tests`, `redirects_tests`, `sites_tests`, `staticfiles_tests` |

With Rusty swapped in, these suites pass on Django 5.2, 6.0, 6.1 and 6.2, apart from the Python 3.15 annotation errors on 5.2 and 6.0 ([#59](https://github.com/jefftriplett/django-rusty-templates-agentic/issues/59)). To run them along with the template suites:

```bash
uv run scripts/run_django_test_suite.py --django-version 5.2
```

The runner includes these suites by default, so CI runs them on every pull request.

## WebAssembly for JavaScript clients

This fork also includes an experimental WebAssembly (Wasm) version for JavaScript clients. Templates render directly in the browser using the `BrowserEngine` JavaScript API, with JSON context data and support for variables, selected filters, conditionals, loops, includes, and inheritance.

The browser engine and the opt-in Python `PortableEngine` share the same Rust parser and renderer, allowing supported templates to run unchanged on both the server and client. The Wasm version supports a subset of Django's template language; the existing `RustyTemplates` backend retains its full Django implementation.

See the [WebAssembly documentation](dtl-browser/README.md) for build instructions, the JavaScript API, a working demo, and the supported features and limitations.

## Contributing

Django Rusty Templates (Agentic) is open to contributions. These can come in many forms:

* Implementing missing features, such as filters and tags built into Django.
* Reporting bugs where Django Rusty Templates gives the wrong result.
* Adding new test cases to ensure Django Rusty Templates behaves the same as Django.
* Adding benchmarks to track performance.
* Refactoring for readability or performance.

For detailed instructions on setting up your development environment and contributing to the project, please see [CONTRIBUTING.md](CONTRIBUTING.md).

### Benchmarks

In the bundled benchmarks, a realistic page (`extends`, 25 included cards, i18n tags, a request and context processors) renders 7.2× faster than Django, a 200-row table with built-in filters 13×, and templates compile 8–20× faster. Custom tags and filters run in Python, so templates that lean on them gain less, and compiling a template with a custom compiled tag is slower than Django. For an overview of where Rusty is faster, where it isn't, and what that means for request times, see [What to expect](docs/benchmarks/what-to-expect.md). A plain `dict` context is read lazily, so keys a template never reads cost almost nothing. `uv run python scripts/benchmark_summary.py --json-output summary.json` runs its scenarios through both Django backends. The scripts below measure individual mechanisms.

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

### Inspecting templates

`engine.explain_template(source, template_name=None)` reports `mode` (`native`, `hybrid`, or
`unsupported`) and the first native compilation blocker. For a tag blocker it
includes `reason`, the complete `tag` token, its UTF-8 byte `span` (start, length),
and its one-based `line`. Version-specific variable syntax reports no tag
location. Inspection loads tag libraries but does not compile a Python fallback
tree or render the template; a native report does not imply zero Python callbacks.

To survey every template an installed package ships, and the tags that would
make your templates fall back, see
[Third-party template libraries](docs/third-party-templates.md). It has results
for crispy-forms, allauth, Wagtail, debug-toolbar, compressor and widget-tweaks.

Mixed templates expose the original nodes through `template.nodelist` for Django
inspection and direct indexing. `template.nodelist.rendering_nodes` contains the
compiled runtime regions. Inspecting Python nodes does not mean their render
methods execute; the component regression tests disable those methods to verify
Rust dispatch. Region source spans preserve UTF-8 offsets without rewriting tags.

### Measuring Python fallbacks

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
| `parser` | Attempts to compile a full template with Django or invoke an isolated compiler. A failed isolation attempt can trigger both |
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

### Isolating custom tag compilers

Rust can keep the surrounding template native while Django compiles an opaque
custom tag and the body it consumes. A compiler can opt in with
`compile_tag.rusty_isolated_compiler = True` (set the attribute on the registered
compiler function, or on a callable compiler object). For example:

```python
@register.tag("card")
def compile_card(parser, token):
    body = parser.parse(("endcard",))
    parser.delete_first_token()
    return CardNode(body)

compile_card.rusty_isolated_compiler = True
```

A project can opt in tags from packages it doesn't control with the
`isolated_tags` engine option. It maps a library's load name (or a `builtins`
module path) to the tags to opt in, for that engine only:

```python
TEMPLATES = [
    {
        "BACKEND": "django_rusty_templates.RustyTemplates",
        "OPTIONS": {
            "isolated_tags": {
                "crispy_forms_tags": ["crispy"],
                "crispy_forms_field": ["crispy_field"],
                "crispy_forms_utils": ["specialspaceless"],
                "widget_tweaks": ["render_field"],
            },
        },
    },
]
```

The engine raises `ImproperlyConfigured` for a library or tag that doesn't
exist, so a typo or a renamed tag doesn't quietly fall back to Django's parser.
It also refuses tags whose compiler sets `rusty_requires_full_parser`.

Opt in only when the compiler uses the parser within its consumed span. The
adapter supports nested `parse()`, `compile_filter()`, `next_token()`,
`prepend_token()`, `delete_first_token()`, loaded tags and filters, custom parser
attributes, and `extra_data`. It preserves tokens, line numbers, DEBUG positions,
origin source names and template names, compiled node identities, and Django
context scopes during rendering.
Native nodes surrounding the custom span never enter Django's parser. A load
inside the opaque body also makes its filters available to following native
nodes. New or replacement custom compilers installed through `parser.tags` must
opt in too; registering an incompatible compiler raises a clear error instead
of rerunning the first compiler on the compatibility path.

Leave the compiler unannotated when it inspects prior native nodes, depends on
`command_stack` outside its own body, reads `parser.origin.loader`, rewrites
future tokens, returns inheritance
or `must_be_first` nodes, or changes how native built-in tags compile. The full
Django parser remains the default for such compilers. An opted-in tag works in
templates that use `extends`, `block`, `cycle` or partials, as long as its body
contains none of those tags. If its body does contain one, Django's parser
compiles the whole template instead, and the compiler runs a second time. Mixed opted-in and unannotated custom tags
are checked before compilation so the opted-in compiler isn't called twice.
`Engine.explain_template()` reports custom compiler boundaries without executing
compilers. Explicit `.nodelist` inspection of a complex template still parses a
separate Django tree and may invoke compilers again; its nodes are distinct from
the nodes used for rendering. Rendering never requests this inspection tree.

#### Trying every compiler: `"isolated_tags": "auto"`

Instead of listing tags, a project can ask the engine to try every custom
compiler as isolated:

```python
"OPTIONS": {"isolated_tags": "auto"},
```

It is off by default. With it, a compiler nobody opted in is watched while it
runs, and its template goes back to Django's parser when the compiler:

- reads `parser.command_stack`, which lacks the enclosing native block tags;
- reads `parser.origin.loader`;
- replaces `parser.tokens`, reorders it, adds a token of its own, or changes
  the contents of a token it leaves for the rest of the template;
- returns an `ExtendsNode`, a `BlockNode` or a `must_be_first` node, or calls
  Django's `block` or `cycle` compiler under another tag name;
- registers a compiler under a built-in tag's name, or one that sets
  `rusty_requires_full_parser`.

A template that uses a tag whose compiler sets `rusty_requires_full_parser`
isn't tried at all.

When a custom compiler changes the token stream, Rusty keeps the parsed nodes
so recompiling from the original text cannot undo the edit. A compiler can
also read the selected loader through `parser.origin.loader`.

Going back to Django's parser compiles the template again, so every custom
compiler that already ran for it runs a second time. A compiler that counts its
calls or fills a registry at compile time will see both. The watch can't see a
compiler that learns about the rest of the template some other way, such as a
module-level variable set by an earlier tag, and it checks compilation only: a
tag whose node renders differently outside Django's parser isn't detected.
Compare your pages with and without the option before relying on it.
`scripts/survey_templates.py --try-auto` reports which of a package's
templates stay native with it.

