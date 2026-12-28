use std::borrow::Cow;

use num_traits::ToPrimitive;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyBool, PyFloat, PyInt, PyString, PyType};

use crate::error::{AnnotatePyErr, PyRenderError, RenderError};
use crate::filters::{DefaultFilter, DefaultIfNoneFilter, FilterType, python_int};
use crate::parse::Filter;
use crate::render::types::{AsBorrowedContent, Content, ContentString, Context, FilterChain};
use crate::render::{Resolve, ResolveFailures, ResolveResult};
use dtl_lexer::types::TemplateString;

mod date;
mod escape;
mod html5_entities;
mod number;
mod python;
mod sequence;
mod shared;
mod text;
mod truncate;
mod wide;

pub use date::DATE_FILTER;
pub(crate) use number::{
    DecimalNumber, MAX_DECIMAL_SIZE, Rounded, Sign, decimal_text, fixed_point, floatformat,
    number_format, python_float_repr, python_float_str,
};
pub use number::{FileSizeStrings, FloatNumberFormats, NumberOptions};
pub(crate) use shared::{Blank, is_exact_safe_string};
pub use text::slugify;
pub use truncate::TruncationText;

static MARK_FILTER_SAFE: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static PROMISE: PyOnceLock<Py<PyAny>> = PyOnceLock::new();

/// A lazy string from the context, such as `gettext_lazy("yes,no")`.
fn is_lazy_string(value: &Bound<'_, PyAny>) -> PyResult<bool> {
    let py = value.py();
    value.is_instance(
        PROMISE
            .import(py, "django.utils.functional", "Promise")?
            .as_any(),
    )
}
pub(crate) static SAFEDATA: PyOnceLock<Py<PyType>> = PyOnceLock::new();
static CONDITIONAL_ESCAPE: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static SAFESTRING: PyOnceLock<Py<PyType>> = PyOnceLock::new();

impl Resolve for Filter {
    fn resolve<'t, 'py>(
        &self,
        py: Python<'py>,
        template: TemplateString<'t>,
        context: &mut Context,
        failures: ResolveFailures,
    ) -> ResolveResult<'t, 'py> {
        context.filter_chain = FilterChain::Run;
        let resolved = match &self.left {
            crate::parse::TagElement::Variable(variable) => {
                variable.resolve(py, template, context, failures)
            }
            left => left.resolve(py, template, context, failures),
        };
        // The chain's variable was missing and `string_if_invalid` is set:
        // Django returns that text without running any filter.
        if context.filter_chain == FilterChain::Skip {
            return resolved;
        }
        let mut left = match resolved {
            Err(PyRenderError::RenderError(RenderError::VariableDoesNotExist { .. }))
                if matches!(self.left, crate::parse::TagElement::Variable(_)) =>
            {
                None
            }
            result => result?,
        };
        if left.is_none()
            && failures == ResolveFailures::Raise
            && !context.string_if_invalid.is_empty()
            && let crate::parse::TagElement::Variable(variable) = &self.left
        {
            // Django returns `string_if_invalid` at once, so no filter in
            // the chain runs.
            context.filter_chain = FilterChain::Skip;
            return Ok(Some(Content::Py(
                context.invalid_value(py, Some(template.content(variable.at)))?,
            )));
        }
        if left.is_none() && matches!(self.left, crate::parse::TagElement::Variable(_)) {
            // Django gives filters `None` for a missing variable when failures
            // are ignored, as in `{% if %}` and `{% for %}`; otherwise the
            // empty `string_if_invalid`.
            left = Some(match failures {
                ResolveFailures::IgnoreVariableDoesNotExist => {
                    Content::Py(py.None().into_bound(py))
                }
                ResolveFailures::Raise => "".as_content(),
            });
        }
        self.filter.resolve(left, py, template, context)
    }
}

impl ResolveFilter for FilterType {
    fn resolve<'t, 'py>(
        &self,
        variable: Option<Content<'t, 'py>>,
        py: Python<'py>,
        template: TemplateString<'t>,
        context: &mut Context,
    ) -> ResolveResult<'t, 'py> {
        crate::fallbacks::record("dispatch", "filter");
        if let Some(value) = &variable
            && let Some(result) = wide::resolve(self, value, py, template, context)?
        {
            return Ok(Some(result));
        }
        let object = match &variable {
            Some(Content::Py(object)) => Some(object.clone()),
            _ => None,
        };
        let result = self.resolve_native(variable, py, template, context);
        if let Err(error) = &result
            && let Some(result) = wide::after_surrogate(self, object, error, py, template, context)?
        {
            return Ok(Some(result));
        }
        result
    }
}

