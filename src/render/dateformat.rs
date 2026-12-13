//! Native port of `django.utils.dateformat` for the `date` and `time` filters,
//! the `{% now %}` tag, and dates, times and datetimes printed by `{{ }}`.
//!
//! Django looks up the active language's format strings, month and weekday
//! names and the current timezone for every value it formats. Within a render
//! those only change inside `{% language %}` and `{% timezone %}`, so
//! [`DateCache`] reads each one once and those tags give their body a fresh
//! cache.
//!
//! Anything else is left to Django. Subclasses of the `datetime` types (other
//! than the `tz` filters' `datetimeobject`) and
//! tzinfo implementations other than `datetime.timezone` and
//! `zoneinfo.ZoneInfo` go to the filter itself. The timezone specifiers
//! (`e I O r T U Z`) ask the tzinfo for its offset, name and DST, as Django
//! does. Specifiers the value lacks, and offsets with seconds in `r`, go to
//! `django.utils.dateformat` with the already resolved format.

use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fmt::Write;
use std::sync::Mutex;

use pyo3::exceptions::{PyAttributeError, PyTypeError};
use pyo3::prelude::*;
use pyo3::sync::{MutexExt, PyOnceLock};
use pyo3::types::{
    PyDate, PyDateAccess, PyDateTime, PyDelta, PyDeltaAccess, PyDict, PyString, PyTime,
    PyTimeAccess, PyType, PyTzInfo, PyTzInfoAccess,
};
use pyo3::{PyTraverseError, PyVisit};

use crate::filters::TzConversion;
use crate::gc::Trace;
use crate::language_cache::active_catalog;
use crate::render::common::gettext;
use crate::render::types::{AsBorrowedContent, Content, ContentString, Context};

static DATEFORMAT_FORMAT: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static DATEFORMAT_TIME_FORMAT: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static GET_CURRENT_TIMEZONE: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static TEMPLATE_LOCALTIME: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static SETTINGS: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static DATETIME_MODULE: PyOnceLock<Py<PyModule>> = PyOnceLock::new();
static FIXED_OFFSET: PyOnceLock<Py<PyType>> = PyOnceLock::new();
static ZONE_INFO: PyOnceLock<Py<PyType>> = PyOnceLock::new();

/// The characters `django.utils.dateformat.re_formatchars` matches.
const FORMAT_CHARS: &str = "aAbcdDeEfFgGhHiIjlLmMnNoOPrsStTUuwWyYzZ";
/// The specifiers `TimeFormat` defines. `DateFormat` adds the rest.
const TIME_CHARS: &str = "aAefgGhHiOPsTuZ";
/// The specifiers that depend on the timezone.
const ZONE_CHARS: &str = "eIOrTUZ";
static GET_DEFAULT_TIMEZONE: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static DATETIME_COMBINE: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static TIME_MIN: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static TZ_DATETIME: PyOnceLock<Py<PyType>> = PyOnceLock::new();
static UTC: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
static ZONE_INFO_NOT_FOUND: PyOnceLock<Py<PyType>> = PyOnceLock::new();

/// Whether `value` is `django.templatetags.tz.datetimeobject`, the subclass
/// the `tz` filters return so later formatting skips local time conversion.
/// It adds only the `convert_to_local_time` attribute, so it formats as a
/// `datetime`.
fn is_tz_datetime(value: &Bound<'_, PyAny>) -> PyResult<bool> {
    let py = value.py();
    Ok(value.is_instance_of::<PyDateTime>()
        && value.get_type().is(TZ_DATETIME.import(
            py,
            "django.templatetags.tz",
            "datetimeobject",
        )?))
}

/// The value as a `datetime` the formatters can read like the built-in type.
fn plain_datetime<'a, 'py>(
    value: &'a Bound<'py, PyAny>,
) -> PyResult<Option<&'a Bound<'py, PyDateTime>>> {
    if let Ok(datetime) = value.cast_exact::<PyDateTime>() {
        return Ok(Some(datetime));
    }
    if is_tz_datetime(value)? {
        return Ok(Some(value.cast::<PyDateTime>()?));
    }
    Ok(None)
}

/// Which of Django's formatter classes to mirror.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Formatter {
    /// `DateFormat`, used by the `date` filter.
    Date,
    /// `TimeFormat`, used by the `time` filter.
    Time,
}

impl Formatter {
    /// The format setting the filter uses when its argument is falsy.
    pub fn default_format(self) -> &'static str {
        match self {
            Self::Date => "DATE_FORMAT",
            Self::Time => "TIME_FORMAT",
        }
    }
}

/// Before or after noon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Meridiem {
    Am,
    Pm,
}

/// A translated string from `django.utils.dates` or a time word from gettext.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Name {
    Month(u8),
    MonthAbbr(u8),
    MonthAbbrTitle(u8),
    MonthAlt(u8),
    MonthAp(u8),
    Weekday(u8),
    WeekdayAbbr(u8),
    /// `a`: "a.m." or "p.m.".
    Meridiem(Meridiem),
    /// `A`: "AM" or "PM".
    MeridiemUpper(Meridiem),
    Midnight,
    Noon,
}

