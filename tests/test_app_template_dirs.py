import pytest
from django.apps import AppConfig
from django.template import TemplateDoesNotExist
from django.template.backends.django import DjangoTemplates
from django.template.utils import get_app_template_dirs
from django.test import override_settings

from django_rusty_templates import RustyTemplates

BACKENDS = pytest.mark.parametrize("backend", (RustyTemplates, DjangoTemplates))


def make_app(tmp_path, monkeypatch, name, **templates):
    directory = tmp_path / name / "templates"
    directory.mkdir(parents=True)
    (tmp_path / name / "__init__.py").write_text("")
    for template, source in templates.items():
        (directory / f"{template}.html").write_text(source)
    monkeypatch.syspath_prepend(str(tmp_path))
    return directory


def make_engine(backend, **options):
    return backend(
        {"NAME": "app_dirs", "DIRS": [], "APP_DIRS": True, "OPTIONS": options}
    )


@BACKENDS
def test_installed_apps_change_is_seen(backend, tmp_path, monkeypatch):
    make_app(tmp_path, monkeypatch, "dirs_app_one", page="one")
    make_app(tmp_path, monkeypatch, "dirs_app_two", page="two")
    loaders = ["django.template.loaders.app_directories.Loader"]
    engine = backend(
        {
            "NAME": "app_dirs",
            "DIRS": [],
            "APP_DIRS": False,
            "OPTIONS": {"loaders": loaders},
        }
    )
    with override_settings(INSTALLED_APPS=["dirs_app_one"]):
        assert engine.get_template("page.html").render({}) == "one"
    with override_settings(INSTALLED_APPS=["dirs_app_two"]):
        assert engine.get_template("page.html").render({}) == "two"
    with pytest.raises(TemplateDoesNotExist):
        engine.get_template("page.html")


@BACKENDS
def test_relative_app_path_follows_current_directory(backend, tmp_path, monkeypatch):
    for name in ("first", "second"):
        directory = tmp_path / name / "app" / "templates"
        directory.mkdir(parents=True)
        (directory / "page.html").write_text(name)
    make_app(tmp_path, monkeypatch, "dirs_app_relative")
    monkeypatch.setattr(AppConfig, "_path_from_module", lambda self, module: "app")
    monkeypatch.chdir(tmp_path / "first")
    # Django keeps the directory only if it exists when first asked.
    with override_settings(INSTALLED_APPS=["dirs_app_relative"]):
        assert make_engine(backend).get_template("page.html").render({}) == "first"
        monkeypatch.chdir(tmp_path / "second")
        assert make_engine(backend).get_template("page.html").render({}) == "second"


@BACKENDS
def test_name_outside_app_directory_is_not_found(backend, tmp_path, monkeypatch):
    directory = make_app(tmp_path, monkeypatch, "dirs_app_escape")
    (directory.parent / "secret.html").write_text("secret")
    with override_settings(INSTALLED_APPS=["dirs_app_escape"]):
        engine = make_engine(backend)
        for name in ("../secret.html", str(directory.parent / "secret.html")):
            with pytest.raises(TemplateDoesNotExist):
                engine.get_template(name)


def test_apps_are_scanned_once(tmp_path, monkeypatch):
    from django.apps import apps

    make_app(tmp_path, monkeypatch, "dirs_app_scan", a="a", b="b")
    with override_settings(INSTALLED_APPS=["dirs_app_scan"]):
        engine = make_engine(RustyTemplates)
        get_app_template_dirs.cache_clear()
        original, calls = apps.get_app_configs, []
        monkeypatch.setattr(
            apps, "get_app_configs", lambda: calls.append(1) or original()
        )
        assert engine.get_template("a.html").render({}) == "a"
        assert engine.get_template("b.html").render({}) == "b"
    assert len(calls) == 1