impl FilterType {
    fn resolve_native<'t, 'py>(
        &self,
        variable: Option<Content<'t, 'py>>,
        py: Python<'py>,
        template: TemplateString<'t>,
        context: &mut Context,
    ) -> ResolveResult<'t, 'py> {
        match self {
            Self::AdminUrl(filter) => python::admin_url(filter, variable, py, template, context),
            Self::Add(filter) => filter.resolve(variable, py, template, context),
            Self::AddSlashes(filter) => filter.resolve(variable, py, template, context),
            Self::Capfirst(filter) => filter.resolve(variable, py, template, context),
            Self::Center(filter) => filter.resolve(variable, py, template, context),
            Self::Cut(filter) => filter.resolve(variable, py, template, context),
            Self::Default(filter) => filter.resolve(variable, py, template, context),
            Self::DefaultIfNone(filter) => filter.resolve(variable, py, template, context),
            Self::DivisibleBy(filter) => filter.resolve(variable, py, template, context),
            Self::Date(filter) => filter.resolve(variable, py, template, context),
            Self::Django(filter) => filter.resolve(variable, py, template, context),
            Self::Escape(filter) => filter.resolve(variable, py, template, context),
            Self::Escapejs(filter) => filter.resolve(variable, py, template, context),
            Self::External(filter) => filter.resolve(variable, py, template, context),
            Self::FloatFormat(filter) => filter.resolve(variable, py, template, context),
            Self::Tz(filter) => filter.resolve(variable, py, template, context),
            Self::L10n(filter) => filter.resolve(variable, py, template, context),
            Self::LanguageInfo(filter) => filter.resolve(variable, py, template, context),
            Self::Humanize(filter) => filter.resolve(variable, py, template, context),
            Self::First(filter) => filter.resolve(variable, py, template, context),
            Self::ForceEscape(filter) => filter.resolve(variable, py, template, context),
            Self::Join(filter) => filter.resolve(variable, py, template, context),
            Self::Justify(filter) => filter.resolve(variable, py, template, context),
            Self::Last(filter) => filter.resolve(variable, py, template, context),
            Self::Linebreaks(filter) => filter.resolve(variable, py, template, context),
            Self::Linebreaksbr(filter) => filter.resolve(variable, py, template, context),
            Self::Linenumbers(filter) => filter.resolve(variable, py, template, context),
            Self::Lower(filter) => filter.resolve(variable, py, template, context),
            Self::Length(filter) => filter.resolve(variable, py, template, context),
            Self::Safe(filter) => filter.resolve(variable, py, template, context),
            Self::Slugify(filter) => filter.resolve(variable, py, template, context),
            Self::Timesince(filter) => filter.resolve(variable, py, template, context),
            Self::Title(filter) => filter.resolve(variable, py, template, context),
            Self::TruncateChars(filter) => filter.resolve(variable, py, template, context),
            Self::TruncateCharsHtml(filter) => filter.resolve(variable, py, template, context),
            Self::Slice(filter) => filter.resolve(variable, py, template, context),
            Self::TruncateWords(filter) => filter.resolve(variable, py, template, context),
            Self::Pluralize(filter) => filter.resolve(variable, py, template, context),
            Self::GetDigit(filter) => filter.resolve(variable, py, template, context),
            Self::Phone2numeric(filter) => filter.resolve(variable, py, template, context),
            Self::Urlencode(filter) => filter.resolve(variable, py, template, context),
            Self::Iriencode(filter) => filter.resolve(variable, py, template, context),
            Self::MakeList(filter) => filter.resolve(variable, py, template, context),
            Self::Escapeseq(filter) => filter.resolve(variable, py, template, context),
            Self::Safeseq(filter) => filter.resolve(variable, py, template, context),
            Self::Random(filter) => filter.resolve(variable, py, template, context),
            Self::Pprint(filter) => filter.resolve(variable, py, template, context),
            Self::Filesizeformat(filter) => filter.resolve(variable, py, template, context),
            Self::UnorderedList(filter) => filter.resolve(variable, py, template, context),
            Self::Striptags(filter) => filter.resolve(variable, py, template, context),
            Self::Stringformat(filter) => filter.resolve(variable, py, template, context),
            Self::Dictsort(filter) => filter.resolve(variable, py, template, context),
            Self::Dictsortreversed(filter) => filter.resolve(variable, py, template, context),
            Self::JsonScript(filter) => filter.resolve(variable, py, template, context),
            Self::TruncateWordsHtml(filter) => filter.resolve(variable, py, template, context),
            Self::Urlize(filter) => filter.resolve(variable, py, template, context),
            Self::Urlizetrunc(filter) => filter.resolve(variable, py, template, context),
            Self::Upper(filter) => filter.resolve(variable, py, template, context),
            Self::Wordcount(filter) => filter.resolve(variable, py, template, context),
            Self::Wordwrap(filter) => filter.resolve(variable, py, template, context),
            Self::Yesno(filter) => filter.resolve(variable, py, template, context),
        }
    }
}

