"""Custom tag compilers get the same parser state as under Django.

Each compiler below does one thing a `register.tag` compile function is
allowed to do with `parser`. The template is rendered by Django and by Rusty,
and the two must agree, with the compiler called the same number of times.
"""

import sys
from types import ModuleType

import pytest
from django.template import (
    Context,
    Engine as DjangoEngine,
    Library,
    Node,
    NodeList,
    TemplateSyntaxError,
)
from django.template.base import Token, TokenType
from django.template.defaulttags import cycle
from django.template.loader_tags import do_block

from django_rusty_templates import Engine

MODULE = "rusty_custom_compiler_parity_tests"
LIBRARIES = {"auto": MODULE}


class EchoNode(Node):
    child_nodelists = ("nodelist",)

    def __init__(self, label, nodelist=None):
        self.label = label
        self.nodelist = nodelist or NodeList()

    def render(self, context):
        return f"[{self.label}:{self.nodelist.render(context)}]"


class FirstNode(EchoNode):
    must_be_first = True


def body(parser, name):
    nodelist = parser.parse((f"end{name}",))
    parser.delete_first_token()
    return nodelist


def card(parser, token):
    title = token.split_contents()[1]
    return EchoNode(title, body(parser, "card"))


def mark(parser, token):
    return EchoNode("mark")


def peek(parser, token):
    # Reading the tokens ahead is the same on both parsers.
    upcoming = parser.tokens[-1].contents if parser.tokens else ""
    if parser.tokens:
        parser.prepend_token(parser.next_token())
    return EchoNode(f"peek {upcoming.strip()[:6]}")


def renamed(parser, token):
    # Rewriting the compiler's own token before delegating is common.
    token.contents = "card renamed"
    return card(parser, token)


def inside(parser, token):
    enclosing = [command for command, _ in parser.command_stack]
    return EchoNode("/".join(enclosing))


def loader(parser, token):
    return EchoNode(type(parser.origin.loader).__name__)


def read_source(parser, token):
    origin = parser.origin
    if origin.loader is None:
        return EchoNode("none")
    return EchoNode(origin.loader.get_contents(origin))


def rewrite(parser, token):
    parser.tokens[-1].contents = "rewritten"
    return EchoNode("rewrite")


def replace(parser, token):
    parser.tokens = [Token(TokenType.TEXT, "replaced")]
    return EchoNode("replace")


def inject(parser, token):
    parser.prepend_token(Token(TokenType.TEXT, "injected"))
    return EchoNode("inject")


def drop(parser, token):
    parser.tokens.pop(0)
    return EchoNode("drop")


def first(parser, token):
    return FirstNode("first")


def area(parser, token):
    return do_block(parser, token)


def stripe(parser, token):
    return cycle(parser, token)


def shadow(parser, token):
    parser.tags["now"] = mark
    return EchoNode("shadow")


def broken(parser, token):
    raise TemplateSyntaxError("broken tag")


def lost(parser, token):
    raise TemplateSyntaxError(f"needs a block, has {len(parser.command_stack)}")


def full(parser, token):
    return EchoNode("full")


full.rusty_requires_full_parser = True


def late(parser, token):
    parser.tags["full"] = full
    return EchoNode("late")


COMPILERS = [
    card,
    mark,
    peek,
    renamed,
    inside,
    loader,
    read_source,
    rewrite,
    replace,
    inject,
    drop,
    first,
    area,
    stripe,
    shadow,
    broken,
    lost,
    late,
]


@pytest.fixture(autouse=True)
def calls(monkeypatch):
    calls = []
    module = ModuleType(MODULE)
    module.register = Library()

    def counted(compiler):
        def compile_tag(parser, token):
            calls.append(compiler.__name__)
            return compiler(parser, token)

        return compile_tag

    for compiler in COMPILERS:
        module.register.tag(compiler.__name__, counted(compiler))
    module.register.tag("full", full)
    monkeypatch.setitem(sys.modules, MODULE, module)
    return calls


def outcome(engine_class, source, calls):
    """What rendering `source` gives, and how often compilers ran."""
    calls.clear()
    loader = ("django.template.loaders.locmem.Loader", {"page.html": source})
    engine = engine_class(libraries=LIBRARIES, loaders=[loader])
    context = Context({"row": "x", "on": True, "rows": [1, 2]})
    try:
        result = engine.get_template("page.html").render(context)
    except TemplateSyntaxError as error:
        result = type(error)
    return result, list(calls)


