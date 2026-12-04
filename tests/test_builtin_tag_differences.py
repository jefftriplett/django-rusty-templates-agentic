"""Differences from Django found by reading the code (#450, #451, #452):
a loaded library replaces a built-in tag, `{% lorem %}` follows
`random.seed()`, and `wordcount` splits where `str.split()` does. Each
template renders the same through Django."""

import random
import sys
from types import ModuleType

import pytest
from django.template import Context, Engine as DjangoEngine, Library, Node
from django.template import defaulttags

from django_rusty_templates import Engine

MODULE = "rusty_builtin_differences_tags"
LIBRARIES = {"replacements": MODULE}


class OpaqueNode(Node):
    def render(self, context):
        return "opaque"


def build_library():
    register = Library()

    @register.simple_tag
    def now(format_string):
        return f"now:{format_string}"

    @register.simple_tag(name="url")
    def url_(name):
        return f"url:{name}"

    @register.simple_tag(name="include")
    def include_(name):
        return f"include:{name}"

    @register.simple_tag(name="if")
    def if_(value):
        return f"if:{value}"

    @register.simple_block_tag(name="with")
    def with_(content, value):
        return f"with:{value}:{content}"

    @register.simple_tag(name="querystring")
    def querystring_(value):
        return f"querystring:{value}"

    @register.tag
    def opaque(parser, token):
        return OpaqueNode()

    @register.tag(name="for")
    def wrapped_for(parser, token):
        return defaulttags.do_for(parser, token)

    # Django's own compile function, registered again, is still the built-in.
    register.tag("firstof", defaulttags.firstof)

    return register


@pytest.fixture(autouse=True)
def library(monkeypatch):
    module = ModuleType(MODULE)
    module.register = build_library()
    monkeypatch.setitem(sys.modules, MODULE, module)


def render_both(source, context=None, **options):
    return tuple(
        engine_class(**options).from_string(source).render(Context(context or {}))
        for engine_class in (DjangoEngine, Engine)
    )


@pytest.mark.parametrize(
    ("source", "expected"),
    [
        ('{% load replacements %}{% now "Y" %}', "now:Y"),
        ('{% load replacements %}{% url "home" %}', "url:home"),
        ('{% load replacements %}{% include "missing.html" %}', "include:missing.html"),
        ("{% load replacements %}{% if 1 %}", "if:1"),
        (
            "{% load replacements %}{% with 2 %}body{% endwith %}",
            "with:2:body",
        ),
        ("{% load replacements %}{% querystring 3 %}", "querystring:3"),
        ("{% load replacements %}{% firstof missing 'x' %}", "x"),
        # Only the names a `{% load %}` asks for are replaced.
        ('{% load now from replacements %}{% now "Y" %}{% firstof 1 %}', "now:Y1"),
        ("{% load now from replacements %}{% if 1 %}a{% endif %}", "a"),
        # The built-in applies until the library is loaded.
        ("{% if 1 %}a{% endif %}{% load replacements %}{% if 2 %}", "aif:2"),
    ],
)
def test_loaded_library_replaces_builtin_tag(source, expected):
    django, rusty = render_both(source, libraries=LIBRARIES)
    assert django == expected
    assert rusty == expected


@pytest.mark.parametrize(
    "source",
    [
        # A compile function of its own makes Django's parser compile the
        # template. Rust then renders the regions around the custom node.
        '{% load replacements %}{% opaque %}{{ a }}{{ b }}{% url "x" %}{{ a }}'
        '{% now "Y" %}{{ b }}',
        "{% load replacements %}{% opaque %}{% for x in items %}{{ x }}{{ a }}"
        '{% url "x" %}{% endfor %}{{ a }}{{ b }}',
        "{% load replacements %}{% for x in items %}{{ x }}{{ a }}{% opaque %}"
        "{% if x %}{% endfor %}",
    ],
)
def test_replacements_in_a_template_django_compiles(source):
    context = {"a": 1, "b": 2, "items": [3, 4]}
    django, rusty = render_both(source, context, libraries=LIBRARIES)
    assert rusty == django


def test_builtin_library_replaces_builtin_tag():
    django, rusty = render_both('{% now "Y" %}{% if 4 %}', builtins=[MODULE])
    assert django == "now:Yif:4"
    assert rusty == django


@pytest.mark.parametrize(
    "source",
    [
        "{% lorem 3 w random %}",
        "{% lorem 30 w random %}",
        "{% lorem 400 w random %}",
        "{% lorem 25 w %}",
        "{% lorem 2 p random %}",
        "{% lorem 3 p %}",
        "{% lorem 3 b random %}",
        "{% lorem 2 b %}",
    ],
)
@pytest.mark.parametrize("seed", [0, 1, 2026])
def test_lorem_follows_random_seed(source, seed):
    outputs = []
    for engine_class in (DjangoEngine, Engine):
        random.seed(seed)
        outputs.append(engine_class().from_string(source).render(Context({})))
        # Both leave Python's generator in the same state.
        outputs.append(random.random())
    assert outputs[2:] == outputs[:2]


@pytest.mark.parametrize(
    "separator",
    ["\x1c", "\x1d", "\x1e", "\x1f", "\t", "\n", "\x0b", "\x0c", "\x85", "\xa0", " "],
)
def test_wordcount_splits_like_python(separator, assert_render):
    text = f"one{separator}two{separator}{separator}three"
    assert_render("{{ text|wordcount }}", {"text": text}, str(len(text.split())))
