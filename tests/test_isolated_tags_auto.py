"""`"isolated_tags": "auto"` tries every custom compiler as isolated, and goes
back to Django's parser when a compiler does something the isolated parser
can't reproduce (#455)."""

import sys
from types import ModuleType

import pytest
from django.core.exceptions import ImproperlyConfigured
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

from django_rusty_templates import Engine, RustyTemplates

MODULE = "rusty_isolated_tags_auto_tests"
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


def engines(source, debug=False):
    options = {
        "libraries": LIBRARIES,
        "builtins": [MODULE],
        "debug": debug,
        "loaders": [
            ("django.template.loaders.locmem.Loader", {"page.html": source}),
        ],
    }
    return DjangoEngine(**options), Engine(isolated_tags="auto", **options)


def values():
    return {"rows": ["a", "<b>"], "row": "x", "on": True}


NATIVE = [
    "{% load auto %}{% for row in rows %}{{ row }}{% endfor %}"
    "{% card t %}<b>{{ row|upper }}</b>{% endcard %}{{ row }}",
    "{% load auto %}{% if on %}{% card a %}{% mark %}{% card b %}{{ row }}"
    "{% endcard %}{% endcard %}{% endif %}{% mark %}",
    "{% load auto %}{% peek %}{{ row }}{% peek %}",
    "{% load auto %}{% renamed %}{{ row }}{% endcard %}{{ row }}",
    "{% load auto %}{% card a %}{% load mark from auto %}{% mark %}{% endcard %}",
]


@pytest.mark.parametrize("debug", [False, True])
@pytest.mark.parametrize("source", NATIVE)
def test_compilers_that_stay_in_their_span_compile_natively(calls, source, debug):
    django, rusty = engines(source, debug)
    expected = django.get_template("page.html").render(Context(values()))
    expected_calls = list(calls)
    calls.clear()
    template = rusty.get_template("page.html")
    assert template._is_native
    assert calls == expected_calls
    assert template.render(values()) == expected


# Each compiler here does something the isolated parser can't reproduce. The
# output shows what Django's parser gave it.
FALLBACK = [
    ("{% load auto %}{% if on %}{% inside %}{% endif %}", "[if/inside:]"),
    ("{% first %}{{ row }}", "[first:]x"),
    ("{% load auto %}{% area a %}{{ row }}{% endblock %}", "x"),
    ("{% load auto %}{% stripe 'a' 'b' as s %}{% cycle s %}{% cycle s %}", "aba"),
    ("{% load auto %}{% shadow %}{% now 'Y' %}", "[shadow:][mark:]"),
    ("{% load auto %}{% late %}{% full %}", "[late:][full:]"),
    ("{% load auto %}{% mark %}{% full %}", "[mark:][full:]"),
]


@pytest.mark.parametrize("debug", [False, True])
@pytest.mark.parametrize(("source", "output"), FALLBACK)
def test_compilers_that_need_djangos_parser_get_it(calls, source, output, debug):
    django, rusty = engines(source, debug)
    expected = django.get_template("page.html").render(Context(values()))
    assert expected == output
    template = rusty.get_template("page.html")
    assert not template._is_native
    assert template.render(values()) == expected


@pytest.mark.parametrize("debug", [False, True])
@pytest.mark.parametrize(
    ("body", "output"),
    [
        ("{% rewrite %}{{ row }}|{{ row }}", "[rewrite:]|x"),
        ("{% replace %}{{ row }}", "[replace:]replaced"),
        ("{% inject %}{{ row }}", "[inject:]injectedx"),
        ("{% drop %}{{ row }}!", "[drop:]x"),
        ("{% if on %}{% rewrite %}{{ row }}{% endif %}", "[rewrite:]"),
    ],
)
def test_compiler_token_edits_survive_region_compilation(calls, body, output, debug):
    source = "{% load auto %}" + body
    django, rusty = engines(source, debug)
    assert django.get_template("page.html").render(Context(values())) == output
    default = Engine(
        libraries=LIBRARIES,
        builtins=[MODULE],
        debug=debug,
        loaders=[("django.template.loaders.locmem.Loader", {"page.html": source})],
    )
    for engine in (default, rusty):
        template = engine.get_template("page.html")
        assert not template._is_native
        assert template.render(values()) == output


def test_compiler_sees_loader(calls):
    source = "{% load auto %}{% loader %}"
    django, rusty = engines(source)
    assert django.get_template("page.html").render(Context(values())) == "[Loader:]"
    assert rusty.get_template("page.html").render(values()) == "[Loader:]"


