"""Small places that used to call Django where Rust now does the work (#462):
`{% debug %}` prints the context's layers, `naturalday` formats with a literal
argument, and `{% regroup %}` compiles a plain key without Django's parser.
Each template renders what Django renders."""

import datetime
import sys

import pytest
from django.template import defaultfilters, engines
from django.test import override_settings

CONTEXT = {
    "items": [1, 2],
    "pairs": [(1, 2)],
    "text": "<b>",
    "people": [
        {"name": "Ann", "city": {"name": "Oslo"}, "_hidden": 1, "2": "two"},
        {"name": "Bob", "city": {"name": "Oslo"}, "_hidden": 1, "2": "two"},
        {"name": "Cy", "city": {"name": "Rome"}, "_hidden": 2, "2": "two"},
    ],
}


def outcome(engine, source, context=None):
    try:
        return engine.from_string(source).render(dict(context or CONTEXT))
    except Exception as error:  # noqa: BLE001
        # Rusty writes its own messages, so compare the type only.
        return type(error)


@pytest.mark.parametrize(
    "source",
    [
        "{% debug %}",
        "{% with a=1 %}{% debug %}{% endwith %}",
        "{% for x in items %}{% debug %}{% endfor %}",
        "{% for a, b in pairs %}{% debug %}{% endfor %}",
        "{% with a=1 %}{% for x in items %}{% with b=x %}{% debug %}{% endwith %}"
        "{% endfor %}{% endwith %}",
        "{% for x in items %}{% for y in items %}{% debug %}{% endfor %}{% endfor %}",
        "{% firstof text as shown %}{% with items=3 %}{% debug %}{% endwith %}",
        "{% autoescape off %}{% with a=text %}{% debug %}{% endwith %}{% endautoescape %}",
    ],
)
def test_debug_prints_each_layer(source):
    def layers(engine):
        with override_settings(DEBUG=True):
            output = outcome(engine, source)
        # The rest is `sys.modules`, which is the same for both.
        return output.split("\n\n")[0]

    expected = layers(engines["django"])
    assert "items" in expected
    assert layers(engines["rusty"]) == expected


def test_debug_is_empty_without_debug(assert_render):
    assert_render("{% debug %}", CONTEXT, "")


DAY = datetime.date(2020, 1, 5)


@pytest.mark.parametrize(
    "source",
    [
        "{{ day|naturalday:'Y-m-d' }}",
        '{{ day|naturalday:"D j" }}',
        "{{ day|naturalday:_('Y') }}",
        "{{ day|naturalday:fmt }}",
        "{{ day|naturalday:fmt|upper }}",
        "{{ day|date:fmt }}",
        "{{ day|date:safe_fmt }}",
        "{{ day|naturalday }}",
    ],
)
def test_naturalday_literal_format_is_native(source):
    from django.utils.safestring import mark_safe

    source = "{% load humanize %}" + source
    context = {"day": DAY, "fmt": "N Y", "safe_fmt": mark_safe("N Y")}
    expected = outcome(engines["django"], source, context)
    date_filter = defaultfilters.register.filters["date"]
    code = getattr(date_filter, "__wrapped__", date_filter).__code__
    calls = []

    def profile(frame, event, argument):
        if event == "call" and frame.f_code is code:
            calls.append(frame)

    sys.setprofile(profile)
    try:
        actual = outcome(engines["rusty"], source, context)
    finally:
        sys.setprofile(None)
    assert actual == expected
    assert calls == []


REGROUP = "{% for g in groups %}{{ g.grouper }}:{{ g.list|length }};{% endfor %}"


@pytest.mark.parametrize(
    "tag",
    [
        "{% regroup people by name as groups %}",
        "{% regroup people by city.name as groups %}",
        "{% regroup people by city.name|lower as groups %}",
        "{% regroup people by missing as groups %}",
        "{% regroup people by city.missing as groups %}",
        "{% regroup people by 2 as groups %}",
        "{% regroup people by _hidden as groups %}",
        "{% regroup people by city._name as groups %}",
        "{% regroup people by name as _groups %}",
        "{% regroup people by name as 1groups %}",
        "{% regroup people by 5 as 2 %}",
        "{% regroup people by name|nofilter as groups %}",
        "{% regroup people by name. as groups %}",
        "{% regroup people by na-me as groups %}",
        "{% regroup people|dictsort:'name' by city.name as groups %}",
        "{% regroup people|slice:':2' by name as groups %}",
        "{% regroup 'a b' by name as groups %}",
        "{% regroup people by name as groups extra %}",
        "{% regroup people by name groups %}",
        "{% regroup people on name as groups %}",
        "{% regroup people by name in groups %}",
        "{% regroup people|nofilter by name as groups %}",
        "{% regroup people. by name as groups %}",
        "{% regroup a=people by name as groups %}",
        "{% regroup people by 'name' as groups %}",
        "{% regroup people by name as 'groups' %}",
        "{% regroup missing by name as groups %}",
        "{% regroup text by name as groups %}",
    ],
)
def test_regroup_keys_match_django(tag):
    source = tag + REGROUP
    expected = outcome(engines["django"], source)
    assert outcome(engines["rusty"], source) == expected


def test_regroup_plain_key_needs_no_django_parser(monkeypatch):
    from django.template import base

    def fail(*args, **kwargs):
        raise AssertionError("regroup built a Django parser")

    monkeypatch.setattr(base, "Parser", fail)
    template = engines["rusty"].from_string(
        "{% regroup people by city.name as groups %}" + REGROUP
    )
    assert template.render(dict(CONTEXT)) == "Oslo:2;Rome:1;"