/// A filter argument Django uses as a `str`. Other values raise the error
/// Django's string method raises, built from the value's type name.
fn string_argument<'t>(
    argument: Content<'t, '_>,
    context: &Context,
    (py, at, template): (Python<'_>, dtl_lexer::types::At, TemplateString<'_>),
    error: impl FnOnce(&str) -> PyErr,
) -> Result<Cow<'t, str>, PyRenderError> {
    let name = match &argument {
        Content::String(_) => return Ok(argument.resolve_string(context)?.into_raw()),
        Content::Py(value) if value.is_instance_of::<PyString>() => {
            return Ok(argument.resolve_string(context)?.into_raw());
        }
        Content::Py(value) => value.get_type().name()?.to_string(),
        Content::Int(_) => "int".to_string(),
        Content::Float(_) => "float".to_string(),
        Content::Bool(_) => "bool".to_string(),
    };
    Err(error(&name).annotate(py, at, "here", template).into())
}

pub trait ResolveFilter {
    fn resolve<'t, 'py>(
        &self,
        variable: Option<Content<'t, 'py>>,
        py: Python<'py>,
        template: TemplateString<'t>,
        context: &mut Context,
    ) -> ResolveResult<'t, 'py>;
}

impl ResolveFilter for DefaultFilter {
    fn resolve<'t, 'py>(
        &self,
        variable: Option<Content<'t, 'py>>,
        py: Python<'py>,
        template: TemplateString<'t>,
        context: &mut Context,
    ) -> ResolveResult<'t, 'py> {
        // Django resolves a filter's arguments before calling it, so a
        // missing argument raises even when the value isn't replaced.
        let argument = self
            .argument
            .resolve(py, template, context, ResolveFailures::Raise)?;
        match variable {
            Some(left)
                if left
                    .to_bool()
                    .map_err(|err| err.annotate(py, self.at, "here", template))? =>
            {
                Ok(Some(left))
            }
            None | Some(_) => Ok(argument),
        }
    }
}

impl ResolveFilter for DefaultIfNoneFilter {
    fn resolve<'t, 'py>(
        &self,
        variable: Option<Content<'t, 'py>>,
        py: Python<'py>,
        template: TemplateString<'t>,
        context: &mut Context,
    ) -> ResolveResult<'t, 'py> {
        // As for `default`, a missing argument always raises.
        let argument = self
            .argument
            .resolve(py, template, context, ResolveFailures::Raise)?;
        match variable {
            Some(Content::Py(ref value)) if value.is_none() => Ok(argument),
            Some(left) => Ok(Some(left)),
            None => Ok(Some("".as_content())),
        }
    }
}

/// The integer Django's `int(arg)` produces, for arguments that convert
/// unambiguously. Anything else returns `None` and is left to Django.
pub(crate) fn integer_argument(argument: &Content<'_, '_>) -> Option<i64> {
    match argument {
        Content::Int(n) => n.to_i64(),
        // `int()` truncates floats; infinities and NaN raise.
        Content::Float(n) => n.to_i64(),
        Content::Bool(b) => Some(i64::from(*b)),
        Content::String(text) => python_int(text.as_raw()),
        Content::Py(object) if object.is_exact_instance_of::<PyInt>() => object.extract().ok(),
        Content::Py(object) if object.is_exact_instance_of::<PyBool>() => {
            object.extract::<bool>().ok().map(i64::from)
        }
        Content::Py(object) if object.is_exact_instance_of::<PyFloat>() => {
            object.extract::<f64>().ok()?.to_i64()
        }
        Content::Py(object)
            if object.is_exact_instance_of::<PyString>()
                || is_exact_safe_string(object).unwrap_or(false) =>
        {
            python_int(object.cast::<PyString>().ok()?.to_str().ok()?)
        }
        Content::Py(_) => None,
    }
}

