"""Values that are equal but not the same, such as `1`, `1.0` and `True`, don't
share cached results. Each render formats them one after another, in both
orders, so a cache keyed by value would give the second one the first's text."""

from decimal import Decimal

import pytest
from django.core.cache import cache
from django.template import engines
from django.test import override_settings
from django.utils.safestring import mark_safe

EQUAL = {
    "one": [1, 1.0, True, Decimal("1"), Decimal("1.0"), Decimal("1.00")],
    "zero": [0, 0.0, -0.0, False, Decimal("0"), Decimal("-0"), Decimal("0.00")],
    "thousands": [1234, 1234.0, Decimal("1234"), Decimal("1234.50"), 1234.5],
    "bytes": [2048, 2048.0, Decimal("2048")],
    "million": [1000000, 1000000.0, Decimal("1000000"), Decimal("1E+6")],
    "strings": ["<b>", mark_safe("<b>"), "<b>"],
}
EXPRESSIONS = [
    "{{ v }}",
    "{{ v|floatformat }}",
    "{{ v|floatformat:2 }}",
    "{{ v|floatformat:'2g' }}",
    "{{ v|stringformat:'s' }}",
    "{{ v|filesizeformat }}",
    "{{ v|localize }}",
    "{{ v|unlocalize }}",
    "{{ v|intcomma }}",
    "{{ v|intword }}",
    "{{ v|ordinal }}",
    "{{ v|apnumber }}",
    "{{ v|yesno }}",
    "{{ v|pluralize }}",
    "{{ v|add:1 }}",
    "{{ v|default:'none' }}",
    "{{ v|json_script }}",
    "{% if v is True %}true{% endif %}",
    "{% with w=v %}{{ w }}{% endwith %}",
    "{% ifchanged v %}{{ v }}{% else %}same{% endifchanged %}",
    "{% firstof v 'none' %}",
]


def render(engine, source, values):
    template = engines[engine].from_string(
        "{% load l10n humanize cache %}{% for v in values %}" + source + ";{% endfor %}"
    )
    return template.render({"values": values})


def assert_matches_django(source, values):
    for ordered in (values, values[::-1]):
        expected = render("django", source, ordered)
        # The second render reads caches the first one filled.
        assert render("rusty", source, ordered) == expected
        assert render("rusty", source, ordered) == expected


@pytest.mark.parametrize("separator", [False, True])
@pytest.mark.parametrize("source", EXPRESSIONS)
@pytest.mark.parametrize("values", EQUAL.values(), ids=EQUAL)
def test_equal_values_match_django(source, values, separator):
    with override_settings(USE_THOUSAND_SEPARATOR=separator):
        assert_matches_django(source, values)


def test_one_and_true_print_differently():
    """The cases above would prove nothing if the values printed the same."""
    assert render("rusty", "{{ v }}", [1, 1.0, True]) == "1;1.0;True;"


@pytest.mark.parametrize("values", EQUAL.values(), ids=EQUAL)
def test_cache_tag_varies_like_django(values):
    source = "{% cache 60 'equal' v %}{{ forloop.counter }}{% endcache %}"
    results = []
    for engine in ("django", "rusty"):
        cache.clear()
        results.append(render(engine, source, values))
    cache.clear()
    assert results[0] == results[1]
    assert results[0].startswith("1;")


@pytest.mark.parametrize("values", EQUAL.values(), ids=EQUAL)
def test_regroup_groups_equal_values_like_django(values):
    source = (
        "{% regroup rows by key as groups %}{% for group in groups %}"
        "{{ group.grouper }}:{{ group.list|length }};{% endfor %}"
    )
    rows = [{"key": value} for value in values]
    expected, actual = (
        engines[engine].from_string(source).render({"rows": rows})
        for engine in ("django", "rusty")
    )
    assert actual == expected


@pytest.mark.parametrize("groupings", [(3, (3, 0)), (True, 1), (0, False)])
def test_number_grouping_change_is_seen(groupings):
    for grouping in groupings:
        with override_settings(
            USE_THOUSAND_SEPARATOR=True,
            NUMBER_GROUPING=grouping,
            THOUSAND_SEPARATOR=",",
            LANGUAGE_CODE="xx",
        ):
            expected = render("django", "{{ v }}", [1234567, 1234567.5])
            assert render("rusty", "{{ v }}", [1234567, 1234567.5]) == expected