COMPILER_SOURCES = [
    # A block tag with a body, alone, nested and inside a loop.
    "{% card a %}{{ row }}{% endcard %}",
    "{% card a %}{% card b %}{{ row }}{% endcard %}{% endcard %}",
    "{% for r in rows %}{% card a %}{{ r }}{{ forloop.counter }}{% endcard %}{% endfor %}",
    "{% mark %}{{ row }}",
    # Reading the next token and putting it back.
    "{% peek %}{{ row }}",
    # Changing the compiler's own token.
    "{% renamed %}{{ row }}{% endcard %}",
    # `parser.command_stack` holds the enclosing native block tags.
    "{% if on %}{% inside %}{% endif %}",
    "{% for r in rows %}{% inside %}{% endfor %}",
    "{% if on %}{% lost %}{% endif %}",
    # `parser.origin.loader` is the loader that found the template.
    "{% loader %}",
    # Changing the tokens that follow the tag.
    "{% rewrite %}{{ row }}|{{ row }}",
    "{% if on %}{% rewrite %}{{ row }}{% endif %}",
    "{% replace %}{{ row }}",
    "{% inject %}{{ row }}",
    "{% drop %}{{ row }}!",
    # A `must_be_first` node after other content is refused.
    "{% first %}{{ row }}",
    # Django's own block and cycle compilers under other names.
    "{% area a %}{{ row }}{% endblock %}",
    "{% stripe 'a' 'b' as s %}{% cycle s %}{% cycle s %}",
    # Registering compilers while compiling.
    "{% shadow %}{% now 'Y' %}",
    "{% late %}{% full %}",
    "{% broken %}",
]

BODY_SOURCES = [
    "{% cycle 'a' 'b' %}{{ row }}",
    "{% cycle 'a' 'b' as c %}{{ row }}{% endcard %}{% cycle c %}{% card z %}",
    "{% endcard %}{% cycle 'a' 'b' as c %}{% card z %}{% cycle c %}{% cycle c %}",
    "{% block b %}{{ row }}{% endblock %}",
    "{% for r in rows %}{% cycle 'x' 'y' %}{% resetcycle %}{% endfor %}",
    "{% with v=row %}{% if on %}{% for r in rows %}{{ v }}{{ r }}{{ forloop.counter }}{% endfor %}{% endif %}{% endwith %}",
    "{% card q %}{% card r %}{{ row }}{% endcard %}{% endcard %}",
]


@pytest.mark.parametrize("source", COMPILER_SOURCES)
def test_compiler_sees_what_it_sees_under_django(calls, source):
    source = "{% load auto %}" + source
    assert outcome(Engine, source, calls) == outcome(DjangoEngine, source, calls)


@pytest.mark.parametrize("body", BODY_SOURCES)
def test_tags_in_a_custom_body_share_the_template_state(calls, body):
    source = "{% load auto %}{% card a %}" + body + "{% endcard %}"
    assert outcome(Engine, source, calls) == outcome(DjangoEngine, source, calls)


def test_custom_body_can_be_inspected(calls):
    """A compiler may look at the nodes of the body it parsed."""
    seen = []

    def inspect(parser, token):
        nodelist = parser.parse(("endinspect",))
        parser.delete_first_token()
        seen.append([type(node).__name__ for node in nodelist])
        return EchoNode("inspect", nodelist)

    sys.modules[MODULE].register.tag("inspect", inspect)
    source = (
        "{% load auto %}{% inspect %}a{{ row }}{% if on %}b{% endif %}{% endinspect %}"
    )
    results = []
    for engine_class in (DjangoEngine, Engine):
        seen.clear()
        template = engine_class(libraries=LIBRARIES).from_string(source)
        results.append((template.render(Context({"row": "x", "on": True})), list(seen)))
    assert results[0] == results[1]
    assert results[0][0] == "[inspect:axb]"


@pytest.mark.parametrize("cached", [True, False])
def test_compiler_reads_from_selected_loader(calls, cached):
    source = "{% read_source %}"
    loaders = [
        ("django.template.loaders.locmem.Loader", {}),
        ("django.template.loaders.locmem.Loader", {"page.html": source}),
    ]
    if cached:
        loaders = [("django.template.loaders.cached.Loader", loaders)]
    options = {"builtins": [MODULE], "loaders": loaders}
    engine = Engine(**options)
    expected = DjangoEngine(**options).get_template("page.html").render(Context())
    for _ in range(2):
        assert engine.get_template("page.html").render({}) == expected == f"[{source}:]"
    assert engine.from_string(source).render({}) == "[none:]"


