"""`get_template` loads a plain name without Django's Python loader code on
every supported Django (#449). From Django 6.0, only `name#partial` goes
through Django's `Engine.get_template`, which builds its partial templates."""

import django
import pytest
from django.template import TemplateDoesNotExist, engines

from django_rusty_templates import interop


@pytest.fixture
def no_python_lookup(monkeypatch):
    def fail(*args, **kwargs):
        raise AssertionError("get_template used the Python template lookup")

    monkeypatch.setattr(interop, "find_template", fail)


@pytest.mark.usefixtures("no_python_lookup")
@pytest.mark.parametrize("name", ["basic.txt", "name_snippet.txt"])
def test_plain_names_load_natively(name):
    backend = engines["rusty"]
    expected = engines["django"].get_template(name).render({"name": "Lily"})
    assert expected.strip()
    for _ in range(2):
        assert backend.get_template(name).render({"name": "Lily"}) == expected
        assert backend.engine.get_template(name).origin.template_name == name


@pytest.mark.usefixtures("no_python_lookup")
@pytest.mark.parametrize("name", ["missing.html", "", None, 5])
def test_missing_names_raise_natively(name):
    with pytest.raises(TemplateDoesNotExist):
        engines["rusty"].get_template(name)


@pytest.mark.skipif(django.VERSION < (6, 0), reason="Django 6.0 added partials")
def test_partial_names_use_django():
    with pytest.raises(TemplateDoesNotExist) as error:
        engines["rusty"].get_template("basic.txt#missing")
    assert error.value.args[0] == "missing"
