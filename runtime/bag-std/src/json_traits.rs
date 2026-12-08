//! Auto-derived JSON codec traits (`BagToJson` / `BagFromJson`) and primitive/container impls.
//!
//! Low-level string escaping and raw JSON container splitting live in [`crate::data`], which
//! Lane 4 (`lib-data`) upgrades to a full RFC 8259 engine while preserving these trait hooks.

use std::collections::HashMap;

use crate::data;
use crate::errors::JsonError;

/// Serializes a Baguette value into a JSON string.
pub trait BagToJson {
    fn to_json(&self) -> String;
}

/// Deserializes a Baguette value from a JSON string.
pub trait BagFromJson: Sized {
    fn from_json(s: &str) -> Result<Self, JsonError>;
}

/// Escapes a Rust `&str` as a quoted JSON string literal (`"..."`).
#[inline]
pub fn escape_json_string(s: &str) -> String {
    data::json_escape_string(s)
}

/// Parses a JSON object into a map of `field_name -> raw_json_value_slice`.
#[inline]
pub fn parse_json_object_fields(s: &str) -> Result<HashMap<String, String>, JsonError> {
    data::parse_json_object_raw(s)
}

/// Parses a JSON array into a list of raw JSON element slices.
#[inline]
pub fn parse_json_array_elements(s: &str) -> Result<Vec<String>, JsonError> {
    data::parse_json_array_raw(s)
}

/// Parses a JSON string literal into an unescaped Rust `String`.
#[inline]
pub fn parse_json_string(s: &str) -> Result<String, JsonError> {
    data::parse_json_string_raw(s)
}

// ---------------------------------------------------------------------------
// Primitive & standard container implementations
// ---------------------------------------------------------------------------

macro_rules! impl_int_json {
    ($($ty:ty),*) => {
        $(
            impl BagToJson for $ty {
                #[inline]
                fn to_json(&self) -> String {
                    self.to_string()
                }
            }

            impl BagFromJson for $ty {
                #[inline]
                fn from_json(s: &str) -> Result<Self, JsonError> {
                    s.trim()
                        .parse::<$ty>()
                        .map_err(|e| JsonError::new(format!("invalid integer `{}`: {e}", s.trim())))
                }
            }
        )*
    };
}

impl_int_json!(i8, i16, i32, i64, isize, u8, u16, u32, u64, usize);

impl BagToJson for f32 {
    #[inline]
    fn to_json(&self) -> String {
        if self.is_finite() {
            let s = self.to_string();
            if s.contains('.') || s.contains('e') || s.contains('E') {
                s
            } else {
                format!("{s}.0")
            }
        } else {
            "null".to_owned()
        }
    }
}

impl BagFromJson for f32 {
    #[inline]
    fn from_json(s: &str) -> Result<Self, JsonError> {
        s.trim()
            .parse::<f32>()
            .map_err(|e| JsonError::new(format!("invalid float `{}`: {e}", s.trim())))
    }
}

impl BagToJson for f64 {
    #[inline]
    fn to_json(&self) -> String {
        if self.is_finite() {
            let s = self.to_string();
            if s.contains('.') || s.contains('e') || s.contains('E') {
                s
            } else {
                format!("{s}.0")
            }
        } else {
            "null".to_owned()
        }
    }
}

impl BagFromJson for f64 {
    #[inline]
    fn from_json(s: &str) -> Result<Self, JsonError> {
        s.trim()
            .parse::<f64>()
            .map_err(|e| JsonError::new(format!("invalid float `{}`: {e}", s.trim())))
    }
}

impl BagToJson for bool {
    #[inline]
    fn to_json(&self) -> String {
        if *self {
            "true".to_owned()
        } else {
            "false".to_owned()
        }
    }
}

impl BagFromJson for bool {
    #[inline]
    fn from_json(s: &str) -> Result<Self, JsonError> {
        match s.trim() {
            "true" => Ok(true),
            "false" => Ok(false),
            other => Err(JsonError::new(format!("expected boolean, found `{other}`"))),
        }
    }
}

impl BagToJson for str {
    #[inline]
    fn to_json(&self) -> String {
        escape_json_string(self)
    }
}

impl BagToJson for String {
    #[inline]
    fn to_json(&self) -> String {
        escape_json_string(self)
    }
}

impl BagFromJson for String {
    #[inline]
    fn from_json(s: &str) -> Result<Self, JsonError> {
        parse_json_string(s)
    }
}

impl BagToJson for char {
    #[inline]
    fn to_json(&self) -> String {
        let mut buf = [0u8; 4];
        escape_json_string(self.encode_utf8(&mut buf))
    }
}

impl BagFromJson for char {
    fn from_json(s: &str) -> Result<Self, JsonError> {
        let decoded = parse_json_string(s)?;
        let mut chars = decoded.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) => Ok(c),
            _ => Err(JsonError::new(format!(
                "expected single-character JSON string, found `{decoded}`"
            ))),
        }
    }
}

impl<T: BagToJson + ?Sized> BagToJson for &T {
    #[inline]
    fn to_json(&self) -> String {
        (**self).to_json()
    }
}

impl<T: BagToJson> BagToJson for Box<T> {
    #[inline]
    fn to_json(&self) -> String {
        (**self).to_json()
    }
}

impl<T: BagFromJson> BagFromJson for Box<T> {
    #[inline]
    fn from_json(s: &str) -> Result<Self, JsonError> {
        T::from_json(s).map(Box::new)
    }
}

impl<T: BagToJson> BagToJson for Option<T> {
    fn to_json(&self) -> String {
        match self {
            Some(v) => v.to_json(),
            None => "null".to_owned(),
        }
    }
}

impl<T: BagFromJson> BagFromJson for Option<T> {
    fn from_json(s: &str) -> Result<Self, JsonError> {
        if s.trim() == "null" {
            Ok(None)
        } else {
            T::from_json(s).map(Some)
        }
    }
}

impl<T: BagToJson> BagToJson for Vec<T> {
    fn to_json(&self) -> String {
        let mut out = String::from("[");
        for (i, item) in self.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&item.to_json());
        }
        out.push(']');
        out
    }
}

impl<T: BagFromJson> BagFromJson for Vec<T> {
    fn from_json(s: &str) -> Result<Self, JsonError> {
        let elems = parse_json_array_elements(s)?;
        let mut out = Vec::with_capacity(elems.len());
        for raw in elems {
            out.push(T::from_json(&raw)?);
        }
        Ok(out)
    }
}

impl<V: BagToJson> BagToJson for HashMap<String, V> {
    fn to_json(&self) -> String {
        let mut keys: Vec<&String> = self.keys().collect();
        keys.sort();
        let mut out = String::from("{");
        for (i, k) in keys.into_iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&escape_json_string(k));
            out.push(':');
            out.push_str(&self[k].to_json());
        }
        out.push('}');
        out
    }
}

impl<V: BagFromJson> BagFromJson for HashMap<String, V> {
    fn from_json(s: &str) -> Result<Self, JsonError> {
        let fields = parse_json_object_fields(s)?;
        let mut out = HashMap::with_capacity(fields.len());
        for (k, raw_v) in fields {
            out.insert(k, V::from_json(&raw_v)?);
        }
        Ok(out)
    }
}
