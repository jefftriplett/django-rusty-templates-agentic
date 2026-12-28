//! The text of a render, kept so that non-ASCII Python strings need no
//! conversion to UTF-8 and back.

use pyo3::exceptions::PyUnicodeEncodeError;
use pyo3::prelude::*;
use pyo3::types::{PyList, PyString};

use super::types::{append_escaped, append_python_string};

/// Characters from which a non-ASCII string is kept as a Python object.
/// Converting a shorter one costs less than joining another piece.
const MIN_PIECE: usize = 64;

pub(crate) use wide::{contains, piece, sample};

/// What the start of a non-ASCII string looks like.
pub(crate) struct Sample {
    /// At least half of its characters are outside ASCII.
    pub mostly_wide: bool,
    /// It has a space.
    pub spaced: bool,
    /// The whole string has characters past U+FFFF, such as emoji.
    pub astral: bool,
}

/// Rendered text, with long non-ASCII strings set aside and joined at the end.
///
/// Django joins the strings it is given, while Rust text has to be decoded to
/// become a Python string, which is slow outside ASCII.
#[derive(Default)]
pub struct Output {
    text: String,
    /// Strings that belong at these byte offsets of `text`, in order.
    pieces: Vec<(usize, Py<PyString>)>,
}

impl Output {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            text: String::with_capacity(capacity),
            pieces: Vec::new(),
        }
    }

    pub fn push_str(&mut self, text: &str) {
        self.text.push_str(text);
    }

    pub(crate) fn push_escaped(&mut self, text: &str) {
        append_escaped(text, &mut self.text);
    }

    /// Appends the characters of a `str` or a subclass, without calling
    /// `__str__`, escaped as `django.utils.html.escape` does if asked to.
    pub(crate) fn push_python(&mut self, value: &Bound<'_, PyAny>, escape: bool) -> PyResult<()> {
        let string = value.cast::<PyString>()?;
        if string.len()? >= MIN_PIECE
            && let Some(piece) = piece(string, escape)?
        {
            self.push_piece(piece.unbind());
            return Ok(());
        }
        let length = self.text.len();
        match append_python_string(value, escape, &mut self.text) {
            // Rust text can't hold a lone surrogate.
            Err(error) if error.is_instance_of::<PyUnicodeEncodeError>(value.py()) => {
                self.text.truncate(length);
                match piece(string, escape)? {
                    Some(piece) => self.push_piece(piece.unbind()),
                    None => return Err(error),
                }
                Ok(())
            }
            result => result,
        }
    }

    /// Sets `string`, an exact `str`, aside unchanged.
    pub(crate) fn push_piece(&mut self, string: Py<PyString>) {
        self.pieces.push((self.text.len(), string));
    }

    /// Whether Python strings were set aside.
    pub(crate) fn has_pieces(&self) -> bool {
        !self.pieces.is_empty()
    }

    /// The whole text for a caller that needs it in Rust.
    pub fn into_string(self, py: Python<'_>) -> PyResult<String> {
        if self.pieces.is_empty() {
            return Ok(self.text);
        }
        let mut output = String::with_capacity(self.text.len() * 2);
        let mut copied = 0;
        for (offset, piece) in self.pieces {
            output.push_str(&self.text[copied..offset]);
            append_python_string(piece.bind(py), false, &mut output)?;
            copied = offset;
        }
        output.push_str(&self.text[copied..]);
        Ok(output)
    }

    pub fn into_python(self, py: Python<'_>) -> PyResult<Bound<'_, PyString>> {
        if self.pieces.is_empty() {
            return Ok(PyString::new(py, &self.text));
        }
        let parts = PyList::empty(py);
        let mut copied = 0;
        for (offset, piece) in self.pieces {
            if offset > copied {
                parts.append(PyString::new(py, &self.text[copied..offset]))?;
                copied = offset;
            }
            parts.append(piece)?;
        }
        if copied < self.text.len() {
            parts.append(PyString::new(py, &self.text[copied..]))?;
        }
        Ok(PyString::new(py, "")
            .call_method1(pyo3::intern!(py, "join"), (parts,))?
            .cast_into()?)
    }
}

#[cfg(not(any(PyPy, GraalPy)))]
mod wide {
    use std::ffi::c_int;

    use pyo3::ffi;
    use pyo3::prelude::*;
    use pyo3::types::{PyString, PyStringData};

    use super::Sample;

    /// A code unit of Python's string storage.
    trait Unit: Copy + From<u8> + PartialEq {
        /// The size `PyUnicode_FromKindAndData` calls the kind.
        const KIND: c_int;
    }

    impl Unit for u8 {
        const KIND: c_int = 1;
    }

    impl Unit for u16 {
        const KIND: c_int = 2;
    }

    impl Unit for u32 {
        const KIND: c_int = 4;
    }

