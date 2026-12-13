"""Numeric filters keep exact values in Rust and preserve Python behavior."""

import pytest
from django.template import Context, Engine as DjangoEngine
from django.utils.safestring import mark_safe

from django_rusty_templates import Engine, capture_fallbacks


@pytest.mark.parametrize("name", ["dictsort", "dictsortreversed"])
@pytest.mark.parametrize(
    ("keys", "native"),
    [
        ([2**128, -(2**127), 2**128, 1], True),
        ([1.5, 1, 1.0, float("-inf"), 2**53], True),
        ([2**53 + 1, float(2**53), 2**53], False),
        ([float("nan"), 1, 0.0], False),
    ],
)
def test_numeric_sort_preserves_order_and_consumes_once(name, keys, native):
    source = "{% for key, label in rows|" + name + ":0 %}{{ label }}{% endfor %}"
    rows = list(zip(keys, "abcde", strict=False))
    expected = DjangoEngine().from_string(source).render(Context({"rows": iter(rows)}))
    seen = []

    def values():
        for row in rows:
            seen.append(row[1])
            yield row

    with capture_fallbacks() as report:
        assert Engine().from_string(source).render({"rows": values()}) == expected
    assert seen == [label for _, label in rows]
    assert "filter" not in report
    assert report.get("helper", {}) == ({} if native else {"sorted": 1})


@pytest.mark.parametrize(
    ("expression", "values"),
    [
        ("get_digit:2", [-1234, 2**128, -(2**128), mark_safe("-2026")]),
        ("filesizeformat", [2**53, -(2**63), 2**60 + 2**48, mark_safe(str(2**62))]),
    ],
)
def test_native_number_filters(expression, values):
    source = "{% for x in values %}{{ x|" + expression + " }};{% endfor %}"
    expected = DjangoEngine().from_string(source).render(Context({"values": values}))
    with capture_fallbacks() as report:
        assert Engine().from_string(source).render({"values": values}) == expected
    assert report == {"dispatch": {"filter": len(values)}}


def test_number_filters_preserve_custom_int_and_rounding():
    calls = []

    class Custom(int):
        def __int__(self):
            calls.append(self.real)
            return 123

    source = "{{ n|get_digit:2 }}|{{ n|filesizeformat }}|{{ big|filesizeformat }}"
    data = {"n": Custom(42), "big": 2**53 + 1}
    expected = DjangoEngine().from_string(source).render(Context(data))
    calls.clear()
    with capture_fallbacks() as report:
        assert Engine().from_string(source).render(data) == expected
    assert calls == [42, 42]
    assert report["filter"] == {"get_digit": 1, "filesizeformat": 2}


@pytest.mark.parametrize("engine", [DjangoEngine, Engine])
def test_get_digit_at_minus_sign_raises(engine):
    with pytest.raises(ValueError, match="invalid literal"):
        engine().from_string("{{ n|get_digit:4 }}").render(Context({"n": -123}))
