"""A persistent Django parser for spans consumed by opaque tag compilers.

Rust owns the outer token stream. This parser is entered only by a custom
compiler, including any nested ``parser.parse()`` calls made by that compiler.
It never parses the native prefix or trailing native nodes.
"""

import re
from functools import wraps

from django.template.base import NodeList, Parser, Token, TokenType
from django.template.defaulttags import load
from django.template import Origin
from django.utils.safestring import SafeString

from .django_rusty_templates import _record_body_inspection
from .diagnostics import (
    allows_multiline_tags,
    annotate_syntax_error,
    get_exception_info,
    make_lexer,
)


class _BodyParser(Parser):
    """Build Django nodes for inspection without rerunning nested compilers."""

    def __init__(self, parser, tokens, compiled):
        super().__init__(tokens, parser.libraries, origin=parser.origin)
        self.tags = parser.tags.copy()
        self.filters = parser.filters.copy()
        self.extra_data = parser.extra_data.copy()
        self._compiled = compiled

    def next_token(self):
        token = super().next_token()
        saved = self._compiled.get(token._rusty_start)
        if saved is not None:
            # Let Django put the original node in the right place, including
            # inside stock blocks. Its custom compiler already consumed this span.
            node, end = saved
            name = token.contents.split()[0]
            original = self.tags.get(name)

            def reuse(parser, token):
                if original is None:
                    del parser.tags[name]
                else:
                    parser.tags[name] = original
                while parser.tokens and parser.tokens[-1]._rusty_start < end:
                    parser.tokens.pop()
                return node

            self.tags[name] = reuse
        return token


def _materialized(method):
    """List methods implemented in C can bypass __iter__ and __getitem__."""

    @wraps(method)
    def call(self, *args, **kwargs):
        self._build()
        return method(self, *args, **kwargs)

    return call


class NativeBody(NodeList):
    """Render directly in Rust until a compiler needs Django's mutable nodes."""

    def __init__(self, template, parser, start, end, tokens, count, compiled):
        super().__init__()
        self.template = template
        self._count = count
        self._parser = parser
        self._span = (start, end)
        self._body_tokens = tokens
        self._compiled = compiled
        self._built = False

    def render(self, context):
        if self._built:
            # A compiler can also mutate an individual node after indexing.
            return super().render(context)
        # Django NodeList.render marks the joined output safe after each
        # variable has already passed through its own escaping rules.
        return SafeString(self.template._render_fragment(context))

    def _build(self):
        if self._built:
            return
        parser = self._parser
        tokens = self._body_tokens
        if tokens is None:
            tokens = parser._lex(*self._span)
        _record_body_inspection()
        nodes = _BodyParser(parser, tokens, self._compiled).parse()
        self.contains_nontext = nodes.contains_nontext
        list.extend(self, nodes)
        self._built = True
        self._body_tokens = self._compiled = self._parser = None

    def __bool__(self):
        # A truth test alone must not force a second parse.
        return list.__len__(self) > 0 if self._built else self._count > 0

    __len__ = _materialized(list.__len__)
    __iter__ = _materialized(list.__iter__)
    __getitem__ = _materialized(list.__getitem__)
    __setitem__ = _materialized(list.__setitem__)
    __delitem__ = _materialized(list.__delitem__)
    __contains__ = _materialized(list.__contains__)
    __reversed__ = _materialized(list.__reversed__)
    __iadd__ = _materialized(list.__iadd__)
    __imul__ = _materialized(list.__imul__)
    __add__ = _materialized(list.__add__)
    __mul__ = _materialized(list.__mul__)
    __rmul__ = _materialized(list.__rmul__)
    append = _materialized(list.append)
    clear = _materialized(list.clear)
    copy = _materialized(list.copy)
    count = _materialized(list.count)
    extend = _materialized(list.extend)
    index = _materialized(list.index)
    insert = _materialized(list.insert)
    pop = _materialized(list.pop)
    remove = _materialized(list.remove)
    reverse = _materialized(list.reverse)
    sort = _materialized(list.sort)


