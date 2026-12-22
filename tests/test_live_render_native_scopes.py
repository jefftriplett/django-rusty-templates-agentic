"""A template with a Python node renders against a live Django `Context`
(#456). Loops whose bodies can't hand that context to Python still run on
native scopes, and Django's own filters stay native after an isolated tag.
Each template renders the same through Django."""

import sys
from types import ModuleType

import pytest
from django.template import Context, Engine as DjangoEngine, Library, Node
from django.template import context as django_context
from django.template import defaultfilters

from django_rusty_templates import Engine

MODULE = "rusty_live_render_tags"
LIBRARIES = {
    "live": MODULE,
    "static": "django.templatetags.static",
    "i18n": "django.templatetags.i18n",
}
LOAD = "{% load live static i18n %}{% opaque %}"
STASH = {}


class OpaqueNode(Node):
    def render(self, context):
        return "[opaque]"


class StashNode(Node):
    """Keeps the context where a later Python call can find it."""

    def render(self, context):
        STASH["context"] = context
        return ""


def build_library():
    register = Library()

    def opaque(parser, token):
        return OpaqueNode()

    opaque.rusty_isolated_compiler = True
    register.tag("opaque", opaque)

    def stash(parser, token):
        return StashNode()

    stash.rusty_isolated_compiler = True
    register.tag("stash", stash)

    @register.simple_tag
    def shout(value):
        return str(value).upper()

    @register.simple_tag
    def peek(name):
        context = STASH.get("context")
        return "-" if context is None else str(context.get(name))

    @register.simple_tag(takes_context=True)
    def seen(context, name):
        return str(context.get(name))

    @register.simple_tag(takes_context=True)
    def replace_request(context, request):
        context.request = request
        return ""

    @register.simple_tag(takes_context=True)
    def discard_saved(context):
        del context["saved"]
        return ""

    @register.filter
    def lower(value):
        return f"custom({value})"

    return register


@pytest.fixture(autouse=True)
def library(monkeypatch):
    module = ModuleType(MODULE)
    module.register = build_library()
    monkeypatch.setitem(sys.modules, MODULE, module)
    STASH.clear()
    yield
    STASH.clear()


def values():
    return {
        "rows": [
            {"name": "<a>", "n": 3, "kind": "x"},
            {"name": "b & c", "n": 0, "kind": "x"},
            {"name": "d", "n": 7, "kind": "y"},
        ],
        "csrf_token": "token",
        "x": "outer",
    }


LOOPS = [
    "{% now 'Y' as x %}{{ x|length }}{% now 'Y' %}",
    "{% firstof row.missing row.name %}{% firstof row.n 'none' as x %}{{ x }}",
    "{% widthratio row.n 7 100 %}{% widthratio row.n 7 100 as x %}[{{ x }}]",
    "{% csrf_token %}",
    "{% cycle 'a' 'b' %}{{ row.n }}{% cycle 'c' 'd' 'e' %}",
    "{% cycle 'a' 'b' %}{% if row.n %}{% resetcycle %}{% endif %}",
    "{% cycle 'a' 'b' as x %}{{ x }}{% cycle x %}",
    "{% cycle 'a' 'b' as x silent %}{{ x }}",
    "{% ifchanged row.kind %}{{ row.kind }}{% else %}same{% endifchanged %}",
    "{% ifchanged %}{{ row.kind }}{% endifchanged %}{{ row.n }}",
    "{% shout row.name %}{% shout row.name as x %}{{ x }}",
    "{% seen 'row' %}{{ row.n }}",
    "{% static 'a.css' %}{% static row.name as x %}{{ x }}",
    "{% get_static_prefix as x %}{{ x }}{{ row.n }}",
    "{% translate 'Yes' %}{% translate row.name %}{% translate 'No' as x %}{{ x }}",
    "{% with y=row.name %}{% now 'Y' as x %}{{ y }}{{ x|length }}{% endwith %}{{ x }}",
    "{% for other in rows %}{% cycle 'a' 'b' %}{% shout other.n %}{% endfor %}",
    "{{ row.name|lower }}{{ row.name|upper|length }}{{ forloop.counter }}",
]


