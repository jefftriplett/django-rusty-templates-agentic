//! Escaping filters: `escape`, `force_escape`, `escapejs`, `safe` and `json_script`.

use std::borrow::Cow;

use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{
    PyBool, PyDate, PyDateTime, PyDict, PyFloat, PyInt, PyList, PyString, PyTime, PyTuple,
};

use super::number::{python_float_repr, python_float_str};
use super::python::ResolvedArgument;
use super::shared::{exact_sequence, is_exact_safe_string};
use super::{CONDITIONAL_ESCAPE, ResolveFilter, SAFESTRING, is_lazy_string};
use crate::filters::{
    EscapeFilter, EscapejsFilter, ForceEscapeFilter, JsonScriptFilter, SafeFilter,
};
use crate::render::ResolveResult;
use crate::render::types::{
    AsBorrowedContent, Content, ContentString, Context, append_escaped, escape_cow,
};
use dtl_lexer::types::TemplateString;

impl ResolveFilter for EscapeFilter {
    fn resolve<'t, 'py>(
        &self,
        variable: Option<Content<'t, 'py>>,
        py: Python<'py>,
        _template: TemplateString<'t>,
        _context: &mut Context,
    ) -> ResolveResult<'t, 'py> {
        Ok(Some(Content::String(ContentString::HtmlSafe(
            match variable {
                Some(content) => match content {
                    Content::String(ContentString::HtmlSafe(content)) => content,
                    Content::String(content) => escape_cow(content.into_raw()),
                    Content::Int(n) => Cow::Owned(n.to_string()),
                    Content::Float(n) => Cow::Owned(python_float_str(n)),
                    // `escape` is a `stringfilter`: `conditional_escape` sees
                    // `str(value)`, which keeps a `SafeString` from `__str__`.
                    Content::Py(object) => {
                        let text = object.str()?;
                        if text.is_exact_instance_of::<PyString>() {
                            let mut encoded = String::new();
                            append_escaped(&text.to_cow()?, &mut encoded);
                            Cow::Owned(encoded)
                        } else {
                            let escaped = CONDITIONAL_ESCAPE
                                .import(py, "django.utils.html", "conditional_escape")?
                                .call1((text,))?;
                            Cow::Owned(escaped.extract::<String>()?)
                        }
                    }
                    Content::Bool(true) => Cow::Borrowed("True"),
                    Content::Bool(false) => Cow::Borrowed("False"),
                },
                None => Cow::Borrowed(""),
            },
        ))))
    }
}

/// Hex encode characters for use in JavaScript strings.
fn escapejs(value: &str, escape_c1: bool) -> String {
    let mut result = String::with_capacity(value.len() + value.len() / 8);
    let mut copied = 0;
    // Every escaped character is ASCII or starts with one of two bytes:
    // U+0080 to U+009F with 0xC2, U+2028 and U+2029 with 0xE2.
    for (index, &byte) in value.as_bytes().iter().enumerate() {
        let candidate = matches!(
            byte,
            0..=0x1f
                | b'\\'
                | b'\''
                | b'"'
                | b'>'
                | b'<'
                | b'&'
                | b'='
                | b'-'
                | b';'
                | b'`'
                | 0x7f
                | 0xc2
                | 0xe2
        );
        if !candidate {
            continue;
        }
        let Some(ch) = value[index..].chars().next() else {
            break;
        };
        let escaped = match ch {
            '\u{7f}'..='\u{9f}' => escape_c1,
            ch => ch.is_ascii() || matches!(ch, '\u{2028}' | '\u{2029}'),
        };
        if !escaped {
            continue;
        }
        result.push_str(&value[copied..index]);
        result.push_str(r"\u");
        for shift in [12, 8, 4, 0] {
            let digit = (ch as u32 >> shift) & 0xf;
            result
                .push(char::from_digit(digit, 16).map_or('0', |digit| digit.to_ascii_uppercase()));
        }
        copied = index + ch.len_utf8();
    }
    result.push_str(&value[copied..]);
    result
}

impl ResolveFilter for EscapejsFilter {
    fn resolve<'t, 'py>(
        &self,
        variable: Option<Content<'t, 'py>>,
        py: Python<'py>,
        _template: TemplateString<'t>,
        context: &mut Context,
    ) -> ResolveResult<'t, 'py> {
        let series = context.django_series(py)?;
        let content = match variable {
            Some(content) => content
                .resolve_string(context)?
                .map_content(|content| Cow::Owned(escapejs(&content, series >= (6, 1)))),
            None => "".as_content(),
        };
        Ok(Some(content))
    }
}

