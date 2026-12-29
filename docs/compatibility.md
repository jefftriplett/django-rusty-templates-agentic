# Compatibility

Template compatibility is tested against Django 5.2, 6.0, 6.1, and the development version (Django's `main` branch, which will become 6.2). Django 6 requires Python 3.12 or newer. See [CONTRIBUTING.md](../CONTRIBUTING.md) for local conformance checks.

## What is ported

**Ported to Rust:**

* **Built-in tags.** All of Django's built-in tags (`defaulttags` and `loader_tags`), including `querystring`, `partialdef` and `partial` on the Django versions that have them.
* **Built-in filters.** All 57 of Django's built-in filters.
* **Template loaders.** Custom Django loaders can supply templates through `get_template_sources()` and `get_contents()`, including inside the cached loader. Rust compiles the returned source. Loader classes that only implement a custom `get_template()` need the source methods to work with this engine.
* **Stock libraries.** The tags from `{% load i18n %}`, `{% load l10n %}`, `{% load tz %}`, `{% load static %}` and `{% load cache %}`, and the filters from `{% load l10n %}` (`localize`, `unlocalize`), `{% load tz %}` (`localtime`, `utc`, `timezone`), `{% load i18n %}` (`language_name`, `language_name_local`, `language_name_translated`, `language_bidi`) and all of `{% load humanize %}` (`intcomma`, `intword`, `ordinal`, `apnumber`, `naturalday`, `naturaltime`). The admin URL filters `admin_urlname` and `admin_urlquote` handle common model names and primary keys in Rust. A library that registers its own filters under these names keeps them.
* **Admin and flatpages tags.** The admin's inclusion tags (`submit_row`, `result_list`, `pagination`, `admin_actions`, the object tools and the rest), `get_admin_log` and `get_flatpages` compile natively, so the admin's change form, change list and index pages no longer fall back to Django's parser. Their functions and queries still run in Python, with the live context.

See [Inspecting templates](fallbacks.md#inspecting-templates) for parser decisions and the [filter and tag audit](filter-tag-audit.md) for runtime fallbacks measured across Django 5.2 through 6.2 development.

**Not ported.** These run Django's Python code for every call:

| Library | Filters and tags | Notes |
|---|---|---|
| `django.contrib` | Admin simple tags and filters such as `cell_count` | The two stock admin URL filters have native paths. See [Django contrib apps](#django-contrib-apps). |
| Your project | Custom filters and tags | See below. |

Custom filters run in Python and are called as Django calls them: `is_safe`, `needs_autoescape` and `expects_localtime` are honoured, and quoted string arguments arrive as `SafeString`. `simple_tag` and `inclusion_tag` tags are called from Rust. See [custom tag compilers](custom-tags.md) for the parser API and upgrade instructions.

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

The WebAssembly engine supports a smaller subset; see [its documentation](../dtl-browser/README.md).

## Django contrib apps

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

## How rendering works

Supported templates, including `extends` and `block`, compile and execute inheritance in Rust in both debug modes. Rust manages block overrides, `block.super`, inheritance history, render state, and block scopes; ordinary variables read native context storage. Python contexts are exported at callback, signal, loader, and unsupported-template boundaries. A compatibility bridge preserves mixed native/custom-template inheritance. Rust parses custom tag bodies by default and calls Python for the custom compiler and node. In both debug modes, mixed templates compile supported loops, conditions, variables, includes, URLs and standard helper tags into Rust regions. Opaque custom nodes execute against the original live Django Context at explicit AST boundaries; mixed inheritance keeps its Django block protocol. In debug mode, errors inside a region report the failing token of the full template, as Django does. On the development version, `{% now %}` format variables and filters also render natively. Block tags can span several lines there too, as Django 6.2 allows, and the transitional `allow_multiline_tags` engine option turns that off.
