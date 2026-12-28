"""Looking up a name on a `BoundField` skips its `__getitem__`, which only takes
the index of a subwidget. Anything that could accept a name is still called."""

import pytest
from django import forms
from django.forms.boundfield import BoundField
from django.template import engines

ENGINES = pytest.mark.parametrize("engine", ("rusty", "django"))


class PlainForm(forms.Form):
    name = forms.CharField(label="Name & more", help_text="<b>Help</b>")
    pick = forms.ChoiceField(choices=[("a", "A"), ("b", "B")], widget=forms.RadioSelect)


def render(engine, source, field):
    return engines[engine].from_string(source).render({"field": field})


@pytest.mark.parametrize(
    "source",
    [
        "{{ field.label }}|{{ field.help_text }}|{{ field.auto_id }}",
        "{{ field.label_tag }}|{{ field.errors }}|{{ field.css_classes }}",
        "{{ field.missing }}|{% if field.missing %}yes{% else %}no{% endif %}",
        "{{ field.0 }}|{{ field.1.choice_label }}|{{ field.9 }}",
        "{% for option in field %}{{ option.id_for_label }},{% endfor %}",
        "{{ field.form.name.label }}|{{ field.field.required }}",
    ],
)
@pytest.mark.parametrize("name", ["name", "pick"])
def test_lookups_match_django(source, name):
    form = PlainForm()
    expected = render("django", source, form[name])
    assert expected.strip("|")
    assert render("rusty", source, form[name]) == expected


def test_names_are_not_subscripted(monkeypatch):
    """Django calls `__getitem__` first; here the lookup never raises."""
    import sys

    raised = []

    def profile(frame, event, argument):
        if event == "call" and frame.f_code is BoundField.__getitem__.__code__:
            raised.append(frame.f_locals["idx"])

    field = PlainForm()["name"]
    template = engines["rusty"].from_string("{{ field.label }}{{ field.0.data.name }}")
    sys.setprofile(profile)
    try:
        output = template.render({"field": field})
    finally:
        sys.setprofile(None)
    assert output == "Name &amp; morename"
    assert raised == [0]


@ENGINES
def test_subclass_can_accept_names(engine):
    class Named(BoundField):
        def __getitem__(self, key):
            return f"item {key}" if key == "label" else super().__getitem__(key)

    form = PlainForm()
    field = Named(form, form.fields["name"], "name")
    assert render(engine, "{{ field.label }}|{{ field.name }}", field) == (
        "item label|name"
    )


@ENGINES
def test_replaced_getitem_is_called(engine, monkeypatch):
    field = PlainForm()["name"]
    assert render(engine, "{{ field.label }}", field) == "Name &amp; more"
    monkeypatch.setattr(BoundField, "__getitem__", lambda self, key: f"item {key}")
    assert render(engine, "{{ field.label }}", field) == "item label"
