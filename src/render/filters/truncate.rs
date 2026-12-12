//! The `truncatechars` and `truncatewords` filters and their HTML variants.

use std::borrow::Cow;

use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;

use super::html5_entities::HTML5;
use super::shared::{RAW_TEXT_ELEMENTS, is_python_whitespace};
use super::{
    ResolveFilter, Text, integer_argument, string_filter_result, string_filter_text, stringified,
};
use crate::filters::{
    TruncateCharsFilter, TruncateCharsHtmlFilter, TruncateWordsFilter, TruncateWordsHtmlFilter,
};
use crate::render::ResolveResult;
use crate::render::types::{Content, Context, append_escaped};
use dtl_lexer::types::TemplateString;

static PGETTEXT: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static COMBINING: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static TRUNCATOR: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static NORMALIZE: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
/// `unicodedata.combining(character) != 0` for characters already asked.
/// Python's Unicode database doesn't change while it runs.
static COMBINING_CHARACTERS: std::sync::Mutex<std::collections::BTreeMap<char, bool>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Django's translated truncation text, `%(truncated_text)s…` in English.
#[derive(Clone, Debug)]
pub struct TruncationText {
    /// The translation itself, which Django's `Truncator` accepts as `truncate`.
    text: String,
    /// The translation split around its placeholder. `None` when it is not a
    /// plain `%(truncated_text)s` template, leaving its %-formatting to Django.
    split: Option<SplitTruncationText>,
}

#[derive(Clone, Debug)]
struct SplitTruncationText {
    before: String,
    after: String,
    /// The number of characters Django counts: combining characters are free.
    width: usize,
}

impl TruncationText {
    fn new(py: Python<'_>) -> PyResult<Self> {
        let text: String = PGETTEXT
            .import(py, "django.utils.translation", "pgettext")?
            .call1((
                "String to return when truncating text",
                "%(truncated_text)s…",
            ))?
            .extract()?;
        let split = match text.split_once("%(truncated_text)s") {
            Some((before, after)) if text.matches('%').count() == 1 => {
                let combining = COMBINING.import(py, "unicodedata", "combining")?;
                let mut width = 0;
                for character in before.chars().chain(after.chars()) {
                    // Ask Python so the result follows its Unicode database.
                    if character.is_ascii() || !combining.call1((character,))?.is_truthy()? {
                        width += 1;
                    }
                }
                Some(SplitTruncationText {
                    before: before.to_string(),
                    after: after.to_string(),
                    width,
                })
            }
            _ => None,
        };
        Ok(Self { text, split })
    }
}

/// `Truncator(text).chars(length)`. `None` defers to Django's filter.
fn truncate_chars(
    text: &str,
    length: i64,
    py: Python<'_>,
    context: &mut Context,
) -> PyResult<Option<String>> {
    let Ok(length @ 1..) = usize::try_from(length) else {
        return Ok(Some(String::new()));
    };
    // ASCII characters each count once and NFC normalization leaves them alone.
    if text.is_ascii() && text.len() <= length {
        return Ok(Some(text.to_string()));
    }
    let Some(truncation) = context
        .caches()
        .truncation_text
        .get_or_try_init(py, |_| TruncationText::new(py))?
    else {
        return Ok(None);
    };
    let Some(split) = &truncation.split else {
        return Ok(None);
    };
    if !text.is_ascii() {
        return truncate_unicode_chars(text, length, split, py).map(Some);
    }
    let end = length.saturating_sub(split.width);
    Ok(Some(format!(
        "{}{}{}",
        split.before,
        &text[..end],
        split.after
    )))
}

/// Whether Python's `unicodedata.combining` gives `character` a nonzero
/// class. Nothing below U+0300 combines.
fn is_combining(character: char, py: Python<'_>) -> PyResult<bool> {
    use pyo3::sync::MutexExt;
    if character < '\u{300}' {
        return Ok(false);
    }
    let lock = || {
        COMBINING_CHARACTERS
            .lock_py_attached(py)
            .expect("Mutex should not be poisoned")
    };
    let cached = lock().get(&character).copied();
    if let Some(combining) = cached {
        return Ok(combining);
    }
    let combining = COMBINING
        .import(py, "unicodedata", "combining")?
        .call1((character,))?
        .is_truthy()?;
    lock().insert(character, combining);
    Ok(combining)
}

