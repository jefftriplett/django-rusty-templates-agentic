"""Django-compatible diagnostics for templates rejected by the native parser."""

import inspect
import warnings
from pathlib import Path
from types import SimpleNamespace

from django import VERSION
from django.template import Context, TemplateSyntaxError
from django.template.base import (
    DebugLexer,
    Lexer,
    Node,
    NodeList,
    Origin,
    Parser,
    Template,
)
from django.urls import reverse

# RemovedInDjango2029Warning: Django 6.2's lexers take the transitional
# allow_multiline_tags option; earlier versions never lex multiline tags.
_LEXER_TAKES_MULTILINE = (
    "allow_multiline_tags" in inspect.signature(Lexer.__init__).parameters
)


def annotate_syntax_error(error, origin):
    """Match Django 6's Template.compile_nodelist after debug info is collected."""
    if (
        VERSION >= (6, 0)
        and isinstance(error, TemplateSyntaxError)
        and origin.name != "<unknown source>"
        and error.args
    ):
        error.raw_error_message = error.args[0]
        error.args = (f"Template: {origin.name}, {error.args[0]}", *error.args[1:])


def make_lexer(source, debug=True, allow_multiline_tags=True):
    """Build the Django lexer that tokenizes the way the native parser did."""
    lexer_class = DebugLexer if debug else Lexer
    if _LEXER_TAKES_MULTILINE:
        return lexer_class(source, allow_multiline_tags=allow_multiline_tags)
    return lexer_class(source)


def allows_multiline_tags(engine):
    return getattr(engine, "allow_multiline_tags", True)


def warn_allow_multiline_tags():
    """Match Django 6.2's warning for its transitional engine option."""
    # Only exists on Django 6.2+; Rust calls this only for that series.
    from django.utils.deprecation import RemovedInDjango2029Warning
    from django.utils.warnings import django_file_prefixes

    warnings.warn(
        "The 'allow_multiline_tags' transitional template engine option is deprecated.",
        RemovedInDjango2029Warning,
        # Point at the caller, not Django or this backend.
        skip_file_prefixes=(*django_file_prefixes(), str(Path(__file__).parent)),
    )


def validate_syntax(source, engine, filename=None, template_name=None):
    # Only used after native parsing fails; successful templates keep the native
    # compilation path and never pay for a second parse.
    lexer = make_lexer(source, engine.debug, allows_multiline_tags(engine))
    parser = Parser(
        lexer.tokenize(),
        engine.template_libraries,
        engine.template_builtins,
        Origin(filename or "<unknown source>", template_name=template_name),
    )
    try:
        parser.parse()
    except Exception as error:
        if engine.debug:
            attach_debug(source, error, filename, allows_multiline_tags(engine))
        raise


def attach_debug(source, error, filename=None, allow_multiline_tags=True):
    """Attach Django's source metadata without replacing the exception."""
    if hasattr(error, "template_debug"):
        return
    token = getattr(error, "token", None)
    if token is None or token.position is None:
        span = getattr(error, "_rusty_token_span", None)
        if span is None:
            return
        start, _ = span
        token = next(
            (
                token
                for token in make_lexer(
                    source, allow_multiline_tags=allow_multiline_tags
                ).tokenize()
                if len(source[: token.position[0]].encode())
                <= start
                < len(source[: token.position[1]].encode())
            ),
            None,
        )
    if token is not None:
        template = SimpleNamespace(
            source=source, origin=Origin(filename or "<unknown source>")
        )
        error.template_debug = Template.get_exception_info(template, error, token)


def get_exception_info(source, origin, exception, token):
    """Build Django debug metadata from source without compiling a node tree."""
    template = SimpleNamespace(source=source, origin=origin)
    return Template.get_exception_info(template, exception, token)


def render_url(view_name, urlconf, args, kwargs, current_app):
    try:
        # Arguments are already resolved in Rust. Successful reversals need no
        # Django Context, node objects or render hooks.
        return "".join(
            [
                reverse(
                    view_name,
                    urlconf=urlconf,
                    args=args,
                    kwargs=kwargs,
                    current_app=current_app,
                )
            ]
        )
    except Exception as error:
        # Keep Python template render frames on the cold failure path, including
        # the original exception and resolver traceback. Do not reverse twice.
        failure = error

        class ResolverFailure(Node):
            def render(self, context):
                raise failure

        context = Context(autoescape=False)
        context.template = SimpleNamespace(engine=SimpleNamespace(debug=False))
        return "".join([NodeList([ResolverFailure()]).render(context)])


def warn_double_dot(source, offset, origin):
    """Match Django 6.1's variable-tag deprecation without invoking its parser."""
    # Only exists on Django 6.1+; Rust calls this only for 6.1 syntax.
    from django.utils.deprecation import RemovedInDjango2028Warning

    line = source[:offset].count("\n") + 1
    warnings.warn(
        "Support for double-dot lookups '..' which maps to a "
        "lookup of the empty string is deprecated.\n"
        f"  Template: {origin or '<unknown source>'}\n"
        f"  Line: {line}",
        RemovedInDjango2028Warning,
        stacklevel=2,
    )