impl ResolveFilter for ForceEscapeFilter {
    fn resolve<'t, 'py>(
        &self,
        variable: Option<Content<'t, 'py>>,
        py: Python<'py>,
        template: TemplateString<'t>,
        context: &mut Context,
    ) -> ResolveResult<'t, 'py> {
        let variable = match variable {
            // We want to re-run the escape filter even if the content has already been resolved to safe HTML
            Some(Content::String(ContentString::HtmlSafe(c))) => {
                Some(Content::String(ContentString::String(c)))
            }
            Some(Content::Py(value)) => Some(Content::String(ContentString::String(Cow::Owned(
                value.str()?.extract::<String>()?,
            )))),
            other => other,
        };
        EscapeFilter.resolve(variable, py, template, context)
    }
}

impl ResolveFilter for SafeFilter {
    fn resolve<'t, 'py>(
        &self,
        variable: Option<Content<'t, 'py>>,
        _py: Python<'py>,
        _template: TemplateString<'t>,
        _context: &mut Context,
    ) -> ResolveResult<'t, 'py> {
        Ok(Some(Content::String(ContentString::HtmlSafe(
            match variable {
                Some(content) => match content {
                    Content::String(content) => content.into_raw(),
                    Content::Int(n) => Cow::Owned(n.to_string()),
                    Content::Float(n) => Cow::Owned(python_float_str(n)),
                    Content::Py(object) => {
                        let content = object.str()?.extract::<String>()?;
                        Cow::Owned(content)
                    }
                    Content::Bool(true) => Cow::Borrowed("True"),
                    Content::Bool(false) => Cow::Borrowed("False"),
                },
                None => Cow::Borrowed(""),
            },
        ))))
    }
}

/// JSON nesting beyond this goes to Django, which detects circular
/// references.
const MAX_JSON_DEPTH: usize = 100;

/// A JSON string as `json.dumps` writes it with `ensure_ascii`, followed by
/// `json_script`'s escapes for `<`, `>` and `&`.
fn push_json_string(text: &str, output: &mut String) {
    use std::fmt::Write;
    output.push('"');
    for character in text.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            '\u{8}' => output.push_str("\\b"),
            '\u{c}' => output.push_str("\\f"),
            '<' => output.push_str("\\u003C"),
            '>' => output.push_str("\\u003E"),
            '&' => output.push_str("\\u0026"),
            ' '..='~' => output.push(character),
            _ => {
                let mut units = [0; 2];
                for unit in character.encode_utf16(&mut units) {
                    let _ = write!(output, "\\u{unit:04x}");
                }
            }
        }
    }
    output.push('"');
}

/// Writes `value` as `json.dumps` would with Django's encoder. Returns
/// `false` for values left to Django: subclasses, other keys, deep nesting
/// and what [`encoder_default`] leaves.
fn push_json(value: &Bound<'_, PyAny>, depth: usize, output: &mut String) -> PyResult<bool> {
    if depth > MAX_JSON_DEPTH {
        return Ok(false);
    }
    if value.is_none() {
        output.push_str("null");
    } else if value.is_exact_instance_of::<PyBool>() {
        output.push_str(if value.is_truthy()? { "true" } else { "false" });
    } else if value.is_exact_instance_of::<PyInt>() {
        output.push_str(&value.str()?.to_cow()?);
    } else if value.is_exact_instance_of::<PyFloat>() {
        let number = value.extract::<f64>()?;
        output.push_str(&if number.is_nan() {
            "NaN".to_owned()
        } else if number.is_infinite() {
            if number > 0.0 {
                "Infinity"
            } else {
                "-Infinity"
            }
            .to_owned()
        } else {
            python_float_repr(number)
        });
    } else if value.is_exact_instance_of::<PyString>() || is_exact_safe_string(value)? {
        let Ok(text) = value.cast::<PyString>()?.to_str() else {
            return Ok(false);
        };
        push_json_string(text, output);
    } else if let Some(items) = exact_sequence(value) {
        output.push('[');
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                output.push_str(", ");
            }
            if !push_json(item, depth + 1, output)? {
                return Ok(false);
            }
        }
        output.push(']');
    } else if value.is_exact_instance_of::<PyDict>() {
        output.push('{');
        for (index, (key, item)) in value.cast::<PyDict>()?.iter().enumerate() {
            if index > 0 {
                output.push_str(", ");
            }
            if key.is_exact_instance_of::<PyString>() {
                let Ok(text) = key.cast::<PyString>()?.to_str() else {
                    return Ok(false);
                };
                push_json_string(text, output);
            } else if key.is_exact_instance_of::<PyInt>() {
                output.push('"');
                output.push_str(&key.str()?.to_cow()?);
                output.push('"');
            } else {
                return Ok(false);
            }
            output.push_str(": ");
            if !push_json(&item, depth + 1, output)? {
                return Ok(false);
            }
        }
        output.push('}');
    } else {
        return match encoder_default(value)? {
            Some(text) => {
                push_json_string(&text, output);
                Ok(true)
            }
            None => Ok(false),
        };
    }
    Ok(true)
}