impl Name {
    fn fetch(self, py: Python<'_>) -> PyResult<String> {
        let (table, key) = match self {
            Self::Month(month) => ("MONTHS", month),
            Self::MonthAbbr(month) | Self::MonthAbbrTitle(month) => ("MONTHS_3", month),
            Self::MonthAlt(month) => ("MONTHS_ALT", month),
            Self::MonthAp(month) => ("MONTHS_AP", month),
            Self::Weekday(day) => ("WEEKDAYS", day),
            Self::WeekdayAbbr(day) => ("WEEKDAYS_ABBR", day),
            Self::Meridiem(Meridiem::Am) => return gettext(py, "a.m."),
            Self::Meridiem(Meridiem::Pm) => return gettext(py, "p.m."),
            Self::MeridiemUpper(Meridiem::Am) => return gettext(py, "AM"),
            Self::MeridiemUpper(Meridiem::Pm) => return gettext(py, "PM"),
            Self::Midnight => return gettext(py, "midnight"),
            Self::Noon => return gettext(py, "noon"),
        };
        let name = py
            .import("django.utils.dates")?
            .getattr(table)?
            .get_item(key)?;
        let name = if let Self::MonthAbbrTitle(_) = self {
            name.call_method0("title")?
        } else {
            name
        };
        name.str()?.extract()
    }
}

/// Names fetched for one translation catalog.
struct CatalogNames {
    catalog: Py<PyAny>,
    names: HashMap<Name, String>,
}

/// Catalogs whose names are kept at once, enough for interleaved languages.
const NAME_CATALOGS: usize = 8;

/// Names fetched in earlier renders. Fetching one is a lazy translation and a
/// `str()` call, which was about half the cost of formatting a date. Entries
/// are keyed by the catalog `gettext` uses, like [`CatalogCache`], so a newly
/// activated language or reloaded translations miss instead of going stale.
///
/// [`CatalogCache`]: crate::language_cache::CatalogCache
static SHARED_NAMES: Mutex<Vec<CatalogNames>> = Mutex::new(Vec::new());

impl Name {
    /// The name for the active catalog, from earlier renders when possible.
    fn fetch_shared(self, py: Python<'_>) -> PyResult<String> {
        let Some(catalog) = active_catalog(py)? else {
            return self.fetch(py);
        };
        let lock = || {
            SHARED_NAMES
                .lock_py_attached(py)
                .expect("date name cache lock is not poisoned")
        };
        {
            let entries = lock();
            if let Some(name) = entries
                .iter()
                .find(|entry| entry.catalog.bind(py).is(&catalog))
                .and_then(|entry| entry.names.get(&self))
            {
                return Ok(name.clone());
            }
        }
        // Fetch without the lock: it runs Python code.
        let name = self.fetch(py)?;
        let mut entries = lock();
        let index = match entries
            .iter()
            .position(|entry| entry.catalog.bind(py).is(&catalog))
        {
            Some(index) => index,
            None => {
                if entries.len() == NAME_CATALOGS {
                    entries.remove(0);
                }
                entries.push(CatalogNames {
                    catalog: catalog.unbind(),
                    names: HashMap::new(),
                });
                entries.len() - 1
            }
        };
        entries[index].names.insert(self, name.clone());
        drop(entries);
        Ok(name)
    }
}

#[derive(Debug, Default)]
struct Names(HashMap<Name, String>);

impl Names {
    fn get(&mut self, py: Python<'_>, name: Name) -> PyResult<&str> {
        Ok(match self.0.entry(name) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(name.fetch_shared(py)?),
        })
    }
}

/// Per-render snapshot of the localization state the formatters read.
#[derive(Debug, Default)]
pub struct DateCache {
    /// `get_format(name)` results; `None` when Django returned a non-string.
    formats: HashMap<String, Option<String>>,
    unlocalized_formats: HashMap<String, Option<String>>,
    names: Names,
    timezone: Option<Py<PyAny>>,
}

impl Trace for DateCache {
    // Format strings and names are native copies; only the timezone is Python.
    fn trace(&self, visit: &PyVisit<'_>) -> Result<(), PyTraverseError> {
        self.timezone.trace(visit)
    }
}

