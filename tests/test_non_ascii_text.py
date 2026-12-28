"""Long text outside ASCII takes its own path through the renderer: it stays a
Python string, and some filters call Django's. Each case has text on both sides
of the lengths where that starts, which are 64 to 4096 characters."""

import pytest
from django.core.cache import cache
from django.template import engines
from django.template.backends.django import DjangoTemplates
from django.utils.safestring import SafeString, mark_safe
from django_rusty_templates import RustyTemplates

TEXTS = {
    "ascii": "It is a plain day. ",
    "french": "Voilà un café très agréable. ",
    "greek": "Καλημέρα κόσμε. ",
    "chinese": "日本語の文章です。",
    "emoji": "Nice 🎉 day ",
    "html": "<p title=\"été\">L'été &amp; l'hiver</p> <b>été</b>\n",
    "quotes": "“It’s fine”, she said & left.\n",
    "separators": "a\u2028b\u2029c\x85d\x7f\x01é-`;=\\",
}
SIZES = [10, 63, 64, 127, 128, 300, 511, 512, 1023, 1024, 5000]
FILTERS = [
    "add:'é'",
    "addslashes",
    "capfirst",
    "center:1100",
    "cut:'a'",
    "default:'x'",
    "escape",
    "escape|escape",
    "escape|upper",
    "escapejs",
    "first",
    "force_escape",
    "force_escape|safe",
    "intcomma",
    "json_script:'id'",
    "last",
    "length",
    "linebreaks",
    "linebreaksbr",
    "linenumbers",
    "ljust:1100",
    "lower",
    "make_list|length",
    "phone2numeric",
    "rjust:1100",
    "safe",
    "safe|cut:'a'",
    "safe|lower",
    "safe|striptags",
    "slice:'3:200'",
    "slugify",
    "stringformat:'s'",
    "striptags",
    "title",
    "truncatechars:70",
    "truncatechars_html:70",
    "truncatewords:9",
    "truncatewords_html:9",
    "upper",
    "upper|lower|title",
    "urlencode",
    "urlize",
    "urlizetrunc:20",
    "wordcount",
    "wordwrap:30",
]


class Shouting(str):
    """Joining nodes uses the characters, not `__str__`."""

    def __str__(self):
        return self.upper() + "!"


class Page:
    def __init__(self, text):
        self.text = text

    def __str__(self):
        return self.text

    def __html__(self):
        return f"<i>{self.text}</i>"


