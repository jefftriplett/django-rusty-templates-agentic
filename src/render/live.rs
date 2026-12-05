//! Reads and writes on a live Django `Context` without its Python methods.
//!
//! `BaseContext.__getitem__` walks `reversed(self.dicts)` with `key in d`
//! and `d[key]`, and `__setitem__` writes `self.dicts[-1][key]`. For a context
//! whose type keeps those methods, the same walk is done here, reading plain
//! `dict` and `ContextDict` layers directly. Other layers and overridden
//! methods use Python.

use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pyo3::exceptions::PyKeyError;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyBool, PyDict, PyList, PyString, PyTuple};

static BASE_CONTEXT: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static CONTEXT_DICT: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static CONTEXT: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static REQUEST_CONTEXT: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static WEAKREF_COUNT: PyOnceLock<Py<PyAny>> = PyOnceLock::new();

/// A layer of a live context, or a `forloop` dict, that Rust also keeps
/// natively. Rust writes it through the `dict` C API, which skips these
/// methods; a write from Python sets `changed`, so Rust knows to read the
/// live context again instead of its own copy.
#[pyclass(extends = PyDict)]
pub struct WatchedDict {
    changed: Arc<AtomicBool>,
}

impl WatchedDict {
    pub fn new_in(py: Python<'_>, changed: Arc<AtomicBool>) -> PyResult<Bound<'_, PyDict>> {
        Ok(Bound::new(py, Self { changed })?
            .into_any()
            .cast_into::<PyDict>()?)
    }

    /// `dict.<name>(self, *args, **kwargs)`, after noting the change.
    fn changing<'py>(
        slf: &Bound<'py, Self>,
        name: &str,
        args: &Bound<'py, PyTuple>,
        kwargs: Option<&Bound<'py, PyDict>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let py = slf.py();
        slf.borrow().changed.store(true, Ordering::Relaxed);
        let mut all = vec![slf.clone().into_any()];
        all.extend(args.iter());
        py.get_type::<PyDict>()
            .getattr(name)?
            .call(PyTuple::new(py, all)?, kwargs)
    }
}

#[pymethods]
impl WatchedDict {
    fn __setitem__(
        slf: &Bound<'_, Self>,
        key: Bound<'_, PyAny>,
        value: Bound<'_, PyAny>,
    ) -> PyResult<()> {
        slf.borrow().changed.store(true, Ordering::Relaxed);
        slf.as_any().cast::<PyDict>()?.set_item(key, value)
    }

    fn __delitem__(slf: &Bound<'_, Self>, key: Bound<'_, PyAny>) -> PyResult<()> {
        slf.borrow().changed.store(true, Ordering::Relaxed);
        slf.as_any().cast::<PyDict>()?.del_item(key)
    }

    #[pyo3(signature = (*args, **kwargs))]
    fn update<'py>(
        slf: &Bound<'py, Self>,
        args: &Bound<'py, PyTuple>,
        kwargs: Option<&Bound<'py, PyDict>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        Self::changing(slf, "update", args, kwargs)
    }

    #[pyo3(signature = (*args, **kwargs))]
    fn pop<'py>(
        slf: &Bound<'py, Self>,
        args: &Bound<'py, PyTuple>,
        kwargs: Option<&Bound<'py, PyDict>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        Self::changing(slf, "pop", args, kwargs)
    }

    #[pyo3(signature = (*args, **kwargs))]
    fn popitem<'py>(
        slf: &Bound<'py, Self>,
        args: &Bound<'py, PyTuple>,
        kwargs: Option<&Bound<'py, PyDict>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        Self::changing(slf, "popitem", args, kwargs)
    }

    #[pyo3(signature = (*args, **kwargs))]
    fn clear<'py>(
        slf: &Bound<'py, Self>,
        args: &Bound<'py, PyTuple>,
        kwargs: Option<&Bound<'py, PyDict>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        Self::changing(slf, "clear", args, kwargs)
    }

    #[pyo3(signature = (*args, **kwargs))]
    fn setdefault<'py>(
        slf: &Bound<'py, Self>,
        args: &Bound<'py, PyTuple>,
        kwargs: Option<&Bound<'py, PyDict>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        Self::changing(slf, "setdefault", args, kwargs)
    }

    fn __ior__(slf: &Bound<'_, Self>, other: Bound<'_, PyAny>) -> PyResult<()> {
        slf.borrow().changed.store(true, Ordering::Relaxed);
        slf.as_any().cast::<PyDict>()?.update(other.cast()?)
    }
}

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

    /// Whether the context's type keeps both of `BaseContext`'s methods.
    pub fn stock(self) -> bool {
        self.get && self.set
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

/// Whether `context` is exactly a `Context` or a `RequestContext`, which
/// keep `dicts` and their flags in the instance `__dict__`.
fn plain_context(context: &Bound<'_, PyAny>) -> PyResult<bool> {
    let py = context.py();
    let kind = context.get_type();
    Ok(
        kind.is(CONTEXT.import(py, "django.template.context", "Context")?)
            || kind.is(REQUEST_CONTEXT.import(py, "django.template.context", "RequestContext")?),
    )
}

/// The instance `__dict__` of a plain context, read without the attribute
/// lookup that `context.__dict__` goes through on every variable.
fn instance_dict<'py>(context: &Bound<'py, PyAny>) -> Option<Bound<'py, PyDict>> {
    // SAFETY: `context` is a valid object and the GIL is held.
    let attributes =
        unsafe { pyo3::ffi::PyObject_GenericGetDict(context.as_ptr(), std::ptr::null_mut()) };
    // SAFETY: the result is a new reference, or null with an exception set.
    let attributes = unsafe { Bound::from_owned_ptr_or_err(context.py(), attributes) };
    attributes.ok()?.cast_into::<PyDict>().ok()
}