impl DateCache {
    pub fn current_timezone<'py>(&mut self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        if let Some(timezone) = &self.timezone {
            return Ok(timezone.bind(py).clone());
        }
        let timezone = GET_CURRENT_TIMEZONE
            .import(py, "django.utils.timezone", "get_current_timezone")?
            .call0()?;
        self.timezone = Some(timezone.clone().unbind());
        Ok(timezone)
    }

    /// `datetime.now(tz=...)` as Django's `NowNode` computes it: in the
    /// current time zone when `settings.USE_TZ` is on, naive otherwise.
    pub fn now<'py>(&mut self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let use_tz = SETTINGS
            .import(py, "django.conf", "settings")?
            .getattr(pyo3::intern!(py, "USE_TZ"))?
            .is_truthy()?;
        let tzinfo = match use_tz {
            true => self.current_timezone(py)?,
            false => py.None().into_bound(py),
        };
        // Look `datetime` up on each call, as Django's module global is, so
        // clock-freezing libraries that replace it still apply.
        DATETIME_MODULE
            .get_or_try_init(py, || py.import("datetime").map(Bound::unbind))?
            .bind(py)
            .getattr(pyo3::intern!(py, "datetime"))?
            .call_method1(pyo3::intern!(py, "now"), (tzinfo,))
    }

    /// `formats.date_format(value, format_name)`, or `formats.time_format`
    /// for [`Formatter::Time`]. `None` where Django's filter must handle the
    /// value: other value types, a non-string format setting, or an error the
    /// filter catches before retrying with the unresolved argument.
    pub fn format<'py>(
        &mut self,
        value: &Bound<'py, PyAny>,
        format_name: &str,
        formatter: Formatter,
        localized: bool,
    ) -> PyResult<Option<Formatted<'py>>> {
        let py = value.py();
        let Some(fields) = Fields::of(value)? else {
            return Ok(None);
        };
        let formats = if localized {
            &mut self.formats
        } else {
            &mut self.unlocalized_formats
        };
        if !formats.contains_key(format_name) {
            let format = super::l10n::date_format(py, format_name, localized)?;
            formats.insert(format_name.to_string(), format);
        }
        let Some(format) = &formats[format_name] else {
            return Ok(None);
        };
        if let Some(formatted) = format_value(fields, value, format, formatter, &mut self.names)? {
            return Ok(Some(Formatted::Native(formatted)));
        }
        let django_format = match formatter {
            Formatter::Date => DATEFORMAT_FORMAT.import(py, "django.utils.dateformat", "format")?,
            Formatter::Time => {
                DATEFORMAT_TIME_FORMAT.import(py, "django.utils.dateformat", "time_format")?
            }
        };
        crate::fallbacks::record("helper", "dateformat");
        match django_format.call1((value, format)) {
            Ok(formatted) => Ok(Some(Formatted::Django(formatted))),
            Err(error)
                if error.is_instance_of::<PyAttributeError>(py)
                    || (formatter == Formatter::Time
                        && error.is_instance_of::<PyTypeError>(py)) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
}

/// A value formatted natively or by `django.utils.dateformat`.
pub enum Formatted<'py> {
    Native(String),
    Django(Bound<'py, PyAny>),
}

/// `django.utils.timezone.template_localtime`, applied by Django to the input
/// of filters registered with `expects_localtime=True`.
pub fn template_localtime<'py>(
    value: Bound<'py, PyAny>,
    use_tz: Option<bool>,
    cache: &mut DateCache,
) -> PyResult<Bound<'py, PyAny>> {
    let py = value.py();
    if is_tz_datetime(&value)?
        && !value
            .getattr_opt(pyo3::intern!(py, "convert_to_local_time"))?
            .map_or(Ok(true), |flag| flag.is_truthy())?
    {
        return Ok(value);
    }
    let Some(datetime) = plain_datetime(&value)? else {
        if value.is_instance_of::<PyDateTime>() {
            // Subclasses may define `convert_to_local_time`.
            return TEMPLATE_LOCALTIME
                .import(py, "django.utils.timezone", "template_localtime")?
                .call1((value, use_tz));
        }
        return Ok(value);
    };
    if datetime.get_tzinfo().is_none() {
        return Ok(value);
    }
    let use_tz = match use_tz {
        Some(use_tz) => use_tz,
        None => SETTINGS
            .import(py, "django.conf", "settings")?
            .getattr(pyo3::intern!(py, "USE_TZ"))?
            .is_truthy()?,
    };
    if !use_tz
        || value
            .call_method0(pyo3::intern!(py, "utcoffset"))?
            .is_none()
    {
        return Ok(value);
    }
    value.call_method1(
        pyo3::intern!(py, "astimezone"),
        (cache.current_timezone(py)?,),
    )
}

/// Django's `do_timezone`, behind the `localtime`, `utc` and `timezone`
/// filters.
///
/// Returns `Some(None)` where Django returns `""`, and `None` to call
/// Django's filter: subclasses, unusual time zone arguments, and errors.
pub fn convert_timezone<'py>(
    conversion: TzConversion,
    value: Option<&Content<'_, 'py>>,
    argument: Option<&Content<'_, 'py>>,
    py: Python<'py>,
    cache: &mut DateCache,
) -> PyResult<Option<Option<Bound<'py, PyAny>>>> {
    // Missing variables reach Django's filter as "", which isn't a datetime.
    let Some(Content::Py(value)) = value else {
        return Ok(Some(None));
    };
    let Ok(datetime) = value.cast_exact::<PyDateTime>() else {
        return Ok(match value.is_instance_of::<PyDateTime>() {
            true => None,
            false => Some(None),
        });
    };
    // `is_naive`, then `make_aware` with the default time zone.
    let Ok(offset) = value.call_method0(pyo3::intern!(py, "utcoffset")) else {
        return Ok(None);
    };
    let aware = if offset.is_none() {
        if datetime.get_tzinfo().is_some() {
            // An aware-looking value whose tzinfo has no offset.
            return Ok(None);
        }
        let default = GET_DEFAULT_TIMEZONE
            .import(py, "django.utils.timezone", "get_default_timezone")?
            .call0()?;
        let kwargs = PyDict::new(py);
        kwargs.set_item(pyo3::intern!(py, "tzinfo"), default)?;
        value.call_method(pyo3::intern!(py, "replace"), (), Some(&kwargs))?
    } else {
        value.clone()
    };
    let timezone = match conversion {
        TzConversion::Localtime => cache.current_timezone(py)?,
        TzConversion::Utc => UTC.import(py, "datetime", "UTC")?.clone(),
        TzConversion::Timezone => {
            let zone = match argument {
                Some(Content::String(name)) => zone_info(py, name.as_raw())?,
                Some(Content::Py(argument)) if argument.is_instance_of::<PyTzInfo>() => {
                    Some(argument.clone())
                }
                Some(Content::Py(argument)) if argument.is_instance_of::<PyString>() => {
                    zone_info(py, &argument.cast::<PyString>()?.to_cow()?)?
                }
                // Absent, None, numbers and other objects: Django returns "".
                _ => None,
            };
            match zone {
                Some(zone) => zone,
                None => return Ok(Some(None)),
            }
        }
    };
    let Ok(local) = aware.call_method1(pyo3::intern!(py, "astimezone"), (timezone,)) else {
        return Ok(None);
    };
    let local = local.cast::<PyDateTime>()?;
    // A `datetimeobject` without `fold`, as Django builds it.
    let result = TZ_DATETIME
        .import(py, "django.templatetags.tz", "datetimeobject")?
        .call1((
            local.get_year(),
            local.get_month(),
            local.get_day(),
            local.get_hour(),
            local.get_minute(),
            local.get_second(),
            local.get_microsecond(),
            local.get_tzinfo(),
        ))?;
    result.setattr(pyo3::intern!(py, "convert_to_local_time"), false)?;
    Ok(Some(Some(result)))
}

