"""Plain output cases for common filters and lookups, checked on both engines.

These were Rust unit tests that rendered a template and compared a string.
Running them here checks the expected output against Django too.
"""

from types import SimpleNamespace

import pytest
from django import VERSION
from django.utils.safestring import mark_safe


@pytest.mark.parametrize(
    "template,context,expected",
    [
        ("", {}, ""),
        ("Hello {{ user }}!", {"user": "Lily"}, "Hello Lily!"),
        ("Hello {{ user }}!", {}, "Hello !"),
        ("{{ data.name }}", {"data": {"name": "Lily"}}, "Lily"),
        ("{{ names.0 }}", {"names": ["Lily"]}, "Lily"),
        ("{{ user.name }}", {"user": SimpleNamespace(name="Lily")}, "Lily"),
        (
            "{{ user.profile.names.0 }}",
            {"user": SimpleNamespace(profile={"names": ["Lily"]})},
            "Lily",
        ),
        ("{{ html }}", {"html": "<p>Hi</p>"}, "&lt;p&gt;Hi&lt;/p&gt;"),
        ("{{ var|slugify }}", {"var": "hello world"}, "hello-world"),
        ("{{ var|slugify }}", {"var": " hello world"}, "hello-world"),
        ("{{ var|slugify }}", {"var": "a&€%"}, "a"),
        ("{{ var|slugify }}", {"var": "a & b"}, "a-b"),
        ("{{ var|slugify }}", {"var": mark_safe("a &amp; b")}, "a-amp-b"),
        ("{{ var|slugify }}", {}, ""),
        ("{{ var|default:1|slugify }}", {}, "1"),
        ("{{ var|default:1.3|slugify }}", {}, "13"),
        ("{{ var|default:'hello world'|slugify }}", {}, "hello-world"),
        ("{{ var|default:'hello world'|safe|slugify }}", {}, "hello-world"),
        (
            "{% autoescape off %}{{ q|addslashes }}{% endautoescape %}",
            {"q": "'hello'"},
            r"\'hello\'",
        ),
        ("{{ var|addslashes }}", {}, ""),
        ("{{ var|capfirst }}", {"var": "hello world"}, "Hello world"),
        ("{{ var|capfirst }}", {"var": ""}, ""),
        ("{{ var|capfirst }}", {}, ""),
        ("{{ var|center:'11' }}", {"var": "hello"}, "   hello   "),
        ("{{ var|center:'15' }}", {"var": "django"}, None),
        ("{{ var|center:1 }}", {"var": "django"}, "django"),
        ("{{ var|center:0 }}", {"var": "hello"}, "hello"),
        ("{{ var|center:'11' }}", {}, " " * 11),
        ("{{ name|default:'Bryony' }}", {"name": "Lily"}, "Lily"),
        ("{{ name|default:'Bryony' }}", {}, "Bryony"),
        ("{{ count|default:12 }}", {}, "12"),
        ("{{ count|default:3.5 }}", {}, "3.5"),
        ("{{ name|default:me }}", {"me": "Lily"}, "Lily"),
        ("{{ name|lower }}", {"name": "Lily"}, "lily"),
        ("{{ name|lower }}", {}, ""),
        ("{{ name|default:'Bryony'|lower }}", {}, "bryony"),
        ("{{ name|upper }}", {"name": "Foo"}, "FOO"),
        ("{{ name|upper }}", {}, ""),
    ],
)
def test_output(assert_render, template, context, expected):
    if expected is None:
        # Django 6.0 changed which side gets the extra space.
        expected = "    django     " if VERSION >= (6, 0) else "     django    "
    assert_render(template, context, expected)


@pytest.mark.parametrize("name", ["addslashes", "slugify"])
def test_unexpected_argument(assert_parse_error, name):
    template = f"{{{{ foo|{name}:invalid }}}}"
    start = len("{{ foo|") + len(name) + 1
    assert_parse_error(
        template=template,
        django_message=f"{name} requires 1 arguments, 2 provided",
        rusty_message=(
            f"  × {name} filter does not take an argument\n"
            "   ╭────\n"
            f" 1 │ {template}\n"
            f"   · {' ' * start}───┬───\n"
            f"   · {' ' * start}   ╰── unexpected argument\n"
            "   ╰────\n"
        ),
    )