    /// The entity `html.escape` writes for `unit`.
    fn entity<U: Unit>(unit: U) -> Option<&'static [u8]> {
        if unit == U::from(b'&') {
            Some(b"&amp;")
        } else if unit == U::from(b'<') {
            Some(b"&lt;")
        } else if unit == U::from(b'>') {
            Some(b"&gt;")
        } else if unit == U::from(b'"') {
            Some(b"&quot;")
        } else if unit == U::from(b'\'') {
            Some(b"&#x27;")
        } else {
            None
        }
    }

    /// Whether any unit needs escaping. Without an early exit inside a block,
    /// this compiles to vector instructions.
    fn needs_escape<U: Unit>(units: &[U]) -> bool {
        units.chunks(64).any(|block| {
            block.iter().fold(false, |found, &unit| {
                found
                    | (unit == U::from(b'&'))
                    | (unit == U::from(b'<'))
                    | (unit == U::from(b'>'))
                    | (unit == U::from(b'"'))
                    | (unit == U::from(b'\''))
            })
        })
    }

    fn escaped<'py, U: Unit>(py: Python<'py>, units: &[U]) -> PyResult<Bound<'py, PyString>> {
        let mut output = Vec::with_capacity(units.len() + units.len() / 8 + 32);
        let mut copied = 0;
        for (index, &unit) in units.iter().enumerate() {
            if let Some(entity) = entity(unit) {
                output.extend_from_slice(&units[copied..index]);
                output.extend(entity.iter().map(|&byte| U::from(byte)));
                copied = index + 1;
            }
        }
        output.extend_from_slice(&units[copied..]);
        let length = ffi::Py_ssize_t::try_from(output.len())?;
        // SAFETY: `output` holds `length` initialized units of the size `KIND`
        // names, and the call copies them into a new string.
        let string =
            unsafe { ffi::PyUnicode_FromKindAndData(U::KIND, output.as_ptr().cast(), length) };
        // SAFETY: the call returned a new reference, or null with an error set.
        let string = unsafe { Bound::from_owned_ptr_or_err(py, string)? };
        Ok(string.cast_into()?)
    }

    fn sample_units<U: Unit + PartialOrd>(units: &[U]) -> Sample {
        let start = &units[..units.len().min(256)];
        let wide = start.iter().filter(|&&unit| unit >= U::from(0x80)).count();
        Sample {
            mostly_wide: wide * 2 >= start.len(),
            spaced: start.contains(&U::from(b' ')),
            astral: U::KIND == u32::KIND,
        }
    }

    /// `None` when `string` is ASCII.
    pub fn sample(string: &Bound<'_, PyString>) -> PyResult<Option<Sample>> {
        // SAFETY: the string is immutable and alive while `data` is borrowed.
        Ok(match unsafe { string.data()? } {
            PyStringData::Ucs1(units) if units.is_ascii() => None,
            PyStringData::Ucs1(units) => Some(sample_units(units)),
            PyStringData::Ucs2(units) => Some(sample_units(units)),
            PyStringData::Ucs4(units) => Some(sample_units(units)),
        })
    }

    pub fn contains(string: &Bound<'_, PyString>, byte: u8) -> PyResult<bool> {
        // SAFETY: the string is immutable and alive while `data` is borrowed.
        Ok(match unsafe { string.data()? } {
            PyStringData::Ucs1(units) => units.contains(&byte),
            PyStringData::Ucs2(units) => units.contains(&byte.into()),
            PyStringData::Ucs4(units) => units.contains(&byte.into()),
        })
    }

    /// The characters of a `str` subclass as an exact `str`.
    fn copied<'py>(string: &Bound<'py, PyString>) -> PyResult<Bound<'py, PyString>> {
        // SAFETY: `string` is a valid `str`.
        let copy = unsafe { ffi::PyUnicode_FromObject(string.as_ptr()) };
        // SAFETY: the call returned a new reference, or null with an error set.
        let copy = unsafe { Bound::from_owned_ptr_or_err(string.py(), copy)? };
        Ok(copy.cast_into()?)
    }

    /// `string` as an exact `str`, escaped if asked to. `None` when it is
    /// ASCII, which Rust text holds just as well.
    pub fn piece<'py>(
        string: &Bound<'py, PyString>,
        escape: bool,
    ) -> PyResult<Option<Bound<'py, PyString>>> {
        let py = string.py();
        // SAFETY: the string is immutable and alive while `data` is borrowed.
        let data = unsafe { string.data()? };
        let escaped = match data {
            PyStringData::Ucs1(units) if units.is_ascii() => return Ok(None),
            PyStringData::Ucs1(units) if escape && needs_escape(units) => escaped(py, units)?,
            PyStringData::Ucs2(units) if escape && needs_escape(units) => escaped(py, units)?,
            PyStringData::Ucs4(units) if escape && needs_escape(units) => escaped(py, units)?,
            _ if string.is_exact_instance_of::<PyString>() => string.clone(),
            _ => copied(string)?,
        };
        Ok(Some(escaped))
    }
}

/// These interpreters don't expose their string storage.
#[cfg(any(PyPy, GraalPy))]
mod wide {
    use pyo3::prelude::*;
    use pyo3::types::PyString;

    use super::Sample;

    pub fn sample(_: &Bound<'_, PyString>) -> PyResult<Option<Sample>> {
        Ok(None)
    }

    pub fn contains(string: &Bound<'_, PyString>, byte: u8) -> PyResult<bool> {
        Ok(string.to_cow()?.as_bytes().contains(&byte))
    }

    pub fn piece<'py>(_: &Bound<'py, PyString>, _: bool) -> PyResult<Option<Bound<'py, PyString>>> {
        Ok(None)
    }
}