class CompilerParser(Parser):
    def __init__(
        self, source, engine, filename=None, template_name=None, native_origin=None
    ):
        self.source = source
        self.engine = engine
        self.end = 0
        if native_origin is not None:
            from .loaders import LoaderOrigin, wrap_loader

            self.origin = LoaderOrigin(native_origin, wrap_loader(native_origin.loader))
        else:
            self.origin = Origin(filename or "<unknown source>", template_name)
        self._tokens = []
        self._snapshot = None
        self._lexed_to = 0
        self._lexed_from_source = True
        super().__init__(
            [], engine.template_libraries, engine.template_builtins, self.origin
        )
        self._dirty = False
        self._lexed_from_source = True
        self._source_bytes = source.encode()
        self._lexed_to = 0
        self.completed_spans = []
        self._body_nodes = None
        self.compiler_failed = False

    # `tokens` is what a compiler sees. Rust has pointed out only
    # the tokens the usual calls need, so a direct read lexes the rest first,
    # and a change is noticed so Rust can go on from the changed tokens.
    @property
    def tokens(self):
        self._fill()
        if self._snapshot is None:
            self._snapshot = [
                (token, token.contents, token.token_type) for token in self._tokens
            ]
        return self._tokens

    @tokens.setter
    def tokens(self, value):
        self._tokens = value
        self._dirty = True
        # The compiler chose every token that is left.
        self._lexed_from_source = False

    def prepend_token(self, token):
        if not hasattr(token, "_rusty_start"):
            self._dirty = True
        self._tokens.append(token)

    def _changed(self):
        """Whether the compiler left tokens other than the template's own."""
        if self._dirty:
            return True
        if self._snapshot is None:
            return False
        left = self._snapshot
        if len(self._tokens) > len(left):
            return True
        # What is left must be the first tokens of what was there, unchanged.
        tail = left[: len(self._tokens)]
        return any(
            token is not original
            or token.contents != contents
            or token.token_type != kind
            for token, (original, contents, kind) in zip(self._tokens, tail)
        )

    def _regenerate(self):
        """The template with what follows `self.end` rebuilt from the tokens
        the compiler left, for Rust to go on from."""
        parts = []
        for token in reversed(self._tokens):
            start = getattr(token, "_rusty_start", None)
            if (
                start is not None
                and token.contents == token._rusty_contents
                and token.token_type == token._rusty_type
            ):
                parts.append(self._source_bytes[start : token._rusty_end].decode())
            elif token.token_type == TokenType.VAR:
                parts.append("{{ " + token.contents + " }}")
            elif token.token_type == TokenType.BLOCK:
                parts.append("{% " + token.contents + " %}")
            elif token.token_type == TokenType.COMMENT:
                parts.append("{# " + token.contents + " #}")
            else:
                parts.append(token.contents)
        rest = self._source_bytes[self._lexed_to :] if self._lexed_from_source else b""
        self._source_bytes = (
            self._source_bytes[: self.end] + "".join(parts).encode() + rest
        )
        self.source = self._source_bytes.decode()
        self._tokens = []
        self._lexed_to = self.end
        self._lexed_from_source = True
        self._dirty = False
        return self.source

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
        if not self._tokens:
            self._fill()
        token = self._tokens.pop()
        self.end = max(self.end, getattr(token, "_rusty_end", self.end))
        return token

    def parse(self, parse_until=None):
        # The body a compiler asks for is parsed by Rust, not by
        # Django's parser, so it renders natively.
        if parse_until:
            start = self._tokens[-1]._rusty_start if self._tokens else self._lexed_to
            previous = self._body_nodes
            self._body_nodes = nested = {}
            try:
                compiled = self.engine._compile_body(
                    self, start, list(parse_until), self.origin.template_name
                )
            finally:
                self._body_nodes = previous
            if compiled is not None:
                template, end, end_tag, count = compiled
                # The body's tokens, when the compiler has already seen all of
                # them: its nodes are then built from the very same objects.
                body = []
                while self._tokens and self._tokens[-1]._rusty_start < end:
                    body.append(self._tokens.pop())
                position = start
                for token in body:
                    if token._rusty_start != position:
                        break
                    position = token._rusty_end
                seen = position == end
                if not self._tokens and self._lexed_to <= end:
                    # Only the end tag is lexed for the compiler to read.
                    self._tokens[:] = self._lex(end, end_tag)
                    self._lexed_to = end_tag
                return NativeBody(
                    template, self, start, end, body if seen else None, count, nested
                )
        self._fill()
        self._django_body = True
        return super().parse(parse_until)

    def _lex(self, byte_start, byte_end=None):
        """The tokens of the source from `byte_start`, annotated with offsets."""
        start = len(self._source_bytes[:byte_start].decode())
        if byte_end is None:
            suffix = self.source[start:]
        else:
            suffix = self._source_bytes[byte_start:byte_end].decode()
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
            token._rusty_contents = token.contents
            token._rusty_type = token.token_type
            if not self.engine.debug:
                token.position = None
        return tokens

    def _fill(self):
        """lex what is left of the source, once a compiler reads
        past the tokens Rust has pointed out."""
        if self._lexed_to < len(self._source_bytes):
            rest = self._lex(self._lexed_to)
            self._lexed_to = len(self._source_bytes)
            self._tokens[:0] = reversed(rest)

    def delete_first_token(self):
        if not self._tokens:
            self._fill()
        self.end = max(self.end, getattr(self._tokens[-1], "_rusty_end", self.end))
        del self._tokens[-1]

    def compile(self, byte_start, compiler, tag_end, enclosing=(), nontext=False):
        """Run `compiler` for the tag at `byte_start`. Returns its node, where
        the tokens it consumed end, the rebuilt template if it changed the
        tokens after that, and whether Django's parser compiled a body."""
        # Rust has already consumed supported nodes between custom boundaries.
        # Keep the remaining token objects, including compiler pushback.
        while self._tokens and self._tokens[-1]._rusty_start < byte_start:
            self._tokens.pop()
        if not self._tokens:
            self._tokens = self._lex(byte_start, tag_end)
            self._lexed_to = tag_end
        self.end = byte_start
        token = self.next_token()
        assert token.token_type == TokenType.BLOCK
        self._snapshot = None
        self._dirty = False
        self._django_body = False
        # The native block tags around this one, which Rust is parsing.
        for name, raw in enclosing:
            self.command_stack.append((name, Token(TokenType.BLOCK, raw[2:-2].strip())))
        self.command_stack.append((token.contents.split()[0], token))
        try:
            try:
                node = compiler(self, token)
            except Exception as error:
                # Match Parser.parse(): compiler errors are annotated here,
                # while errors from extend_nodelist go straight to Template.
                raise self.error(token, error)
            # Django refuses a `must_be_first` node after another node.
            siblings = NodeList()
            siblings.contains_nontext = nontext
            self.extend_nodelist(siblings, node, token)
        except BaseException as error:
            # Record failure before Template's debug hook. Annotation itself
            # may fail for readonly exceptions; neither error may replay a call.
            self.compiler_failed = True
            if isinstance(error, Exception) and self.engine.debug:
                error.template_debug = get_exception_info(
                    self.source, self.origin, error, error.token
                )
            annotate_syntax_error(error, self.origin)
            raise
        del self.command_stack[-1 - len(enclosing) :]
        if self._changed():
            # Rust reads the rest of the template from the tokens left here.
            source = self._regenerate()
            end = self.end
        else:
            source = None
            # Django's delete_first_token() bypasses next_token().
            end = self._tokens[-1]._rusty_start if self._tokens else self._lexed_to
        if self._body_nodes is not None:
            self._body_nodes[byte_start] = (node, end)
        self.completed_spans.append((byte_start, end))
        return node, end, source, self._django_body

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
