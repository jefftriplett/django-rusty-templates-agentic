"""Profile Django admin template helpers with an in-memory database.

Run as a standalone process. Only TemplateResponse.render() is profiled,
so queries counted here happened while rendering, after the view returned.
"""

import cProfile
import json
from pathlib import Path

import django
from django.conf import settings

urlpatterns = []


def configure():
    settings.configure(
        SECRET_KEY="local-admin-render-profile",
        ROOT_URLCONF=__name__,
        INSTALLED_APPS=[
            "django.contrib." + app
            for app in (
                "admin",
                "auth",
                "contenttypes",
                "sessions",
                "messages",
                "staticfiles",
            )
        ],
        DATABASES={
            "default": {"ENGINE": "django.db.backends.sqlite3", "NAME": ":memory:"}
        },
        STATIC_URL="/static/",
        ALLOWED_HOSTS=["testserver"],
        USE_TZ=True,
        TEMPLATES=[
            {
                "BACKEND": "django_rusty_templates.RustyTemplates",
                "APP_DIRS": True,
                "OPTIONS": {
                    "context_processors": [
                        "django.template.context_processors.request",
                        "django.contrib.auth.context_processors.auth",
                        "django.contrib.messages.context_processors.messages",
                    ]
                },
            }
        ],
    )
    django.setup()


def profile(response):
    from django.contrib import admin
    from django.db import connection
    from django.test.utils import CaptureQueriesContext
    from django_rusty_templates import capture_fallbacks

    profiler = cProfile.Profile()
    with CaptureQueriesContext(connection) as queries, capture_fallbacks() as report:
        profiler.runcall(response.render)
    assert response.status_code == 200 and response.content
    directory = Path(admin.__file__).parent / "templatetags"
    helpers = {}
    for stats in profiler.getstats():
        code = stats.code
        if isinstance(code, str) or code.co_name.startswith("<"):
            continue
        path = Path(code.co_filename)
        if path.parent == directory:
            helpers[f"{path.stem}.{code.co_qualname}"] = stats.callcount
    return {"helpers": helpers, "queries": len(queries), "handoffs": report}


def main():
    configure()
    from django.contrib import admin
    from django.contrib.auth.models import User
    from django.core.management import call_command
    from django.test import RequestFactory
    from django.urls import path, resolve, reverse

    urlpatterns.append(path("admin/", admin.site.urls))
    call_command("migrate", verbosity=0, interactive=False)
    user = User.objects.create_superuser(username="profile")
    User.objects.bulk_create(User(username=f"user{i}") for i in range(49))
    results = {}
    for page, args in [
        ("index", []),
        ("auth_user_changelist", []),
        ("auth_user_change", [user.pk]),
    ]:
        url = reverse(f"admin:{page}", args=args)
        match = resolve(url)
        request = RequestFactory().get(url)
        request.user = user
        request.resolver_match = match
        response = match.func(request, *match.args, **match.kwargs)
        results[page] = profile(response)
    print(json.dumps(results, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