/// `unicodedata.normalize("NFC", text)`. Nothing below U+0300 decomposes
/// or composes, so that text is borrowed.
fn nfc<'a>(text: &'a str, py: Python<'_>) -> PyResult<Cow<'a, str>> {
    if text.chars().all(|character| character < '\u{300}') {
        return Ok(Cow::Borrowed(text));
    }
    Ok(Cow::Owned(
        NORMALIZE
            .import(py, "unicodedata", "normalize")?
            .call1(("NFC", text))?
            .extract()?,
    ))
}

/// `Truncator._text_chars` for non-ASCII text, after Django's NFC
/// normalization. Combining characters don't count towards the length.
/// Both follow Python's Unicode database.
fn truncate_unicode_chars(
    text: &str,
    length: usize,
    split: &SplitTruncationText,
    py: Python<'_>,
) -> PyResult<String> {
    let text = nfc(text, py)?;
    let truncate_length = length.saturating_sub(split.width);
    let mut count = 0;
    let mut end = None;
    for (index, character) in text.char_indices() {
        if is_combining(character, py)? {
            continue;
        }
        count += 1;
        if end.is_none() && count > truncate_length {
            end = Some(index);
        }
        if count > length {
            let kept = &text[..end.unwrap_or(0)];
            return Ok(format!("{}{kept}{}", split.before, split.after));
        }
    }
    Ok(text.into_owned())
}

/// `Truncator(text).chars(length, html=True)`. `None` defers to Django's
/// filter.
fn truncate_chars_html(
    text: &str,
    length: i64,
    py: Python<'_>,
    context: &mut Context,
) -> PyResult<Option<String>> {
    let Ok(length @ 1..) = usize::try_from(length) else {
        return Ok(Some(String::new()));
    };
    let Some(truncation) = context
        .caches()
        .truncation_text
        .get_or_try_init(py, |_| TruncationText::new(py))?
    else {
        return Ok(None);
    };
    // Django's parser escapes the text it keeps, so ASCII text with nothing
    // to escape comes back unchanged when it fits. It fits at exactly
    // `length` characters, or within `length` less the truncation text.
    if let Some(split) = &truncation.split
        && (text.len() == length || text.len() <= length.saturating_sub(split.width))
        && text
            .bytes()
            .all(|byte| byte.is_ascii() && !matches!(byte, b'<' | b'>' | b'&' | b'"' | b'\''))
    {
        return Ok(Some(text.to_string()));
    }
    if let Some(split) = &truncation.split {
        let text = nfc(text, py)?;
        let mode = HtmlTruncation::Chars {
            length,
            processed: 0,
            remaining: length.saturating_sub(split.width),
            total: text.chars().count(),
            split,
        };
        if let Some(truncated) = truncate_html(&text, mode) {
            return Ok(Some(truncated));
        }
    }
    // Passing the cached translation saves Django's `pgettext` calls: one
    // to size the text and one for each truncation.
    // `chars(num, truncate, html)` has this order in every supported version.
    crate::fallbacks::record("helper", "Truncator.chars");
    let truncated = TRUNCATOR
        .import(py, "django.utils.text", "Truncator")?
        .call1((text,))?
        .call_method1("chars", (length, &truncation.text, true))?
        .extract()?;
    Ok(Some(truncated))
}

/// `django.utils.html.VOID_ELEMENTS`.
const VOID_ELEMENTS: [&str; 16] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr", "frame", "spacer",
];

/// A piece of HTML as Python's `HTMLParser` reports it.
enum HtmlToken<'a> {
    /// Text between tags, with its character references replaced.
    Data(Cow<'a, str>),
    /// `raw` is `get_starttag_text()`; `name` is lowercased.
    StartTag {
        raw: &'a str,
        name: String,
        self_closing: bool,
    },
    EndTag(String),
}