pub fn dicts<'py>(context: &Bound<'py, PyAny>) -> PyResult<Option<Bound<'py, PyList>>> {
    let name = intern!(context.py(), "dicts");
    let dicts = match plain_context(context)?
        .then(|| instance_dict(context))
        .flatten()
        .map(|attributes| attributes.get_item(name))
    {
        Some(Ok(Some(dicts))) => dicts,
        _ => context.getattr(name)?,
    };
    Ok(dicts.cast_into_exact::<PyList>().ok())
}

/// A flag of a context: `True`, `False` or `None` by identity, which is what
/// they nearly always are.
fn flag(value: &Bound<'_, PyAny>) -> PyResult<Option<bool>> {
    let py = value.py();
    if value.is(PyBool::new(py, true)) {
        Ok(Some(true))
    } else if value.is(PyBool::new(py, false)) {
        Ok(Some(false))
    } else {
        value.extract()
    }
}

/// A layer that is a `dict` or `ContextDict`, neither of which overrides
/// lookups.
fn plain_layer<'a, 'py>(layer: &'a Bound<'py, PyAny>) -> PyResult<Option<&'a Bound<'py, PyDict>>> {
    let py = layer.py();
    if layer.is_exact_instance_of::<PyDict>()
        || layer.is_exact_instance_of::<WatchedDict>()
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
        // Rust's own write to a watched layer isn't a change to notice.
        return match layer.cast_exact::<WatchedDict>() {
            Ok(watched) => watched.as_any().cast::<PyDict>()?.set_item(key, value),
            Err(_) => layer.set_item(key, value),
        };
    }
    context.set_item(key, value)
}

/// The instance `__dict__` of a plain context, which holds its flags.
pub fn attributes<'py>(context: &Bound<'py, PyAny>) -> PyResult<Option<Bound<'py, PyDict>>> {
    Ok(plain_context(context)?
        .then(|| instance_dict(context))
        .flatten())
}

/// `(autoescape, use_l10n, use_tz)` of a context.
pub type Flags = (bool, Option<bool>, Option<bool>);

/// The flags in a plain context's instance `__dict__`, if all are there.
pub fn flags_in(attributes: &Bound<'_, PyDict>) -> PyResult<Option<Flags>> {
    let py = attributes.py();
    let (Some(autoescape), Some(use_l10n), Some(use_tz)) = (
        attributes.get_item(intern!(py, "autoescape"))?,
        attributes.get_item(intern!(py, "use_l10n"))?,
        attributes.get_item(intern!(py, "use_tz"))?,
    ) else {
        return Ok(None);
    };
    Ok(Some((
        match flag(&autoescape)? {
            Some(autoescape) => autoescape,
            None => autoescape.extract()?,
        },
        flag(&use_l10n)?,
        flag(&use_tz)?,
    )))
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
    if let Some(attributes) = attributes(context)?
        && let Some(flags) = flags_in(&attributes)?
    {
        return Ok(flags);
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
