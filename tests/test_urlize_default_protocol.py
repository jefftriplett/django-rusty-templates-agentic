"""`urlize` links without a scheme (#460). From Django 6.0 they follow
`URLIZE_ASSUME_HTTPS`, and Django warns while it is off. Rusty builds these
links itself and gives the same warning from the same place."""

import warnings

import django
import pytest
from django.template import engines
from django.test import override_settings
from django.utils.safestring import mark_safe

TEXTS = [
    "see www.example.com now",
    "example.com and example.org, then example.com again",
    "www.example.com/path?a=1&b=2 (www.example.net).",
    "mail me@example.com or visit https://example.com/x",
    "www.example.com www.example.com www.example.com",
    "nothing to link here",
    "<b>www.example.com</b> & co",
    "www.exämple.com and www.example.com",
    "www.例子.com/東京?q=é&amp;x=1 www.例子.com/東京?q=é&amp;x=1",
]

SOURCES = [
    "{{ text|urlize }}",
    "{{ text|urlizetrunc:8 }}",
    "{% autoescape off %}{{ text|urlize }}{% endautoescape %}",
    "{% for item in items %}{{ text|urlize }}{% endfor %}",
]


def render(engine, source, text):
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        output = engine.from_string(source).render({"text": text, "items": [1, 2]})
    return output, [
        (item.category, str(item.message), item.filename, item.lineno)
        for item in caught
    ]


@pytest.mark.parametrize("source", SOURCES)
@pytest.mark.parametrize("text", [*TEXTS, mark_safe(TEXTS[6])])
def test_links_and_warnings_match_django(text, source):
    expected = render(engines["django"], source, text)
    assert render(engines["rusty"], source, text) == expected


@pytest.mark.skipif(django.VERSION < (6, 0), reason="Django 6.0 added the setting")
@pytest.mark.parametrize("text", TEXTS)
def test_assume_https_gives_https_without_warning(text):
    source = "{{ text|urlize }}"
    with override_settings(URLIZE_ASSUME_HTTPS=True):
        expected = render(engines["django"], source, text)
        assert render(engines["rusty"], source, text) == expected
    assert expected[1] == []


@pytest.mark.skipif(django.VERSION < (6, 0), reason="Django 6.0 added the warning")
def test_warning_is_an_error_when_filters_say_so():
    from django.utils.deprecation import RemovedInDjango2028Warning

    template = engines["rusty"].from_string("{{ text|urlize }}")
    with warnings.catch_warnings():
        warnings.simplefilter("error")
        with pytest.raises(RemovedInDjango2028Warning):
            template.render({"text": "www.example.com"})