/// The length of a strictly well-formed start tag at the start of `text`:
/// an ASCII name, then attributes with ASCII names and quoted or plain
/// unquoted values, then `>` or ` />`. `None` for anything else, whose
/// handling has changed between versions of Python's `HTMLParser`.
fn strict_start_tag(text: &str) -> Option<(usize, String, bool)> {
    let bytes = text.as_bytes();
    let is_space = |byte: u8| matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c');
    let mut index = 1;
    let name_length = bytes[index..]
        .iter()
        .take_while(|byte| byte.is_ascii_alphanumeric() || **byte == b'-')
        .count();
    let name = text.get(index..index + name_length)?;
    if !name.starts_with(|c: char| c.is_ascii_alphabetic())
        || RAW_TEXT_ELEMENTS
            .iter()
            .any(|element| element.eq_ignore_ascii_case(name))
    {
        return None;
    }
    index += name_length;
    loop {
        let spaces = bytes[index..]
            .iter()
            .take_while(|byte| is_space(**byte))
            .count();
        index += spaces;
        match bytes.get(index)? {
            b'>' => return Some((index + 1, name.to_ascii_lowercase(), false)),
            b'/' if bytes.get(index + 1) == Some(&b'>')
                && (spaces > 0 || index == 1 + name_length) =>
            {
                return Some((index + 2, name.to_ascii_lowercase(), true));
            }
            byte if spaces > 0
                && (byte.is_ascii_alphabetic() || *byte == b'_' || *byte == b':') =>
            {
                index += bytes[index..]
                    .iter()
                    .take_while(|byte| byte.is_ascii_alphanumeric() || b"-_:.".contains(byte))
                    .count();
                if bytes.get(index) == Some(&b'=') {
                    index += 1;
                    match bytes.get(index)? {
                        quote @ (b'"' | b'\'') => {
                            let length =
                                bytes[index + 1..].iter().position(|byte| byte == quote)?;
                            let value = &bytes[index + 1..index + 1 + length];
                            // The parser reports the tag's own text, so
                            // a reference in the value changes nothing.
                            if value.iter().any(|byte| matches!(byte, b'<' | b'>')) {
                                return None;
                            }
                            index += length + 2;
                        }
                        _ => {
                            let length = bytes[index..]
                                .iter()
                                .take_while(|byte| {
                                    !is_space(**byte) && !b"\"'=<>`/&".contains(byte)
                                })
                                .count();
                            if length == 0 {
                                return None;
                            }
                            index += length;
                        }
                    }
                }
            }
            _ => return None,
        }
    }
}

/// The length of an end tag `</name>` at the start of `text`, with optional
/// whitespace before `>`.
fn strict_end_tag(text: &str) -> Option<(usize, String)> {
    let bytes = text.as_bytes();
    let name_length = bytes[2..]
        .iter()
        .take_while(|byte| byte.is_ascii_alphanumeric() || **byte == b'-')
        .count();
    let name = text.get(2..2 + name_length)?;
    if !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    let mut index = 2 + name_length;
    index += bytes[index..]
        .iter()
        .take_while(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c'))
        .count();
    (bytes.get(index) == Some(&b'>')).then(|| (index + 1, name.to_ascii_lowercase()))
}

/// The replacement for a named character reference, `name` being the text
/// after `&` with its `;` if it has one.
fn html5_reference(name: &str) -> Option<&'static str> {
    HTML5
        .binary_search_by(|(reference, _)| (*reference).cmp(name))
        .ok()
        .map(|index| HTML5[index].1)
}

/// Python's `html.unescape` for the named reference at the start of
/// `after`, which follows an `&`: the replacement, and how many bytes of
/// `after` it replaces.
///
/// A name is up to 32 characters that can't end one, then an optional `;`.
/// A known name is replaced. Otherwise the longest known prefix is, which is
/// how `&ampx;` becomes `&x;`: HTML keeps some names valid without a `;`.
/// Anything else leaves the `&` as text.
fn named_reference(after: &str) -> (&'static str, usize) {
    let mut end = 0;
    for (index, character) in after.char_indices().take(32) {
        if matches!(
            character,
            '\t' | '\n' | '\x0c' | ' ' | '<' | '&' | '#' | ';'
        ) {
            break;
        }
        end = index + character.len_utf8();
    }
    if after[end..].starts_with(';') {
        end += 1;
    }
    let name = &after[..end];
    if let Some(replacement) = html5_reference(name) {
        return (replacement, end);
    }
    // `for x in range(len(s) - 1, 1, -1)`: prefixes of two characters or
    // more, longest first.
    let boundaries: Vec<usize> = name.char_indices().map(|(index, _)| index).collect();
    for &prefix in boundaries.iter().skip(2).rev() {
        if let Some(replacement) = html5_reference(&name[..prefix]) {
            return (replacement, prefix);
        }
    }
    ("&", 0)
}