/// `zoneinfo.ZoneInfo(name)`, or `None` for an unknown zone. Other errors,
/// such as invalid keys, propagate as they do from Django's filter.
fn zone_info<'py>(py: Python<'py>, name: &str) -> PyResult<Option<Bound<'py, PyAny>>> {
    match ZONE_INFO.import(py, "zoneinfo", "ZoneInfo")?.call1((name,)) {
        Ok(zone) => Ok(Some(zone)),
        Err(error)
            if error.is_instance(
                py,
                ZONE_INFO_NOT_FOUND.import(py, "zoneinfo", "ZoneInfoNotFoundError")?,
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// A date, time or datetime as `render_value_in_context` prints it.
///
/// That is `localize(template_localtime(value))`, which formats it with
/// `DATETIME_FORMAT`, `DATE_FORMAT` or `TIME_FORMAT`. `None` for other values
/// and anything left to Django, such as subclasses and other tzinfo types.
pub fn localize_datetime(
    value: &Bound<'_, PyAny>,
    use_l10n: Option<bool>,
    use_tz: Option<bool>,
    cache: &mut DateCache,
) -> PyResult<Option<String>> {
    let Some((format_name, formatter)) = date_kind(value)? else {
        return Ok(None);
    };
    let value = template_localtime(value.clone(), use_tz, cache)?;
    format_localized(
        &value,
        format_name,
        formatter,
        cache,
        use_l10n.unwrap_or(true),
    )
}

/// `formats.localize(value, use_l10n=True)` for a date, time or datetime,
/// without converting to local time first, as the `localize` filter does.
pub fn localize_date_value(
    value: &Bound<'_, PyAny>,
    cache: &mut DateCache,
) -> PyResult<Option<String>> {
    let Some((format_name, formatter)) = date_kind(value)? else {
        return Ok(None);
    };
    format_localized(value, format_name, formatter, cache, true)
}

/// The format setting and formatter `localize` uses for a value.
fn date_kind(value: &Bound<'_, PyAny>) -> PyResult<Option<(&'static str, Formatter)>> {
    // `localize` checks `datetime` before `date`, its base class.
    Ok(if plain_datetime(value)?.is_some() {
        Some(("DATETIME_FORMAT", Formatter::Date))
    } else if value.is_exact_instance_of::<PyDate>() {
        Some(("DATE_FORMAT", Formatter::Date))
    } else if value.is_exact_instance_of::<PyTime>() {
        Some(("TIME_FORMAT", Formatter::Time))
    } else {
        None
    })
}

fn format_localized(
    value: &Bound<'_, PyAny>,
    format_name: &'static str,
    formatter: Formatter,
    cache: &mut DateCache,
    localized: bool,
) -> PyResult<Option<String>> {
    Ok(
        match cache.format(value, format_name, formatter, localized)? {
            Some(Formatted::Native(formatted)) => Some(formatted),
            Some(Formatted::Django(formatted)) => Some(formatted.str()?.to_cow()?.into_owned()),
            None => None,
        },
    )
}

#[derive(Clone, Copy)]
struct Date {
    year: i32,
    month: u8,
    day: u8,
}

#[derive(Clone, Copy)]
struct Time {
    hour: u8,
    minute: u8,
    second: u8,
    microsecond: u32,
}

impl Time {
    fn hour12(self) -> u8 {
        match self.hour % 12 {
            0 => 12,
            hour => hour,
        }
    }

    fn meridiem(self) -> Meridiem {
        if self.hour < 12 {
            Meridiem::Am
        } else {
            Meridiem::Pm
        }
    }
}

/// The fields of an exact `date`, `datetime` or `time` value.
#[derive(Clone, Copy)]
enum Fields {
    DateTime(Date, Time),
    Date(Date),
    Time(Time),
}

impl Fields {
    fn date(self) -> Option<Date> {
        match self {
            Self::DateTime(date, _) | Self::Date(date) => Some(date),
            Self::Time(_) => None,
        }
    }

    fn time(self) -> Option<Time> {
        match self {
            Self::DateTime(_, time) | Self::Time(time) => Some(time),
            Self::Date(_) => None,
        }
    }

    /// `None` for anything that might not behave like the built-in types.
    fn of(value: &Bound<'_, PyAny>) -> PyResult<Option<Self>> {
        let py = value.py();
        if let Some(datetime) = plain_datetime(value)? {
            // `TimeFormat.__init__` calls `utcoffset()` on any tzinfo, which other
            // implementations may not support.
            if let Some(tzinfo) = datetime.get_tzinfo() {
                let tzinfo_type = tzinfo.get_type();
                if !tzinfo_type.is(FIXED_OFFSET.import(py, "datetime", "timezone")?)
                    && !tzinfo_type.is(ZONE_INFO.import(py, "zoneinfo", "ZoneInfo")?)
                {
                    return Ok(None);
                }
            }
            let date = Date {
                year: datetime.get_year(),
                month: datetime.get_month(),
                day: datetime.get_day(),
            };
            let time = Time {
                hour: datetime.get_hour(),
                minute: datetime.get_minute(),
                second: datetime.get_second(),
                microsecond: datetime.get_microsecond(),
            };
            Ok(Some(Self::DateTime(date, time)))
        } else if let Ok(date) = value.cast_exact::<PyDate>() {
            Ok(Some(Self::Date(Date {
                year: date.get_year(),
                month: date.get_month(),
                day: date.get_day(),
            })))
        } else if let Ok(time) = value.cast_exact::<PyTime>() {
            Ok(Some(Self::Time(Time {
                hour: time.get_hour(),
                minute: time.get_minute(),
                second: time.get_second(),
                microsecond: time.get_microsecond(),
            })))
        } else {
            Ok(None)
        }
    }
}

/// What happened to one format specifier.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Specifier {
    /// Written to the output.
    Written,
    /// Not supported natively, so Django formats the whole value.
    Unsupported,
}

/// `Formatter.format`: specifiers not preceded by a backslash are replaced
/// and `\x` in the remaining text becomes `x` (except before a newline, which
/// the `.` in `re_escaped` does not match).
fn format_value(
    fields: Fields,
    value: &Bound<'_, PyAny>,
    format: &str,
    formatter: Formatter,
    names: &mut Names,
) -> PyResult<Option<String>> {
    let mut output = String::with_capacity(format.len() * 2);
    let mut zone = Zone::Unknown;
    let mut chars = format.chars().peekable();
    let mut previous = None;
    while let Some(character) = chars.next() {
        let escaped = previous == Some('\\');
        previous = Some(character);
        if escaped || !FORMAT_CHARS.contains(character) {
            if character == '\\'
                && let Some(next) = chars.next_if(|next| *next != '\n')
            {
                output.push(next);
                previous = Some(next);
            } else {
                output.push(character);
            }
            continue;
        }
        let specifier = if ZONE_CHARS.contains(character) {
            push_zone_specifier(character, fields, formatter, value, &mut zone, &mut output)?
        } else if TIME_CHARS.contains(character) {
            // Django raises TypeError for time specifiers on a plain date.
            match fields.time() {
                Some(time) => push_time_specifier(character, time, names, &mut output, value)?,
                None => Specifier::Unsupported,
            }
        } else {
            // `TimeFormat` and `time` values have no date specifiers.
            match (formatter, fields.date()) {
                (Formatter::Date, Some(date)) => {
                    push_date_specifier(character, date, names, &mut output, value)?
                }
                (Formatter::Date, None) | (Formatter::Time, _) => Specifier::Unsupported,
            }
        };
        if specifier == Specifier::Unsupported {
            return Ok(None);
        }
    }
    Ok(Some(output))
}

/// `TimeFormat.timezone`: the value's tzinfo, or the default timezone for a
/// naive value, unless the local time is ambiguous or imaginary there.
fn value_timezone<'py>(value: &Bound<'py, PyAny>) -> PyResult<Option<Bound<'py, PyAny>>> {
    let py = value.py();
    let datetime = value.cast::<PyDateTime>()?;
    let timezone = match datetime.get_tzinfo() {
        Some(tzinfo) => tzinfo.into_any(),
        None => GET_DEFAULT_TIMEZONE
            .import(py, "django.utils.timezone", "get_default_timezone")?
            .call0()?,
    };
    if timezone
        .get_type()
        .is(FIXED_OFFSET.import(py, "datetime", "timezone")?)
    {
        return Ok(Some(timezone));
    }
    let kwargs = PyDict::new(py);
    kwargs.set_item("fold", u8::from(!datetime.get_fold()))?;
    let flipped = value.call_method("replace", (), Some(&kwargs))?;
    let offset = timezone.call_method1("utcoffset", (value,))?;
    let flipped_offset = timezone.call_method1("utcoffset", (flipped,))?;
    Ok(offset.eq(flipped_offset)?.then_some(timezone))
}

