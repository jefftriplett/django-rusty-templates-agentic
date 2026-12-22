import sys
from types import ModuleType

import pytest
from django.template import Context, Engine as DjangoEngine, Library, Node
from django.template.base import Parser

from django_rusty_templates import Engine


@pytest.mark.parametrize("debug", [False, True])
@pytest.mark.parametrize("dynamic", [False, True])
@pytest.mark.parametrize("cached", [False, True])
def test_child_with_custom_tag_is_not_parsed_by_django(
    monkeypatch, debug, dynamic, cached
):
    module = ModuleType("rusty_inheritance_marker")
    module.register = Library()
    monkeypatch.setitem(sys.modules, module.__name__, module)

    class Marker(Node):
        def render(self, context):
            return ""

    @module.register.tag("marker")
    def marker(parser, token):
        return Marker()

    templates = {
        "base.html": "[{% block body %}base {{ value }}{% endblock %}]",
        "middle.html": '{% extends "base.html" %}{% block body %}middle {{ block.super }}{% endblock %}',
        "child.html": (
            "{% extends parent %}" if dynamic else '{% extends "middle.html" %}'
        )
        + "{% load markers %}{% block body %}{% marker %}child {{ block.super }}{% endblock %}",
    }
    loader = ("django.template.loaders.locmem.Loader", templates)
    options = dict(
        debug=debug,
        libraries={"markers": module.__name__},
        loaders=[("django.template.loaders.cached.Loader", [loader])]
        if cached
        else [loader],
    )
    values = {"value": "<&>"}
    expected = (
        DjangoEngine(**options)
        .get_template("child.html")
        .render(Context({**values, "parent": "middle.html"}))
    )
    engine = Engine(**options)
    values["parent"] = engine.get_template("middle.html") if dynamic else "middle.html"
    calls = []
    original = Parser.parse

    def parse(self, *args, **kwargs):
        calls.append(self.origin.template_name)
        assert self.origin.template_name == "child.html", (
            "native ancestor was parsed by Django"
        )
        return original(self, *args, **kwargs)

    monkeypatch.setattr(Parser, "parse", parse)
    template = engine.get_template("child.html")
    context = Context(values)
    depth = len(context.dicts)
    for _ in range(2):
        assert template.render(context) == expected
        assert len(context.dicts) == depth
        assert context.template is None
        assert "block" not in context
    # Rust parses the child too, so Django's parser parses nothing.
    assert calls == []


@pytest.fixture
def raw_tags(monkeypatch):
    module = ModuleType("rusty_inheritance_raw_tags")
    module.register = Library()
    monkeypatch.setitem(sys.modules, module.__name__, module)

    class Wrap(Node):
        def __init__(self, nodelist):
            self.nodelist = nodelist

        def render(self, context):
            return f"({self.nodelist.render(context)})"

    class Marker(Node):
        def render(self, context):
            return f"<{context['value']}>"

    @module.register.tag
    def marker(parser, token):
        return Marker()

    @module.register.tag
    def wrap(parser, token):
        nodelist = parser.parse(("endwrap",))
        parser.delete_first_token()
        return Wrap(nodelist)

    @module.register.simple_tag
    def simple():
        return "simple"

    return {"raw": module.__name__}


TAGS = {
    "none": "",
    "marker": "{% marker %}",
    "wrap": "{% wrap %}w{{ value }}{% endwrap %}",
    "simple": "{% simple %}",
}


