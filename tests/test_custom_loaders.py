"""Custom Django loaders supply source while Rust compiles and caches it."""

import pytest
from django.template import (
    Context,
    Engine as DjangoEngine,
    Origin,
    TemplateDoesNotExist,
)
from django.template.loaders.base import Loader
from django.template.loaders.locmem import Loader as LocMemLoader

from django_rusty_templates import Engine

CUSTOM = __name__ + ".DatabaseLoader"
MEMORY = "django.template.loaders.locmem.Loader"
CACHED = "django.template.loaders.cached.Loader"


class DatabaseLoader(Loader):
    def __init__(self, engine, rows, calls):
        super().__init__(engine)
        self.rows = rows
        self.calls = calls
        calls.append("init")

    def get_template_sources(self, template_name):
        self.calls.append(template_name)
        source = Origin(f"db:{template_name}", template_name, self)
        source.database = self.rows
        yield source

    def get_contents(self, origin):
        name = origin.template_name
        if name == "broken":
            raise RuntimeError("database unavailable")
        if name == "nested":
            return self.engine.get_template("inner").render(Context())
        if name not in origin.database:
            raise TemplateDoesNotExist(name)
        return origin.database[name]


class CustomMemory(LocMemLoader):
    def get_contents(self, origin):
        return "custom:" + super().get_contents(origin)


@pytest.mark.parametrize("cached", [False, True])
def test_custom_source_compiles_natively(cached):
    rows = {"page": "Hello {{ name }} {% include 'child' %}"}
    calls = []
    loaders = [(CUSTOM, rows, calls), (MEMORY, {"child": "from memory"})]
    engine = Engine(loaders=[(CACHED, loaders)] if cached else loaders)
    template = engine.get_template("page")
    assert template._is_native
    assert template.origin.name == "db:page"
    assert template.origin.loader_name == CUSTOM
    assert template.origin.loader.get_contents(template.origin) == rows["page"]
    assert template.render({"name": "<&>"}) == "Hello &lt;&amp;&gt; from memory"
    rows["page"] = "updated"
    assert engine.get_template("page").source == (
        "Hello {{ name }} {% include 'child' %}" if cached else "updated"
    )
    assert calls == (
        ["init", "page", "child"] if cached else ["init", "page", "child", "page"]
    )
    engine.template_loaders[0].reset()
    assert engine.get_template("page").source == "updated"


def test_subclass_override_and_origin_skip():
    loaders = [(__name__ + ".CustomMemory", {"x": "first"}), (MEMORY, {"x": "second"})]
    engine = Engine(loaders=[(CACHED, loaders)])
    loader = engine.template_loaders[0]
    first = loader.get_template("x")
    assert first.render(Context()) == "custom:first"
    assert loader.get_template("x", skip=[first.origin]).render(Context()) == "second"
    assert engine.get_template("x").render({}) == "custom:first"


def test_custom_missing_and_exceptions():
    calls = []
    engine = Engine(loaders=[(CACHED, [(CUSTOM, {}, calls)])])
    for _ in range(2):
        with pytest.raises(TemplateDoesNotExist):
            engine.get_template("absent")
        with pytest.raises(RuntimeError, match="database unavailable"):
            engine.get_template("broken")
    assert calls == ["init", "absent", "broken", "broken"]


def test_reentrant_custom_loader():
    engine = Engine(loaders=[(CACHED, [(CUSTOM, {"inner": "nested result"}, [])])])
    assert engine.get_template("nested").render({}) == "nested result"


@pytest.mark.parametrize("engine_class", [DjangoEngine, Engine])
def test_extends_skips_custom_origin(engine_class):
    loaders = [
        (
            CUSTOM,
            {"base": "{% extends 'base' %}{% block body %}child{% endblock %}"},
            [],
        ),
        (MEMORY, {"base": "outer [{% block body %}parent{% endblock %}]"}),
    ]
    engine = engine_class(loaders=[(CACHED, loaders)])
    assert engine.get_template("base").render(Context()) == "outer [child]"


@pytest.mark.parametrize("cached", [False, True])
def test_origin_loader_lookup_and_collection(cached):
    import gc
    import weakref

    loaders = [(CUSTOM, {"page": "one", "other": "two"}, [])]
    engine = Engine(loaders=[(CACHED, loaders)] if cached else loaders)
    template = engine.get_template("page")
    loader = template.origin.loader
    instance = weakref.ref(loader.external)
    assert list(engine.template_loaders[0].get_dirs()) == []
    assert loader.get_template("other").render({}) == "two"
    del engine, template, loader
    gc.collect()
    assert instance() is None