/// `html.unescape(data)` for the text between two tags, as `HTMLParser`
/// hands it to `handle_data`, or `None` to leave the text to Python.
///
/// Handled: named references, a complete numeric reference to a printable
/// character, and an `&` that can't start a reference. `last` says `data` ends the input, where the
/// parser holds back a trailing `&` in a way that varies by version.
fn unescape_data(data: &str, last: bool) -> Option<Cow<'_, str>> {
    let Some(first) = data.find('&') else {
        return Some(Cow::Borrowed(data));
    };
    if last
        && let Some(position) = data.rfind('&')
        // Python looks for exactly these after the last `&`. Without one
        // it waits for more text, and Django never asks for the rest.
        && !data[position..].contains(['\t', '\n', '\r', '\x0c', ' ', ';'])
    {
        return None;
    }
    let mut output = String::with_capacity(data.len());
    output.push_str(&data[..first]);
    let mut rest = &data[first..];
    while let Some(after) = rest.strip_prefix('&') {
        let mut buffer = [0; 4];
        let (replacement, length): (&str, usize) = match after.bytes().next() {
            // `&` before one of these is no reference.
            None | Some(b'\t' | b'\n' | b'\x0c' | b' ' | b'<' | b'&' | b';') => ("&", 0),
            Some(b'#') => {
                let digits = &after[1..];
                let (radix, digits) = match digits.strip_prefix(['x', 'X']) {
                    Some(hex) => (16, hex),
                    None => (10, digits),
                };
                let length = digits
                    .bytes()
                    .take_while(|byte| char::from(*byte).is_digit(radix))
                    .count();
                if length == 0 {
                    // `&#` and `&#x` without digits stay as they are, but
                    // `&#x` could be a name to Python: only `&#` is plain.
                    if radix == 16 {
                        return None;
                    }
                    ("&", 0)
                } else {
                    if digits.as_bytes().get(length) != Some(&b';') {
                        return None;
                    }
                    let code = u32::from_str_radix(&digits[..length], radix).ok()?;
                    // Python remaps or drops control and invalid characters.
                    if !matches!(code, 0x20..=0x7E | 0xA0..=0xD7FF) {
                        return None;
                    }
                    let consumed = after.len() - digits.len() + length + 1;
                    let character: &str = char::from_u32(code)?.encode_utf8(&mut buffer);
                    (character, consumed)
                }
            }
            Some(_) => named_reference(after),
        };
        output.push_str(replacement);
        rest = &after[length..];
        let next = rest.find('&').unwrap_or(rest.len());
        output.push_str(&rest[..next]);
        rest = &rest[next..];
    }
    Some(Cow::Owned(output))
}

/// `text` as `HTMLParser` tokenizes it, or `None` for text with comments, a
/// bare `<`, tags that aren't strictly well formed or character references
/// `unescape_data` leaves to Python.
fn html_tokens(text: &str) -> Option<Vec<HtmlToken<'_>>> {
    let mut tokens = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        if start > 0 {
            tokens.push(HtmlToken::Data(unescape_data(&rest[..start], false)?));
        }
        rest = &rest[start..];
        if rest.starts_with("</") {
            let (length, name) = strict_end_tag(rest)?;
            tokens.push(HtmlToken::EndTag(name));
            rest = &rest[length..];
        } else {
            let (length, name, self_closing) = strict_start_tag(rest)?;
            tokens.push(HtmlToken::StartTag {
                raw: &rest[..length],
                name,
                self_closing,
            });
            rest = &rest[length..];
        }
    }
    if !rest.is_empty() {
        tokens.push(HtmlToken::Data(unescape_data(rest, true)?));
    }
    Some(tokens)
}

/// What Django's `TruncateHTMLParser` subclasses count.
enum HtmlTruncation<'a> {
    /// `TruncateCharsHTMLParser`: `length` characters including the
    /// truncation text, of which `remaining` are left for data; `total` is
    /// the character count of the whole text.
    Chars {
        length: usize,
        processed: usize,
        remaining: usize,
        total: usize,
        split: &'a SplitTruncationText,
    },
    /// `TruncateWordsHTMLParser` with `truncate=" …"`.
    Words { remaining: usize },
}

