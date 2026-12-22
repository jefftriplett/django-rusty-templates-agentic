//! Native inheritance state and block scopes. Python is used only at loader,
//! callback, and unsupported-template boundaries.

use crate::gc::{Gc, Trace};
use pyo3::{PyTraverseError, PyVisit};
use std::sync::Mutex;

use pyo3::intern;
use pyo3::prelude::*;
use pyo3::sync::MutexExt;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyDict, PyList, PyString};

use super::tags::render_with_bindings;
use super::types::Context;
use crate::parse::TokenTree;
use crate::render::RenderResult;
use crate::template::django_rusty_templates::{PyEngine, Template, TemplateSyntaxError};

static MAKE_BLOCK: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static COMPILED_BODY: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static BLOCK_NODE: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static BLOCK_CONTEXT_KEY: PyOnceLock<Py<PyAny>> = PyOnceLock::new();

/// The Rust template behind a `BlockNode` from `make_block`, or `None` when
/// the block's nodes are Django's or were changed.
fn compiled_body<'py>(block: &Bound<'py, PyAny>) -> PyResult<Option<Bound<'py, Template>>> {
    let py = block.py();
    let nodes = block.getattr(intern!(py, "nodelist"))?;
    let Ok(nodes) = nodes.cast::<PyList>() else {
        return Ok(None);
    };
    if nodes.len() != 1 {
        return Ok(None);
    }
    let node = nodes.get_item(0)?;
    let kind = COMPILED_BODY.import(py, "django_rusty_templates.inheritance", "CompiledBody")?;
    if !node.get_type().is(kind) {
        return Ok(None);
    }
    Ok(node.getattr(intern!(py, "template"))?.cast_into().ok())
}

#[derive(Clone, Debug)]
pub struct BlockEntry {
    pub name: String,
    pub owner: Gc<Template>,
    pub nodes: Gc<Vec<TokenTree>>,
}

impl Trace for BlockEntry {
    fn trace(&self, visit: &PyVisit<'_>) -> Result<(), PyTraverseError> {
        self.owner.trace(visit)?;
        self.nodes.trace(visit)
    }
}

#[derive(Clone, Debug)]
#[pyclass(skip_from_py_object)]
pub struct BlockMarker {
    pub entry: BlockEntry,
    pub inherited: bool,
}

#[pymethods]
impl BlockMarker {
    fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
        self.entry.trace(&visit)
    }

    #[getter]
    fn name(&self) -> &str {
        &self.entry.name
    }
}

/// A Python callback can call block.super while the native context is owned by
/// `PyContext`. Ordinary template expressions resolve it directly in Rust.
#[pyclass]
pub struct BlockCallback {
    pub marker: BlockMarker,
    pub context: Gc<Mutex<Context>>,
}

#[pymethods]
impl BlockCallback {
    fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
        self.marker.entry.trace(&visit)?;
        self.context.trace(&visit)
    }

    #[getter]
    fn name(&self) -> &str {
        &self.marker.entry.name
    }

    #[pyo3(name = "super")]
    fn render_super(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        // Render a copy outside the lock: the block may call back into
        // `block.super` (or another callback sharing this context).
        let mut context = self
            .context
            .lock_py_attached(py)
            .expect("context lock is not poisoned")
            .clone_ref(py);
        let output = context.render_super(py, &self.marker);
        *self
            .context
            .lock_py_attached(py)
            .expect("context lock is not poisoned") = context;
        let output = output.map_err(|error| self.marker.entry.owner.render_error(error))?;
        Ok(py
            .import("django.utils.safestring")?
            .getattr("mark_safe")?
            .call1((output,))?
            .unbind())
    }
}

impl Context {
    pub fn add_blocks(&mut self, owner: &Gc<Template>) {
        for (name, nodes) in owner.native_blocks() {
            self.inheritance_blocks
                .entry(name.clone())
                .or_default()
                .insert(
                    0,
                    BlockEntry {
                        name: name.clone(),
                        owner: owner.clone(),
                        nodes: nodes.clone(),
                    },
                );
        }
    }