static DECIMAL: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static UUID: PyOnceLock<Py<PyAny>> = PyOnceLock::new();

/// The string `DjangoJSONEncoder.default` gives for a value `json` can't
/// write itself: a `datetime`, `date`, naive `time`, `Decimal`, `UUID` or
/// lazy string. `None` leaves the value to Django: subclasses of the types
/// `json` writes, aware times (an error), `timedelta`s and anything else.
fn encoder_default(value: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    let py = value.py();
    // `json` writes these and their subclasses without asking `default`.
    if value.is_instance_of::<PyString>()
        || value.is_instance_of::<PyInt>()
        || value.is_instance_of::<PyFloat>()
        || value.is_instance_of::<PyList>()
        || value.is_instance_of::<PyTuple>()
        || value.is_instance_of::<PyDict>()
    {
        return Ok(None);
    }
    let isoformat = || -> PyResult<Option<String>> {
        let text: String = value.call_method0("isoformat")?.extract()?;
        Ok(text.is_ascii().then_some(text))
    };
    let microsecond = || value.getattr("microsecond")?.is_truthy();
    if value.is_instance_of::<PyDateTime>() {
        let Some(mut text) = isoformat()? else {
            return Ok(None);
        };
        // ECMA-262 has milliseconds, and writes UTC as "Z".
        if microsecond()? && text.len() >= 26 {
            text.replace_range(23..26, "");
        }
        if let Some(utc) = text.strip_suffix("+00:00") {
            text = format!("{utc}Z");
        }
        Ok(Some(text))
    } else if value.is_instance_of::<PyDate>() {
        isoformat()
    } else if value.is_instance_of::<PyTime>() {
        if !value.call_method0("utcoffset")?.is_none() {
            return Ok(None);
        }
        let Some(mut text) = isoformat()? else {
            return Ok(None);
        };
        if microsecond()? {
            text.truncate(12);
        }
        Ok(Some(text))
    } else if value.is_instance(DECIMAL.import(py, "decimal", "Decimal")?)?
        || value.is_instance(UUID.import(py, "uuid", "UUID")?)?
        || is_lazy_string(value)?
    {
        Ok(Some(value.str()?.to_str()?.to_string()))
    } else {
        Ok(None)
    }
}

impl ResolveFilter for JsonScriptFilter {
    fn resolve<'t, 'py>(
        &self,
        variable: Option<Content<'t, 'py>>,
        py: Python<'py>,
        template: TemplateString<'t>,
        context: &mut Context,
    ) -> ResolveResult<'t, 'py> {
        let argument = self.django.resolve_argument(py, template, context)?;
        // `format_html` escapes the id unless it is safe, as literals are;
        // a falsy id is left out.
        let element_id = match argument.value() {
            None => Some(None),
            Some(Content::String(ContentString::HtmlSafe(text) | ContentString::String(text))) => {
                Some(Some((text.as_ref(), false)))
            }
            Some(Content::String(ContentString::HtmlUnsafe(text))) => {
                Some(Some((text.as_ref(), true)))
            }
            Some(Content::Py(object)) if object.is_exact_instance_of::<PyString>() => {
                object.extract::<&str>().ok().map(|text| Some((text, true)))
            }
            Some(Content::Py(object)) if is_exact_safe_string(object)? => object
                .extract::<&str>()
                .ok()
                .map(|text| Some((text, false))),
            Some(_) => None,
        };
        if let Some(element_id) = element_id
            && let Some(Content::Py(value)) = &variable
        {
            let mut output = String::from("<script ");
            if let Some((id, escape)) = element_id.filter(|(id, _)| !id.is_empty()) {
                output.push_str("id=\"");
                if escape {
                    append_escaped(id, &mut output);
                } else {
                    output.push_str(id);
                }
                output.push_str("\" ");
            }
            output.push_str("type=\"application/json\">");
            if push_json(value, 0, &mut output)? {
                output.push_str("</script>");
                return Ok(Some(Content::String(ContentString::HtmlSafe(Cow::Owned(
                    output,
                )))));
            }
        }
        // Literal ids are safe strings in Django, even with autoescape off.
        let argument = match argument {
            ResolvedArgument::Present(Some(Content::String(ContentString::String(text)))) => {
                let safe = SAFESTRING
                    .import(py, "django.utils.safestring", "SafeString")?
                    .call1((text.as_ref(),))?;
                ResolvedArgument::Present(Some(Content::Py(safe)))
            }
            argument => argument,
        };
        self.django.call(variable, argument, py, context)
    }
}
