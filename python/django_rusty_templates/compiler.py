"""A persistent Django parser for spans consumed by opaque tag compilers.

Rust owns the outer token stream. This parser is entered only by a custom
compiler, including any nested ``parser.parse()`` calls made by that compiler.
It never parses the native prefix or trailing native nodes.
"""

import re

from django.template.base import NodeList, Parser, Token, TokenType
from django.template.defaulttags import load
from django.template.loader_tags import BlockNode, ExtendsNode
from django.template import Origin

from .diagnostics import (
    allows_multiline_tags,
    annotate_syntax_error,
    get_exception_info,
    make_lexer,
)


# The `"isolated_tags": "auto"` engine option tries every custom compiler as
# isolated. The classes below record what a compiler did that this parser can't
# reproduce, so the template can go back to Django's parser instead.


class _WatchedOrigin(Origin):
    """Django's Origin names the loader that found the template; this one
    can't, so reading it is recorded."""

    def __init__(self, name, template_name, trips):
        self._rusty_trips = trips
        super().__init__(name, template_name)

    @property
    def loader(self):
        self._rusty_trips["origin.loader"] = True

    @loader.setter
    def loader(self, value):
        pass


def _recorded(name, reason):
    method = getattr(list, name)

    def wrapper(self, *args, **kwargs):
        self.trips[reason] = True
        return method(self, *args, **kwargs)

    wrapper.__name__ = name
    return wrapper


class _WatchedStack(list):
    """`Parser.command_stack`. Django's parser only appends and pops. Any read
    is recorded, because the enclosing native block tags aren't on it."""

    __slots__ = ("trips",)
    __hash__ = None


for _name in (
    "__getitem__",
    "__iter__",
    "__len__",
    "__contains__",
    "__reversed__",
    "__eq__",
    "__ne__",
    "__repr__",
    "__add__",
    "__mul__",
    "index",
    "count",
    "copy",
):
    setattr(_WatchedStack, _name, _recorded(_name, "command_stack"))


class _WatchedTokens(list):
    """`Parser.tokens`, last token first. Taking the next token and pushing a
    taken token back are what Django's parser does; anything else is recorded.
    """

    __slots__ = ("trips",)

    def pop(self, index=-1):
        if index != -1:
            self.trips["tokens"] = True
        return list.pop(self, index)

    def append(self, token):
        if type(token) is not _WatchedToken or (
            self and token._rusty_end > list.__getitem__(self, -1)._rusty_start
        ):
            self.trips["tokens"] = True
        list.append(self, token)

    def __delitem__(self, index):
        if index != -1:
            self.trips["tokens"] = True
        list.__delitem__(self, index)


for _name in (
    "__setitem__",
    "__iadd__",
    "__imul__",
    "insert",
    "extend",
    "remove",
    "clear",
    "sort",
    "reverse",
):
    setattr(_WatchedTokens, _name, _recorded(_name, "tokens"))


class _WatchedToken(Token):
    """Rust has already read the source of the tokens a compiler leaves
    behind, so a change to one of those is recorded."""

    def __setattr__(self, name, value):
        if name == "contents" or name == "token_type":
            self._rusty_mutated.append(self)
        object.__setattr__(self, name, value)


