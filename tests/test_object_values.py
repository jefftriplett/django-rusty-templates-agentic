"""Model instances, lazy translations, `Decimal`s and other values that aren't
plain strings or ints, given to the string filters, `pluralize` and
`stringformat` (#459). Rusty converts them itself, and each template renders
what Django renders, or raises the same type of exception."""

import datetime
import uuid
import zoneinfo
from collections import OrderedDict
from decimal import Decimal

import pytest
from django.template import engines
from django.utils.functional import lazystr
from django.utils.safestring import SafeData, mark_safe

TEXT = "Call <b>www.example.com</b> or 1-800-FLOWERS & more words here"


class Named:
    """Like a model instance: text comes from `__str__`."""

    def __init__(self, text):
        self.text = text

    def __str__(self):
        return self.text

    def __repr__(self):
        return f"<Named {self.text}>"


class Sized(Named):
    def __init__(self, text, length):
        super().__init__(text)
        self.length = length

    def __len__(self):
        return self.length


class Raises:
    def __init__(self, error):
        self.error = error

    def __str__(self):
        raise self.error("failed")

    def __float__(self):
        raise self.error("failed")

    def __len__(self):
        raise self.error("failed")

    def __repr__(self):
        return "<Raises>"


class SafeObject(SafeData):
    """Safe without being a string."""

    def __str__(self):
        return TEXT

    def __html__(self):
        return TEXT

    def __repr__(self):
        return "<SafeObject>"


class TextSubclass(str):
    __slots__ = ()


VALUES = {
    "object": lambda: Named(TEXT),
    "object-safe-str": lambda: Named(mark_safe(TEXT)),
    "object-empty": lambda: Named(""),
    "lazy": lambda: lazystr(TEXT),
    "lazy-safe": lambda: lazystr(mark_safe(TEXT)),
    "safe-object": SafeObject,
    "str-subclass": lambda: TextSubclass(TEXT),
    "none": lambda: None,
    "int": lambda: 1234567,
    "one": lambda: 1,
    "big-int": lambda: 10**400,
    "float": lambda: 1.5,
    "float-one": lambda: 1.0,
    "nan": lambda: float("nan"),
    "true": lambda: True,
    "decimal": lambda: Decimal("2.50"),
    "decimal-one": lambda: Decimal(1),
    "decimal-nan": lambda: Decimal("NaN"),
    "decimal-infinity": lambda: Decimal("Infinity"),
    "decimal-huge": lambda: Decimal("1e400"),
    "text-one": lambda: " 1 ",
    "text-number": lambda: "1_0",
    "sized-one": lambda: Sized(TEXT, 1),
    "sized-two": lambda: Sized(TEXT, 2),
    "tuple": lambda: (1, 2),
    "tuple-one": lambda: (1,),
    "dict": lambda: {"a": 1},
    "bytes": lambda: b"abc",
    "value-error": lambda: Raises(ValueError),
    "type-error": lambda: Raises(TypeError),
    "runtime-error": lambda: Raises(RuntimeError),
}

FILTERS = [
    "truncatechars:9",
    "truncatechars:missing",
    "truncatewords:2",
    "truncatechars_html:9",
    "truncatewords_html:2",
    "phone2numeric",
    "striptags",
    "urlize",
    "urlizetrunc:8",
    "pluralize",
    "pluralize:'y,ies'",
    "pluralize:'a,b,c'",
    "stringformat:'s'",
    "stringformat:'9s'",
    "stringformat:'.3s'",
    "stringformat:'.2f'",
    "stringformat:'08.3f'",
    "stringformat:'d'",
    "stringformat:'5d'",
    "stringformat:'e'",
    "stringformat:'x'",
    "stringformat:'r'",
    "stringformat:'80s'",
    "stringformat:'-80s'",
    "stringformat:'+s'",
    "stringformat:'.80s'",
]

SHAPES = [
    "{{ value|%s }}",
    "{% autoescape off %}{{ value|%s }}{% endautoescape %}",
    "{{ value|%s|add:'<' }}",
]


def outcome(engine, source, value):
    try:
        return engine.from_string(source).render({"value": value})
    except Exception as error:  # noqa: BLE001
        # Rusty writes its own messages, so compare the type only.
        return type(error)


@pytest.mark.parametrize("shape", SHAPES)
@pytest.mark.parametrize("filter_text", FILTERS)
@pytest.mark.parametrize("name", VALUES)
def test_object_values_match_django(name, filter_text, shape):
    source = shape.replace("%s", filter_text)
    expected = outcome(engines["django"], source, VALUES[name]())
    actual = outcome(engines["rusty"], source, VALUES[name]())
    assert actual == expected


class Stamp(datetime.datetime):
    def isoformat(self, *args, **kwargs):
        return "stämp<"


EAST = datetime.timezone(datetime.timedelta(hours=5, minutes=30))

JSON_VALUES = {
    "datetime": datetime.datetime(2026, 12, 4, 10, 30, 5),
    "datetime-micro": datetime.datetime(2026, 12, 4, 10, 30, 5, 123456),
    "datetime-small-micro": datetime.datetime(2026, 12, 4, 10, 30, 5, 7),
    "datetime-utc": datetime.datetime(2026, 12, 4, 10, 30, 5, tzinfo=datetime.UTC),
    "datetime-utc-micro": datetime.datetime(
        2026, 12, 4, 10, 30, 5, 999999, tzinfo=datetime.UTC
    ),
    "datetime-east": datetime.datetime(2026, 12, 4, 10, 30, 5, 250000, tzinfo=EAST),
    "datetime-zone": datetime.datetime(
        2026, 7, 4, 10, 30, tzinfo=zoneinfo.ZoneInfo("Europe/London")
    ),
    "datetime-subclass": Stamp(2026, 12, 4),
    "date": datetime.date(2026, 12, 4),
    "time": datetime.time(10, 30, 5),
    "time-micro": datetime.time(10, 30, 5, 123456),
    "time-aware": datetime.time(10, 30, tzinfo=datetime.UTC),
    "timedelta": datetime.timedelta(days=1, seconds=5),
    "decimal": Decimal("2.50"),
    "decimal-nan": Decimal("NaN"),
    "uuid": uuid.UUID("12345678-1234-5678-1234-567812345678"),
    "lazy": lazystr("lazy <text> & é"),
    "object": Named("text"),
    "ordered": OrderedDict(a=datetime.date(2026, 1, 1)),
    "set": {1},
}

JSON_SHAPES = {
    "bare": lambda value: value,
    "list": lambda value: [1, value, "<"],
    "dict": lambda value: {"key": value, "other": [value]},
    "tuple": lambda value: (value, None),
}


@pytest.mark.parametrize("shape", JSON_SHAPES)
@pytest.mark.parametrize("name", JSON_VALUES)
@pytest.mark.parametrize(
    "source",
    ["{{ value|json_script:'data' }}", "{{ value|json_script }}"],
)
def test_json_script_values_match_django(source, name, shape):
    value = JSON_SHAPES[shape](JSON_VALUES[name])
    expected = outcome(engines["django"], source, value)
    actual = outcome(engines["rusty"], source, value)
    assert actual == expected
