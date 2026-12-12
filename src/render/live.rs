//! Reads and writes on a live Django `Context` without its Python methods.
//!
//! `BaseContext.__getitem__` walks `reversed(self.dicts)` with `key in d`
//! and `d[key]`, and `__setitem__` writes `self.dicts[-1][key]`. For a context
//! whose type keeps those methods, the same walk is done here, reading plain
//! `dict` and `ContextDict` layers directly. Other layers and overridden
//! methods use Python.

use std::cell::Cell;

use pyo3::exceptions::PyKeyError;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyDict, PyList, PyString, PyTuple};

static BASE_CONTEXT: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static CONTEXT_DICT: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static CONTEXT: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static REQUEST_CONTEXT: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static WEAKREF_COUNT: PyOnceLock<Py<PyAny>> = PyOnceLock::new();

/// Which of `BaseContext`'s `__getitem__` and `__setitem__` a context's type
/// keeps, remembered for one context object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Methods {
    key: (usize, usize),
    get: bool,
    set: bool,
}

impl Methods {
    fn key(context: &Bound<'_, PyAny>) -> (usize, usize) {
        (
            context.as_ptr() as usize,
            context.get_type().as_ptr() as usize,
        )
    }

    fn read(context: &Bound<'_, PyAny>) -> PyResult<Self> {
        let py = context.py();
        let base = BASE_CONTEXT.import(py, "django.template.context", "BaseContext")?;
        let kind = context.get_type();
        let same = |name: &Bound<'_, PyString>| -> PyResult<bool> {
            Ok(kind.getattr(name)?.is(base.getattr(name)?))
        };
        Ok(Self {
            key: Self::key(context),
            get: same(intern!(py, "__getitem__"))?,
            set: same(intern!(py, "__setitem__"))?,
        })
    }

    /// The methods of `context`, read once per context object and type.
    pub fn cached(cache: &Cell<Option<Self>>, context: &Bound<'_, PyAny>) -> PyResult<Self> {
        if let Some(methods) = cache.get()
            && methods.key == Self::key(context)
        {
            return Ok(methods);
        }
        let methods = Self::read(context)?;
        cache.set(Some(methods));
        Ok(methods)
    }
}

fn dicts<'py>(context: &Bound<'py, PyAny>) -> PyResult<Option<Bound<'py, PyList>>> {
    Ok(context
        .getattr(intern!(context.py(), "dicts"))?
        .cast_into_exact::<PyList>()
        .ok())
}

/// A layer that is a `dict` or `ContextDict`, neither of which overrides
/// lookups.
fn plain_layer<'a, 'py>(layer: &'a Bound<'py, PyAny>) -> PyResult<Option<&'a Bound<'py, PyDict>>> {
    let py = layer.py();
    if layer.is_exact_instance_of::<PyDict>()
        || layer
            .get_type()
            .is(CONTEXT_DICT.import(py, "django.template.context", "ContextDict")?)
    {
        return Ok(Some(layer.cast::<PyDict>()?));
    }
    Ok(None)
}

/// `context[key]`, or `None` for a `KeyError`.
pub fn get<'py>(
    context: &Bound<'py, PyAny>,
    methods: Methods,
    key: &Bound<'py, PyString>,
) -> PyResult<Option<Bound<'py, PyAny>>> {
    let py = context.py();
    let stock = if methods.get { dicts(context)? } else { None };
    let Some(dicts) = stock else {
        return match context.get_item(key) {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.is_instance_of::<PyKeyError>(py) => Ok(None),
            Err(error) => Err(error),
        };
    };
    for index in (0..dicts.len()).rev() {
        // A layer's `__contains__` can change `dicts`; recheck the bound.
        let Ok(layer) = dicts.get_item(index) else {
            continue;
        };
        if let Some(layer) = plain_layer(&layer)? {
            if let Some(value) = layer.get_item(key)? {
                return Ok(Some(value));
            }
        } else if layer.contains(key)? {
            return layer.get_item(key).map(Some);
        }
    }
    Ok(None)
}

