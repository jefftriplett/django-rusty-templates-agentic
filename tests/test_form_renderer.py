"""`RustyRenderer` gives the same HTML as Django's default form renderer."""

import datetime

import pytest
from django import forms
from django.conf import settings
from django.contrib.admin import widgets as admin_widgets
from django.forms.renderers import DjangoTemplates, get_default_renderer
from django.template import engines
from django.test import override_settings

from django_rusty_templates import RustyTemplates, capture_fallbacks
from django_rusty_templates.forms import RustyRenderer

SETTING = "django_rusty_templates.forms.RustyRenderer"
CHOICES = [("a", "A & B"), ("Group <1>", [("b", "B"), ("c", "C")])]


class EveryWidgetForm(forms.Form):
    required_css_class = "required"

    text = forms.CharField(help_text="<b>Help</b>", label="Text & more")
    email = forms.EmailField(widget=forms.EmailInput(attrs={"data-x": '"<&>"'}))
    number = forms.IntegerField(min_value=1, max_value=5000)
    decimal = forms.DecimalField(localize=True)
    url = forms.URLField(assume_scheme="https")
    password = forms.CharField(widget=forms.PasswordInput)
    area = forms.CharField(widget=forms.Textarea)
    check = forms.BooleanField()
    null = forms.NullBooleanField()
    select = forms.ChoiceField(choices=CHOICES)
    multiple = forms.MultipleChoiceField(choices=CHOICES)
    radio = forms.ChoiceField(choices=CHOICES, widget=forms.RadioSelect)
    checks = forms.MultipleChoiceField(
        choices=CHOICES, widget=forms.CheckboxSelectMultiple
    )
    date = forms.DateField()
    pieces = forms.DateField(widget=forms.SelectDateWidget(years=[2025, 2026]))
    split = forms.SplitDateTimeField()
    split_hidden = forms.SplitDateTimeField(widget=forms.SplitHiddenDateTimeWidget)
    file = forms.FileField()
    hidden = forms.CharField(widget=forms.HiddenInput)
    admin_date = forms.DateField(widget=admin_widgets.AdminDateWidget)
    admin_split = forms.SplitDateTimeField(widget=admin_widgets.AdminSplitDateTime)


INITIAL = {
    "text": "<script>'\"&",
    "number": 1234,
    "decimal": 1234.5,
    "area": "\n<b>",
    "check": True,
    "null": False,
    "select": "b",
    "multiple": ["a", "c"],
    "radio": "a",
    "checks": ["b"],
    "date": datetime.date(2026, 1, 2),
    "pieces": datetime.date(2026, 1, 2),
    "split": datetime.datetime(2026, 1, 2, 3, 4),
}


@pytest.fixture(autouse=True)
def admin_installed():
    """The admin's widget templates are found through its app directory."""
    apps = [*settings.INSTALLED_APPS, "django.contrib.admin"]
    with override_settings(INSTALLED_APPS=apps):
        yield


LAYOUTS = ["as_div", "as_p", "as_table", "as_ul"]


@pytest.mark.parametrize("layout", LAYOUTS)
@pytest.mark.parametrize(
    "arguments",
    [{}, {"initial": INITIAL}, {"data": {}}, {"data": {"text": "<x>", "number": "9"}}],
    ids=["empty", "initial", "missing", "invalid"],
)
def test_form_matches_django(layout, arguments):
    expected, actual = (
        getattr(EveryWidgetForm(renderer=renderer, **arguments), layout)()
        for renderer in (DjangoTemplates(), RustyRenderer())
    )
    assert actual == expected
    assert type(actual) is type(expected)


@pytest.mark.parametrize("layout", LAYOUTS)
def test_formset_matches_django(layout):
    formset = forms.formset_factory(EveryWidgetForm, extra=2, can_delete=True)

    def render(renderer):
        instance = formset()
        instance.renderer = renderer
        return getattr(instance, layout)()

    assert render(RustyRenderer()) == render(DjangoTemplates())


def test_form_renderer_setting():
    with override_settings(FORM_RENDERER=SETTING):
        assert isinstance(get_default_renderer(), RustyRenderer)
        form = EveryWidgetForm()
        assert isinstance(form.renderer.engine, RustyTemplates)
        page = engines["rusty"].from_string("{{ form }}").render({"form": form})
    assert page == str(EveryWidgetForm(renderer=DjangoTemplates()))


def test_no_template_uses_djangos_parser():
    with capture_fallbacks() as report:
        html = str(EveryWidgetForm(renderer=RustyRenderer()))
    assert html == str(EveryWidgetForm(renderer=DjangoTemplates()))
    assert report
    assert "parser" not in report


def test_app_widget_template_is_found(tmp_path, monkeypatch):
    directory = tmp_path / "form_app" / "templates"
    directory.mkdir(parents=True)
    (tmp_path / "form_app" / "__init__.py").write_text("")
    (directory / "fancy.html").write_text(
        '<i>{% include "django/forms/widgets/text.html" %}</i>'
    )
    monkeypatch.syspath_prepend(str(tmp_path))

    class Fancy(forms.TextInput):
        template_name = "fancy.html"

    with override_settings(INSTALLED_APPS=["form_app"]):
        expected, actual = (
            Fancy().render("n", "v", renderer=renderer)
            for renderer in (DjangoTemplates(), RustyRenderer())
        )
    assert actual == expected
    assert actual.startswith("<i><input")