def test_nested_compilation_cannot_consume_another_parsers_body():
    engine = Engine(libraries=LIBRARIES)
    saved = []

    def inner(parser, token):
        # Both compilers are on this thread. The outer parser must not
        # advance the inner template's lexer.
        outer = saved[0]
        assert outer.engine._compile_body(outer, 0, ["endinner"]) is None
        return EchoNode("inner", body(parser, "inner"))

    def outer(parser, token):
        saved.append(parser)
        nested = engine.from_string("{% load auto %}{% inner %}nested{% endinner %}")
        assert nested.render({}) == "[inner:nested]"
        with pytest.raises(TemplateSyntaxError):
            engine.from_string("{% load auto %}{% broken %}")
        return EchoNode("outer", body(parser, "outer"))

    register = sys.modules[MODULE].register
    register.tag("inner", inner)
    register.tag("outer", outer)
    template = engine.from_string("{% load auto %}{% outer %}{{ x }}{% endouter %}")
    assert template.render({"x": "restored"}) == "[outer:restored]"
    assert saved[0].engine._compile_body(saved[0], 0, ["endouter"]) is None


def test_edited_sources_outlive_compilation():
    engine = Engine(libraries=LIBRARIES)
    source = "{% load auto %}é{% rewrite %}old{% rewrite %}x{{ row }}"
    templates = [engine.from_string(source) for _ in range(12)]
    for index, template in enumerate(templates):
        assert (
            template.render({"row": index})
            == f"é[rewrite:]rewritten[rewrite:]rewritten{index}"
        )


@pytest.mark.parametrize(
    "operation, expected",
    [
        ("bool", "a[mark:]b"),
        ("len", "a[mark:]b"),
        ("append", "a[mark:]b!"),
        ("replace", "x[mark:]b"),
        ("delete", "ab"),
        ("reverse", "b[mark:]a"),
        ("slice", "a!"),
        ("clear", ""),
        ("extend", "a[mark:]b!!"),
        ("edit", "A[mark:]b"),
    ],
)
def test_body_list_operations_match_django(calls, operation, expected):
    from django.template.base import TextNode

    from django_rusty_templates import capture_fallbacks

    def change(parser, token):
        nodes = body(parser, "change")
        if operation == "bool":
            assert nodes
        elif operation == "len":
            assert len(nodes) == len(list(nodes)) == 3
        elif operation == "append":
            nodes.append(TextNode("!"))
        elif operation == "replace":
            nodes[0] = TextNode("x")
        elif operation == "delete":
            del nodes[1]
        elif operation == "reverse":
            nodes.reverse()
        elif operation == "slice":
            nodes[1:] = [TextNode("!")]
        elif operation == "clear":
            nodes.clear()
            assert not nodes
        elif operation == "extend":
            nodes += [TextNode("!"), TextNode("!")]
        elif operation == "edit":
            nodes[0].s = "A"
        return EchoNode("change", nodes)

    sys.modules[MODULE].register.tag("change", change)
    source = "{% load auto %}{% change %}a{% mark %}b{% endchange %}"
    reference = outcome(DjangoEngine, source, calls)
    with capture_fallbacks() as report:
        assert (
            outcome(Engine, source, calls)
            == reference
            == (f"[change:{expected}]", ["mark"])
        )
    assert report["parser"].get("body_inspection", 0) == int(operation != "bool")
    assert "django" not in report["parser"]


def test_inspection_reuses_nested_block_nodes(calls):
    created = []

    def child(parser, token):
        node = EchoNode("child", body(parser, "child"))
        created.append(node)
        return node

    def inspect(parser, token):
        nodes = body(parser, "inspect")
        assert nodes.get_nodes_by_type(EchoNode) == created
        assert len(created) == 2
        return EchoNode("inspect", nodes)

    register = sys.modules[MODULE].register
    register.tag("child", child)
    register.tag("inspect", inspect)
    source = (
        "{% load auto %}{% inspect %}é{% if on %}{% child %}{{ row }}{% endchild %}"
        "{% endif %}{% child %}2{% endchild %}{% endinspect %}"
    )
    for engine in (DjangoEngine, Engine):
        created.clear()
        assert outcome(engine, source, calls) == ("[inspect:é[child:x][child:2]]", [])


def test_fragment_body_preserves_django_escaping(calls):
    from django.utils.safestring import SafeString

    class Fragment(Node):
        def __init__(self, nodes):
            self.nodelist = nodes

        def render(self, context):
            rendered = self.nodelist.render(context)
            assert isinstance(rendered, SafeString)
            context["header"] = rendered
            return ""

    def fragment(parser, token):
        return Fragment(body(parser, "fragment"))

    sys.modules[MODULE].register.tag("fragment", fragment)
    source = "{% load auto %}{% fragment %}<b>{{ x }}</b>{% endfragment %}{{ header }}"
    for engine in (DjangoEngine, Engine):
        template = engine(libraries=LIBRARIES).from_string(source)
        assert template.render(Context({"x": "a < b"})) == "<b>a &lt; b</b>"
