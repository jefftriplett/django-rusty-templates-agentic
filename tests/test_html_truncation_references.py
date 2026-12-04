"""Character references and attribute values in `truncatechars_html` and
`truncatewords_html` (#461). Rusty follows Python's `html.unescape` for all
2,231 named references, and a reference inside a quoted attribute value
changes nothing. Each text renders what Django renders."""

import random
import sys
from html.entities import html5

import pytest
from django.template import engines
from django.utils import text as django_text
from django.utils.safestring import mark_safe

SOURCES = [
    "{{ value|truncatechars_html:%d }}",
    "{{ value|truncatewords_html:%d }}",
    "{% autoescape off %}{{ value|truncatechars_html:%d }}{% endautoescape %}",
]

WORDS = ["alpha", "beta", "AT&T", "Q&A", "x & y", "é", "日本", "1&2;", "&", "&;"]
WORDS += [
    "&&",
    "tom&jerry;",
    "&#38;",
    "&#x26;",
    "&#169;",
    "fish&chips",
    "&\xa0",
    "\xa0",
    "&\u2003x",
    "a&\x1cb",
    "&\rz",
    "&\x0b",
]
VALUES = ["?a=1&amp;b=2", "x&y", "&copy;", "a&b=c&d", "/p?q=1&r=2", "plain", "&"]
NAMES = sorted(html5)


def reference(rng):
    kind = rng.random()
    if kind < 0.5:
        return "&" + rng.choice(NAMES)
    if kind < 0.7:
        return "&" + rng.choice(NAMES).rstrip(";") + rng.choice(["", ";", "x;", "1"])
    if kind < 0.85:
        letters = "".join(rng.choice("abcXYZ1é") for _ in range(rng.randint(1, 36)))
        return "&" + letters + rng.choice(["", ";"])
    return rng.choice(["&#65;", "&#x41;", "&#1234;", "&#xe9;", "&amp;amp;"])


def tag(rng):
    name = rng.choice(["a", "b", "i", "p", "span", "div", "em", "br", "img"])
    attributes = ""
    for _ in range(rng.randint(0, 2)):
        quote = rng.choice(['"', "'"])
        attribute = rng.choice(["href", "title", "class", "data-x"])
        attributes += f" {attribute}={quote}{rng.choice(VALUES)}{quote}"
    if name in ("br", "img"):
        return f"<{name}{attributes}{rng.choice(['>', ' />'])}"
    inner = " ".join(piece(rng) for _ in range(rng.randint(0, 3)))
    return f"<{name}{attributes}>{inner}</{name}>"


def piece(rng):
    kind = rng.random()
    if kind < 0.4:
        return rng.choice(WORDS)
    if kind < 0.75:
        return reference(rng)
    return tag(rng)


def make_text(seed):
    rng = random.Random(seed)
    return rng.choice(["", " "]).join(piece(rng) for _ in range(rng.randint(1, 8)))


def render_all(engine, text, length):
    return [
        engine.from_string(source.replace("%d", str(length))).render({"value": value})
        for source in SOURCES
        for value in (text, mark_safe(text))
    ]


@pytest.mark.parametrize("block", range(10))
def test_generated_html_matches_django(block):
    for seed in range(block * 150, (block + 1) * 150):
        text, length = make_text(seed), seed % 12 + 1
        expected = render_all(engines["django"], text, length)
        assert render_all(engines["rusty"], text, length) == expected, text


def test_every_named_reference_matches_django():
    for name in NAMES:
        for text in (f"a &{name} b", f"<p>&{name}x; c</p> d"):
            expected = render_all(engines["django"], text, 9)
            assert render_all(engines["rusty"], text, 9) == expected, text


def calls_to_django_truncator(text, source):
    codes = {
        django_text.Truncator.chars.__code__,
        django_text.Truncator.words.__code__,
    }
    calls = []

    def profile(frame, event, argument):
        if event == "call" and frame.f_code in codes:
            calls.append(frame)

    template = engines["rusty"].from_string(source)
    sys.setprofile(profile)
    try:
        template.render({"value": text})
    finally:
        sys.setprofile(None)
    return len(calls)


@pytest.mark.parametrize(
    "source",
    [SOURCES[0].replace("%d", "12"), SOURCES[1].replace("%d", "4")],
)
@pytest.mark.parametrize(
    "text",
    [
        '<a href="/search?q=tea&amp;page=2">Tea &amp; coffee</a> for everyone today',
        "<p title='R&D'>caf&eacute; &hearts; &frac12; &rarr; &notin; done</p> more text",
        "Fish&chips and AT&T are &unknown; names; &copy 2026 &ampere; too",
    ],
)
def test_common_html_is_truncated_natively(text, source):
    expected = engines["django"].from_string(source).render({"value": text})
    assert engines["rusty"].from_string(source).render({"value": text}) == expected
    assert calls_to_django_truncator(text, source) == 0