@pytest.mark.parametrize("body", LOOPS)
@pytest.mark.parametrize("wrap", ["dict", "context"])
def test_loop_bodies_beside_a_python_node(body, wrap):
    source = (
        LOAD
        + "{{ x }}{% for row in rows %}"
        + body
        + "{% empty %}none{% endfor %}{{ x }}{% opaque %}"
        + "{% regroup rows by kind as groups %}{% for group in groups %}"
        + "{{ group.grouper }}{{ group.list|length }}{% endfor %}"
    )
    outputs = []
    for engine_class in (DjangoEngine, Engine):
        template = engine_class(libraries=LIBRARIES).from_string(source)
        if wrap == "context" or engine_class is DjangoEngine:
            outputs.append(template.render(Context(values())))
        else:
            outputs.append(template.render(values()))
    assert outputs[1] == outputs[0]


def test_python_that_kept_the_context_still_sees_the_loop():
    source = (
        "{% load live %}{% stash %}{% for row in rows %}{% peek 'row' %}"
        "{% now 'Y' as x %}{% peek 'x' %}{% endfor %}{% peek 'row' %}"
    )
    django = (
        DjangoEngine(libraries=LIBRARIES).from_string(source).render(Context(values()))
    )
    STASH.clear()
    rusty = Engine(libraries=LIBRARIES).from_string(source).render(values())
    assert "&#x27;d&#x27;" in django
    assert rusty == django


def python_calls(render, names):
    """How often Python functions with these names ran during `render()`."""
    calls = []

    def profile(frame, event, arg):
        if event == "call" and frame.f_code.co_name in names:
            calls.append(frame.f_code.co_name)

    sys.setprofile(profile)
    try:
        output = render()
    finally:
        sys.setprofile(None)
    return output, calls


@pytest.mark.parametrize(
    "body",
    [
        "{% cycle 'a' 'b' %}{{ row.n }}",
        "{% now 'Y' as x %}{% firstof row.n 'z' %}{% widthratio row.n 7 100 %}",
        "{% shout row.name %}{% static 'a.css' %}{% translate 'Yes' %}",
        "{% ifchanged row.kind %}{{ row.kind }}{% endifchanged %}{% csrf_token %}",
    ],
)
def test_loop_runs_on_native_scopes(body):
    source = LOAD + "{% for row in rows %}" + body + "{% endfor %}"
    template = Engine(libraries=LIBRARIES).from_string(source)
    expected = (
        DjangoEngine(libraries=LIBRARIES).from_string(source).render(Context(values()))
    )
    assert django_context.BaseContext.push.__code__.co_name == "push"
    output, calls = python_calls(lambda: template.render(values()), {"push"})
    assert output == expected
    # The loop adds no layer to the Django Context.
    assert calls.count("push") == python_calls(
        lambda: Engine(libraries=LIBRARIES).from_string(LOAD).render(values()),
        {"push"},
    )[1].count("push")


def test_named_cycle_loop_stays_on_the_django_context():
    source = LOAD + "{% for row in rows %}{% cycle 'a' 'b' as x %}{% endfor %}{{ x }}"
    template = Engine(libraries=LIBRARIES).from_string(source)
    baseline = Engine(libraries=LIBRARIES).from_string(LOAD)
    expected = (
        DjangoEngine(libraries=LIBRARIES).from_string(source).render(Context(values()))
    )
    output, calls = python_calls(lambda: template.render(values()), {"push"})
    # The named cycle writes to the `x` outside the loop.
    assert output == expected == "[opaque]abaa"
    _, base = python_calls(lambda: baseline.render(values()), {"push"})
    assert len(calls) > len(base)


def test_stock_filters_stay_native_after_an_isolated_tag():
    source = (
        "{% load live static %}{% opaque %}{% for row in rows %}"
        "{{ row.name|upper|title }}{{ row.n|add:1|default:'x' }}{% endfor %}"
    )
    template = Engine(libraries=LIBRARIES).from_string(source)
    expected = (
        DjangoEngine(libraries=LIBRARIES).from_string(source).render(Context(values()))
    )
    names = {
        defaultfilters.upper.__wrapped__.__code__.co_name,
        defaultfilters.title.__wrapped__.__code__.co_name,
        defaultfilters.add.__code__.co_name,
        defaultfilters.default.__code__.co_name,
    }
    output, calls = python_calls(lambda: template.render(values()), names)
    assert output == expected
    assert calls == []


