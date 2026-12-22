"""Compatibility bridge for inheritance chains containing Python templates.

Supported inheritance is managed in Rust and never calls this module. At an
unsupported parent, export compiled overrides to Django's fallback renderer.
"""

from contextlib import nullcontext
from types import SimpleNamespace

from django.template import TemplateSyntaxError
from django.template.base import Node, NodeList, TextNode, Variable
from django.template.base import Template as DjangoTemplate
from django.template.loader_tags import (
    BLOCK_CONTEXT_KEY,
    BlockContext,
    BlockNode,
    ExtendsNode,
)

from .django_rusty_templates import Template as NativeTemplate


class CompiledBody(Node):
    def __init__(self, template):
        self.template = template

    def render(self, context):
        return self.template._render_fragment(context)

    def render_annotated(self, context):
        # Rust owns the body source and annotates its errors. This opaque bridge
        # has no Python token; applying Django's node hook would mask errors.
        return self.render(context)


def make_block(name, template):
    return BlockNode(name, NodeList([CompiledBody(template)]))


def import_native_stack(context, blocks, history):
    """Give Django's inheritance state the overrides collected in Rust."""
    if history:
        context.render_context[ExtendsNode.context_key] = history
    block_context = BlockContext()
    block_context.blocks.update(blocks)
    context.render_context[BLOCK_CONTEXT_KEY] = block_context
    return block_context


def render_fallback_parent(parent, blocks, context, root, history):
    """Bridge a native override stack only when the parent needs Python."""
    if isinstance(parent, NativeTemplate):
        parent = parent._django_template
    binding = context.bind_template(root) if context.template is None else nullcontext()
    with binding, context.render_context.push_state(root):
        block_context = import_native_stack(context, blocks, history)
        for node in parent.nodelist:
            if not isinstance(node, TextNode):
                if not isinstance(node, ExtendsNode):
                    block_context.add_blocks(
                        {
                            block.name: block
                            for block in parent.nodelist.get_nodes_by_type(BlockNode)
                        }
                    )
                break
        with context.render_context.push_state(parent, isolated_context=False):
            return parent._render(context)


class NativeExtendsNode(ExtendsNode):
    """Django block adapter that uses native ancestors without inspection parses."""

    def get_parent(self, context):
        parent = self.parent_name.resolve(context)
        if not parent:
            message = "Invalid template name in 'extends' tag: %r." % parent
            if self.parent_name.filters or isinstance(self.parent_name.var, Variable):
                message += " Got this from the '%s' variable." % self.parent_name.token
            raise TemplateSyntaxError(message)
        native = getattr(parent, "template", parent)
        if isinstance(native, (DjangoTemplate, NativeTemplate)):
            return native
        return self.find_template(parent, context)

    def render(self, context):
        parent = self.get_parent(context)
        block_context = context.render_context.setdefault(
            BLOCK_CONTEXT_KEY, BlockContext()
        )
        block_context.add_blocks(self.blocks)
        if isinstance(parent, NativeTemplate) and parent._is_native:
            if not parent._has_extends:
                block_context.add_blocks(parent._inheritance_blocks)
        else:
            for node in parent.nodelist:
                if not isinstance(node, TextNode):
                    if not isinstance(node, ExtendsNode):
                        block_context.add_blocks(
                            {
                                block.name: block
                                for block in parent.nodelist.get_nodes_by_type(
                                    BlockNode
                                )
                            }
                        )
                    break
        with context.render_context.push_state(parent, isolated_context=False):
            return parent._render(context)


def render_native_parent(parent, blocks, origin, context, inherited=None):
    """Resolve a native extends node against an existing Python block context.

    `inherited` is the native override stack and history of the templates that
    extend this one, when they rendered before Python needed the context.
    """
    if inherited is not None:
        import_native_stack(context, *inherited)
    expression = SimpleNamespace(
        resolve=lambda context: parent, filters=[], var=None, token=""
    )
    node = NativeExtendsNode(NodeList(), expression)
    node.blocks = blocks
    node.origin = origin
    return node.render(context)


def make_partial(name, template, origin, start, end):
    """Project an already-compiled Rust body into Django's partial protocol."""
    # Only exists on Django 6.0+, where Rust can produce partials.
    from django.template.base import PartialTemplate

    partial = PartialTemplate(
        NodeList([CompiledBody(template)]),
        origin,
        name,
        source_start=start,
        source_end=end,
    )
    partial.engine = template.engine
    return partial


def render_partial_body(template, context):
    with context.render_context.push_state(template):
        return template._render_fragment(context)
