//! Small helpers that several filter modules share.

use pyo3::prelude::*;
use pyo3::types::{PyList, PyString, PyTuple};

use super::SAFESTRING;
use crate::render::types::{Content, ContentString};

/// Whether `object` is exactly a `SafeString`, so `conditional_escape`
/// returns it as it is.
pub fn is_exact_safe_string(object: &Bound<'_, PyAny>) -> PyResult<bool> {
    let py = object.py();
    Ok(object
        .get_type()
        .is(SAFESTRING.import(py, "django.utils.safestring", "SafeString")?))
}

/// The items of an exact list or tuple. Subclasses and other iterables
/// return `None`, leaving them to Django.
pub(super) fn exact_sequence<'py>(value: &Bound<'py, PyAny>) -> Option<Vec<Bound<'py, PyAny>>> {
    if value.is_exact_instance_of::<PyList>() {
        value
            .cast::<PyList>()
            .ok()
            .map(|list| list.iter().collect())
    } else if value.is_exact_instance_of::<PyTuple>() {
        value
            .cast::<PyTuple>()
            .ok()
            .map(|tuple| tuple.iter().collect())
    } else {
        None
    }
}

/// The items `for item in value` yields: a list, tuple, `QuerySet`,
/// generator or any other iterable. Whatever iterating raises is returned,
/// as Django's filter would raise it. `None` for strings, whose characters
/// are left to Django.
///
/// A generator is used up by this, so a caller that then calls Django must
/// give it these items in place of `value`.
pub(super) fn iterable_items<'py>(
    value: &Bound<'py, PyAny>,
) -> PyResult<Option<Vec<Bound<'py, PyAny>>>> {
    if let Some(items) = exact_sequence(value) {
        return Ok(Some(items));
    }
    if value.is_instance_of::<PyString>() {
        return Ok(None);
    }
    value.try_iter()?.collect::<PyResult<Vec<_>>>().map(Some)
}

/// The argument of `stringformat` as text, when it is a string.
pub(super) fn format_spec_text<'a>(argument: &'a Content<'_, '_>) -> Option<&'a str> {
    match argument {
        Content::String(
            ContentString::String(text)
            | ContentString::HtmlSafe(text)
            | ContentString::HtmlUnsafe(text),
        ) => Some(text),
        Content::Py(object) if object.is_exact_instance_of::<PyString>() => {
            object.cast::<PyString>().ok()?.to_str().ok()
        }
        _ => None,
    }
}

/// Whitespace as Python's `str.split()` sees it: Unicode `White_Space` plus
/// the information separators U+001C to U+001F.
pub(super) fn is_python_whitespace(character: char) -> bool {
    character.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&character)
}

/// Elements whose content Python's HTML parser reads as raw text.
pub(super) const RAW_TEXT_ELEMENTS: [&str; 10] = [
    "iframe",
    "noembed",
    "noframes",
    "noscript",
    "plaintext",
    "script",
    "style",
    "textarea",
    "title",
    "xmp",
];

/// A value that stands for "nothing", which several filters answer with
/// fixed text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blank {
    /// `None` from the context.
    None,
    /// An empty `str` or `SafeString`, or a missing variable, which a filter
    /// receives as `""`.
    Empty,
}

impl Blank {
    pub fn of(variable: Option<&Content<'_, '_>>) -> Option<Self> {
        match variable {
            None => Some(Self::Empty),
            Some(Content::String(text)) => text.as_raw().is_empty().then_some(Self::Empty),
            Some(Content::Py(object)) if object.is_none() => Some(Self::None),
            Some(Content::Py(object))
                if object.is_exact_instance_of::<PyString>()
                    || is_exact_safe_string(object).unwrap_or(false) =>
            {
                let empty = object.cast::<PyString>().ok()?.len().ok()? == 0;
                empty.then_some(Self::Empty)
            }
            Some(_) => None,
        }
    }
}