    pub fn render_block(&mut self, py: Python<'_>, own: BlockEntry) -> RenderResult<'static> {
        let mut output = String::new();
        self.render_block_into(py, own, &mut output)?;
        Ok(std::borrow::Cow::Owned(output))
    }

    pub fn render_block_into(
        &mut self,
        py: Python<'_>,
        own: BlockEntry,
        output: &mut String,
    ) -> crate::render::RenderIntoResult {
        let inherited = self.inheritance_blocks.contains_key(&own.name);
        let popped = self
            .inheritance_blocks
            .get_mut(&own.name)
            .and_then(Vec::pop);
        let selected = popped.as_ref().unwrap_or(&own).clone();
        let marker = BlockMarker {
            entry: selected.clone(),
            inherited,
        };
        let result = match Bound::new(py, marker) {
            // Django's `with context.push(): context["block"] = block`.
            Ok(marker) => render_with_bindings(
                py,
                self,
                false,
                vec![("block", marker.into_any())],
                |context| {
                    selected.owner.render_body_with_owner_into(
                        py,
                        &selected.nodes,
                        context,
                        output,
                        Some(&selected.owner),
                    )
                },
            ),
            Err(error) => Err(error.into()),
        };
        if let Some(popped) = popped {
            self.inheritance_blocks
                .entry(own.name)
                .or_default()
                .push(popped);
        }
        result
    }

    /// `BlockNode.render` for a block of a template on a live context. The
    /// block stack is Django's, so Python sees the same `block` and stack,
    /// but a body compiled by Rust renders here instead of through Python.
    pub fn render_django_block_into(
        &mut self,
        py: Python<'_>,
        own: &Bound<'_, PyAny>,
        name: &str,
        output: &mut String,
    ) -> crate::render::RenderIntoResult {
        let live = self.django_context(py)?;
        let key =
            BLOCK_CONTEXT_KEY.import(py, "django.template.loader_tags", "BLOCK_CONTEXT_KEY")?;
        let stacks = live
            .getattr(intern!(py, "render_context"))?
            .call_method1(intern!(py, "get"), (key,))?;
        // Rust's own stack doesn't apply inside a block of Django's.
        if !stacks.is_none() && self.inheritance_blocks.is_empty() {
            let inherited = stacks.call_method1(intern!(py, "get_block"), (name,))?;
            let selected = if inherited.is_none() { own } else { &inherited };
            if let Some(body) = compiled_body(selected)? {
                let popped = stacks.call_method1(intern!(py, "pop"), (name,))?;
                let block = BLOCK_NODE
                    .import(py, "django.template.loader_tags", "BlockNode")?
                    .call1((name, selected.getattr(intern!(py, "nodelist"))?))?;
                block.setattr(intern!(py, "context"), &live)?;
                let body = body.borrow();
                render_with_bindings(py, self, false, vec![("block", block)], |context| {
                    body.render_fragment_into(py, context, output)
                })?;
                if !popped.is_none() {
                    stacks.call_method1(intern!(py, "push"), (name, popped))?;
                }
                return Ok(());
            }
        }
        let rendered = own.call_method1(intern!(py, "render"), (live,))?;
        Ok(super::types::append_python_string(
            &rendered, false, output,
        )?)
    }

    pub fn render_super(
        &mut self,
        py: Python<'_>,
        marker: &BlockMarker,
    ) -> Result<String, crate::error::PyRenderError> {
        if !marker.inherited {
            return Err(TemplateSyntaxError::new_err(
                "'BlockNode' object has no attribute 'context'. Did you use {{ block.super }} in a base template?",
            ).into());
        }
        if self
            .inheritance_blocks
            .get(&marker.entry.name)
            .is_none_or(Vec::is_empty)
        {
            return Ok(String::new());
        }
        Ok(self.render_block(py, marker.entry.clone())?.into_owned())
    }

    /// The native override stacks as Django `BlockNode`s, in the order that
    /// `BlockContext` keeps them.
    fn export_blocks<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let blocks = PyDict::new(py);
        for (name, entries) in &self.inheritance_blocks {
            let stack = PyList::empty(py);
            for entry in entries {
                let body = entry.owner.block_template(entry.nodes.clone());
                stack.append(
                    MAKE_BLOCK
                        .import(py, "django_rusty_templates.inheritance", "make_block")?
                        .call1((name, Py::new(py, body)?))?,
                )?;
            }
            blocks.set_item(name, stack)?;
        }
        Ok(blocks)
    }

    fn export_history<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyList>> {
        PyList::new(
            py,
            self.inheritance_history
                .iter()
                .map(|origin| origin.bind(py)),
        )
    }

