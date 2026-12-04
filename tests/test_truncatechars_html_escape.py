"""`truncatechars_html` escapes text that fits its limit exactly.

Django's parser decodes character references in the text it reads. Before
Django 5.2.18, 6.0.11 and 6.1.4, text that ended exactly at the limit was
written back decoded, so `&lt;script&gt;` in safe input became a tag in safe
output. Rusty's port copied that. Both now escape it."""

import pytest
from django.utils.safestring import mark_safe


@pytest.mark.parametrize(
    ("text", "length", "expected"),
    [
        ("<b/>&#60;", 1, "<b/></b>&lt;"),
        (
            "<i/><i/><i/>&lt;x&gt;&lt;y&gt;",
            6,
            "<i/></i><i/></i><i/></i>&lt;x&gt;&lt;y&gt;",
        ),
        (
            "<i/>" * 3 + "&lt;script&gt;alert(1)&lt;/script&gt;",
            25,
            "<i/></i>" * 3 + "&lt;script&gt;alert(1)&lt;/script&gt;",
        ),
        ("<b/><b/><b/>&#38;&#34;&#39;", 3, "<b/></b>" * 3 + "&amp;&quot;&#x27;"),
        # One character short of the limit, or one over, was always escaped.
        ("<b/>&#60;", 2, "<b/></b>&lt;"),
        ("<b/>&#60;ab", 2, "<b/></b>&lt;…"),
    ],
)
def test_exact_fit_text_is_escaped(text, length, expected, assert_render):
    source = "{{ value|truncatechars_html:%d }}" % length
    assert_render(source, {"value": mark_safe(text)}, expected)
    assert_render(
        "{% autoescape off %}" + source + "{% endautoescape %}",
        {"value": text},
        expected,
    )
