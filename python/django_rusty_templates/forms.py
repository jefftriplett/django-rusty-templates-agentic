"""Render Django's forms and widgets with Rusty."""

from django.forms.renderers import DjangoTemplates

from . import RustyTemplates


class RustyRenderer(DjangoTemplates):
    """Django's default form renderer, using Rusty's engine.

    It finds the same templates: Django's own form templates, then each app's
    `templates` directory. Set `FORM_RENDERER` to
    `"django_rusty_templates.forms.RustyRenderer"` to use it for every form.
    """

    backend = RustyTemplates
