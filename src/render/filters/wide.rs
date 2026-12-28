//! Text that Django's own filters suit better than the native ones: long text
//! outside ASCII, where they can be faster, and lone surrogates.
//!
//! Python stores such text in its own encoding and has fast string methods for
//! it. The native filters first convert it to UTF-8 and their result back,
//! which costs more than the work itself.

use pyo3::exceptions::PyUnicodeEncodeError;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::PyString;

use super::is_exact_safe_string;
use super::python::{call_django_filter, resolve_django_argument};
use crate::error::PyRenderError;
use crate::filters::{FilterType, HumanizeKind};
use crate::render::ResolveResult;
use crate::render::output::{contains, piece, sample};
use crate::render::types::{Content, Context};
use crate::types::Argument;
use dtl_lexer::types::TemplateString;

static SAFE_STRING: PyOnceLock<Py<PyAny>> = PyOnceLock::new();

/// A filter in `django.template.defaultfilters`.
struct Stock {
    name: &'static str,
    function: PyOnceLock<Py<PyAny>>,
}

impl Stock {
    const fn new(name: &'static str) -> Self {
        Self {
            name,
            function: PyOnceLock::new(),
        }
    }
}

static ADD: Stock = Stock::new("add");
static ADDSLASHES: Stock = Stock::new("addslashes");
static CAPFIRST: Stock = Stock::new("capfirst");
static ESCAPE: Stock = Stock::new("escape_filter");
static ESCAPEJS: Stock = Stock::new("escapejs");
static FORCE_ESCAPE: Stock = Stock::new("force_escape");
static LINEBREAKS: Stock = Stock::new("linebreaks_filter");
static SAFE: Stock = Stock::new("safe");
static WORDWRAP: Stock = Stock::new("wordwrap");
static CENTER: Stock = Stock::new("center");
static CUT: Stock = Stock::new("cut");
static LINEBREAKSBR: Stock = Stock::new("linebreaksbr");
static LINENUMBERS: Stock = Stock::new("linenumbers");
static LOWER: Stock = Stock::new("lower");
static SLUGIFY: Stock = Stock::new("slugify");
static TITLE: Stock = Stock::new("title");
static UPPER: Stock = Stock::new("upper");
static WORDCOUNT: Stock = Stock::new("wordcount");

/// When Django's filter is the faster one, by the length and the script of
/// the text. Measured against the native filters on English, French, Greek,
/// Chinese and emoji text, with and without HTML.
#[derive(Clone, Copy)]
enum When {
    /// Any text outside ASCII with this many characters.
    Wide(usize),
    /// Text mostly outside ASCII, such as Greek or Chinese. In French, where
    /// most letters are ASCII, the native filter wins.
    Mostly(usize),
    /// Text like that, or with characters such as emoji, which make Python
    /// store it all at four bytes a character.
    MostlyOrAstral(usize),
    /// Text mostly outside ASCII without spaces between words, as in Chinese.
    Unspaced(usize),
}

impl When {
    fn holds(self, string: &Bound<'_, PyString>) -> PyResult<bool> {
        let (Self::Wide(length)
        | Self::Mostly(length)
        | Self::MostlyOrAstral(length)
        | Self::Unspaced(length)) = self;
        if string.len()? < length {
            return Ok(false);
        }
        let Some(sample) = sample(string)? else {
            return Ok(false);
        };
        Ok(match self {
            Self::Wide(_) => true,
            Self::Mostly(_) => sample.mostly_wide,
            Self::MostlyOrAstral(_) => sample.mostly_wide || sample.astral,
            Self::Unspaced(_) => sample.mostly_wide && !sample.spaced,
        })
    }
}