/// `context[key] = value`.
pub fn set(
    context: &Bound<'_, PyAny>,
    methods: Methods,
    key: &Bound<'_, PyString>,
    value: &Bound<'_, PyAny>,
) -> PyResult<()> {
    if methods.set
        && let Some(dicts) = dicts(context)?
        && let Ok(layer) = dicts.get_item(dicts.len().wrapping_sub(1))
    {
        return layer.set_item(key, value);
    }
    context.set_item(key, value)
}

/// `(autoescape, use_l10n, use_tz)` of a live context. A plain `Context` or
/// `RequestContext` keeps them in its instance `__dict__`.
pub fn flags(context: &Bound<'_, PyAny>) -> PyResult<(bool, Option<bool>, Option<bool>)> {
    let py = context.py();
    let names = (
        intern!(py, "autoescape"),
        intern!(py, "use_l10n"),
        intern!(py, "use_tz"),
    );
    let kind = context.get_type();
    if (kind.is(CONTEXT.import(py, "django.template.context", "Context")?)
        || kind.is(REQUEST_CONTEXT.import(py, "django.template.context", "RequestContext")?))
        && let Ok(attributes) = context.getattr(intern!(py, "__dict__"))
        && let Ok(attributes) = attributes.cast::<PyDict>()
        && let (Some(autoescape), Some(use_l10n), Some(use_tz)) = (
            attributes.get_item(names.0)?,
            attributes.get_item(names.1)?,
            attributes.get_item(names.2)?,
        )
    {
        return Ok((
            autoescape.extract()?,
            use_l10n.extract()?,
            use_tz.extract()?,
        ));
    }
    Ok((
        context.getattr(names.0)?.extract()?,
        context.getattr(names.1)?.extract()?,
        context.getattr(names.2)?.extract()?,
    ))
}

/// How many strong references `object` has.
pub fn reference_count(object: &Bound<'_, PyAny>) -> isize {
    // SAFETY: `object` is a valid, live object, and holding `Bound` means
    // we are attached to the interpreter.
    unsafe { pyo3::ffi::Py_REFCNT(object.as_ptr()) }
}

fn weakly_referenced(object: &Bound<'_, PyAny>) -> PyResult<bool> {
    let count = WEAKREF_COUNT
        .import(object.py(), "weakref", "getweakrefcount")?
        .call1((object,))?;
    Ok(count.extract::<usize>()? > 0)
}

/// How many references to `context` Python can't use to reach it, or `None`
/// if Python might hold it beyond those.
///
/// Django's `push()` and `update()` add `ContextDict` layers that keep
/// `self.context`. Such a layer, held only by `dicts`, which only the context
/// holds, leads back to the context alone. A context that has weak
/// references, or a layer or `dicts` list held elsewhere, gives `None`.
pub fn self_references(context: &Bound<'_, PyAny>) -> PyResult<Option<isize>> {
    let py = context.py();
    if weakly_referenced(context)? {
        return Ok(None);
    }
    let Some(dicts) = dicts(context)? else {
        return Ok(None);
    };
    // The context's attribute, and `dicts` here.
    if reference_count(dicts.as_any()) > 2 {
        return Ok(None);
    }
    let context_dict = CONTEXT_DICT.import(py, "django.template.context", "ContextDict")?;
    let mut count = 0;
    for layer in dicts.iter() {
        if !layer.get_type().is(context_dict) || !layer.getattr(intern!(py, "context"))?.is(context)
        {
            continue;
        }
        // The list's reference, and `layer` here.
        if reference_count(&layer) > 2 || weakly_referenced(&layer)? {
            return Ok(None);
        }
        count += 1;
    }
    Ok(Some(count))
}

/// How many references to `context` Python might use to reach it, or `None`
/// if that can't be told. See `self_references`.
pub fn outside_references(context: &Bound<'_, PyAny>) -> PyResult<Option<isize>> {
    Ok(self_references(context)?.map(|inner| reference_count(context) - inner))
}

/// `context.push()`, leaving the new layer to the context alone, so the
/// layer doesn't count as a way to reach it (see `self_references`).
pub fn push(context: &Bound<'_, PyAny>) -> PyResult<()> {
    context
        .call_method0(intern!(context.py(), "push"))
        .map(drop)
}