def test_library_filter_still_replaces_a_stock_one_after_an_isolated_tag():
    source = "{% load live %}{% opaque %}{{ x|lower }}{{ x|upper }}"
    outputs = [
        engine_class(libraries=LIBRARIES).from_string(source).render(Context(values()))
        for engine_class in (DjangoEngine, Engine)
    ]
    assert outputs[0] == "[opaque]custom(outer)OUTER"
    assert outputs[1] == outputs[0]


@pytest.mark.parametrize(
    "body",
    [
        "{{ x }}{% firstof x as saved %}{{ saved }}",
        "{% with x='inner' %}{{ x }}{% endwith %}{{ x }}",
        "{% for row in rows %}{{ x }}{{ row.name }}{% endfor %}",
    ],
)
def test_with_runs_on_native_scopes(body):
    source = LOAD + "{% with x='local' %}" + body + "{% endwith %}{{ x }}{{ saved }}"
    template = Engine(libraries=LIBRARIES).from_string(source)
    baseline = Engine(libraries=LIBRARIES).from_string(LOAD)
    expected = (
        DjangoEngine(libraries=LIBRARIES).from_string(source).render(Context(values()))
    )
    output, calls = python_calls(lambda: template.render(values()), {"push"})
    assert output == expected
    assert calls == python_calls(lambda: baseline.render(values()), {"push"})[1]


@pytest.mark.parametrize("inside", ["{% seen 'x' %}", "{% peek 'x' %}"])
def test_with_keeps_observable_bindings_live(inside):
    source = LOAD + "{% stash %}{% with x='local' %}" + inside + "{% endwith %}{{ x }}"
    for engine in (DjangoEngine, Engine):
        template = engine(libraries=LIBRARIES).from_string(source)
        assert template.render(Context(values())) == "[opaque]localouter"
        STASH.clear()


def test_native_include_scopes_and_observable_children():
    templates = {
        "plain": "{{ x }}{% firstof x as name %}{{ name }}",
        "observer": "{% load live %}{% seen 'x' %}",
    }
    options = {
        "libraries": LIBRARIES,
        "loaders": [("django.template.loaders.locmem.Loader", templates)],
    }
    source = LOAD + "{% include child with x='inside' %}|{{ x }}|{{ name }}"
    compiled = Engine(**options).from_string(source)
    baseline = Engine(**options).from_string(LOAD)
    _, base = python_calls(lambda: baseline.render(values()), {"push"})
    for child in templates:
        data = dict(values(), child=child)
        expected = DjangoEngine(**options).from_string(source).render(Context(data))
        output, calls = python_calls(lambda: compiled.render(data), {"push"})
        assert output == expected
        if child == "plain":
            assert calls == base
        else:
            assert len(calls) > len(base)


def test_include_signal_sees_and_changes_bindings():
    from django.test.signals import template_rendered

    def receiver(template, context, **kwargs):
        if template.name == "plain":
            assert context["x"] == "inside"
            context["x"] = "changed"

    template = Engine(
        libraries=LIBRARIES,
        loaders=[("django.template.loaders.locmem.Loader", {"plain": "{{ x }}"})],
    ).from_string(LOAD + "{% include 'plain' with x='inside' %}{{ x }}")
    assert template.render(values()) == "[opaque]insideouter"
    template_rendered.connect(receiver)
    try:
        assert template.render(values()) == "[opaque]changedouter"
    finally:
        template_rendered.disconnect(receiver)


@pytest.mark.parametrize("retained", [False, True])
def test_long_output_runs_follow_context_changes(retained):
    source = LOAD + ("{% stash %}" if retained else "") + "{{ x }}|" * 15
    source += "{% firstof 'after' as x %}" + "{{ x }}|" * 15 + "{% seen 'x' %}"

    def change():
        if retained:
            STASH["context"].autoescape = False
        return "<x>"

    for engine_class in (DjangoEngine, Engine):
        STASH.clear()
        template = engine_class(libraries=LIBRARIES).from_string(source)
        data = {"x": change}
        output = template.render(
            Context(data) if engine_class is DjangoEngine else data
        )
        assert (
            output
            == "[opaque]"
            + ("<x>|" if retained else "&lt;x&gt;|") * 15
            + "after|" * 15
            + "after"
        )