/// A `timedelta` offset as `days * 86400 + seconds`, and whether it has
/// microseconds. `None` when the tzinfo returned something else.
fn offset_seconds(offset: &Bound<'_, PyAny>) -> Option<(i64, bool)> {
    let offset = offset.cast_exact::<PyDelta>().ok()?;
    let seconds = i64::from(offset.get_days()) * 86400 + i64::from(offset.get_seconds());
    Some((seconds, offset.get_microseconds() != 0))
}

/// Appends an offset as `+HHMM`, as `O` and `%z` write it.
fn push_offset(seconds: i64, output: &mut String) {
    let sign = if seconds < 0 { '-' } else { '+' };
    let seconds = seconds.unsigned_abs();
    push_fmt(
        output,
        format_args!("{sign}{:02}{:02}", seconds / 3600, (seconds / 60) % 60),
    );
}

/// [`value_timezone`] for the value being formatted, once it is needed.
enum Zone<'py> {
    Unknown,
    Known(Option<Bound<'py, PyAny>>),
}

/// Appends one specifier that depends on the timezone. `zone` caches
/// [`value_timezone`] for the value.
fn push_zone_specifier<'py>(
    specifier: char,
    fields: Fields,
    formatter: Formatter,
    value: &Bound<'py, PyAny>,
    zone: &mut Zone<'py>,
    output: &mut String,
) -> PyResult<Specifier> {
    let py = value.py();
    let timezone = match (fields, specifier) {
        // `TimeFormat` has no `I`, `r` or `U`.
        (_, 'I' | 'r' | 'U') if formatter == Formatter::Time => {
            return Ok(Specifier::Unsupported);
        }
        // Time specifiers raise TypeError for a date, and `r` and `U`
        // can't combine a time.
        (Fields::Date(_), 'e' | 'O' | 'T' | 'Z') | (Fields::Time(_), 'r' | 'U') => {
            return Ok(Specifier::Unsupported);
        }
        (Fields::Date(date), 'r') => {
            // Midnight in the default timezone.
            let timezone = GET_DEFAULT_TIMEZONE
                .import(py, "django.utils.timezone", "get_default_timezone")?
                .call0()?;
            let midnight = midnight(value)?;
            let offset = timezone.call_method1("utcoffset", (midnight,))?;
            let time = Time {
                hour: 0,
                minute: 0,
                second: 0,
                microsecond: 0,
            };
            return Ok(push_rfc5322(date, time, &offset, output));
        }
        (Fields::Date(_), 'U') => {
            let midnight = midnight(value)?;
            return push_timestamp(&midnight, output);
        }
        (Fields::DateTime(..), 'U') => return push_timestamp(value, output),
        // Django gives a date or time no timezone.
        (Fields::Date(_) | Fields::Time(_), _) => None,
        (Fields::DateTime(..), _) => {
            if matches!(zone, Zone::Unknown) {
                *zone = Zone::Known(value_timezone(value)?);
            }
            match zone {
                Zone::Known(timezone) => timezone.clone(),
                Zone::Unknown => None,
            }
        }
    };
    let Some(timezone) = timezone else {
        // Without a timezone these are empty, but `r` needs one for a naive value.
        if specifier == 'r' {
            let datetime = value.cast::<PyDateTime>()?;
            if datetime.get_tzinfo().is_none() {
                return Ok(Specifier::Unsupported);
            }
        } else {
            return Ok(Specifier::Written);
        }
        return Ok(push_datetime_rfc5322(
            fields,
            &value.call_method0("utcoffset")?,
            output,
        ));
    };
    match specifier {
        'e' => {
            let datetime = value.cast::<PyDateTime>()?;
            if datetime.get_tzinfo().is_some() {
                let name = value.call_method0("tzname")?;
                if name.is_truthy()? {
                    output.push_str(&name.str()?.to_cow()?);
                }
            }
        }
        'I' => output.push(if timezone.call_method1("dst", (value,))?.is_truthy()? {
            '1'
        } else {
            '0'
        }),
        'O' | 'Z' => {
            let offset = timezone.call_method1("utcoffset", (value,))?;
            let Some((seconds, _)) = offset_seconds(&offset) else {
                return Ok(Specifier::Unsupported);
            };
            if specifier == 'O' {
                push_offset(seconds, output);
            } else {
                push_fmt(output, format_args!("{seconds}"));
            }
        }
        'T' => output.push_str(&timezone.call_method1("tzname", (value,))?.str()?.to_cow()?),
        'r' => {
            // `make_aware` uses the value's timezone; an aware value keeps its own.
            let offset = match value.cast::<PyDateTime>()?.get_tzinfo() {
                Some(_) => value.call_method0("utcoffset")?,
                None => timezone.call_method1("utcoffset", (value,))?,
            };
            return Ok(push_datetime_rfc5322(fields, &offset, output));
        }
        _ => return Ok(Specifier::Unsupported),
    }
    Ok(Specifier::Written)
}