/// What `ContextDict.__exit__` does for a layer `push` added.
pub fn pop(context: &Bound<'_, PyAny>) -> PyResult<()> {
    context.call_method0(intern!(context.py(), "pop")).map(drop)
}

type Bindings = Vec<(String, Py<PyAny>)>;

/// Bound the speculative key checks so sparse reads stay cheap.
pub const MAX_BINDINGS: usize = 64;

#[derive(Debug)]
enum Input {
    Text,
    Sequence,
}

impl Input {
    fn accepts(&self, value: &Bound<'_, PyAny>) -> bool {
        match self {
            Self::Text => value.is_exact_instance_of::<PyString>(),
            Self::Sequence => {
                let plain = |item: Bound<'_, PyAny>| item.is_exact_instance_of::<PyString>();
                if let Ok(list) = value.cast_exact::<PyList>() {
                    list.iter().all(plain)
                } else if let Ok(tuple) = value.cast_exact::<PyTuple>() {
                    tuple.iter().all(plain)
                } else {
                    false
                }
            }
        }
    }
}

/// Root names for direct substitutions and single-name loops. Cache only
/// the template's requirements, never values from a particular render.
#[derive(Debug)]
pub struct StringInputs(Box<[(String, Input)]>);

impl StringInputs {
    pub fn collect(nodes: &[crate::parse::TokenTree], source: &str) -> Option<Self> {
        use crate::parse::{Tag, TagElement, TokenTree};
        let template = dtl_lexer::types::TemplateString(source);
        let mut inputs = std::collections::HashMap::new();
        let mut add = |node: &TokenTree, local: Option<&str>| match node {
            TokenTree::Text(_) => Some(()),
            TokenTree::Variable(variable) => {
                let name = template.content(variable.at);
                if name.contains('.') {
                    return None;
                }
                if Some(name) != local {
                    inputs.entry(name).or_insert(Input::Text);
                }
                Some(())
            }
            _ => None,
        };
        let mut sequences = Vec::new();
        for node in nodes {
            let Some(Tag::For(tag)) = node.as_tag() else {
                add(node, None)?;
                continue;
            };
            let [local] = tag.variables.names.as_slice() else {
                return None;
            };
            let TagElement::Variable(variable) = &tag.iterable.iterable else {
                return None;
            };
            let name = template.content(variable.at);
            if name.contains('.') {
                return None;
            }
            sequences.push(name);
            for child in &tag.body {
                add(child, Some(local))?;
            }
            for child in tag.empty.iter().flatten() {
                add(child, None)?;
            }
        }
        for name in sequences {
            if matches!(inputs.insert(name, Input::Sequence), Some(Input::Text)) {
                return None;
            }
        }
        Some(Self(
            inputs
                .into_iter()
                .map(|(key, kind)| (key.to_owned(), kind))
                .collect(),
        ))
    }

    pub fn bind(&self, dicts: &Bound<'_, PyList>) -> PyResult<Option<Bindings>> {
        let py = dicts.py();
        // Checking all keys prevents speculative lookups from invoking a
        // custom key's equality hook. Keep that check bounded on large inputs.
        let mut remaining = MAX_BINDINGS;
        let mut layers = Vec::new();
        for layer in dicts.iter().rev() {
            let Some(dict) = plain_layer(&layer)? else {
                return Ok(None);
            };
            let Some(left) = remaining.checked_sub(dict.len()) else {
                return Ok(None);
            };
            remaining = left;
            if !dict
                .iter()
                .all(|(key, _)| key.is_exact_instance_of::<PyString>())
            {
                return Ok(None);
            }
            layers.push(dict.clone());
        }
        let mut bindings = Vec::with_capacity(self.0.len());
        for (name, kind) in &self.0 {
            let key = super::common::interned_name(py, name);
            let Some(value) = layers
                .iter()
                .find_map(|layer| layer.get_item(&key).transpose())
                .transpose()?
            else {
                return Ok(None);
            };
            if !kind.accepts(&value) {
                return Ok(None);
            }
            bindings.push((name.clone(), value.unbind()));
        }
        Ok(Some(bindings))
    }
}
