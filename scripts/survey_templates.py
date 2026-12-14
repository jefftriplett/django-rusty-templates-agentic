"""Inspect installed apps' templates and optionally measure compilation.

    python scripts/survey_templates.py --compile --json survey.json crispy_forms crispy_bootstrap5

Only use --compile with trusted apps. It executes tag compilers and records
parser calls. Static inspection alone stops at custom tag boundaries.
"""

import argparse
import ast
import importlib
import json
import sys
from collections import Counter, defaultdict
from pathlib import Path

BASE_APPS = [
    "django.contrib.admin",
    "django.contrib.auth",
    "django.contrib.contenttypes",
    "django.contrib.sessions",
    "django.contrib.messages",
    "django.contrib.staticfiles",
    "django.contrib.humanize",
]


def configure(apps, extra_settings):
    import django
    from django.conf import settings

    defaults = dict(
        INSTALLED_APPS=list(dict.fromkeys(BASE_APPS + apps)),
        DATABASES={
            "default": {"ENGINE": "django.db.backends.sqlite3", "NAME": ":memory:"}
        },
        TEMPLATES=[
            {
                "BACKEND": "django_rusty_templates.RustyTemplates",
                "APP_DIRS": True,
                "OPTIONS": {"context_processors": []},
            }
        ],
        STATIC_URL="/static/",
        STATIC_ROOT="static",
        ROOT_URLCONF=__name__,
        USE_TZ=True,
        SECRET_KEY="survey",
    )
    settings.configure(**(defaults | extra_settings))
    django.setup()


urlpatterns = []


def tag_compilers():
    """Map each tag name to its compilers and the libraries that register it."""
    from django.template.backends.django import get_installed_libraries

    compilers = defaultdict(list)
    for name, module_path in get_installed_libraries().items():
        try:
            module = importlib.import_module(module_path)
        except Exception:  # noqa: BLE001 - a broken library just isn't surveyed
            continue
        register = getattr(module, "register", None)
        for tag, compiler in getattr(register, "tags", {}).items():
            compilers[tag].append((name, compiler))
    return compilers


def is_generated(compiler):
    """Whether Django's `Library` generated this compiler, as Rusty checks it.

    The generated `compile_func` is wrapped with `functools.wraps`, so its
    module and name are the tag function's; its code object isn't.
    """
    code = getattr(compiler, "__code__", None)
    return (
        code is not None
        and code.co_name == "compile_func"
        and {"func", "params", "takes_context"} <= set(code.co_freevars)
    )


def own_compiler_tags(compilers, app_names):
    """List custom compilers separately from Django-generated wrappers."""
    from django.template.backends.django import get_installed_libraries

    paths = get_installed_libraries()
    found = defaultdict(list)
    for tag, entries in compilers.items():
        for library, compiler in entries:
            module = paths[library]
            if not any(module.startswith(app + ".") for app in app_names):
                continue
            if is_generated(compiler):
                continue
            found[library].append(
                (tag, getattr(compiler, "rusty_requires_full_parser", False))
            )
    return found


def inspect_template(engine, source, name):
    """The first boundary seen without running a custom compiler."""
    try:
        return dict(engine.explain_template(source, name))
    except Exception as error:  # noqa: BLE001 - continue surveying other templates
        return {"mode": "error", "reason": f"{type(error).__name__}: {error}"}


def measure_compile(engine, name):
    """Record calls even if a compiler raises after partial compilation."""
    from django_rusty_templates import capture_fallbacks

    with capture_fallbacks() as report:
        try:
            engine.get_template(name)
        except Exception as error:  # noqa: BLE001 - one error per template
            result = {"mode": "error", "reason": f"{type(error).__name__}: {error}"}
        else:
            result = {"mode": "native"}
    result["parser"] = report.get("parser", {})
    if result["mode"] != "error" and result["parser"].get("django"):
        result["mode"] = "hybrid"
    return result


def app_templates(app_labels):
    from django.apps import apps

    for config in apps.get_app_configs():
        if app_labels and config.name not in app_labels:
            continue
        root = Path(config.path) / "templates"
        if not root.is_dir():
            continue
        for path in sorted(root.rglob("*")):
            if path.is_file():
                yield config.name, root, path


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("apps", nargs="+", help="apps to install and survey")
    parser.add_argument(
        "--extra-app",
        action="append",
        default=[],
        help="an app to install without surveying its templates",
    )
    parser.add_argument(
        "--setting",
        action="append",
        default=[],
        metavar="NAME=VALUE",
        help="a Django setting, VALUE as a Python literal, such as MIDDLEWARE=['a.B']",
    )
    parser.add_argument(
        "--compile",
        action="store_true",
        help="run trusted app compilers and measure actual parser calls",
    )
    parser.add_argument("--json", type=Path, help="write every result here")
    args = parser.parse_args()

    extra_settings = {}
    for setting in args.setting:
        name, _, value = setting.partition("=")
        extra_settings[name] = ast.literal_eval(value)
    configure(args.apps + args.extra_app, extra_settings)
    from django.template.backends.django import get_installed_libraries

    from django_rusty_templates import Engine

    sources = defaultdict(dict)
    for app, root, path in app_templates(set(args.apps)):
        name = path.relative_to(root).as_posix()
        try:
            sources[app][name] = path.read_text("utf-8")
        except UnicodeDecodeError:
            continue

    results = []
    libraries = get_installed_libraries()
    for app, templates in sources.items():
        # Keep names for relative includes and avoid shadowing a same-named
        # template in another app. The locmem loader does not cache compilation.
        engine = Engine(
            libraries=libraries,
            loaders=[("django.template.loaders.locmem.Loader", templates)],
        )
        for name, source in templates.items():
            inspection = inspect_template(engine, source, name)
            result = {"app": app, "template": name, "inspection": inspection}
            if args.compile:
                result["compilation"] = measure_compile(engine, name)
            results.append(result)

    print_report(results, args.compile)
    print_library_tags(own_compiler_tags(tag_compilers(), args.apps))
    if args.json:
        args.json.write_text(json.dumps(results, indent=2) + "\n")


def print_report(results, measured):
    key = "compilation" if measured else "inspection"
    by_app = defaultdict(Counter)
    for result in results:
        outcome = result[key]
        counts = by_app[result["app"]]
        counts[outcome["mode"]] += 1
        counts.update(outcome.get("parser", {}))
        if outcome["mode"] == "error":
            print(f"{result['app']} / {result['template']} — {outcome['reason']}")

    columns = ["native", "hybrid", "unsupported", "error"]
    if measured:
        columns += ["custom_compiler", "body_inspection", "django"]
        print("Compilation results per template, followed by counts of parser calls.")
    else:
        print(
            "Static inspection only. A hybrid result can be a custom compiler boundary."
        )
    print(f"{'app':35} " + " ".join(f"{column:>15}" for column in columns))
    for app, counts in sorted(by_app.items()):
        print(f"{app:35} " + " ".join(f"{counts[column]:>15}" for column in columns))


def print_library_tags(found):
    if not found:
        return
    print("\nTags with their own compiler (* requests the full parser)\n")
    for library, tags in sorted(found.items()):
        names = ", ".join(sorted(tag + ("*" if full else "") for tag, full in tags))
        print(f"  {library}: {names}")


if __name__ == "__main__":
    sys.exit(main())
