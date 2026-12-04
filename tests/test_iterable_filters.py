"""`dictsort`, `random`, `safeseq`, `escapeseq` and `unordered_list` given a
`QuerySet`-like object, a generator or another iterable that isn't a list
(#458). Rusty iterates these itself, and each template renders what Django
renders, or raises the same type of exception."""

import random
from collections import deque

import pytest
from django.template import engines
from django.utils.safestring import mark_safe

ROWS = [
    {"name": "b<", "age": 2},
    {"name": "a&", "age": 3},
    {"name": "c", "age": 1},
]
WORDS = ["b<", mark_safe("<i>a</i>"), 3, "c&"]
NESTED = ["one<", ["two", ["three&"], "four"], "five"]


class Results:
    """Sized, indexable and iterable, like a `QuerySet`."""

    def __init__(self, items):
        self.items = list(items)

    def __len__(self):
        return len(self.items)

    def __getitem__(self, index):
        return self.items[index]

    def __iter__(self):
        return iter(self.items)


class OldStyle:
    """Iterable through `__getitem__` alone."""

    def __init__(self, items):
        self.items = list(items)

    def __getitem__(self, index):
        return self.items[index]


class Failing:
    def __init__(self, error):
        self.error = error

    def __iter__(self):
        yield "first"
        raise self.error("failed")

    def __len__(self):
        return 2

    def __getitem__(self, index):
        raise self.error("failed")


class ListSubclass(list):
    pass


class TupleSubclass(tuple):
    __slots__ = ()


def generator(items):
    yield from items


WRAPPERS = {
    "list": list,
    "tuple": tuple,
    "list-subclass": ListSubclass,
    "tuple-subclass": TupleSubclass,
    "generator": generator,
    "iterator": iter,
    "deque": deque,
    "results": Results,
    "old-style": OldStyle,
    "map": lambda items: map(lambda item: item, items),  # noqa: C417
    "dict-values": lambda items: dict(enumerate(items)).values(),
}

OTHER_VALUES = {
    "none": lambda: None,
    "int": lambda: 7,
    "text": lambda: "a<b",
    "safe-text": lambda: mark_safe("a<b"),
    "dict": lambda: {"x<": 1, "y": 2},
    "empty-results": lambda: Results([]),
    "empty-generator": lambda: generator([]),
    "value-error": lambda: Failing(ValueError),
    "type-error": lambda: Failing(TypeError),
    "attribute-error": lambda: Failing(AttributeError),
    "index-error": lambda: Failing(IndexError),
}

TEMPLATES = {
    "rows": [
        "{% for row in value|dictsort:'name' %}{{ row.name }},{% endfor %}",
        "{% for row in value|dictsortreversed:'age' %}{{ row.name }},{% endfor %}",
        "{{ value|dictsort:'missing' }}|{{ value|dictsort:'name'|length }}",
        "{{ value|random }}",
    ],
    "words": [
        "{{ value|escapeseq|join:', ' }}",
        "{{ value|safeseq|join:', ' }}",
        "{% autoescape off %}{{ value|escapeseq|join:', ' }}{% endautoescape %}",
        "{{ value|random }}",
        "{{ value|unordered_list }}",
        "{{ value|dictsort:'name' }}",
    ],
    "nested": [
        "{{ value|unordered_list }}",
        "{% autoescape off %}{{ value|unordered_list }}{% endautoescape %}",
        "{{ value|escapeseq|length }}",
    ],
}

SOURCES = {"rows": ROWS, "words": WORDS, "nested": NESTED}

CASES = [
    (
        f"{kind}-{name}",
        template,
        lambda kind=kind, name=name: WRAPPERS[name](SOURCES[kind]),
    )
    for kind, templates in TEMPLATES.items()
    for template in templates
    for name in WRAPPERS
] + [
    (name, template, make)
    for name, make in OTHER_VALUES.items()
    for templates in TEMPLATES.values()
    for template in templates
]


def outcome(engine, source, value):
    random.seed(5)
    try:
        return engine.from_string(source).render({"value": value})
    except Exception as error:  # noqa: BLE001
        # Rusty writes its own messages, so compare the type only.
        return type(error)


@pytest.mark.parametrize(("name", "source", "make"), CASES)
def test_iterables_match_django(name, source, make):
    # Each engine gets its own value: a generator can be walked once.
    expected = outcome(engines["django"], source, make())
    actual = outcome(engines["rusty"], source, make())
    assert actual == expected


def test_generator_of_nested_generators_is_walked_once():
    def make():
        return generator(["one", generator(["two", "three"]), "four"])

    source = "{{ value|unordered_list }}"
    expected = outcome(engines["django"], source, make())
    assert outcome(engines["rusty"], source, make()) == expected
    assert "<li>two</li>" in expected