@pytest.mark.parametrize(
    "child", ["{{ forloop.counter }}:{{ row.name }}", "{% load live %}{% seen 'row' %}"]
)
def test_warm_include_loop(child):
    options = dict(
        libraries=LIBRARIES,
        loaders=[
            (
                "django.template.loaders.cached.Loader",
                [("django.template.loaders.locmem.Loader", {"item": child})],
            )
        ],
    )
    source = (
        LOAD
        + "{% for row in rows %} {% include 'item' %}{{ row.kind }}{% empty %}empty{% endfor %}{{ row }}"
    )
    compiled = Engine(**options).from_string(source)
    expected = DjangoEngine(**options).from_string(source).render(Context(values()))
    assert compiled.render(values()) == expected
    output, calls = python_calls(lambda: compiled.render(values()), {"push"})
    assert output == expected
    assert compiled.render({"rows": []}) == "[opaque]empty"
    if "seen" in child:
        assert len(calls) >= len(values()["rows"])
    else:
        assert len(calls) < len(values()["rows"])


@pytest.mark.parametrize("prefix", ["", "{% opaque %}"])
def test_skipped_callback_and_cold_dynamic_include_stay_native(prefix):
    from django_rusty_templates import capture_fallbacks

    options = dict(
        libraries=LIBRARIES,
        loaders=[("django.template.loaders.locmem.Loader", {"item": "{{ label }}"})],
    )
    source = (
        "{% load live %}"
        + prefix
        + "{% regroup rows by kind as groups %}{{ groups|length }}"
        "{% for row in rows %}{{ forloop.counter }}:"
        "{% with label=row.name %}{% include child %}"
        "{% if missing %}{% seen 'label' %}{% opaque %}{% endif %}{% endwith %}"
        "{% firstof row.name as saved %}{{ saved }}{% endfor %}"
    )
    data = dict(values(), child="item")
    expected = DjangoEngine(**options).from_string(source).render(Context(data))
    template = Engine(**options).from_string(source)
    with capture_fallbacks() as report:
        output, calls = python_calls(
            lambda: template.render(data), {"push", "begin_render"}
        )
    assert output == expected
    assert calls == (["begin_render", "push"] if prefix else [])
    assert report.get("context", {}).get("export", 0) == int(bool(prefix))
    assert "regroup.expression" not in report.get("helper", {})
    assert "render_value_in_context" not in report.get("format", {})


@pytest.mark.parametrize("prefix", ["", "{% opaque %}"])
def test_first_observer_mid_loop_preserves_scopes_and_state(prefix):
    source = (
        "{% load live %}" + prefix + "{% firstof x as saved %}{% for row in rows %}"
        "{% cycle 'a' 'b' 'c' %}{% ifchanged row.kind %}new{% endifchanged %}"
        "{% with x=row.name %}{% autoescape off %}"
        "{% if forloop.counter == 2 %}{% stash %}{% seen 'x' %}{% endif %}"
        "{{ x }}{% endautoescape %}{% endwith %}"
        "{{ forloop.counter }}{{ x }}{% endfor %}{% seen 'saved' %}"
    )
    outputs = []
    for engine in (DjangoEngine, Engine):
        STASH.clear()
        template = engine(libraries=LIBRARIES).from_string(source)
        data = values()
        outputs.append(
            template.render(Context(data) if engine is DjangoEngine else data)
        )
        retained = STASH["context"]
        assert retained.autoescape
        assert retained["x"] == "outer"
        assert "row" not in retained and "forloop" not in retained
    assert outputs[1] == outputs[0]


