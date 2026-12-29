# Custom tag compilers

**Upgrading to 2026.12.2** — Remove `isolated_tags` from your backend’s
`OPTIONS` or direct `Engine` arguments. The `rusty_isolated_compiler`
attribute is no longer needed.

Register tags with Django’s `Library.tag` as usual. Rust calls the Python
compiler and can parse its body when the compiler calls `parser.parse()`
with end tags. The compiler can inspect `parser.command_stack`, read the
selected loader through `parser.origin.loader` and edit pending tokens.
Python nodes receive the live Django context when they render.

When you pass a dictionary, a mixed template can keep its variables,
loops and `with` bindings in Rust until a tag needs the Django context.
A skipped branch can avoid that export entirely. After a callback, Rust
checks whether Python kept a reference before resuming native scopes.
Caller-owned Django contexts, inheritance and template signals still use
live bindings wherever Python can observe them.

A simple truth test on a custom body keeps the native renderer. Inspecting
or changing its nodes builds a Django `NodeList` once, reusing nested custom
nodes. Rendering then follows that list so changes to nodes take effect.

If a compiler requires Django’s full parser, set
`rusty_requires_full_parser = True` on the registered compiler function.
Check rendered output and compiler side effects when upgrading.