    /// # Panics
    ///
    /// Panics if no template is currently being rendered.
    #[expect(
        clippy::too_many_lines,
        reason = "follows Django's ExtendsNode.get_parent and find_template step by step"
    )]
    pub fn render_parent(
        &mut self,
        py: Python<'_>,
        parent: Bound<'_, PyAny>,
        token: &str,
        variable: bool,
    ) -> RenderResult<'static> {
        let current = self
            .current_template
            .as_ref()
            .expect("rendering a template")
            .clone();
        // The usual parent is a name, a `str` or `SafeString`. Asking it for `template` or
        // `_render` raises and discards an `AttributeError` each time.
        let named = parent.is_instance_of::<PyString>();
        let parent = if named {
            parent
        } else {
            parent.getattr("template").unwrap_or(parent)
        };
        if !parent.is_truthy()? {
            let mut message = format!(
                "Invalid template name in 'extends' tag: {}.",
                parent.repr()?
            );
            if variable {
                message.push_str(&format!(" Got this from the '{token}' variable."));
            }
            return Err(TemplateSyntaxError::new_err(message).into());
        }
        if let Some(context) = &self.formatting_context {
            // Native children put their overrides in the native stack, which
            // Django's block context doesn't hold.
            let inherited = if self.inheritance_blocks.is_empty() {
                None
            } else {
                Some((self.export_blocks(py)?, self.export_history(py)?))
            };
            let output = py
                .import("django_rusty_templates.inheritance")?
                .getattr("render_native_parent")?
                .call1((
                    parent,
                    current.compiled_blocks(py)?,
                    current.origin(),
                    context.bind(py),
                    inherited,
                ))?
                .extract()?;
            return Ok(std::borrow::Cow::Owned(output));
        }
        let parent = if !named
            && (parent.extract::<PyRef<'_, Template>>().is_ok() || parent.hasattr("_render")?)
        {
            parent
        } else {
            if self.inheritance_history.is_empty() {
                self.inheritance_history.push(Gc::new(
                    current.origin().into_pyobject(py)?.into_any().unbind(),
                ));
            }
            let engine = &self.root_template.as_ref().unwrap_or(&current).engine;
            let cached = parent
                .extract::<String>()
                .ok()
                .and_then(|name| engine.cached_native_template(py, &name));
            if let Some(cached) = cached {
                let origin = cached.origin();
                // Compare full origins, not just template names: aliases
                // and same-name overrides must still honor Django skips.
                if !self
                    .inheritance_history
                    .iter()
                    .any(|previous| origin.matches(previous.bind(py)))
                {
                    self.inheritance_history
                        .push(Gc::new(origin.into_pyobject(py)?.into_any().unbind()));
                    self.add_blocks(&current);
                    let cached = Gc::new(cached);
                    if !cached.extends_parent() {
                        self.add_blocks(&cached);
                    }
                    return cached
                        .render_chain(py, self)
                        .map(|output| std::borrow::Cow::Owned(output.into_owned()));
                }
            }
            let skip = self.export_history(py)?;
            let loaded = py
                .import("django_rusty_templates.interop")?
                .getattr("find_template")?
                .call1((
                    PyEngine {
                        engine: engine.clone(),
                    },
                    parent,
                    skip,
                ))?;
            self.inheritance_history
                .push(Gc::new(loaded.get_item(1)?.unbind()));
            loaded.get_item(0)?
        };
        self.add_blocks(&current);
        if let Ok(native) = parent.extract::<PyRef<'_, Template>>() {
            let native = Gc::new(native.clone());
            if native.is_native() {
                if !native.extends_parent() {
                    self.add_blocks(&native);
                }
                return native
                    .render_chain(py, self)
                    .map(|output| std::borrow::Cow::Owned(output.into_owned()));
            }
        }
        // An unsupported parent requires Django's renderer. Export the native
        // override stack only at that boundary, never on the native path.
        let blocks = self.export_blocks(py)?;
        let history = self.export_history(py)?;
        let root = self.root_template.as_ref().unwrap_or(&current);
        let output = py
            .import("django_rusty_templates.inheritance")?
            .getattr("render_fallback_parent")?
            .call1((
                parent,
                blocks,
                self.django_context(py)?,
                Py::new(py, root.as_ref().clone())?,
                history,
            ))?
            .extract()?;
        Ok(std::borrow::Cow::Owned(output))
    }
}
