# Django Rusty Templates (Agentic)

[![PyPI](https://img.shields.io/pypi/v/django-rusty-templates-agentic)](https://pypi.org/project/django-rusty-templates-agentic/)

> [!TIP]
> **This project exists because of [Lily Foote](https://github.com/LilyFirefly).** Lily created the original [Django Rusty Templates](https://github.com/LilyFirefly/django-rusty-templates), and this is a fork of that work. Thank you, Lily! Please report problems with this fork [here](https://github.com/jefftriplett/django-rusty-templates-agentic/issues), not to the original project.

**Django's template language, rendered in Rust.** Change one setting and keep your templates. In our benchmarks, warm renders are 3–19× faster than Django's, with identical output.

| Warm render | Django | Rusty | Speedup |
|---|---:|---:|---:|
| Realistic page: `extends`, 25 included cards, i18n, a request and 7 context processors | 2,544 µs | 223 µs | **11.4×** |
| Table: 200 rows with built-in filters | 5,603 µs | 345 µs | **16.2×** |
| Inheritance: `extends`, `block.super`, 20 includes | 187 µs | 18.6 µs | **10.0×** |
| 200 Python objects: properties, methods, related attributes | 1,611 µs | 134 µs | **12.1×** |
| 200 rows of filters after a custom tag | 1,996 µs | 195 µs | **10.2×** |
| A custom `simple_tag` on each of 200 rows | 326 µs | 45.9 µs | **7.1×** |
| `regroup` and `firstof` after a custom tag | 166 µs | 48.1 µs | **3.4×** |
| Tiny template, two variables | 5.0 µs | 0.8 µs | **6.1×** |

| Compile | Django | Rusty | Speedup |
|---|---:|---:|---:|
| Table template | 113 µs | 5.0 µs | **22.6×** |
| Inheritance page | 52.1 µs | 3.2 µs | **16.3×** |
| Template with a custom compiled tag | 49.1 µs | 27.0 µs | **1.8×** |

<sub>Release 2026.12.3 from PyPI, Python 3.14, Django 6.1, Apple M2 Pro, cached loader for renders. Each benchmark checks that both engines give the same output before timing. [All results](https://github.com/jefftriplett/django-rusty-templates-agentic/blob/main/docs/benchmarks/summary/README.md#2026123) · [Run them yourself](https://github.com/jefftriplett/django-rusty-templates-agentic/blob/main/docs/benchmarks/running.md)</sub>

**These are template timings, not request timings.** Queries, views and middleware take as long as before. With templates 10× faster, a request that spends half its time rendering finishes 1.8× faster; one that spends 10% there finishes 1.1× faster. See [What to expect](https://github.com/jefftriplett/django-rusty-templates-agentic/blob/main/docs/benchmarks/what-to-expect.md).

## Install

```sh
uv add django-rusty-templates-agentic
```

Or:

```sh
pip install django-rusty-templates-agentic
```

Then change `BACKEND` in your [`TEMPLATES` setting](https://docs.djangoproject.com/en/stable/ref/settings/#templates) and leave the other options as they are:

```python
TEMPLATES = [
    {
        "BACKEND": "django_rusty_templates.RustyTemplates",
        # DIRS, APP_DIRS and OPTIONS stay the same
    },
]
```

To go back, restore `django.template.backends.django.DjangoTemplates`.

### Forms

Django renders `{{ form }}` with a [separate engine](https://docs.djangoproject.com/en/stable/ref/forms/renderers/), so forms stay on Django's until you also set:

```python
FORM_RENDERER = "django_rusty_templates.forms.RustyRenderer"
```

An 8-field form then renders about [3× faster](https://github.com/jefftriplett/django-rusty-templates-agentic/pull/528). The renderer finds the same templates as Django's default. If you already use Django's `TemplatesSetting` renderer, forms follow `TEMPLATES` and need no change.

### Requirements

- Python 3.11 or newer, and Django 5.2, 6.0 or 6.1. Django 6 needs Python 3.12 or newer. We also test against Django's development version (6.2).
- Prebuilt wheels cover CPython 3.11–3.15 on Linux, macOS (Apple Silicon) and 64-bit Windows, and PyPy 3.11 on Linux. Elsewhere, installing builds from source and needs a [Rust compiler](https://rustup.rs/).

### Switching from the original project

This fork and [django-rusty-templates](https://github.com/LilyFirefly/django-rusty-templates) provide the same Python package, so uninstall one before installing the other. Imports and settings stay the same.

```sh
pip uninstall django-rusty-templates
pip install django-rusty-templates-agentic
```

## What works

| | |
|---|---|
| Built-in tags and filters | All of them |
| `i18n`, `l10n`, `tz`, `static`, `cache`, `humanize` | All their tags and filters |
| Django's admin, auth and form templates | All compile in Rust |
| Your own tags and filters | Work unchanged. Their code runs in Python; Rust renders what's around them |
| Custom template loaders | Work if they provide `get_template_sources()` and `get_contents()` |

Some tags use Django services such as the URL resolver, and some filters hand unusual input to Django. [Compatibility](https://github.com/jefftriplett/django-rusty-templates-agentic/blob/main/docs/compatibility.md) lists each case.

We run Django's own template, admin, forms and contrib test suites against Rusty on every supported Django version.

## Limitations

- **Python code stays at Python speed.** Rusty calls your tags, filters and model methods faster, but doesn't speed up the work inside them.
- **Long non-ASCII text can be slower than Django in 2026.12.3.** This is fixed on `main` ([#537](https://github.com/jefftriplett/django-rusty-templates-agentic/pull/537), [#538](https://github.com/jefftriplett/django-rusty-templates-agentic/pull/538)) for the next release.
- **It's experimental.** If you find a template that renders differently from Django or slower, please [open an issue](https://github.com/jefftriplett/django-rusty-templates-agentic/issues).

## Is my template running in Rust?

```python
from django_rusty_templates import Engine

Engine().explain_template("{{ name|title }}")["mode"]  # "native"
```

`native` means Rust compiles the whole template, `hybrid` means it contains custom tags compiled in Python, and `unsupported` means Rust can't compile it. To count calls back into Python while rendering, use [`capture_fallbacks()`](https://github.com/jefftriplett/django-rusty-templates-agentic/blob/main/docs/fallbacks.md).

## Templates in the browser

An experimental WebAssembly build renders a subset of the template language in JavaScript, so the same template can run on the server and the client. See the [WebAssembly documentation](https://github.com/jefftriplett/django-rusty-templates-agentic/blob/main/dtl-browser/README.md).

## Documentation

- [Compatibility](https://github.com/jefftriplett/django-rusty-templates-agentic/blob/main/docs/compatibility.md): what runs in Rust, what calls Django, and how rendering works
- [Custom tag compilers](https://github.com/jefftriplett/django-rusty-templates-agentic/blob/main/docs/custom-tags.md): how your tags run, and upgrade notes
- [Inspecting templates and measuring fallbacks](https://github.com/jefftriplett/django-rusty-templates-agentic/blob/main/docs/fallbacks.md)
- [Third-party libraries](https://github.com/jefftriplett/django-rusty-templates-agentic/blob/main/docs/third-party-templates.md): crispy-forms, allauth, Wagtail and others
- [Changelog](https://github.com/jefftriplett/django-rusty-templates-agentic/blob/main/CHANGELOG.md). The current package version is `2026.12.3`.

## Contributing

Bug reports, compatibility tests, benchmarks and code are all welcome, including AI-assisted work ([policy](https://github.com/jefftriplett/django-rusty-templates-agentic/blob/main/AI_POLICY.md)). [CONTRIBUTING.md](https://github.com/jefftriplett/django-rusty-templates-agentic/blob/main/CONTRIBUTING.md) covers setup, tests and releases.

## Credits

This is a fork of [Django Rusty Templates](https://github.com/LilyFirefly/django-rusty-templates) by Lily Foote and its contributors, who created the original library. The fork began as an agentic experiment in compatibility, performance and shared server/browser templates. It has its own PyPI name to respect the original's.

[BSD-3-Clause](https://github.com/jefftriplett/django-rusty-templates-agentic/blob/main/LICENSE).