/// A string the truncation filters can shorten natively.
#[derive(Clone, Copy)]
enum Text<'a> {
    Plain(&'a str),
    /// Marked safe, so the result stays safe.
    Safe(&'a str),
}

impl<'a> Text<'a> {
    /// Plain and safe strings, which `str()` in Django's filters leaves as
    /// they are. Other values return `None` and are left to Django.
    fn from_variable(
        variable: Option<&'a Content<'_, '_>>,
        py: Python<'_>,
    ) -> PyResult<Option<Self>> {
        Ok(match variable {
            None => Some(Self::Plain("")),
            Some(Content::String(ContentString::HtmlSafe(content))) => Some(Self::Safe(content)),
            Some(Content::String(
                ContentString::String(content) | ContentString::HtmlUnsafe(content),
            )) => Some(Self::Plain(content)),
            Some(Content::Py(object)) => match object.cast::<PyString>() {
                Ok(string) if string.is_exact_instance_of::<PyString>() => {
                    string.to_str().ok().map(Self::Plain)
                }
                Ok(string)
                    if string.get_type().is(SAFESTRING.import(
                        py,
                        "django.utils.safestring",
                        "SafeString",
                    )?) =>
                {
                    string.to_str().ok().map(Self::Safe)
                }
                _ => None,
            },
            Some(Content::Float(_) | Content::Int(_) | Content::Bool(_)) => None,
        })
    }

    const fn as_str(self) -> &'a str {
        match self {
            Self::Plain(text) | Self::Safe(text) => text,
        }
    }

    /// The filter result for this text, safe only when the input was:
    /// Django's truncation filters are `is_safe`.
    fn into_content<'t, 'py>(self, result: String, context: &Context) -> Content<'t, 'py> {
        let result = Cow::Owned(result);
        Content::String(match self {
            Self::Safe(_) => ContentString::HtmlSafe(result),
            Self::Plain(_) if context.autoescape => ContentString::HtmlUnsafe(result),
            Self::Plain(_) => ContentString::String(result),
        })
    }
}

/// An `is_safe` `@stringfilter` result: safe only when the input was.
fn string_filter_result<'t, 'py>(
    result: String,
    safe: bool,
    context: &Context,
) -> Content<'t, 'py> {
    let result = Cow::Owned(result);
    Content::String(if safe {
        ContentString::HtmlSafe(result)
    } else if context.autoescape {
        ContentString::HtmlUnsafe(result)
    } else {
        ContentString::String(result)
    })
}

/// The `str(value)` that `@stringfilter` applies before a filter sees its
/// value, for a value that isn't a string already: a model instance, a lazy
/// translation, a number or `None`. Whatever `__str__` raises is returned, as
/// Django's filter would raise it.
///
/// `SafeData` that isn't a string is left as it is: Django marks that
/// filter's result safe, which only the value itself can tell it.
fn stringified<'t, 'py>(
    variable: Option<Content<'t, 'py>>,
    py: Python<'py>,
) -> PyResult<Option<Content<'t, 'py>>> {
    Ok(match variable {
        None | Some(Content::String(_)) => variable,
        Some(Content::Py(object))
            if object.is_instance_of::<PyString>()
                || object.is_instance(SAFEDATA.import(
                    py,
                    "django.utils.safestring",
                    "SafeData",
                )?)? =>
        {
            Some(Content::Py(object))
        }
        Some(other) => Some(Content::Py(other.to_py(py).str()?.into_any())),
    })
}

/// The text a `@stringfilter` sees and whether it is safe: `str()` keeps a
/// result safe only when it is `SafeData`. Digits, `True` and `False` need no
/// escaping, so they count as safe.
fn string_filter_text<'t>(
    variable: Option<Content<'t, '_>>,
    py: Python<'_>,
) -> PyResult<(Cow<'t, str>, bool)> {
    fn python_text<'t>(object: &Bound<'_, PyAny>) -> PyResult<(Cow<'t, str>, bool)> {
        let string = object.str()?;
        let safe_data = SAFEDATA.import(object.py(), "django.utils.safestring", "SafeData")?;
        // Safe text from `__str__`, or a safe value that isn't a string:
        // Django marks an `is_safe` filter's result safe for either.
        let safe = (!string.is_exact_instance_of::<PyString>() && string.is_instance(safe_data)?)
            || (!object.is_instance_of::<PyString>() && object.is_instance(safe_data)?);
        Ok((Cow::Owned(string.to_str()?.to_string()), safe))
    }

    Ok(match variable {
        None => (Cow::Borrowed(""), true),
        Some(Content::String(ContentString::HtmlSafe(text))) => (text, true),
        Some(Content::String(ContentString::String(text) | ContentString::HtmlUnsafe(text))) => {
            (text, false)
        }
        Some(Content::Int(number)) => (Cow::Owned(number.to_string()), true),
        Some(Content::Bool(true)) => (Cow::Borrowed("True"), true),
        Some(Content::Bool(false)) => (Cow::Borrowed("False"), true),
        // Python's `str()` spelling, such as `1.0` and `1e+16`.
        Some(Content::Float(number)) => python_text(&PyFloat::new(py, number))?,
        Some(Content::Py(object)) => python_text(&object)?,
    })
}