/// `datetime.combine(value, time.min)` for a date.
fn midnight<'py>(value: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    let py = value.py();
    let min = TIME_MIN.import(py, "datetime", "time")?.getattr("min")?;
    DATETIME_COMBINE
        .import(py, "datetime", "datetime")?
        .call_method1("combine", (value, min))
}

/// `int(value.timestamp())`.
fn push_timestamp(value: &Bound<'_, PyAny>, output: &mut String) -> PyResult<Specifier> {
    let timestamp: f64 = value.call_method0("timestamp")?.extract()?;
    #[allow(clippy::cast_possible_truncation)]
    push_fmt(output, format_args!("{}", timestamp.trunc() as i64));
    Ok(Specifier::Written)
}

fn push_datetime_rfc5322(
    fields: Fields,
    offset: &Bound<'_, PyAny>,
    output: &mut String,
) -> Specifier {
    let (Some(date), Some(time)) = (fields.date(), fields.time()) else {
        return Specifier::Unsupported;
    };
    push_rfc5322(date, time, offset, output)
}

/// `email.utils.format_datetime`, for offsets in whole minutes.
fn push_rfc5322(
    date: Date,
    time: Time,
    offset: &Bound<'_, PyAny>,
    output: &mut String,
) -> Specifier {
    const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let Some((seconds, false)) = offset_seconds(offset) else {
        return Specifier::Unsupported;
    };
    if seconds % 60 != 0 {
        return Specifier::Unsupported;
    }
    push_fmt(
        output,
        format_args!(
            "{}, {:02} {} {:04} {:02}:{:02}:{:02} ",
            WEEKDAYS[usize::from(weekday(date))],
            date.day,
            MONTHS[usize::from(date.month - 1)],
            date.year,
            time.hour,
            time.minute,
            time.second,
        ),
    );
    push_offset(seconds, output);
    Specifier::Written
}

