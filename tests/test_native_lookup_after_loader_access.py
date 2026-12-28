"""Reading `engine.template_loaders` keeps `get_template` native, as Django's
autoreloader reads it. Changing a loader sends lookups through the Python
objects, so the change takes effect as in Django (#523)."""

from unittest import mock

import django
import pytest
from django.template import TemplateDoesNotExist, autoreload
from django.template.backends.django import DjangoTemplates
from django.test import override_settings

from django_rusty_templates import RustyTemplates, interop

needs_loader_objects = pytest.mark.skipif(
    django.VERSION < (6, 0), reason="Lookups are always native before Django 6.0"
)
BACKENDS = pytest.mark.parametrize("backend", (RustyTemplates, DjangoTemplates))


@pytest.fixture
def make_engine(tmp_path):
    (tmp_path / "page.html").write_text("first")
    (tmp_path / "other.html").write_text("other")

    def make(backend):
        return backend(
            {"NAME": "x", "DIRS": [tmp_path], "APP_DIRS": False, "OPTIONS": {}}
        )

    return make


@pytest.fixture
def python_lookups(monkeypatch):
    calls = []
    original = interop.find_template

    def find_template(engine, name, *args, **kwargs):
        calls.append(name)
        return original(engine, name, *args, **kwargs)

    monkeypatch.setattr(interop, "find_template", find_template)
    return calls


def render(engine, name="page.html"):
    return engine.get_template(name).render({})


def read_everything(loaders):
    for loader in loaders:
        list(loader.get_dirs())
        list(loader.get_template_sources("page.html"))
        loader.is_cached
        if loader.is_cached:
            read_everything(loader.loaders)


def test_reading_loaders_stays_native(make_engine, python_lookups):
    engine = make_engine(RustyTemplates)
    read_everything(engine.engine.template_loaders)
    assert render(engine) == "first"
    assert render(engine) == "first"
    with pytest.raises(TemplateDoesNotExist):
        engine.get_template("missing.html")
    assert python_lookups == []


def test_autoreload_stays_native(tmp_path, python_lookups):
    path = tmp_path / "page.html"
    path.write_text("first")
    configuration = [
        {"BACKEND": "django_rusty_templates.RustyTemplates", "DIRS": [tmp_path]}
    ]
    with override_settings(TEMPLATES=configuration):
        from django.template import engines

        engine = engines["django_rusty_templates"]
        assert tmp_path in autoreload.get_template_directories()
        assert render(engine) == "first"
        path.write_text("second")
        assert autoreload.template_changed(None, path) is True
        assert render(engine) == "second"
    assert python_lookups == []


@needs_loader_objects
@pytest.mark.parametrize("name", ["get_contents", "get_template_sources"])
@BACKENDS
def test_patched_loader_method_is_called(backend, name, make_engine):
    engine = make_engine(backend)
    loader = engine.engine.template_loaders[0].loaders[0]
    with mock.patch.object(loader, name, wraps=getattr(loader, name)) as patched:
        assert render(engine) == "first"
    patched.assert_called_once()


@needs_loader_objects
@BACKENDS
def test_edited_cache_is_used(backend, make_engine):
    engine = make_engine(backend)
    assert render(engine) == "first"
    assert render(engine, "other.html") == "other"
    cache = engine.engine.template_loaders[0].get_template_cache
    cache["page.html"] = cache["other.html"]
    assert render(engine) == "other"


@needs_loader_objects
@BACKENDS
def test_changed_file_is_read_after_clearing_the_cache_dict(
    backend, make_engine, tmp_path
):
    engine = make_engine(backend)
    assert render(engine) == "first"
    (tmp_path / "page.html").write_text("second")
    engine.engine.template_loaders[0].get_template_cache.clear()
    assert render(engine) == "second"


@needs_loader_objects
@pytest.mark.parametrize("nested", (False, True))
@pytest.mark.parametrize(
    "change",
    [
        lambda loaders: loaders.clear(),
        lambda loaders: loaders.pop(),
        lambda loaders: loaders.remove(loaders[0]),
        lambda loaders: loaders.__delitem__(0),
        lambda loaders: loaders.__setitem__(slice(None), []),
        lambda loaders: loaders.__imul__(0),
    ],
    ids=["clear", "pop", "remove", "del", "setitem", "imul"],
)
@BACKENDS
def test_removed_loader_is_not_used(backend, change, nested, make_engine):
    engine = make_engine(backend)
    loaders = engine.engine.template_loaders
    change(loaders[0].loaders if nested else loaders)
    with pytest.raises(TemplateDoesNotExist):
        engine.get_template("page.html")


@needs_loader_objects
@pytest.mark.parametrize("add", ["append", "insert", "extend", "__iadd__"])
def test_added_loader_leaves_native_lookup(add, make_engine, python_lookups):
    engine = make_engine(RustyTemplates)
    loaders = engine.engine.template_loaders
    arguments = {"append": (loaders[0],), "insert": (0, loaders[0])}
    getattr(loaders, add)(*arguments.get(add, ([loaders[0]],)))
    assert render(engine) == "first"
    assert python_lookups == ["page.html"]
