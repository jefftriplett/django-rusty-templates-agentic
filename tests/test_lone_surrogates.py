"""Python strings can hold lone surrogates, for example in file names that
aren't valid UTF-8. Rust strings can't, but Django renders them, so Rusty must."""

import pytest
from django.template import engines
from django.utils.safestring import mark_safe

from tests.test_non_ascii_text import FILTERS

TEXTS = ["\ud800", "caf\udce9.txt <b>", "é" * 100 + "\udce9 & more", "\udfff" * 2000]
SOURCES = [
    "{{ text }}",
    "a{{ text }}b{{ text }}",
    "{% autoescape off %}{{ text }}{% endautoescape %}",
    "{% filter lower %}{{ text }}{% endfilter %}",
    "{% spaceless %}<p> {{ text }} </p>{% endspaceless %}",
    "{% with other=text %}{{ other }}{% endwith %}",
    "{% if text == 'a' %}a{% else %}{{ text }}{% endif %}",
    "{% if 'a' in text %}yes{% endif %}",
    "{% for text in list %}{{ text }}{% cycle 'a' text %}{% endfor %}",
    "{% for letter in text %}{{ letter }}{% endfor %}",
    "{% firstof missing text %}",
    "{% ifchanged %}{{ text }}{% endifchanged %}",
    "{% ifchanged text %}{{ text }}{% endifchanged %}",
    "{% cycle text 'a' as c %}{{ c }}{% firstof text as f %}{{ f }}",
    "{% load tz %}{% timezone 'UTC' %}{{ text }}{% endtimezone %}",
    "{% load i18n %}{% language 'fr' %}{{ text }}{% endlanguage %}",
    "{% load i18n %}{% translate text as t %}{{ t }}",
    "{% block a %}{{ text }}{% endblock %}",
    "{% regroup rows by key as groups %}{% for g in groups %}{{ g.grouper }}{% endfor %}",
    "{% load i18n %}{% blocktranslate %}a {{ text }}{% endblocktranslate %}",
    "{% load i18n %}{% translate text %}",
    "{{ mapping.key }}{{ list.0 }}{{ list|join:text }}{{ 'a'|add:text }}",
    "{{ list|unordered_list }}{{ list|safeseq|join:'<' }}{{ list|escapeseq|join:'<' }}",
    "{{ text|default:'x' }}{{ missing|default:text }}{{ text|yesno:'a,b' }}",
]


def outcome(engine, source, context):
    try:
        return engines[engine].from_string(source).render(context)
    except Exception as error:
        return type(error)


def context_for(text):
    return {
        "text": text,
        "list": [text, "b"],
        "rows": [{"key": text}],
        "mapping": {"key": text},
    }


@pytest.mark.parametrize("kind", [str, mark_safe])
@pytest.mark.parametrize("text", TEXTS, ids=ascii)
@pytest.mark.parametrize(
    "source",
    SOURCES + ["{% load humanize %}{{ text|" + f + " }}" for f in FILTERS],
)
def test_matches_django(source, text, kind):
    expected = outcome("django", source, context_for(kind(text)))
    assert outcome("rusty", source, context_for(kind(text))) == expected


def test_surrogate_is_rendered():
    assert outcome("rusty", "<{{ text }}>", {"text": "\ud800<"}) == "<\ud800&lt;>"