class CompilerParser(Parser):
    def __init__(
        self, source, engine, filename=None, template_name=None, watched=False
    ):
        self.source = source
        self.engine = engine
        self.end = 0
        # What an auto-isolated compiler did that needs Django's parser.
        self.watched = watched
        self.trips = {}
        self._mutated = []
        name = filename or "<unknown source>"
        if watched:
            self.origin = _WatchedOrigin(name, template_name, self.trips)
        else:
            self.origin = Origin(name, template_name)
        super().__init__(
            [], engine.template_libraries, engine.template_builtins, self.origin
        )
        if watched:
            self.command_stack = _WatchedStack()
            self.command_stack.trips = self.trips
        self._watched_stack = self.command_stack
        self._source_bytes = source.encode()
        self._tokenized = False
        self.completed_spans = []
        self.compiler_failed = False

    def _lexer(self, source):
        return make_lexer(
            source, allow_multiline_tags=allows_multiline_tags(self.engine)
        )

    def load(self, source):
        # Loading a library updates the persistent parser's tags and filters;
        # it doesn't require parsing any surrounding template nodes.
        token = self._lexer(source).tokenize()[0]
        load(self, token)

    def next_token(self):
        token = super().next_token()
        self.end = max(self.end, token._rusty_end)
        return token

    def tripped(self, node, end):
        """Why an auto-isolated compiler needs Django's parser, if it does."""
        if self.trips:
            return next(iter(self.trips))
        if self.tokens is not self._watched_tokens:
            return "tokens"
        if self.command_stack is not self._watched_stack:
            return "command_stack"
        if any(token._rusty_start >= end for token in self._mutated):
            return "tokens"
        if isinstance(node, (ExtendsNode, BlockNode)) or getattr(
            node, "must_be_first", False
        ):
            return "must_be_first"
        # Set by Django's own block and cycle compilers, whatever tag name
        # they were registered under.
        state = vars(self)
        if (
            "__loaded_blocks" in state
            or "_named_cycle_nodes" in state
            or "_last_cycle_node" in state
        ):
            return "shared parser state"
        return None

    def compile(self, byte_start, compiler, auto=False):
        if not self._tokenized:
            start = len(self._source_bytes[:byte_start].decode())
            suffix = self.source[start:]
            tokens = self._lexer(suffix).tokenize()
            line_offset = self.source[:start].count("\n")
            byte_cursor, char_cursor = byte_start, 0
            for token in tokens:
                left, right = token.position
                byte_cursor += len(suffix[char_cursor:left].encode())
                token._rusty_start = byte_cursor
                byte_cursor += len(suffix[left:right].encode())
                token._rusty_end = byte_cursor
                char_cursor = right
                token.position = (left + start, right + start)
                token.lineno += line_offset
                if not self.engine.debug:
                    token.position = None
                if self.watched:
                    token._rusty_mutated = self._mutated
                    token.__class__ = _WatchedToken
            if self.watched:
                self.tokens = _WatchedTokens(reversed(tokens))
                self.tokens.trips = self.trips
            else:
                self.tokens = list(reversed(tokens))
            self._watched_tokens = self.tokens
            self._tokenized = True
        # Rust has already consumed supported nodes between custom boundaries.
        # Keep the remaining token objects, including compiler pushback.
        while self.tokens and self.tokens[-1]._rusty_start < byte_start:
            self.tokens.pop()
        self.end = byte_start
        token = self.next_token()
        assert token.token_type == TokenType.BLOCK
        self.trips.clear()
        self._mutated.clear()
        self.fallback_reason = None
        self.command_stack.append((token.contents.split()[0], token))
        try:
            try:
                node = compiler(self, token)
            except Exception as error:
                # Match Parser.parse(): compiler errors are annotated here,
                # while errors from extend_nodelist go straight to Template.
                raise self.error(token, error)
            self.extend_nodelist(NodeList(), node, token)
        except BaseException as error:
            if auto and isinstance(error, Exception):
                # The error may come from what this parser couldn't provide.
                # Django's parser decides, which runs the compiler again.
                self.fallback_reason = self.tripped(None, len(self._source_bytes))
                if self.fallback_reason is not None:
                    return None, byte_start
            # Record failure before Template's debug hook. Annotation itself
            # may fail for readonly exceptions; neither error may replay a call.
            self.compiler_failed = True
            if isinstance(error, Exception) and self.engine.debug:
                error.template_debug = get_exception_info(
                    self.source, self.origin, error, error.token
                )
            annotate_syntax_error(error, self.origin)
            raise
        self.command_stack.pop()
        # delete_first_token() deliberately doesn't use next_token() in Django.
        # The first still-pending token provides the exact consumed boundary.
        if auto and (self.trips or self.tokens is not self._watched_tokens):
            # The pending tokens may no longer be the ones tokenized here.
            self.fallback_reason = self.tripped(node, byte_start)
            return None, byte_start
        end = self.tokens[-1]._rusty_start if self.tokens else len(self._source_bytes)
        if auto:
            self.fallback_reason = self.tripped(node, end)
            if self.fallback_reason is not None:
                return None, end
        self.completed_spans.append((byte_start, end))
        return node, end

    def canonical_error(self, native_error):
        """Validate outer syntax without executing completed compilers again."""
        pieces = []
        cursor = 0
        for start, end in self.completed_spans:
            pieces.append(self._source_bytes[cursor:start].decode())
            pieces.append(re.sub(r"[^\n]", " ", self._source_bytes[start:end].decode()))
            cursor = end
        pieces.append(self._source_bytes[cursor:].decode())
        source = "".join(pieces)
        tokens = self._lexer(source).tokenize()
        if not self.engine.debug:
            for token in tokens:
                token.position = None
        parser = Parser(tokens, self.libraries, [], self.origin)
        parser.tags.update(self.tags)
        parser.filters.update(self.filters)
        try:
            parser.parse()
        except Exception as error:
            error.rusty_diagnostic = str(native_error)
            error.add_note(str(native_error))
            if self.engine.debug and hasattr(error, "token"):
                error.template_debug = get_exception_info(
                    self.source, self.origin, error, error.token
                )
            annotate_syntax_error(error, self.origin)
            return error
        return native_error


class _RenderScope:
    """The binding/push-state portion of Template.render, without processors.

    The native public render entry point has already evaluated processors.
    Keeping this scope explicit avoids evaluating them again on RequestContext.
    """

    def __init__(self, context, template, processor_values):
        self.context = context
        self.template = context.template
        self.render_template = context.render_context.template
        self.processor_index = None
        self.processor_values = None
        context.render_context.template = template
        context.render_context.push()
        if context.template is None:
            context.template = template
            context.template_name = template.name
            index = getattr(context, "_processors_index", None)
            if index is not None and processor_values is not None:
                self.processor_index = index
                self.processor_values = context.dicts[index]
                context.dicts[index] = processor_values

    def close(self):
        context = self.context
        if self.processor_index is not None:
            context.dicts[self.processor_index] = self.processor_values
        context.template = self.template
        context.render_context.template = self.render_template
        context.render_context.pop()


def begin_render(context, template, processor_values=None):
    return _RenderScope(context, template, processor_values)