/// Django's `escape()`, counting the characters written.
fn push_escaped_counted(text: &str, output: &mut String, written: &mut usize) {
    let start = output.len();
    append_escaped(text, output);
    *written += output[start..].chars().count();
}

/// The words `TruncateWordsHTMLParser` splits data into with
/// `re.split(r"(?<=\S)\s+(?=\S)", data)`: whitespace between two
/// non-whitespace characters separates them, and leading or trailing
/// whitespace stays attached.
fn html_words(data: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut start = 0;
    let mut previous: Option<char> = None;
    let mut run_start = None;
    for (index, character) in data.char_indices() {
        if is_python_whitespace(character) {
            if run_start.is_none() && previous.is_some_and(|c| !is_python_whitespace(c)) {
                run_start = Some(index);
            }
        } else if let Some(run) = run_start.take() {
            words.push(&data[start..run]);
            start = index;
        }
        previous = Some(character);
    }
    words.push(&data[start..]);
    words
}

/// Django's `TruncateHTMLParser.feed` on `tokens`, or `None` when the text
/// isn't tokenized natively.
fn truncate_html(text: &str, mut mode: HtmlTruncation<'_>) -> Option<String> {
    let tokens = html_tokens(text)?;
    let mut output = String::with_capacity(text.len());
    // `len(self.output)`, which the exact-fit check in `process` compares.
    let mut written = 0;
    let mut tags: Vec<String> = Vec::new();
    let is_void = |name: &str| VOID_ELEMENTS.contains(&name);
    let end_tag = |name: &str, output: &mut String, written: &mut usize, tags: &mut Vec<String>| {
        if !is_void(name) {
            output.push_str("</");
            output.push_str(name);
            output.push('>');
            *written += name.chars().count() + 3;
            if tags.last().is_some_and(|last| last == name) {
                tags.pop();
            }
        }
    };
    for token in tokens {
        match token {
            HtmlToken::StartTag {
                raw,
                name,
                self_closing,
            } => {
                output.push_str(raw);
                written += raw.chars().count();
                if !is_void(&name) {
                    tags.push(name.clone());
                }
                if self_closing {
                    end_tag(&name, &mut output, &mut written, &mut tags);
                }
            }
            HtmlToken::EndTag(name) => end_tag(&name, &mut output, &mut written, &mut tags),
            HtmlToken::Data(data) => {
                let data: &str = &data;
                let completed = match &mut mode {
                    HtmlTruncation::Chars {
                        length,
                        processed,
                        remaining,
                        total,
                        split,
                    } => {
                        let data_length = data.chars().count();
                        *processed += data_length;
                        if *processed == *length && written + data_length == *total {
                            // Escaped, as Django does since 5.2.18, 6.0.11
                            // and 6.1.4. `data` has its character references
                            // decoded, so `&lt;script&gt;` would otherwise
                            // become a tag in output that is marked safe.
                            append_escaped(data, &mut output);
                            true
                        } else if *remaining < data_length {
                            let end = data
                                .char_indices()
                                .nth(*remaining)
                                .map_or(data.len(), |(index, _)| index);
                            output.push_str(&split.before);
                            append_escaped(&data[..end], &mut output);
                            output.push_str(&split.after);
                            true
                        } else {
                            *remaining -= data_length;
                            push_escaped_counted(data, &mut output, &mut written);
                            false
                        }
                    }
                    HtmlTruncation::Words { remaining } => {
                        let words = html_words(data);
                        let kept = words[..(*remaining).min(words.len())].join(" ");
                        if *remaining < words.len() {
                            let start = output.len();
                            append_escaped(&kept, &mut output);
                            if !output[start..].ends_with(" …") {
                                output.push_str(" …");
                            }
                            true
                        } else {
                            *remaining -= words.len();
                            push_escaped_counted(&kept, &mut output, &mut written);
                            false
                        }
                    }
                };
                if completed {
                    for tag in tags.iter().rev() {
                        output.push_str("</");
                        output.push_str(tag);
                        output.push('>');
                    }
                    return Some(output);
                }
            }
        }
    }
    Some(output)
}

