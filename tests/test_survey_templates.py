"""The package survey distinguishes inspection from actual parser calls."""

import sys
from types import ModuleType

import pytest
from django.template import Library, Node, TemplateSyntaxError

from django_rusty_templates import Engine
from scripts.survey_templates import inspect_template, measure_compile


@pytest.mark.parametrize("full", [False, True])
def test_survey_measures_actual_fallbacks(monkeypatch, full):
    module = ModuleType("survey_tags")
    module.register = Library()
    monkeypatch.setitem(sys.modules, module.__name__, module)
    calls = []

    class Marker(Node):
        def render(self, context):
            return "marked"

    @module.register.tag
    def marker(parser, token):
        calls.append(token.contents)
        return Marker()

    marker.rusty_requires_full_parser = full
    source = "{% load survey %}{% marker %}"
    engine = Engine(
        libraries={"survey": module.__name__},
        loaders=[("django.template.loaders.locmem.Loader", {"a.html": source})],
    )
    assert inspect_template(engine, source, "a.html")["mode"] == "hybrid"
    assert calls == []
    result = measure_compile(engine, "a.html")
    assert calls == ["marker"]
    assert result == (
        {"mode": "hybrid", "parser": {"django": 1}}
        if full
        else {"mode": "native", "parser": {"custom_compiler": 1}}
    )
    assert engine.get_template("a.html").render({}) == "marked"


def test_survey_reports_compile_errors(monkeypatch):
    module = ModuleType("survey_broken")
    module.register = Library()
    monkeypatch.setitem(sys.modules, module.__name__, module)

    @module.register.tag
    def broken(parser, token):
        raise TemplateSyntaxError("expected failure")

    sources = {"bad": "{% load survey %}{% broken %}", "good": "{{ name }}"}
    engine = Engine(
        libraries={"survey": module.__name__},
        loaders=[("django.template.loaders.locmem.Loader", sources)],
    )
    error = measure_compile(engine, "bad")
    assert error["mode"] == "error"
    assert error["parser"] == {"custom_compiler": 1}
    assert "expected failure" in error["reason"]
    assert measure_compile(engine, "good") == {"mode": "native", "parser": {}}
    assert engine.get_template("good").render({"name": "ok"}) == "ok"