/// A Django filter to call in place of the native one, with its argument.
type DjangoCall<'a, 'py> = (&'static str, Bound<'py, PyAny>, Option<&'a Argument>);

impl FilterType {
    /// Whether some text is faster in Python's encoding. Checked first, so
    /// other filters pay nothing.
    const fn prefers_python(&self) -> bool {
        matches!(
            self,
            Self::Add(_)
                | Self::AddSlashes(_)
                | Self::Capfirst(_)
                | Self::Center(_)
                | Self::Cut(_)
                | Self::Escape(_)
                | Self::ForceEscape(_)
                | Self::Humanize(_)
                | Self::JsonScript(_)
                | Self::Justify(_)
                | Self::Linebreaksbr(_)
                | Self::Linenumbers(_)
                | Self::Lower(_)
                | Self::MakeList(_)
                | Self::Phone2numeric(_)
                | Self::Safe(_)
                | Self::Slugify(_)
                | Self::Stringformat(_)
                | Self::Striptags(_)
                | Self::Title(_)
                | Self::TruncateChars(_)
                | Self::TruncateCharsHtml(_)
                | Self::TruncateWords(_)
                | Self::Upper(_)
                | Self::Urlize(_)
                | Self::Urlizetrunc(_)
                | Self::Wordcount(_)
        )
    }

    fn faster_in_python<'a, 'py>(
        &'a self,
        string: &Bound<'py, PyString>,
    ) -> PyResult<Option<DjangoCall<'a, 'py>>> {
        let (when, stock, argument) = match self {
            Self::Add(filter) => (When::Wide(128), &ADD, Some(&filter.argument)),
            Self::AddSlashes(_) => (When::Wide(1024), &ADDSLASHES, None),
            Self::Capfirst(_) => (When::Wide(1024), &CAPFIRST, None),
            Self::Center(filter) => (When::Wide(1024), &CENTER, Some(&filter.argument)),
            Self::Cut(filter) => (When::Wide(1024), &CUT, Some(&filter.argument)),
            Self::Linebreaksbr(_) => (When::Mostly(1024), &LINEBREAKSBR, None),
            Self::Linenumbers(_) => (When::Wide(1024), &LINENUMBERS, None),
            Self::Lower(_) => (When::Wide(128), &LOWER, None),
            Self::Slugify(_) => (When::Mostly(1024), &SLUGIFY, None),
            Self::Title(_) => (When::Mostly(128), &TITLE, None),
            Self::Upper(_) => (When::Wide(128), &UPPER, None),
            Self::Wordcount(_) => (When::Unspaced(1024), &WORDCOUNT, None),
            _ => {
                let (when, django) = match self {
                    Self::Humanize(filter) if filter.kind == HumanizeKind::Intcomma => {
                        (When::Wide(128), &filter.django)
                    }
                    Self::JsonScript(filter) => (When::Mostly(1024), &filter.django),
                    Self::Justify(filter) => (When::Wide(1024), &filter.django),
                    Self::MakeList(filter) => (When::Wide(1024), &filter.django),
                    Self::Phone2numeric(filter) => (When::Unspaced(1024), &filter.django),
                    Self::Stringformat(filter) => (When::Wide(1024), &filter.django),
                    Self::Striptags(filter) => (When::Mostly(1024), &filter.django),
                    Self::TruncateChars(filter) => (When::MostlyOrAstral(1024), &filter.django),
                    Self::TruncateCharsHtml(filter) => (When::Mostly(1024), &filter.django),
                    Self::TruncateWords(filter) => (When::Unspaced(1024), &filter.django),
                    Self::Urlize(filter) => (When::Unspaced(1024), &filter.django),
                    Self::Urlizetrunc(filter) => (When::Unspaced(1024), &filter.django),
                    _ => return Ok(None),
                };
                return Ok(when.holds(string)?.then(|| {
                    (
                        django.name,
                        django.filter.bind(string.py()).clone(),
                        django.argument.as_ref(),
                    )
                }));
            }
        };
        if !when.holds(string)? {
            return Ok(None);
        }
        let function =
            stock
                .function
                .import(string.py(), "django.template.defaultfilters", stock.name)?;
        Ok(Some((stock.name, function.clone(), argument)))
    }

    /// `safe`, `escape`, `force_escape`, and `striptags` without a tag to strip,
    /// without leaving Python's encoding.
    fn in_place<'py>(
        &self,
        string: &Bound<'py, PyString>,
        safe: bool,
    ) -> PyResult<Option<Bound<'py, PyAny>>> {
        const MIN_LENGTH: usize = 128;
        if matches!(self, Self::Striptags(_)) {
            // An `is_safe` filter that changes nothing.
            return Ok((string.len()? >= MIN_LENGTH && !contains(string, b'<')?)
                .then(|| string.clone().into_any()));
        }
        let escape = match self {
            Self::Safe(_) => false,
            // `conditional_escape` leaves a `SafeString` alone.
            Self::Escape(_) => !safe,
            Self::ForceEscape(_) => true,
            _ => return Ok(None),
        };
        if string.len()? < MIN_LENGTH {
            return Ok(None);
        }
        let Some(text) = piece(string, escape)? else {
            return Ok(None);
        };
        SAFE_STRING
            .import(string.py(), "django.utils.safestring", "SafeString")?
            .call1((text,))
            .map(Some)
    }
}