@pytest.mark.parametrize("cached", [False, True])
@pytest.mark.parametrize("base_tag", TAGS)
@pytest.mark.parametrize("middle_tag", TAGS)
@pytest.mark.parametrize("child_tag", TAGS)
def test_overrides_survive_custom_tags_in_any_ancestor(
    raw_tags, child_tag, middle_tag, base_tag, cached
):
    """
    A child without custom tags renders natively. Its overrides must still
    reach the base when a template between them needs the live context.
    """
    templates = {
        "base.html": "{% load raw %}[{% block a %}A{% endblock %}"
        "|{% block b %}B" + TAGS[base_tag] + "{% endblock %}"
        "|{% block c %}C{% endblock %}]",
        "middle.html": '{% extends "base.html" %}{% load raw %}'
        "{% block a %}middle {{ block.super }}{% endblock %}"
        "{% block b %}" + TAGS[middle_tag] + "{% block d %}D{% endblock %}"
        "{{ block.super }}{% endblock %}",
        "child.html": '{% extends "middle.html" %}{% load raw %}'
        "{% block a %}" + TAGS[child_tag] + "child {{ block.super }}{% endblock %}"
        "{% block d %}child d {{ value }}{% endblock %}",
        "grandchild.html": '{% extends "child.html" %}'
        "{% block c %}grandchild {{ block.super }}{% endblock %}"
        "{% block d %}grandchild {{ block.super }}{% endblock %}",
    }
    loader = ("django.template.loaders.locmem.Loader", templates)
    options = dict(
        libraries=raw_tags,
        loaders=[("django.template.loaders.cached.Loader", [loader])]
        if cached
        else [loader],
    )
    for name in ("child.html", "grandchild.html"):
        expected = (
            DjangoEngine(**options).get_template(name).render(Context({"value": "&"}))
        )
        assert "child" in expected
        template = Engine(**options).get_template(name)
        context = Context({"value": "&"})
        for _ in range(2):
            assert template.render(context) == expected
            assert len(context.dicts) == 2
            assert not context.render_context.dicts[0].keys() - {
                "True",
                "False",
                "None",
            }


def test_template_extending_its_own_name_skips_native_children(raw_tags, tmp_path):
    """Django skips every template already in the chain, native or not."""
    dirs = [tmp_path / name for name in ("one", "two", "three")]
    sources = [
        '{% extends "page.html" %}{% block a %}one {{ block.super }}{% endblock %}',
        '{% extends "page.html" %}{% load raw %}'
        "{% block a %}{% marker %}two {{ block.super }}{% endblock %}",
        "[{% block a %}three{% endblock %}]",
    ]
    for directory, source in zip(dirs, sources, strict=True):
        directory.mkdir()
        (directory / "page.html").write_text(source)
    options = dict(dirs=[str(path) for path in dirs], libraries=raw_tags)
    results = [
        engine(**options).get_template("page.html").render(Context({"value": 1}))
        for engine in (DjangoEngine, Engine)
    ]
    assert results == ["[one <1>two three]"] * 2


@pytest.mark.parametrize(
    "child",
    [
        "<{% block d %}D{% endblock %}>{{ block.name }}{{ block.super }}",
        "{% simple as leaked %}{{ leaked }}",
    ],
)
@pytest.mark.parametrize("middle", ["", "{% block other %}{% marker %}{% endblock %}"])
def test_block_scope_ends_with_the_block(raw_tags, child, middle):
    """A native child's block gets its own layer of the live context."""
    templates = {
        "base.html": "{% load raw %}{% marker %}[{% block a %}A{% marker %}{% endblock %}]"
        "({{ leaked }}{{ block.name }}){% block other %}{% endblock %}",
        "middle.html": '{% extends "base.html" %}{% load raw %}' + middle,
        "child.html": '{% extends "middle.html" %}{% load raw %}'
        "{% block a %}" + child + "{% endblock %}",
    }
    options = dict(
        libraries=raw_tags,
        loaders=[("django.template.loaders.locmem.Loader", templates)],
    )
    results = [
        engine(**options).get_template("child.html").render(Context({"value": 1}))
        for engine in (DjangoEngine, Engine)
    ]
    assert results[0] == results[1]
    assert "()" in results[0]


@pytest.mark.xfail(
    strict=True,
    raises=AttributeError,
    reason="The live context holds a native block marker, which has no super()",
)
def test_python_block_super_in_native_child_of_custom_tag_base(raw_tags):
    @sys.modules[raw_tags["raw"]].register.simple_tag(takes_context=True)
    def super_from_context(context):
        return context["block"].super()

    templates = {
        "base.html": "{% load raw %}{% marker %}{% block a %}A{% endblock %}",
        "child.html": '{% extends "base.html" %}{% load raw %}'
        "{% block a %}child {% super_from_context %}{% endblock %}",
    }
    options = dict(
        libraries=raw_tags,
        loaders=[("django.template.loaders.locmem.Loader", templates)],
    )
    results = [
        engine(**options).get_template("child.html").render(Context({"value": 1}))
        for engine in (DjangoEngine, Engine)
    ]
    assert results == ["<1>child A"] * 2
