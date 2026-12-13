"""Built-in tags next to an unmarked custom tag (#455). Django's parser
compiles such a template, and Rust renders these tags with the region around
them instead of calling each Django node. Each template renders the same
through Django."""

import sys
from types import ModuleType

import pytest
from django.template import Context, Engine as DjangoEngine, Library, Node
from django.template import defaulttags
from django.templatetags import i18n, static
from django.utils import translation

from django_rusty_templates import Engine

MODULE = "rusty_region_builtin_tags"
LIBRARIES = {
    "probes": MODULE,
    "replacements": MODULE + "_replacements",
    "i18n": "django.templatetags.i18n",
    "static": "django.templatetags.static",
}
LOAD = "{% load probes i18n static %}"


class ProbeNode(Node):
    """Shows what a Python node sees of the context at this point."""

    def __init__(self, name):
        self.name = name

    def render(self, context):
        return f"[{context.get(self.name)}|{context.autoescape}]"


class AssignNode(Node):
    def __init__(self, name, value):
        self.name = name
        self.value = value

    def render(self, context):
        context[self.name] = self.value
        return ""


class FailNode(Node):
    def render(self, context):
        raise RuntimeError("probe failed")


def build_library():
    register = Library()

    @register.tag
    def probe(parser, token):
        return ProbeNode(token.split_contents()[1])

    @register.tag
    def assign(parser, token):
        _, name, value = token.split_contents()
        return AssignNode(name, value)

    @register.tag
    def fail(parser, token):
        return FailNode()

    return register


def build_replacements():
    register = Library()

    @register.tag
    def now(parser, token):
        return ProbeNode("replaced")

    return register


@pytest.fixture(autouse=True)
def libraries(monkeypatch):
    for name, build in (
        (MODULE, build_library),
        (MODULE + "_replacements", build_replacements),
    ):
        module = ModuleType(name)
        module.register = build()
        monkeypatch.setitem(sys.modules, name, module)


def values():
    return {
        "rows": [{"name": "<a>", "n": 3}, {"name": "b & c", "n": 0}],
        "pairs": [(1, "<x>"), (2, "y")],
        "html": "<b>bold</b>",
        "csrf_token": "token",
        "count": 2,
        "replaced": "custom now",
    }


SOURCES = [
    # with
    "{% probe x %}{% with x=html y=count %}{{ x }}{{ y }}{% probe x %}{% endwith %}{{ x }}",
    "{% probe x %}{% with html as x %}{{ x }}{% probe x %}{% endwith %}{% probe x %}",
    "{% probe x %}{% with x=1 %}{% assign x 2 %}{{ x }}{% endwith %}[{{ x }}]",
    "{% probe x %}{% with x=1 %}{% with x=2 %}{% probe x %}{{ x }}{% endwith %}"
    "{% probe x %}{{ x }}{% endwith %}",
    "{% probe x %}{% for row in rows %}{% with name=row.name %}{{ name }}"
    "{% probe name %}{{ forloop.counter }}{% endwith %}{% endfor %}",
    # A loop Django runs, with a region inside each pass.
    "{% probe x %}{% for n, text in pairs %}{% with t=text %}{{ t }}{{ n }}"
    "{% probe t %}{% endwith %}{% endfor %}",
    # autoescape
    "{% probe x %}{% autoescape off %}{{ html }}{% probe x %}"
    "{% autoescape on %}{{ html }}{% probe x %}{% endautoescape %}{% endautoescape %}"
    "{{ html }}{% probe x %}",
    # spaceless and filter
    "{% probe x %}{% spaceless %}<p> <b> {{ html }} </b> </p> {% probe x %} <i> </i>"
    "{% endspaceless %}",
    "{% probe x %}{% filter upper %}{{ html }}{% probe count %}{% endfilter %}",
    "{% probe x %}{% filter force_escape|lower %}<B>{{ html }}</B>{% endfilter %}",
    "{% probe var %}{% filter upper %}{% probe var %}{{ var }}{% endfilter %}",
    # firstof, now, widthratio, templatetag, csrf_token
    "{% probe x %}{% firstof missing html 'z' %}{% firstof missing '<lit>' %}",
    "{% probe x %}{% firstof missing html as x %}{% probe x %}{{ x }}",
    "{% probe x %}{% now 'Y' as x %}{% probe missing %}{% if x %}year{% endif %}",
    "{% probe x %}{% widthratio count 4 100 %}{% widthratio count 4 100 as x %}"
    "{% probe x %}",
    "{% probe x %}{% templatetag openblock %}{% templatetag closevariable %}"
    "{{ count }}{{ count }}",
    "{% probe x %}{% csrf_token %}{{ count }}",
    # static
    "{% probe x %}{% static 'a b.css' %}{% static html %}{% static 'c.css' as x %}"
    "{% probe x %}",
    # translate and blocktranslate
    "{% probe x %}{% translate 'Yes' %}{% translate html %}{% translate 'No' as x %}"
    "{% probe x %}",
    "{% probe x %}{% blocktranslate with n=html %}Hello {{ n }}{% endblocktranslate %}"
    "{% blocktranslate count n=count %}one{% plural %}{{ n }} many"
    "{% endblocktranslate %}",
    "{% probe x %}{% blocktranslate asvar x %}Yes{% endblocktranslate %}{% probe x %}",
    # A language Django's node activates applies to the region inside it.
    "{% probe x %}{% language 'de' %}{% translate 'Yes' %}{{ count }}"
    "{% blocktranslate %}No{% endblocktranslate %}{% endlanguage %}{% translate 'Yes' %}",
    # Independent cycles use the render context even inside a Django loop.
    "{% probe x %}{% for n, text in pairs %}{% cycle 'a' 'b' %}{{ text }}{% endfor %}",
    "{% probe x %}{% for row in rows %}{% cycle 'a' 'b' %}{% resetcycle %}{% endfor %}",
    # Shared cycles and their resets keep the same Django state.
    "{% probe x %}{% for row in rows %}{% cycle 'a' 'b' as c %}{{ row.n }}"
    "{% cycle c %}{% endfor %}{% resetcycle %}{% cycle 'x' 'y' %}",
    "{% probe x %}{% for row in rows %}{% ifchanged row.n %}{{ row.n }}{% endifchanged %}"
    "{% with n=row.n %}{{ n }}{% endwith %}{% endfor %}",
]


