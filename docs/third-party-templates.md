# Third-party template libraries

Run the survey in an environment with the Rust extension and the packages
installed. The default command calls `explain_template()` without running
custom tag compilers. It reports the first boundary in each template.

```bash
python scripts/survey_templates.py crispy_forms crispy_bootstrap5
```

Add `--compile` to compile each named template and count actual parser calls.
Use this mode only with trusted packages because it executes their compilers.
The JSON output includes the inspection and compilation results separately.
Each app uses a separate in-memory loader so matching filenames in other apps
cannot mask its templates.

```bash
python scripts/survey_templates.py --compile --json forms.json \
    crispy_forms crispy_bootstrap5 widget_tweaks compressor
python scripts/survey_templates.py --compile --json toolbar.json debug_toolbar
python scripts/survey_templates.py --compile --json accounts.json \
    --setting "MIDDLEWARE=['allauth.account.middleware.AccountMiddleware']" \
    allauth allauth.account allauth.socialaccount allauth.mfa allauth.usersessions
python scripts/survey_templates.py --compile --json wagtail.json \
    --extra-app modelcluster --extra-app taggit \
    wagtail wagtail.admin wagtail.users wagtail.images wagtail.documents \
    wagtail.snippets wagtail.sites wagtail.embeds wagtail.search \
    wagtail.contrib.forms wagtail.contrib.redirects
```

## December 2026 results

Python 3.13.16, Django 5.2.20, with the custom body changes in [#510](https://github.com/jefftriplett/django-rusty-templates-agentic/pull/510).
All 784 files compiled. Static inspection reported 174 hybrid templates.
During actual compilation, none of these files used Django’s full parser.

| Package | Version | Templates | Hybrid on inspection | Custom compiler calls | Full Django parses |
|---|---|---:|---:|---:|---:|
| django-crispy-forms + crispy-bootstrap5 | 2.7 / 2026.9 | 42 | 11 | 30 | 0 |
| django-allauth | 65.23.1 | 171 | 74 | 457 | 0 |
| Wagtail | 8.1.1 | 538 | 89 | 157 | 0 |
| django-debug-toolbar | 9.0.0 | 27 | 0 | 0 | 0 |
| django-compressor | 4.7.0 | 6 | 0 | 0 | 0 |
| django-widget-tweaks | 1.6.0 | 0 | 0 | 0 | 0 |

A template can call several custom compilers while Rust parses the rest.
The measured columns count calls. The first four columns of the command’s
summary count templates. A failed compilation has its own error entry.

The survey does not render templates. Separate output comparisons with Django
covered the crispy filter and tag on a form with text, checkbox and radio
fields, widget-tweaks’ `render_field`, an allauth button and a Wagtail
`fragment` containing escaped text. All five matched after the
[fragment escaping fix](https://github.com/jefftriplett/django-rusty-templates-agentic/issues/511).
See [custom tag compilers](../README.md#custom-tag-compilers) for the current API.
