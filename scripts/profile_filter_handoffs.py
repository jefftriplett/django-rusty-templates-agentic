"""Compare warm renders with Django and count Python handoffs separately."""

import argparse
import json
import platform
from datetime import date, datetime, time, timezone
from decimal import Decimal
from statistics import median
from timeit import repeat

import django
from django.conf import settings
from django.template import Context, Engine as DjangoEngine
from django.utils import translation
from django.utils.safestring import mark_safe

from django_rusty_templates import Engine, capture_fallbacks


def cases():
    yield "title", "title", ["straße ßeta", "ΣΟΦΟΣ", "ΟΣ́Α", mark_safe("<ﬁre ﬓ>")]
    yield "title guard", "title", ["ᾼ", "ᾳδης"]
    for expression in ("urlize", "urlizetrunc:22"):
        yield (
            "links",
            expression,
            [
                "https://example.com/über/東京?q=é&lang=中文",
                "(https://example.org/δοκιμή).",
                mark_safe("www.例子.com/東京?q=é&amp;x=1"),
            ],
        )
        yield "link guards", expression, ["münchen.com", "https://example.com/a[b]c"]
    for expression in ("striptags", "truncatechars_html:7", "truncatewords_html:2"):
        yield (
            "markup",
            expression,
            [
                "<p>Fish &amp; <b>chips</b> 🥘</p>",
                '<p title=">">ok &nbsp; done</p>',
                mark_safe("<p title='>'>one &amp; two three</p>"),
            ],
        )
        yield "malformed", expression, ["a < b & c", "<p><broken", "<!--unfinished"]
    yield "sequence", 'join:","', [["a", "<b>"], [1, 2], ("a", "b")]
    yield "sequence", 'slice:"1:3"', [[1, 2, 3], "xyz"]
    yield "sequence", 'dictsort:"k"', [[{"k": k}, {"k": 2}] for k in (1.5, 3, 2**64)]
    yield "sequence", "unordered_list", [["a", ["b", "c"]], ["x", "y"]]
    yield "numeric", "floatformat:2", [2.345, Decimal("3.1415"), 1e-8, "12.4"]
    yield "numeric", "filesizeformat", [3, 2**20, 2.25, 2**53, "2048"]
    yield "numeric", "get_digit:2", [-1234, 1234, -456, 2**64, "-1234"]


def measure(label, expression, values, args, *, localize=True, use_tz=True):
    suffix = "|" + expression if expression else ""
    source = "{% for x in items %}{{ x" + suffix + " }}|{% endfor %}"
    data = {"items": (values * 100)[:100]}

    def renderer(engine):
        template = engine.from_string(source)
        context = Context(data, use_l10n=localize, use_tz=use_tz)
        return lambda: template.render(context)

    reference = renderer(DjangoEngine())
    native = renderer(Engine())
    expected = reference()
    with capture_fallbacks() as report:
        actual = native()
    if actual != expected:
        raise AssertionError(f"Django output mismatch for {label} {expression}")

    def micros(render):
        samples = repeat(render, number=args.number, repeat=args.repeat)
        return round(median(samples) * 1e6 / args.number, 2)

    return {
        "case": label,
        "expression": expression or "x",
        "use_l10n": localize,
        "use_tz": use_tz,
        "counts": report,
        "rusty_us": micros(native),
        "django_us": micros(reference),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--number", type=int, default=25)
    parser.add_argument("--repeat", type=int, default=5)
    args = parser.parse_args()
    if min(args.number, args.repeat) < 1:
        parser.error("number and repeat must be positive")
    settings.configure(
        USE_I18N=True,
        USE_TZ=True,
        TIME_ZONE="America/Chicago",
        USE_THOUSAND_SEPARATOR=True,
    )
    django.setup()
    with translation.override("de"):
        rows = [measure(*case, args) for case in cases()]
        numbers = [1e21, -1e-7, Decimal("1.2300E+12"), Decimal("1E-8")]
        dates = [
            date(2025, 5, 1),
            time(12, 30),
            datetime(2025, 5, 1, 2, tzinfo=timezone.utc),
        ]
        for localize in (None, True, False):
            rows.append(measure("numbers", "", numbers, args, localize=localize))
            for use_tz in (True, False):
                rows.append(
                    measure("dates", "", dates, args, localize=localize, use_tz=use_tz)
                )
    print(
        json.dumps(
            {
                "python": platform.python_version(),
                "django": django.get_version(),
                "rows": rows,
            },
            indent=2,
        )
    )


if __name__ == "__main__":
    main()