@pytest.mark.parametrize("debug", [False, True])
@pytest.mark.parametrize("source", SOURCES)
def test_builtin_tags_beside_a_custom_tag(source, debug):
    with translation.override("fr"):
        django, rusty = (
            engine_class(libraries=LIBRARIES, debug=debug)
            .from_string(LOAD + source)
            .render(Context(values()))
            for engine_class in (DjangoEngine, Engine)
        )
    assert rusty == django


NATIVE_SOURCE = (
    "{% for row in rows %}{% cycle 'odd' 'even' %}{% endfor %}"
    "{% probe x %}{% with x=html %}{{ x }}{% endwith %}"
    "{% autoescape off %}{{ html }}{% endautoescape %}"
    "{% spaceless %}<p> {{ count }} </p> <i></i>{% endspaceless %}"
    "{% filter upper %}{{ html }}{% endfilter %}"
    "{% firstof missing html %}{% now 'Y' %}{% csrf_token %}"
    "{% widthratio count 4 100 %}{% templatetag openblock %}"
    "{% static 'a.css' %}{% translate 'Yes' %}"
    "{% blocktranslate %}No {{ count }}{% endblocktranslate %}"
)
NATIVE_NODES = [
    defaulttags.CycleNode,
    defaulttags.WithNode,
    defaulttags.AutoEscapeControlNode,
    defaulttags.SpacelessNode,
    defaulttags.FilterNode,
    defaulttags.FirstOfNode,
    defaulttags.NowNode,
    defaulttags.CsrfTokenNode,
    defaulttags.WidthRatioNode,
    defaulttags.TemplateTagNode,
    static.StaticNode,
    i18n.TranslateNode,
    i18n.BlockTranslateNode,
]


def test_rust_renders_the_builtin_tags(monkeypatch):
    django = (
        DjangoEngine(libraries=LIBRARIES)
        .from_string(LOAD + NATIVE_SOURCE)
        .render(Context(values()))
    )
    template = Engine(libraries=LIBRARIES).from_string(LOAD + NATIVE_SOURCE)

    def unexpected(self, context):
        raise AssertionError(f"{type(self).__name__} rendered in Python")

    for node_class in NATIVE_NODES:
        monkeypatch.setattr(node_class, "render", unexpected)
    assert template.render(Context(values())) == django
    # Django's nodes are still there to inspect.
    nodes = template.nodelist
    for node_class in NATIVE_NODES:
        assert nodes.get_nodes_by_type(node_class)
    assert template._is_native


def test_replaced_builtin_stays_a_python_node():
    source = (
        "{% load probes replacements %}{% probe x %}{% now 'Y' %}{{ count }}{{ count }}"
    )
    django, rusty = (
        engine_class(libraries=LIBRARIES).from_string(source).render(Context(values()))
        for engine_class in (DjangoEngine, Engine)
    )
    assert django == "[None|True][custom now|True]22"
    assert rusty == django


def test_context_after_an_error_inside_with_and_autoescape():
    source = (
        LOAD
        + "{% probe x %}{% with x=1 %}{% autoescape off %}{% fail %}"
        + "{% endautoescape %}{% endwith %}"
    )
    states = []
    for engine_class in (DjangoEngine, Engine):
        context = Context(values())
        depth = len(context.dicts)
        template = engine_class(libraries=LIBRARIES).from_string(source)
        with pytest.raises(RuntimeError, match="probe failed"):
            template.render(context)
        assert len(context.dicts) == depth
        assert "x" not in context
        states.append(context.autoescape)
    # Django's autoescape node leaves the setting changed after an error.
    # Rust puts it back, as it does when it compiles the whole template.
    assert states == [False, True]


@pytest.mark.parametrize("prefix", ["", "before "])
def test_leading_load_avoids_duplicate_compilation(monkeypatch, prefix):
    from django_rusty_templates.interop import NativeParser

    # Exercise region compilation even when custom tags use the shared parser.
    probe = sys.modules[MODULE].register.tags["probe"]
    monkeypatch.setattr(probe, "rusty_requires_full_parser", True, raising=False)
    probes = []
    original = NativeParser.native_leaf_supported

    def record(parser, source):
        probes.append(source)
        return original(parser, source)

    monkeypatch.setattr(NativeParser, "native_leaf_supported", record)
    source = prefix + LOAD + "{% probe count %}{{ html }}"
    expected = (
        DjangoEngine(libraries=LIBRARIES).from_string(source).render(Context(values()))
    )
    assert Engine(libraries=LIBRARIES).from_string(source).render(values()) == expected
    assert probes == ([LOAD + LOAD] if prefix else [])