/// Appends one `TimeFormat` specifier.
fn push_time_specifier(
    specifier: char,
    time: Time,
    names: &mut Names,
    output: &mut String,
    value: &Bound<'_, PyAny>,
) -> PyResult<Specifier> {
    let py = value.py();
    match specifier {
        'a' => output.push_str(names.get(py, Name::Meridiem(time.meridiem()))?),
        'A' => output.push_str(names.get(py, Name::MeridiemUpper(time.meridiem()))?),
        'f' => push_hour_minute(time, output),
        'g' => push_fmt(output, format_args!("{}", time.hour12())),
        'G' => push_fmt(output, format_args!("{}", time.hour)),
        'h' => push_fmt(output, format_args!("{:02}", time.hour12())),
        'H' => push_fmt(output, format_args!("{:02}", time.hour)),
        'i' => push_fmt(output, format_args!("{:02}", time.minute)),
        'P' => match (time.hour, time.minute) {
            (0, 0) => output.push_str(names.get(py, Name::Midnight)?),
            (12, 0) => output.push_str(names.get(py, Name::Noon)?),
            _ => {
                push_hour_minute(time, output);
                output.push(' ');
                output.push_str(names.get(py, Name::Meridiem(time.meridiem()))?);
            }
        },
        's' => push_fmt(output, format_args!("{:02}", time.second)),
        'u' => push_fmt(output, format_args!("{:06}", time.microsecond)),
        // e, O, T, Z depend on the timezone.
        _ => return Ok(Specifier::Unsupported),
    }
    Ok(Specifier::Written)
}

/// `TimeFormat.f`: 12-hour time with the minutes left off when zero.
fn push_hour_minute(time: Time, output: &mut String) {
    if time.minute == 0 {
        push_fmt(output, format_args!("{}", time.hour12()));
    } else {
        push_fmt(output, format_args!("{}:{:02}", time.hour12(), time.minute));
    }
}

/// Appends formatted text without an intermediate allocation.
fn push_fmt(output: &mut String, arguments: std::fmt::Arguments<'_>) {
    output
        .write_fmt(arguments)
        .expect("writing to a String cannot fail");
}

/// Appends one `DateFormat` specifier.
fn push_date_specifier(
    specifier: char,
    date: Date,
    names: &mut Names,
    output: &mut String,
    value: &Bound<'_, PyAny>,
) -> PyResult<Specifier> {
    let py = value.py();
    let Date { year, month, day } = date;
    match specifier {
        'b' => output.push_str(names.get(py, Name::MonthAbbr(month))?),
        'c' => output.push_str(&value.call_method0("isoformat")?.extract::<String>()?),
        'd' => push_fmt(output, format_args!("{day:02}")),
        'D' => output.push_str(names.get(py, Name::WeekdayAbbr(weekday(date)))?),
        'E' => output.push_str(names.get(py, Name::MonthAlt(month))?),
        'F' => output.push_str(names.get(py, Name::Month(month))?),
        'j' => push_fmt(output, format_args!("{day}")),
        'l' => output.push_str(names.get(py, Name::Weekday(weekday(date)))?),
        'L' => output.push_str(if is_leap(year) { "True" } else { "False" }),
        'm' => push_fmt(output, format_args!("{month:02}")),
        'M' => output.push_str(names.get(py, Name::MonthAbbrTitle(month))?),
        'n' => push_fmt(output, format_args!("{month}")),
        'N' => output.push_str(names.get(py, Name::MonthAp(month))?),
        'o' => push_fmt(output, format_args!("{}", iso_week(date).0)),
        'S' => output.push_str(match day {
            11..=13 => "th",
            _ => match day % 10 {
                1 => "st",
                2 => "nd",
                3 => "rd",
                _ => "th",
            },
        }),
        't' => push_fmt(output, format_args!("{}", days_in_month(year, month))),
        'w' => push_fmt(output, format_args!("{}", (weekday(date) + 1) % 7)),
        'W' => push_fmt(output, format_args!("{}", iso_week(date).1)),
        'y' => push_fmt(output, format_args!("{:02}", year % 100)),
        'Y' => push_fmt(output, format_args!("{year:04}")),
        'z' => push_fmt(output, format_args!("{}", day_of_year(date))),
        // I, r, U depend on the timezone.
        _ => return Ok(Specifier::Unsupported),
    }
    Ok(Specifier::Written)
}

