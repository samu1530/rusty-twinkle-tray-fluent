use std::borrow::Cow;
use std::fmt::{Debug, Display, Formatter};
use std::num::{ParseFloatError, ParseIntError};
use std::panic::Location;
use std::str::ParseBoolError;

use betrayer::{ErrorSource, TrayError};
use windows::core::{Error, HRESULT};
use windows::Win32::Foundation::{NO_ERROR, WIN32_ERROR};
use crate::keys::ParseKeyCombinationError;

pub type Result<T> = std::result::Result<T, TracedError>;

/// Where an error was passed on first
pub struct Trace(Location<'static>);

impl Trace {
    #[track_caller]
    pub fn capture() -> Self {
        Self(*Location::caller())
    }
}

impl Display for Trace {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        Display::fmt(&self.0, f)
    }
}

enum InnerError {
    Win(Error),
    String(Cow<'static, str>),
    External(Box<dyn std::error::Error + 'static>)
}

pub struct TracedError {
    inner: InnerError,
    location: Trace
}

impl TracedError {
    pub fn message(&self) -> String {
        match &self.inner {
            InnerError::Win(err) => err.message().to_string_lossy(),
            InnerError::String(msg) => msg.clone().into_owned(),
            InnerError::External(msg) => msg.to_string()
        }
    }

    pub fn trace(&self) -> &Trace {
        &self.location
    }
}

impl Debug for TracedError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let mut debug = f.debug_struct("Error");

        match &self.inner {
            InnerError::Win(err) => debug
                .field("code", &err.code())
                .field("message", &err.message()),
            InnerError::String(msg) => debug.field("message", &FromDisplay(msg)),
            InnerError::External(err) => debug.field("message", &FromDisplay(err))
        };

        debug.field("location", &FromDisplay(&self.location));
        debug.finish()
    }
}

impl Display for TracedError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match &self.inner {
            InnerError::Win(inner) => Display::fmt(inner, f),
            InnerError::String(inner) => Display::fmt(inner, f),
            InnerError::External(inner) => Display::fmt(inner, f)
        }
    }
}

impl std::error::Error for TracedError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.inner {
            InnerError::Win(err) => Some(err),
            InnerError::String(_) => None,
            InnerError::External(err) => Some(err.as_ref())
        }
    }
}

impl From<&'static str> for TracedError {
    #[track_caller]
    fn from(value: &'static str) -> Self {
        Self {
            inner: InnerError::String(value.into()),
            location: Trace::capture()
        }
    }
}

impl From<String> for TracedError {
    #[track_caller]
    fn from(value: String) -> Self {
        Self {
            inner: InnerError::String(value.into()),
            location: Trace::capture()
        }
    }
}

impl From<Error> for TracedError {
    #[track_caller]
    fn from(value: Error) -> Self {
        Self {
            inner: InnerError::Win(value),
            location: Trace::capture()
        }
    }
}

impl From<ParseBoolError> for TracedError {
    #[track_caller]
    fn from(value: ParseBoolError) -> Self {
        Self {
            inner: InnerError::External(value.into()),
            location: Trace::capture()
        }
    }
}

impl From<ParseIntError> for TracedError {
    #[track_caller]
    fn from(value: ParseIntError) -> Self {
        Self {
            inner: InnerError::External(value.into()),
            location: Trace::capture()
        }
    }
}

impl From<ParseFloatError> for TracedError {
    #[track_caller]
    fn from(value: ParseFloatError) -> Self {
        Self {
            inner: InnerError::External(value.into()),
            location: Trace::capture()
        }
    }
}

impl From<ParseKeyCombinationError> for TracedError {
    #[track_caller]
    fn from(value: ParseKeyCombinationError) -> Self {
        Self {
            inner: InnerError::External(value.into()),
            location: Trace::capture()
        }
    }
}

impl From<TrayError> for TracedError {
    fn from(value: TrayError) -> Self {
        let inner = match value.source() {
            ErrorSource::Os(err) => {
                let code = HRESULT(err.code().0);
                InnerError::Win(Error::from(code))
            }
            ErrorSource::Custom(inner) => InnerError::String(inner.clone())
        };
        Self {
            inner,
            location: Trace(*value.location())
        }
    }
}

impl From<std::io::Error> for TracedError {
    #[track_caller]
    fn from(value: std::io::Error) -> Self {
        Self {
            inner: match value.raw_os_error() {
                None => InnerError::External(Box::new(value)),
                Some(raw) => InnerError::Win(Error::from(WIN32_ERROR(raw as _)))
            },
            location: Trace::capture()
        }
    }
}

struct FromDisplay<T>(pub T);

impl<T: Display> Debug for FromDisplay<T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        Display::fmt(&self.0, f)
    }
}

pub trait TracedResultEx<T> {
    fn to_win_result(self) -> windows::core::Result<T>;
}

impl<T> TracedResultEx<T> for Result<T> {
    fn to_win_result(self) -> windows::core::Result<T> {
        self.map_err(|err| {
            // Only a code makes it through, so keep the details in the log
            log::warn!("Error in a callback: {err:?}");
            match err.inner {
                InnerError::Win(err) => err,
                // Success on purpose: XAML may end the app over a failing handler
                _ => Error::from(NO_ERROR)
            }
        })
    }
}

pub trait WinOptionExt<T> {
    fn some(self) -> windows::core::Result<T>;
}

impl<T> WinOptionExt<T> for Option<T> {
    fn some(self) -> windows::core::Result<T> {
        self.ok_or(Error::from(NO_ERROR))
    }
}

#[macro_export]
macro_rules! win_assert {
    ($cond:expr) => {
        if !($cond) {
            Err(windows::core::Error::from(windows::Win32::Foundation::ERROR_ASSERTION_FAILURE))?;
        }
    };
}
