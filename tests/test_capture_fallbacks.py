"""Exercise actual Rust-to-Python handoffs, independently of explain_template()."""

from concurrent.futures import ThreadPoolExecutor

import pytest
from django.template import Context, Library, Node
from django.test.signals import template_rendered
from django.test.utils import override_settings

from django_rusty_templates import Engine, capture_fallbacks

register = Library()
LIBRARIES = {"audit": __name__}


@register.filter
def custom(value):
    return f"[{value}]"


@register.simple_tag
def greet():
    return "Hi"


@register.simple_tag
def fail():
    raise RuntimeError("original")


class Mark(Node):
    def render(self, context):
        return "!"


@register.tag
def mark(parser, token):
    return Mark()


def test_native_template_can_fall_back_per_value():
    engine = Engine()
    source = "{% for x in items %}{{ x|title }}{% endfor %}"
    assert engine.explain_template(source)["mode"] == "native"
    template = engine.from_string(source)
    with capture_fallbacks() as report:
        assert template.render({"items": ["abc", "ᾼ", "ᾼ"]}) == "Abcᾼᾼ"
    assert report == {"dispatch": {"filter": 3}, "filter": {"title": 2}}


def test_filter_and_word_handoffs_are_separate():
    template = Engine().from_string("{{ x|floatformat:201 }} {{ url|urlize }}")
    with capture_fallbacks() as report:
        output = template.render(
            {"x": 3, "url": "https://example.com/a[b]c https://example.com/a[b]c"}
        )
    assert output.startswith("3." + "0" * 201)
    assert output.count("<a ") == 2
    assert report["filter"] == {"floatformat": 1}
    # The URL filter caches the first word within this invocation.
    assert report["helper"] == {"urlizer.word": 1}


def test_custom_callbacks_are_not_parser_or_filter_fallbacks():
    with capture_fallbacks() as report:
        template = Engine(libraries=LIBRARIES).from_string(
            "{% load audit %}{% greet %}{{ x|custom }}"
        )
        assert template.render(Context({"x": "Ada"})) == "Hi[Ada]"
    assert report["callback"] == {"filter": 1, "simple_tag": 1}
    assert "parser" not in report
    assert "filter" not in report


@pytest.mark.parametrize("auto", [False, True])
def test_parser_and_isolated_compiler(auto):
    engine = Engine(libraries=LIBRARIES, isolated_tags="auto" if auto else None)
    source = "{% load audit %}{{ x|upper }}{% mark %}"
    with capture_fallbacks() as compile_report:
        engine.explain_template(source)
        template = engine.from_string(source)
    with capture_fallbacks() as render_report:
        assert template.render({"x": "hi"}) == "HI!"
    assert compile_report == {"parser": {"isolated_compiler" if auto else "django": 1}}
    assert "parser" not in render_report
    if auto:
        assert render_report["callback"]["python_node"] == 1


def test_nested_scopes_include_child_templates_and_stop_after_errors():
    engine = Engine(
        loaders=[("django.template.loaders.locmem.Loader", {"child": "{{ x|title }}"})]
    )
    template = engine.from_string("{% include 'child' %}")
    failing = Engine(libraries=LIBRARIES).from_string("{% load audit %}{% fail %}")
    with capture_fallbacks() as outer:
        with pytest.raises(RuntimeError, match="original"):
            with capture_fallbacks() as inner:
                assert template.render({"x": "ᾼ"}) == "ᾼ"
                failing.render({})
        assert template.render({"x": "ᾼ"}) == "ᾼ"
    assert inner["filter"] == {"title": 1}
    assert outer["filter"] == {"title": 2}
    with capture_fallbacks() as empty:
        assert engine.from_string("literal").render({}) == "literal"
    assert empty == {}


def test_thread_isolation():
    template = Engine().from_string("{{ x|title }}")

    def worker():
        with capture_fallbacks() as report:
            assert template.render({"x": "ᾼ"}) == "ᾼ"
        return report

    with ThreadPoolExecutor(max_workers=1) as executor, capture_fallbacks() as outer:
        assert executor.submit(worker).result()["filter"] == {"title": 1}
        assert template.render({"x": "abc"}) == "Abc"
    assert outer == {"dispatch": {"filter": 1}}


@pytest.mark.parametrize(
    ("name", "expected"), [("dictsort", "bac"), ("dictsortreversed", "acb")]
)
def test_integer_sort_consumes_generator_once(name, expected):
    source = "{% for key, label in rows|" + name + ":0 %}{{ label }}{% endfor %}"
    rows = iter([(2, "a"), (1, "b"), (2, "c")])
    with capture_fallbacks() as report:
        assert Engine().from_string(source).render({"rows": rows}) == expected
    assert report["dispatch"] == {"filter": 1}
    assert "filter" not in report


@override_settings(STATIC_URL="/assets/")
def test_service_formatting_and_signal_exports():
    def receiver(**kwargs):
        pass

    engine = Engine(libraries={"static": "django.templatetags.static"})
    template = engine.from_string('{% load static %}{% static "logo" %} {{ value }}')
    template_rendered.connect(receiver)
    try:
        with capture_fallbacks() as report:
            assert template.render({"value": 1e250}).startswith("/assets/logo 1")
    finally:
        template_rendered.disconnect(receiver)
    assert report["service"] == {"static_url": 1}
    assert report["format"] == {"render_value_in_context": 1}
    assert report["context"] == {"export": 1, "signal_export": 1}


def test_debug_tag_records_django_render_even_when_debug_is_off():
    with override_settings(DEBUG=False), capture_fallbacks() as report:
        assert (
            Engine().from_string("before{% debug %}after").render({}) == "beforeafter"
        )
    assert report == {"tag": {"debug": 1}}