fn is_leap(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn day_of_year(date: Date) -> u16 {
    (1..date.month)
        .map(|month| u16::from(days_in_month(date.year, month)))
        .sum::<u16>()
        + u16::from(date.day)
}

/// `date.weekday()`: Monday is 0.
fn weekday(date: Date) -> u8 {
    // Sakamoto's method, which counts from Sunday.
    const OFFSETS: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let year = if date.month < 3 {
        date.year - 1
    } else {
        date.year
    };
    let sunday_based = (year + year / 4 - year / 100
        + year / 400
        + OFFSETS[usize::from(date.month - 1)]
        + i32::from(date.day))
        % 7;
    u8::try_from((sunday_based + 6) % 7).expect("a weekday is between 0 and 6")
}

/// `date.isocalendar()[:2]`: the ISO year and week number.
fn iso_week(date: Date) -> (i32, u8) {
    let weeks_in = |year: i32| {
        let january_first = weekday(Date {
            year,
            month: 1,
            day: 1,
        });
        // Years starting on a Thursday, or leap years starting on a
        // Wednesday, have 53 weeks.
        if january_first == 3 || (january_first == 2 && is_leap(year)) {
            53
        } else {
            52
        }
    };
    let week = (i32::from(day_of_year(date)) - i32::from(weekday(date)) + 9) / 7;
    if week < 1 {
        (date.year - 1, weeks_in(date.year - 1))
    } else if week > i32::from(weeks_in(date.year)) {
        (date.year + 1, 1)
    } else {
        (
            date.year,
            u8::try_from(week).expect("an ISO week is between 1 and 53"),
        )
    }
}

/// Django's `date` and `time` filters with `expects_localtime=True` applied.
/// Formats natively where [`DateCache`] can
/// reproduce Django exactly and otherwise calls `django_filter`.
pub fn format_date<'t, 'py>(
    value: Content<'t, 'py>,
    format: Option<Content<'t, 'py>>,
    formatter: Formatter,
    django_filter: &Bound<'py, PyAny>,
    context: &mut Context,
) -> PyResult<Content<'t, 'py>> {
    let py = django_filter.py();
    // `if value in (None, ""): return ""`.
    if crate::render::filters::Blank::of(Some(&value)).is_some() {
        return Ok("".as_content());
    }
    let value = value.to_py(py);
    let value = template_localtime(value, context.use_tz, &mut context.date_cache.borrow_mut())?;
    format_localtime(value, format, formatter, django_filter, context)
}

/// [`format_date`] for a value already in the time zone to format it in.
pub fn format_localtime<'t, 'py>(
    value: Bound<'py, PyAny>,
    format: Option<Content<'t, 'py>>,
    formatter: Formatter,
    django_filter: &Bound<'py, PyAny>,
    context: &mut Context,
) -> PyResult<Content<'t, 'py>> {
    let py = django_filter.py();
    let name = format_name(format.as_ref(), formatter)?;
    // Django retries a failed format using the raw argument. A literal
    // beginning with a missing field fails identically on both attempts.
    // Keep custom objects, escaped literals and settings keys on their
    // normal paths. DateFormat propagates TypeError for dates with times.
    if let Some(first) = name.as_deref().and_then(|name| name.chars().next())
        && ((value.is_exact_instance_of::<PyString>()
            && ("aAfgGhHiPsu".contains(first)
                || (formatter == Formatter::Date && "YymndjFM".contains(first))))
            || (formatter == Formatter::Time
                && value.is_exact_instance_of::<PyDate>()
                && "aAfgGhHiPsu".contains(first)))
        && !name
            .as_deref()
            .is_some_and(|name| name.ends_with("_FORMAT"))
    {
        return Ok("".as_content());
    }
    if let Some(format_name) = name
        && let Some(formatted) =
            context
                .date_cache
                .borrow_mut()
                .format(&value, &format_name, formatter, true)?
    {
        return Ok(match formatted {
            Formatted::Native(formatted) => Content::String(match context.autoescape {
                false => ContentString::String(Cow::Owned(formatted)),
                true => ContentString::HtmlUnsafe(Cow::Owned(formatted)),
            }),
            Formatted::Django(formatted) => Content::Py(formatted),
        });
    }
    crate::fallbacks::record(
        "filter",
        match formatter {
            Formatter::Date => "date",
            Formatter::Time => "time",
        },
    );
    let formatted = match format {
        Some(format) => django_filter.call1((value, format.to_py(py)))?,
        None => django_filter.call1((value,))?,
    };
    Ok(Content::Py(formatted))
}

/// The name passed to `get_format(format or "DATE_FORMAT")`. `None` for
/// argument types that are left to Django.
fn format_name<'a>(
    format: Option<&'a Content<'_, '_>>,
    formatter: Formatter,
) -> PyResult<Option<Cow<'a, str>>> {
    let name = match format {
        None => Cow::Borrowed(""),
        Some(Content::String(format)) => Cow::Borrowed(format.as_raw().as_ref()),
        Some(Content::Py(format)) if format.is_none() => Cow::Borrowed(""),
        // A `SafeString`, such as a literal passed on by another filter, is
        // the same key to `get_format` and the same format string.
        Some(Content::Py(format))
            if format.is_exact_instance_of::<PyString>()
                || crate::render::filters::is_exact_safe_string(format)? =>
        {
            format.cast::<PyString>()?.to_cow()?
        }
        Some(Content::Py(_)) => return Ok(None),
        Some(Content::Float(_) | Content::Int(_) | Content::Bool(_)) => return Ok(None),
    };
    Ok(Some(match name.is_empty() {
        true => Cow::Borrowed(formatter.default_format()),
        false => name,
    }))
}
