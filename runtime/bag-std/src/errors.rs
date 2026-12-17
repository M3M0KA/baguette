//! Standard Baguette runtime error types re-exported in `bag_std::prelude`.

use std::fmt;

macro_rules! define_bag_error {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Debug, PartialEq, Eq)]
        pub struct $name {
            pub message: String,
        }

        impl $name {
            #[inline]
            pub fn new(message: impl Into<String>) -> Self {
                Self {
                    message: message.into(),
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.message)
            }
        }

        impl std::error::Error for $name {}
    };
}

define_bag_error!(IoError, "Runtime I/O error exposed to Baguette programs.");
define_bag_error!(
    ParseError,
    "Runtime parsing error (integers, floats, formats)."
);
define_bag_error!(JsonError, "JSON parsing or serialization error.");
define_bag_error!(NetError, "Networking / socket error.");
define_bag_error!(
    RegexError,
    "Regular expression compilation or matching error."
);
define_bag_error!(HttpError, "HTTP client or server error.");
define_bag_error!(ProcessError, "Subprocess spawning or execution error.");
define_bag_error!(CsvError, "CSV parsing or formatting error.");
define_bag_error!(TomlError, "TOML parsing error.");

impl From<std::io::Error> for IoError {
    fn from(err: std::io::Error) -> Self {
        Self {
            message: err.to_string(),
        }
    }
}

impl From<std::io::Error> for NetError {
    fn from(err: std::io::Error) -> Self {
        Self {
            message: err.to_string(),
        }
    }
}

impl From<std::io::Error> for ProcessError {
    fn from(err: std::io::Error) -> Self {
        Self {
            message: err.to_string(),
        }
    }
}