impl ResolveFilter for TruncateWordsHtmlFilter {
    fn resolve<'t, 'py>(
        &self,
        variable: Option<Content<'t, 'py>>,
        py: Python<'py>,
        template: TemplateString<'t>,
        context: &mut Context,
    ) -> ResolveResult<'t, 'py> {
        let argument = self.django.resolve_argument(py, template, context)?;
        // After the argument: a missing one raises before `str(value)` runs.
        let variable = stringified(variable, py)?;
        if let Some(length) = argument.value().and_then(integer_argument)
            && let Some(text) = Text::from_variable(variable.as_ref(), py)?
        {
            let truncated = match usize::try_from(length) {
                Err(_) | Ok(0) => Some(String::new()),
                Ok(remaining) => truncate_html(text.as_str(), HtmlTruncation::Words { remaining }),
            };
            if let Some(truncated) = truncated {
                return Ok(Some(text.into_content(truncated, context)));
            }
        }
        self.django.call(variable, argument, py, context)
    }
}

impl ResolveFilter for TruncateCharsHtmlFilter {
    fn resolve<'t, 'py>(
        &self,
        variable: Option<Content<'t, 'py>>,
        py: Python<'py>,
        template: TemplateString<'t>,
        context: &mut Context,
    ) -> ResolveResult<'t, 'py> {
        let argument = self.django.resolve_argument(py, template, context)?;
        // After the argument: a missing one raises before `str(value)` runs.
        let variable = stringified(variable, py)?;
        if let Some(length) = argument.value().and_then(integer_argument)
            && let Some(text) = Text::from_variable(variable.as_ref(), py)?
            && let Some(truncated) = truncate_chars_html(text.as_str(), length, py, context)?
        {
            return Ok(Some(text.into_content(truncated, context)));
        }
        self.django.call(variable, argument, py, context)
    }
}

impl ResolveFilter for TruncateCharsFilter {
    fn resolve<'t, 'py>(
        &self,
        variable: Option<Content<'t, 'py>>,
        py: Python<'py>,
        template: TemplateString<'t>,
        context: &mut Context,
    ) -> ResolveResult<'t, 'py> {
        let argument = self.django.resolve_argument(py, template, context)?;
        // After the argument: a missing one raises before `str(value)` runs.
        let variable = stringified(variable, py)?;
        let length = argument.value().and_then(integer_argument);
        if let Some(length) = length
            && let Some(text) = Text::from_variable(variable.as_ref(), py)?
            && let Some(truncated) = truncate_chars(text.as_str(), length, py, context)?
        {
            return Ok(Some(text.into_content(truncated, context)));
        }
        self.django.call(variable, argument, py, context)
    }
}

/// `Truncator(text).words(length, truncate=" …")`: the first `length` words
/// joined by single spaces, then " …" when words were dropped. `truncatewords`
/// passes this fixed text, so no translation is involved.
fn truncate_words(text: &str, length: i64) -> String {
    const TRUNCATE: &str = " …";
    let Ok(length @ 1..) = usize::try_from(length) else {
        return String::new();
    };
    let mut words = text
        .split(is_python_whitespace)
        .filter(|word| !word.is_empty());
    let mut truncated = String::with_capacity(text.len());
    for word in words.by_ref().take(length) {
        if !truncated.is_empty() {
            truncated.push(' ');
        }
        truncated.push_str(word);
    }
    // Django doesn't append the truncation text when the words already end with it.
    if words.next().is_some() && !truncated.ends_with(TRUNCATE) {
        truncated.push_str(TRUNCATE);
    }
    truncated
}

impl ResolveFilter for TruncateWordsFilter {
    fn resolve<'t, 'py>(
        &self,
        variable: Option<Content<'t, 'py>>,
        py: Python<'py>,
        template: TemplateString<'t>,
        context: &mut Context,
    ) -> ResolveResult<'t, 'py> {
        let argument = self.django.resolve_argument(py, template, context)?;
        if let Some(length) = argument.value().and_then(integer_argument) {
            // `@stringfilter`: other values are converted with `str()`.
            let (text, safe) = string_filter_text(variable, py)?;
            let truncated = truncate_words(&text, length);
            return Ok(Some(string_filter_result(truncated, safe, context)));
        }
        self.django.call(variable, argument, py, context)
    }
}