def sized(text, size):
    return (text * (size // len(text) + 1))[:size]


def render(engine, source, context):
    return engines[engine].from_string(source).render(context)


def assert_matches_django(source, context):
    expected = render("django", source, context)
    actual = render("rusty", source, context)
    assert actual == expected
    assert type(actual) is type(expected) is SafeString


@pytest.mark.parametrize("autoescape", ["on", "off"])
@pytest.mark.parametrize("filters", FILTERS)
@pytest.mark.parametrize("text", TEXTS.values(), ids=TEXTS)
def test_filters(text, filters, autoescape):
    source = (
        "{% load humanize %}{% autoescape "
        + autoescape
        + " %}{% for text in texts %}é[{{ text|"
        + filters
        + " }}]{% endfor %}{% endautoescape %}"
    )
    texts = [sized(text, size) for size in SIZES]
    assert_matches_django(source, {"texts": texts + [mark_safe(t) for t in texts]})


@pytest.mark.parametrize(
    "source",
    [
        "{{ text }}",
        "a{{ text }}b{{ text }}{{ text }}c",
        "é{{ text }}<{{ n }}>{{ text }}é",
        "{% filter upper %}a{{ text }}b{% endfilter %}",
        "{% filter force_escape|cut:'a' %}{{ text }}{% endfilter %}",
        "{% spaceless %} <p> {{ text }} </p> <b> </b> {% endspaceless %}",
        "{% spaceless %}{{ text|safe }}  {{ text|safe }}{% endspaceless %}",
        "{% with other=text|lower %}{{ other }}{{ text }}{% endwith %}",
        "{% if text == other %}{{ text }}{% else %}{{ other }}{% endif %}",
        "{% firstof missing text %}{% cycle text other %}",
        "{% ifchanged %}{{ text }}{% endifchanged %}",
        "{% ifchanged text %}{{ text }}{% else %}no{% endifchanged %}",
        "{% verbatim %}{{ text }}é{% endverbatim %}{{ text }}",
        "{% if n %}{{ text }}{% endif %}{% if not n %}a{% else %}{{ text }}{% endif %}",
        "{% cycle text other as c %}{{ c }}{% cycle c %}",
        "{% firstof missing text as t %}{{ t }}",
        "{% load cache %}{% cache 0 'a' n %}{{ text }}{% endcache %}",
        "{% load l10n %}{% localize on %}{{ text }}{% endlocalize %}",
        "{% load tz %}{% timezone 'UTC' %}{{ text }}{% endtimezone %}",
        "{% load i18n %}{% language 'fr' %}{{ text }}{% endlanguage %}",
        "{% load i18n %}{% blocktranslate %}a {{ text }} b{% endblocktranslate %}",
        "{% block a %}{{ text }}{% block b %}é{{ text }}{% endblock %}{% endblock %}",
    ],
)
@pytest.mark.parametrize("text", TEXTS.values(), ids=TEXTS)
def test_tags(text, source):
    for size in SIZES:
        value = sized(text, size)
        for kind in (str, mark_safe, Shouting, Page):
            assert_matches_django(
                source, {"text": kind(value), "other": value + "é", "n": size}
            )


@pytest.mark.parametrize("text", TEXTS.values(), ids=TEXTS)
def test_translate(text):
    source = "{% load i18n %}{% translate text %}{% translate text as t %}{{ t }}"
    for size in SIZES:
        for kind in (str, mark_safe):
            assert_matches_django(source, {"text": kind(sized(text, size))})


@pytest.mark.parametrize("size", [10, 255, 256, 4095, 4096, 9000])
@pytest.mark.parametrize("text", TEXTS.values(), ids=TEXTS)
def test_template_text(text, size):
    text = sized(text, size)
    source = f"{text}{{{{ x }}}}{text}{{% for i in n %}}{text}{{{{ i }}}}{{% endfor %}}"
    context = {"x": "é<", "n": [1, 2]}
    rusty = engines["rusty"].from_string(source)
    expected = render("django", source, context)
    # Long text is kept from the first render.
    assert [rusty.render(context) for _ in range(3)] == [expected] * 3


@pytest.mark.parametrize("text", TEXTS.values(), ids=TEXTS)
def test_inheritance_and_includes(text, tmp_path):
    long = sized(text, 5000)
    files = {
        "base.html": f"{long}{{% block a %}}base {{{{ text }}}}{{% endblock %}}{long}",
        "child.html": "{% extends 'base.html' %}{% block a %}<{{ block.super }}>"
        + long
        + "{% include 'part.html' with text=text|upper %}{% endblock %}",
        "part.html": "part {{ text }}" + long,
    }
    for name, source in files.items():
        (tmp_path / name).write_text(source, encoding="utf-8")
    expected, actual = (
        backend({"NAME": "x", "DIRS": [tmp_path], "APP_DIRS": False, "OPTIONS": {}})
        .get_template("child.html")
        .render({"text": long})
        for backend in (DjangoTemplates, RustyTemplates)
    )
    assert actual == expected
    assert actual.count("part ") == 1


@pytest.mark.parametrize("text", TEXTS.values(), ids=TEXTS)
def test_cached_fragment_is_read_back(text):
    text = sized(text, 2000)
    source = "{% load cache %}{% cache 60 name %}<{{ text }}>{% endcache %}"
    cache.clear()
    try:
        first = render("rusty", source, {"text": text, "name": "a"})
        second = render("rusty", source, {"text": "changed", "name": "a"})
        # Django reads what Rusty stored.
        third = render("django", source, {"text": "changed", "name": "a"})
    finally:
        cache.clear()
    assert first == second == third
    assert first == render("django", "<{{ text }}>", {"text": text})