@pytest.mark.parametrize("prefix", ["", "{% opaque %}"])
def test_dynamic_include_activates_live_loop_only_at_observer(prefix):
    options = dict(
        libraries=LIBRARIES,
        loaders=[
            (
                "django.template.loaders.locmem.Loader",
                {
                    "plain": "{{ label }}",
                    "observer": "{% load live %}{% seen 'label' %}{% seen 'item' %}{{ forloop.counter }}",
                },
            )
        ],
    )
    source = (
        "{% load live %}" + prefix + "{% for item in children %}"
        "{% include item with label=forloop.counter %}{% endfor %}{{ item }}{{ label }}"
    )
    data = {"children": ["plain", "observer", "plain"]}
    expected = DjangoEngine(**options).from_string(source).render(Context(data))
    template = Engine(**options).from_string(source)
    assert template.render(data) == expected
    assert template.render(data) == expected


def test_native_run_assignments_visible_to_next_callback():
    from django_rusty_templates import capture_fallbacks

    source = (
        LOAD + "{% firstof x as saved %}{% seen 'saved' %}"
        "{% regroup rows by kind as groups %}{% seen 'groups' %}"
    )
    expected = (
        DjangoEngine(libraries=LIBRARIES).from_string(source).render(Context(values()))
    )
    template = Engine(libraries=LIBRARIES).from_string(source)
    with capture_fallbacks() as report:
        assert template.render(values()) == expected
    assert "regroup.expression" not in report.get("helper", {})
    assert "render_value_in_context" not in report.get("format", {})


@pytest.mark.parametrize("replace", [False, True])
def test_querystring_reads_the_current_request_without_a_tag_fallback(replace):
    from django.template import RequestContext
    from django.test import RequestFactory

    from django_rusty_templates import capture_fallbacks

    source = LOAD + ("{% replace_request alternate %}" if replace else "")
    source += "{% querystring page=3 as link %}{% seen 'link' %}"
    data = {"alternate": RequestFactory().get("/?q=blue&page=2")}
    request = RequestFactory().get("/?q=red&page=1")
    expected = (
        DjangoEngine(libraries=LIBRARIES)
        .from_string(source)
        .render(RequestContext(request, data))
    )
    template = Engine(libraries=LIBRARIES).from_string(source)
    with capture_fallbacks() as report:
        assert template.render(data, request=request) == expected
    assert "querystring" not in report.get("tag", {})


def test_error_unwinds_exported_loop_and_with_scopes():
    source = (
        "{% load live %}{% for row in rows %}{% with x=row.name %}"
        "{% stash %}{{ fail }}{% endwith %}{% endfor %}"
    )

    def fail():
        assert STASH["context"]["forloop"]["counter"] == 1
        assert STASH["context"]["x"] == "<a>"
        raise RuntimeError("stop here")

    template = Engine(libraries=LIBRARIES).from_string(source)
    with pytest.raises(RuntimeError, match="stop here"):
        template.render(dict(values(), fail=fail))
    retained = STASH["context"]
    assert retained["x"] == "outer"
    assert retained.template is None
    assert retained.render_context.template is None
    assert "row" not in retained and "forloop" not in retained


def test_callback_can_delete_an_assignment_made_before_export():
    source = (
        "{% load live %}{% firstof x as saved %}{% discard_saved %}"
        "{{ saved|default:'gone' }}{% opaque %}"
    )
    expected = (
        DjangoEngine(libraries=LIBRARIES).from_string(source).render(Context(values()))
    )
    template = Engine(libraries=LIBRARIES).from_string(source)
    data = values()
    assert template.render(data) == expected == "gone[opaque]"
    assert "saved" not in data


def test_loop_inside_a_live_with_runs_on_native_scopes():
    """`with` adds a layer that refers back to the context. That reference
    must not count as Python code holding the context."""
    source = (
        LOAD + "{% with a=1 %}{% opaque %}{% for row in rows %}{{ row.n }}{{ a }}"
        "{% endfor %}{% endwith %}"
    )
    template = Engine(libraries=LIBRARIES).from_string(source)
    expected = (
        DjangoEngine(libraries=LIBRARIES).from_string(source).render(Context(values()))
    )
    output, calls = python_calls(lambda: template.render(values()), {"push"})
    assert output == expected
    # One for the render and one for `with`; none for the loop.
    assert len(calls) == 2