@pytest.mark.parametrize("cached", [True, False])
@pytest.mark.parametrize("auto", [True, False])
def test_compiler_reads_from_selected_loader(cached, auto):
    source = "{% read_source %}"
    loaders = [
        ("django.template.loaders.locmem.Loader", {}),
        ("django.template.loaders.locmem.Loader", {"page.html": source}),
    ]
    if cached:
        loaders = [("django.template.loaders.cached.Loader", loaders)]
    options = {"builtins": [MODULE], "loaders": loaders}
    engine = Engine(**options, **({"isolated_tags": "auto"} if auto else {}))
    expected = DjangoEngine(**options).get_template("page.html").render(Context())
    for _ in range(2):
        assert engine.get_template("page.html").render({}) == expected == f"[{source}:]"
    assert engine.from_string(source).render({}) == "[none:]"


def test_fallback_runs_the_compilers_again(calls):
    _, rusty = engines("{% load auto %}{% mark %}{% if on %}{% inside %}{% endif %}")
    rusty.get_template("page.html")
    assert calls == ["mark", "inside", "mark", "inside"]


def test_full_parser_tag_is_seen_before_any_compiler_runs(calls):
    _, rusty = engines("{% load auto %}{% mark %}{% full %}")
    rusty.get_template("page.html")
    assert calls == ["mark"]


@pytest.mark.parametrize("debug", [False, True])
def test_compiler_error_is_raised_without_a_second_call(calls, debug):
    source = "{% load auto %}{{ row }}\n{% broken %}"
    django, rusty = engines(source, debug)
    with pytest.raises(TemplateSyntaxError) as expected:
        django.get_template("page.html")
    calls.clear()
    with pytest.raises(TemplateSyntaxError) as info:
        rusty.get_template("page.html")
    assert calls == ["broken"]
    assert str(info.value) == str(expected.value)
    assert getattr(info.value, "raw_error_message", str(info.value)) == "broken tag"
    if debug:
        assert info.value.template_debug == expected.value.template_debug


def test_compiler_error_after_a_tripwire_comes_from_djangos_parser(calls):
    source = "{% load auto %}{% if on %}{% lost %}{% endif %}"
    django, rusty = engines(source)
    with pytest.raises(TemplateSyntaxError) as expected:
        django.get_template("page.html")
    calls.clear()
    with pytest.raises(TemplateSyntaxError) as info:
        rusty.get_template("page.html")
    # Once in isolation, then by Django's parser, which compiles a failing
    # template twice with or without the option.
    assert calls == ["lost", "lost", "lost"]
    assert str(info.value) == str(expected.value)
    assert (
        getattr(info.value, "raw_error_message", str(info.value))
        == "needs a block, has 2"
    )


def test_named_compilers_are_not_watched(calls, monkeypatch):
    source = "{% load auto %}{% if on %}{% inside %}{% endif %}"
    compiler = sys.modules[MODULE].register.tags["inside"]
    monkeypatch.setattr(compiler, "rusty_isolated_compiler", True, raising=False)
    _, rusty = engines(source)
    template = rusty.get_template("page.html")
    assert template._is_native
    # The compiler's author vouched for it, so it sees only its own entry.
    assert template.render(values()) == "[inside:]"


def test_default_and_mapping_engines_dont_try_every_compiler(calls):
    source = "{% load auto %}{% mark %}"
    assert not Engine(libraries=LIBRARIES).from_string(source)._is_native
    engine = Engine(libraries=LIBRARIES, isolated_tags={"auto": ["card"]})
    assert not engine.from_string(source)._is_native


def test_backend_passes_the_option_through(monkeypatch):
    monkeypatch.setattr("django_rusty_templates.get_installed_libraries", dict)
    backend = RustyTemplates(
        {
            "NAME": "rusty",
            "DIRS": [],
            "APP_DIRS": False,
            "OPTIONS": {"libraries": LIBRARIES, "isolated_tags": "auto"},
        }
    )
    assert backend.from_string("{% load auto %}{% mark %}")._is_native


def test_other_strings_are_rejected():
    with pytest.raises(ImproperlyConfigured) as info:
        Engine(libraries=LIBRARIES, isolated_tags="all")
    assert str(info.value) == (
        'isolated_tags must be "auto" or a mapping from a template library to '
        "a list of its tag names."
    )
