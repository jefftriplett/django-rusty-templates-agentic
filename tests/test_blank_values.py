"""Missing variables, `None` and empty strings given to the date, number and
humanize filters (#457). Rusty answers these without calling Django's filter,
and each template renders what Django renders."""

from decimal import Decimal

import pytest
from django.template import engines
from django.utils import translation
from django.utils.functional import lazystr
from django.utils.safestring import mark_safe

MISSING = object()

VALUES = {
    "missing": MISSING,
    "none": None,
    "empty": "",
    "safe-empty": mark_safe(""),
    "lazy-empty": lazystr(""),
    "space": " ",
    "text": "abc",
    "zero": 0,
    "decimal": Decimal("1.5"),
}

FILTERS = [
    "date",
    "date:'Y'",
    "date:fmt",
    "time",
    "time:'H'",
    "floatformat",
    "floatformat:2",
    "floatformat:'-2'",
    "floatformat:'2g'",
    "floatformat:'u'",
    "floatformat:fmt",
    "filesizeformat",
    "intcomma",
    "ordinal",
    "apnumber",
    "intword",
    "naturaltime",
    "naturalday",
    "naturalday:'Y'",
]

SHAPES = [
    "{{ value|%s }}",
    "{% autoescape off %}{{ value|%s }}{% endautoescape %}",
    "{{ value|%s|default:'fallback' }}",
    "{{ value|%s|default_if_none:'fallback' }}",
    "{{ value|%s|length }}",
    "{% if value|%s is None %}none{% else %}other{% endif %}",
    "{{ value|%s|safe }}<{{ value|%s|add:'<' }}",
]


def outcome(engine, source, context):
    try:
        return engine.from_string(source).render(context)
    except Exception as error:  # noqa: BLE001
        # Rusty writes its own messages, so compare the type only.
        return type(error)


@pytest.mark.parametrize("shape", SHAPES)
@pytest.mark.parametrize("filter_text", FILTERS)
@pytest.mark.parametrize("name", VALUES)
@pytest.mark.parametrize("language", ["en", "de"])
def test_blank_values_match_django(language, name, filter_text, shape):
    source = "{% load humanize %}" + shape.replace("%s", filter_text)
    context = {"fmt": "1"}
    if VALUES[name] is not MISSING:
        context["value"] = VALUES[name]
    with translation.override(language):
        expected = outcome(engines["django"], source, dict(context))
        actual = outcome(engines["rusty"], source, dict(context))
    assert actual == expected


@pytest.mark.parametrize(
    ("source", "expected"),
    [
        ("{{ value|date }}", ""),
        ("{{ value|time:'H' }}", ""),
        ("{{ value|floatformat:2 }}", ""),
        ("{{ value|filesizeformat }}", "0\xa0bytes"),
        ("{% load humanize %}{{ value|intcomma }}", "None"),
        ("{% load humanize %}{{ value|ordinal }}", "None"),
        ("{% load humanize %}{{ value|naturaltime }}", "None"),
    ],
)
def test_none_gives_fixed_text(source, expected, assert_render):
    assert_render(source, {"value": None}, expected)