/// The result for long text outside ASCII, when working in Python's encoding
/// is faster than the native filter.
pub(super) fn resolve<'t, 'py>(
    filter: &FilterType,
    value: &Content<'t, 'py>,
    py: Python<'py>,
    template: TemplateString<'t>,
    context: &mut Context,
) -> ResolveResult<'t, 'py> {
    if !filter.prefers_python() {
        return Ok(None);
    }
    let Content::Py(object) = value else {
        return Ok(None);
    };
    let Ok(string) = object.cast::<PyString>() else {
        return Ok(None);
    };
    if string.len()? < 128 {
        return Ok(None);
    }
    let safe = !string.is_exact_instance_of::<PyString>();
    if safe && !is_exact_safe_string(object)? {
        return Ok(None);
    }
    if let Some(result) = filter.in_place(string, safe)? {
        return Ok(Some(Content::Py(result)));
    }
    let Some((name, function, argument)) = filter.faster_in_python(string)? else {
        return Ok(None);
    };
    let argument = resolve_django_argument(argument, py, template, context)?;
    call_django_filter(
        &function,
        Some(Content::Py(object.clone())),
        argument,
        py,
        context,
        Some(name),
    )
}

impl FilterType {
    /// Django's function for a native filter that reads its value as text.
    fn stock<'a, 'py>(&'a self, py: Python<'py>) -> PyResult<Option<DjangoCall<'a, 'py>>> {
        let (stock, argument) = match self {
            Self::Add(filter) => (&ADD, Some(&filter.argument)),
            Self::AddSlashes(_) => (&ADDSLASHES, None),
            Self::Capfirst(_) => (&CAPFIRST, None),
            Self::Center(filter) => (&CENTER, Some(&filter.argument)),
            Self::Cut(filter) => (&CUT, Some(&filter.argument)),
            Self::Escape(_) => (&ESCAPE, None),
            Self::Escapejs(_) => (&ESCAPEJS, None),
            Self::ForceEscape(_) => (&FORCE_ESCAPE, None),
            Self::Linebreaks(_) => (&LINEBREAKS, None),
            Self::Linebreaksbr(_) => (&LINEBREAKSBR, None),
            Self::Linenumbers(_) => (&LINENUMBERS, None),
            Self::Lower(_) => (&LOWER, None),
            Self::Safe(_) => (&SAFE, None),
            Self::Slugify(_) => (&SLUGIFY, None),
            Self::Title(_) => (&TITLE, None),
            Self::Upper(_) => (&UPPER, None),
            Self::Wordcount(_) => (&WORDCOUNT, None),
            Self::Wordwrap(filter) => (&WORDWRAP, Some(&filter.argument)),
            _ => {
                let django = match self {
                    Self::Escapeseq(filter) => &filter.django,
                    Self::Humanize(filter) => &filter.django,
                    Self::Iriencode(filter) => &filter.django,
                    Self::Join(filter) => &filter.django,
                    Self::JsonScript(filter) => &filter.django,
                    Self::Justify(filter) => &filter.django,
                    Self::MakeList(filter) => &filter.django,
                    Self::Phone2numeric(filter) => &filter.django,
                    Self::Pprint(filter) => &filter.django,
                    Self::Safeseq(filter) => &filter.django,
                    Self::Slice(filter) => &filter.django,
                    Self::Stringformat(filter) => &filter.django,
                    Self::Striptags(filter) => &filter.django,
                    Self::TruncateChars(filter) => &filter.django,
                    Self::TruncateCharsHtml(filter) => &filter.django,
                    Self::TruncateWords(filter) => &filter.django,
                    Self::TruncateWordsHtml(filter) => &filter.django,
                    Self::UnorderedList(filter) => &filter.django,
                    Self::Urlencode(filter) => &filter.django,
                    Self::Urlize(filter) => &filter.django,
                    Self::Urlizetrunc(filter) => &filter.django,
                    _ => return Ok(None),
                };
                return Ok(Some((
                    django.name,
                    django.filter.bind(py).clone(),
                    django.argument.as_ref(),
                )));
            }
        };
        let function = stock
            .function
            .import(py, "django.template.defaultfilters", stock.name)?;
        Ok(Some((stock.name, function.clone(), argument)))
    }
}

/// Django's result after a native filter failed on a lone surrogate, which
/// Rust text can't hold. `None` when `error` is something else.
pub(super) fn after_surrogate<'t, 'py>(
    filter: &FilterType,
    value: Option<Bound<'py, PyAny>>,
    error: &PyRenderError,
    py: Python<'py>,
    template: TemplateString<'t>,
    context: &mut Context,
) -> ResolveResult<'t, 'py> {
    let PyRenderError::PyErr(error) = error else {
        return Ok(None);
    };
    if !error.is_instance_of::<PyUnicodeEncodeError>(py) {
        return Ok(None);
    }
    let (Some(value), Some((name, function, argument))) = (value, filter.stock(py)?) else {
        return Ok(None);
    };
    let argument = resolve_django_argument(argument, py, template, context)?;
    call_django_filter(
        &function,
        Some(Content::Py(value)),
        argument,
        py,
        context,
        Some(name),
    )
}
