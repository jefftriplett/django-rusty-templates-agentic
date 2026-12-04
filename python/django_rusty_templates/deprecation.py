"""Deprecation warnings Django gives from code that Rust has replaced."""

import warnings

from django.utils import html

_UNKNOWN = object()
_urlize_warning = _UNKNOWN


def urlize_default_protocol():
    """Warn as Django's `urlizer` does for a link it gives `http://`.

    From Django 6.0, a `www.` or bare-domain link made while
    `URLIZE_ASSUME_HTTPS` is off gets a deprecation warning. Django raises it
    from `Urlizer.handle_word` with `stacklevel=2`, which names a line of
    `django/utils/html.py`. Asking Django once gives that message, category
    and line for the installed version, and every later warning repeats them.
    """
    global _urlize_warning  # noqa: PLW0603
    if _urlize_warning is _UNKNOWN:
        with warnings.catch_warnings(record=True) as caught:
            warnings.simplefilter("always")
            html.urlizer("www.example.com")
        _urlize_warning = caught[0] if caught else None
    warning = _urlize_warning
    if warning is None:
        return
    # `module_globals` is left out: with it, every call looks the source line
    # up through the module's loader, which takes far longer than the link.
    warnings.warn_explicit(
        warning.message,
        warning.category,
        warning.filename,
        warning.lineno,
        module=html.__name__,
        registry=vars(html).setdefault("__warningregistry__", {}),
    )
