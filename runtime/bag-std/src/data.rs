//! Lane 4 (`lib-data`) runtime module: `std.json`, `std.csv`, `std.toml`.
//!
//! Provides a full zero-dependency RFC 8259 JSON parser/serializer and `JsonValue` type,
//! RFC 4180 CSV parser/serializer, general TOML parser and `TomlValue` type, plus the
//! raw JSON helpers (`json_escape_string`, `parse_json_string_raw`, `parse_json_array_raw`,
//! `parse_json_object_raw`) powering [`crate::json_traits`] and auto-derived JSON codecs.

use std::collections::{BTreeMap, HashMap};
use std::fmt;

use crate::errors::{CsvError, JsonError, TomlError};
use crate::json_traits::{BagFromJson, BagToJson};

// ===========================================================================
// std.json — Full RFC 8259 JSON engine & JsonValue
// ===========================================================================

const MAX_JSON_DEPTH: usize = 256;

/// Dynamic JSON value exposed to Baguette programs as `std.json.JsonValue`.
#[derive(Clone, Debug, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Array(Vec<JsonValue>),
    Object(BTreeMap<String, JsonValue>),
}

impl JsonValue {
    /// Constructs a JSON `null` value.
    #[inline]
    pub fn null() -> Self {
        Self::Null
    }

    /// Constructs a JSON boolean value.
    #[inline]
    pub fn bool(b: bool) -> Self {
        Self::Bool(b)
    }

    /// Constructs a JSON integer value.
    #[inline]
    pub fn int(n: i64) -> Self {
        Self::Int(n)
    }

    /// Constructs a JSON floating-point value.
    #[inline]
    pub fn float(f: f64) -> Self {
        Self::Float(f)
    }

    /// Constructs a JSON string value.
    #[inline]
    pub fn str(s: &str) -> Self {
        Self::Str(s.to_owned())
    }

    /// Constructs a JSON array value.
    #[inline]
    pub fn array(items: Vec<JsonValue>) -> Self {
        Self::Array(items)
    }

    /// Constructs a JSON object value from a Baguette `Dict[str, JsonValue]`.
    #[inline]
    pub fn object(entries: HashMap<String, JsonValue>) -> Self {
        Self::Object(entries.into_iter().collect())
    }

    /// Returns `true` if this value is JSON `null`.
    #[inline]
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    /// Returns the inner boolean if this value is a JSON boolean.
    #[inline]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// Returns the inner `i64` if this value is a JSON integer.
    #[inline]
    pub fn as_int(&self) -> Option<i64> {
        match self {
            Self::Int(n) => Some(*n),
            _ => None,
        }
    }

    /// Returns the numeric value as `f64` if this value is a JSON number (int or float).
    #[inline]
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Float(f) => Some(*f),
            Self::Int(n) => Some(*n as f64),
            _ => None,
        }
    }

    /// Returns a cloned `String` if this value is a JSON string.
    #[inline]
    pub fn as_str(&self) -> Option<String> {
        match self {
            Self::Str(s) => Some(s.clone()),
            _ => None,
        }
    }

    /// Looks up a key in a JSON object, returning `None` if missing or not an object.
    #[inline]
    pub fn get(&self, key: &str) -> Option<JsonValue> {
        match self {
            Self::Object(map) => map.get(key).cloned(),
            _ => None,
        }
    }

    /// Looks up an element by index in a JSON array, returning `None` if out of bounds or not an array.
    #[inline]
    pub fn get_index(&self, idx: i32) -> Option<JsonValue> {
        let i = usize::try_from(idx).ok()?;
        match self {
            Self::Array(items) => items.get(i).cloned(),
            _ => None,
        }
    }

    /// Returns the length of a JSON array, object, or string (0 for other variants).
    #[inline]
    pub fn len(&self) -> i32 {
        match self {
            Self::Array(items) => items.len() as i32,
            Self::Object(map) => map.len() as i32,
            Self::Str(s) => s.len() as i32,
            _ => 0,
        }
    }

    /// Returns `true` if `len() == 0`.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns the sorted keys of a JSON object, or an empty list for non-objects.
    #[inline]
    pub fn keys(&self) -> Vec<String> {
        match self {
            Self::Object(map) => map.keys().cloned().collect(),
            _ => Vec::new(),
        }
    }

    /// Serializes this JSON value as compact RFC 8259 JSON.
    pub fn to_compact_string(&self) -> String {
        let mut out = String::new();
        self.write_compact(&mut out);
        out
    }

    /// Serializes this JSON value as 2-space-indented pretty JSON.
    pub fn to_pretty_string(&self) -> String {
        let mut out = String::new();
        self.write_pretty(&mut out, 0);
        out
    }

    fn write_compact(&self, out: &mut String) {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(true) => out.push_str("true"),
            Self::Bool(false) => out.push_str("false"),
            Self::Int(n) => out.push_str(&n.to_string()),
            Self::Float(f) => {
                if f.is_finite() {
                    let s = f.to_string();
                    if s.contains('.') || s.contains('e') || s.contains('E') {
                        out.push_str(&s);
                    } else {
                        out.push_str(&s);
                        out.push_str(".0");
                    }
                } else {
                    out.push_str("null");
                }
            }
            Self::Str(s) => out.push_str(&json_escape_string(s)),
            Self::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write_compact(out);
                }
                out.push(']');
            }
            Self::Object(map) => {
                out.push('{');
                for (i, (k, v)) in map.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&json_escape_string(k));
                    out.push(':');
                    v.write_compact(out);
                }
                out.push('}');
            }
        }
    }

    fn write_pretty(&self, out: &mut String, indent: usize) {
        match self {
            Self::Array(items) => {
                if items.is_empty() {
                    out.push_str("[]");
                    return;
                }
                out.push_str("[\n");
                let next_indent = indent + 2;
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(",\n");
                    }
                    push_spaces(out, next_indent);
                    item.write_pretty(out, next_indent);
                }
                out.push('\n');
                push_spaces(out, indent);
                out.push(']');
            }
            Self::Object(map) => {
                if map.is_empty() {
                    out.push_str("{}");
                    return;
                }
                out.push_str("{\n");
                let next_indent = indent + 2;
                for (i, (k, v)) in map.iter().enumerate() {
                    if i > 0 {
                        out.push_str(",\n");
                    }
                    push_spaces(out, next_indent);
                    out.push_str(&json_escape_string(k));
                    out.push_str(": ");
                    v.write_pretty(out, next_indent);
                }
                out.push('\n');
                push_spaces(out, indent);
                out.push('}');
            }
            _ => self.write_compact(out),
        }
    }
}

fn push_spaces(out: &mut String, count: usize) {
    for _ in 0..count {
        out.push(' ');
    }
}

impl fmt::Display for JsonValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_compact_string())
    }
}

impl BagToJson for JsonValue {
    #[inline]
    fn to_json(&self) -> String {
        self.to_compact_string()
    }
}

impl BagFromJson for JsonValue {
    #[inline]
    fn from_json(s: &str) -> Result<Self, JsonError> {
        json_parse(s)
    }
}

/// Parses an RFC 8259 JSON document into a [`JsonValue`].
pub fn json_parse(s: &str) -> Result<JsonValue, JsonError> {
    let mut parser = JsonParser::new(s);
    parser.skip_ws();
    let val = parser.parse_value(0)?;
    parser.skip_ws();
    if !parser.is_eof() {
        return Err(parser.err("unexpected trailing characters after JSON value"));
    }
    Ok(val)
}

/// Serializes a [`JsonValue`] to a compact JSON string.
#[inline]
pub fn json_stringify(v: &JsonValue) -> String {
    v.to_compact_string()
}

/// Serializes a [`JsonValue`] to a 2-space-indented pretty JSON string.
#[inline]
pub fn json_stringify_pretty(v: &JsonValue) -> String {
    v.to_pretty_string()
}

/// Escapes `s` as a JSON string literal surrounded by double quotes (RFC 8259).
pub fn json_escape_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Parses a JSON string literal (`"..."`) into an unescaped Rust `String` (RFC 8259).
pub fn parse_json_string_raw(s: &str) -> Result<String, JsonError> {
    let mut parser = JsonParser::new(s);
    parser.skip_ws();
    let decoded = parser.parse_string()?;
    parser.skip_ws();
    if !parser.is_eof() {
        return Err(parser.err("unexpected trailing characters after JSON string"));
    }
    Ok(decoded)
}

/// Splits a JSON array (`[...]`) into validated raw top-level JSON element slices (RFC 8259).
pub fn parse_json_array_raw(s: &str) -> Result<Vec<String>, JsonError> {
    let mut parser = JsonParser::new(s);
    parser.skip_ws();
    if parser.peek() != Some(b'[') {
        return Err(parser.err("expected `[` to start JSON array"));
    }
    parser.advance_ascii();
    parser.skip_ws();

    let mut elems = Vec::new();
    if parser.peek() == Some(b']') {
        parser.advance_ascii();
        parser.skip_ws();
        if !parser.is_eof() {
            return Err(parser.err("unexpected trailing characters after JSON array"));
        }
        return Ok(elems);
    }

    loop {
        parser.skip_ws();
        let start = parser.pos;
        let _ = parser.parse_value(1)?;
        let end = parser.pos;
        elems.push(parser.src[start..end].to_owned());

        parser.skip_ws();
        match parser.peek() {
            Some(b',') => {
                parser.advance_ascii();
                parser.skip_ws();
                if parser.peek() == Some(b']') {
                    return Err(parser.err("trailing comma in JSON array"));
                }
            }
            Some(b']') => {
                parser.advance_ascii();
                break;
            }
            Some(_) => return Err(parser.err("expected `,` or `]` in JSON array")),
            None => return Err(parser.err("unterminated JSON array")),
        }
    }

    parser.skip_ws();
    if !parser.is_eof() {
        return Err(parser.err("unexpected trailing characters after JSON array"));
    }
    Ok(elems)
}

/// Splits a JSON object (`{...}`) into a map of decoded key -> validated raw JSON value string.
pub fn parse_json_object_raw(s: &str) -> Result<HashMap<String, String>, JsonError> {
    let mut parser = JsonParser::new(s);
    parser.skip_ws();
    if parser.peek() != Some(b'{') {
        return Err(parser.err("expected `{` to start JSON object"));
    }
    parser.advance_ascii();
    parser.skip_ws();

    let mut out = HashMap::new();
    if parser.peek() == Some(b'}') {
        parser.advance_ascii();
        parser.skip_ws();
        if !parser.is_eof() {
            return Err(parser.err("unexpected trailing characters after JSON object"));
        }
        return Ok(out);
    }

    loop {
        parser.skip_ws();
        if parser.peek() != Some(b'"') {
            return Err(parser.err("expected quoted string key in JSON object"));
        }
        let key = parser.parse_string()?;
        parser.skip_ws();
        if parser.peek() != Some(b':') {
            return Err(parser.err(&format!("expected `:` after JSON key `{key}`")));
        }
        parser.advance_ascii();
        parser.skip_ws();

        let val_start = parser.pos;
        let _ = parser.parse_value(1)?;
        let val_end = parser.pos;
        out.insert(key, parser.src[val_start..val_end].to_owned());

        parser.skip_ws();
        match parser.peek() {
            Some(b',') => {
                parser.advance_ascii();
                parser.skip_ws();
                if parser.peek() == Some(b'}') {
                    return Err(parser.err("trailing comma in JSON object"));
                }
            }
            Some(b'}') => {
                parser.advance_ascii();
                break;
            }
            Some(_) => return Err(parser.err("expected `,` or `}` in JSON object")),
            None => return Err(parser.err("unterminated JSON object")),
        }
    }

    parser.skip_ws();
    if !parser.is_eof() {
        return Err(parser.err("unexpected trailing characters after JSON object"));
    }
    Ok(out)
}

struct JsonParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    line: usize,
    col: usize,
}

impl<'a> JsonParser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            line: 1,
            col: 1,
        }
    }

    #[inline]
    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    #[inline]
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    #[inline]
    fn advance_ascii(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        if b == b'\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(b)
    }

    fn next_char(&mut self) -> Option<char> {
        let ch = self.src[self.pos..].chars().next()?;
        self.pos += ch.len_utf8();
        if ch == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(ch)
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            match b {
                b' ' | b'\t' | b'\r' | b'\n' => {
                    self.advance_ascii();
                }
                _ => break,
            }
        }
    }

    fn err(&self, msg: &str) -> JsonError {
        JsonError::new(format!("JSON error at line {}, col {}: {msg}", self.line, self.col))
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, JsonError> {
        if depth > MAX_JSON_DEPTH {
            return Err(self.err("maximum JSON nesting depth exceeded"));
        }
        self.skip_ws();
        match self.peek() {
            Some(b'n') => self.parse_null(),
            Some(b't') | Some(b'f') => self.parse_bool(),
            Some(b'"') => self.parse_string().map(JsonValue::Str),
            Some(b'[') => self.parse_array(depth),
            Some(b'{') => self.parse_object(depth),
            Some(b'-') | Some(b'0'..=b'9') => self.parse_number(),
            Some(b) => Err(self.err(&format!("unexpected character `{}`", b as char))),
            None => Err(self.err("unexpected end of JSON input")),
        }
    }

    fn parse_null(&mut self) -> Result<JsonValue, JsonError> {
        if self.src[self.pos..].starts_with("null") {
            for _ in 0..4 {
                self.advance_ascii();
            }
            Ok(JsonValue::Null)
        } else {
            Err(self.err("expected `null`"))
        }
    }

    fn parse_bool(&mut self) -> Result<JsonValue, JsonError> {
        if self.src[self.pos..].starts_with("true") {
            for _ in 0..4 {
                self.advance_ascii();
            }
            Ok(JsonValue::Bool(true))
        } else if self.src[self.pos..].starts_with("false") {
            for _ in 0..5 {
                self.advance_ascii();
            }
            Ok(JsonValue::Bool(false))
        } else {
            Err(self.err("expected boolean literal `true` or `false`"))
        }
    }

    fn parse_string(&mut self) -> Result<String, JsonError> {
        if self.peek() != Some(b'"') {
            return Err(self.err("expected `\"` to start JSON string"));
        }
        self.advance_ascii();

        let mut out = String::new();
        while let Some(ch) = self.next_char() {
            match ch {
                '"' => return Ok(out),
                '\\' => {
                    let esc = self
                        .next_char()
                        .ok_or_else(|| self.err("unterminated escape sequence in JSON string"))?;
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\x08'),
                        'f' => out.push('\x0c'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let code = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                // High surrogate: must be followed by \uXXXX low surrogate.
                                if self.peek() != Some(b'\\') {
                                    return Err(self.err(
                                        "unpaired high surrogate in \\uXXXX escape (expected low surrogate)",
                                    ));
                                }
                                self.advance_ascii();
                                if self.peek() != Some(b'u') {
                                    return Err(self.err(
                                        "unpaired high surrogate in \\uXXXX escape (expected \\u low surrogate)",
                                    ));
                                }
                                self.advance_ascii();
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err(self.err(&format!(
                                        "invalid low surrogate \\u{low:04X} following high surrogate \\u{code:04X}"
                                    )));
                                }
                                let combined = 0x10000
                                    + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                let decoded = char::from_u32(combined).ok_or_else(|| {
                                    self.err(&format!(
                                        "invalid unicode scalar U+{combined:04X} from surrogate pair"
                                    ))
                                })?;
                                out.push(decoded);
                            } else if (0xDC00..=0xDFFF).contains(&code) {
                                return Err(self.err(&format!(
                                    "unexpected lone low surrogate \\u{code:04X} in JSON string"
                                )));
                            } else {
                                let decoded = char::from_u32(code as u32).ok_or_else(|| {
                                    self.err(&format!("invalid unicode scalar U+{code:04X}"))
                                })?;
                                out.push(decoded);
                            }
                        }
                        other => {
                            return Err(self.err(&format!(
                                "invalid escape sequence `\\{other}` in JSON string"
                            )));
                        }
                    }
                }
                c if (c as u32) < 0x20 => {
                    return Err(self.err(&format!(
                        "unescaped control character U+{:04X} in JSON string",
                        c as u32
                    )));
                }
                c => out.push(c),
            }
        }
        Err(self.err("unterminated JSON string"))
    }

    fn parse_hex4(&mut self) -> Result<u16, JsonError> {
        let mut val: u16 = 0;
        for _ in 0..4 {
            let b = self
                .advance_ascii()
                .ok_or_else(|| self.err("incomplete \\uXXXX escape in JSON string"))?;
            let digit = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => {
                    return Err(self.err(&format!(
                        "invalid hex digit `{}` in \\uXXXX escape",
                        b as char
                    )));
                }
            };
            val = (val << 4) | digit;
        }
        Ok(val)
    }

    fn parse_number(&mut self) -> Result<JsonValue, JsonError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.advance_ascii();
        }
        match self.peek() {
            Some(b'0') => {
                self.advance_ascii();
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(self.err("leading zeros are not allowed in JSON numbers"));
                }
            }
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.advance_ascii();
                }
            }
            _ => return Err(self.err("invalid JSON number")),
        }

        let mut is_float = false;
        if self.peek() == Some(b'.') {
            is_float = true;
            self.advance_ascii();
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.err("expected digit after decimal point in JSON number"));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.advance_ascii();
            }
        }

        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_float = true;
            self.advance_ascii();
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.advance_ascii();
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.err("expected digit in exponent of JSON number"));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.advance_ascii();
            }
        }

        let raw = &self.src[start..self.pos];
        if !is_float {
            if let Ok(n) = raw.parse::<i64>() {
                return Ok(JsonValue::Int(n));
            }
        }
        let f = raw
            .parse::<f64>()
            .map_err(|e| self.err(&format!("invalid JSON number `{raw}`: {e}")))?;
        if !f.is_finite() {
            return Err(self.err(&format!("JSON number `{raw}` overflows f64")));
        }
        Ok(JsonValue::Float(f))
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, JsonError> {
        self.advance_ascii(); // '['
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.advance_ascii();
            return Ok(JsonValue::Array(items));
        }
        loop {
            let val = self.parse_value(depth + 1)?;
            items.push(val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.advance_ascii();
                    self.skip_ws();
                    if self.peek() == Some(b']') {
                        return Err(self.err("trailing comma in JSON array"));
                    }
                }
                Some(b']') => {
                    self.advance_ascii();
                    return Ok(JsonValue::Array(items));
                }
                Some(_) => return Err(self.err("expected `,` or `]` in JSON array")),
                None => return Err(self.err("unterminated JSON array")),
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, JsonError> {
        self.advance_ascii(); // '{'
        self.skip_ws();
        let mut map = BTreeMap::new();
        if self.peek() == Some(b'}') {
            self.advance_ascii();
            return Ok(JsonValue::Object(map));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(self.err("expected quoted string key in JSON object"));
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(self.err(&format!("expected `:` after JSON key `{key}`")));
            }
            self.advance_ascii();
            let val = self.parse_value(depth + 1)?;
            map.insert(key, val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.advance_ascii();
                    self.skip_ws();
                    if self.peek() == Some(b'}') {
                        return Err(self.err("trailing comma in JSON object"));
                    }
                }
                Some(b'}') => {
                    self.advance_ascii();
                    return Ok(JsonValue::Object(map));
                }
                Some(_) => return Err(self.err("expected `,` or `}` in JSON object")),
                None => return Err(self.err("unterminated JSON object")),
            }
        }
    }
}

// ===========================================================================
// std.csv — RFC 4180 CSV parser & writer
// ===========================================================================

/// Parses RFC 4180 CSV text into rows of string fields.
///
/// Supports quoted fields with embedded commas, newlines, and `""` quote escapes,
/// as well as both CRLF (`\r\n`) and LF (`\n`) line endings.
pub fn csv_parse(text: &str) -> Result<Vec<Vec<String>>, CsvError> {
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let bytes = text.as_bytes();
    let mut pos = 0usize;
    let mut line = 1usize;
    let mut col = 1usize;
    let mut rows: Vec<Vec<String>> = Vec::new();

    while pos < bytes.len() {
        let mut row: Vec<String> = Vec::new();
        loop {
            if pos < bytes.len() && bytes[pos] == b'"' {
                // Quoted field
                pos += 1;
                col += 1;
                let mut field = String::new();
                let mut closed = false;
                while pos < bytes.len() {
                    let ch = text[pos..].chars().next().unwrap();
                    pos += ch.len_utf8();
                    if ch == '"' {
                        if pos < bytes.len() && bytes[pos] == b'"' {
                            pos += 1;
                            col += 2;
                            field.push('"');
                        } else {
                            col += 1;
                            closed = true;
                            break;
                        }
                    } else {
                        if ch == '\n' {
                            line += 1;
                            col = 1;
                        } else {
                            col += 1;
                        }
                        field.push(ch);
                    }
                }
                if !closed {
                    return Err(CsvError::new(format!(
                        "CSV error at line {line}, col {col}: unterminated quoted field"
                    )));
                }
                row.push(field);

                if pos >= bytes.len() {
                    break;
                }
                match bytes[pos] {
                    b',' => {
                        pos += 1;
                        col += 1;
                        // Continue to next field (even if at EOL/EOF -> trailing empty field)
                    }
                    b'\r' => {
                        pos += 1;
                        if pos < bytes.len() && bytes[pos] == b'\n' {
                            pos += 1;
                        }
                        line += 1;
                        col = 1;
                        break;
                    }
                    b'\n' => {
                        pos += 1;
                        line += 1;
                        col = 1;
                        break;
                    }
                    other => {
                        return Err(CsvError::new(format!(
                            "CSV error at line {line}, col {col}: unexpected character `{}` after closing quote",
                            other as char
                        )));
                    }
                }
            } else {
                // Unquoted field
                let start = pos;
                while pos < bytes.len() {
                    match bytes[pos] {
                        b',' | b'\r' | b'\n' => break,
                        b'"' => {
                            return Err(CsvError::new(format!(
                                "CSV error at line {line}, col {col}: unexpected `\"` in unquoted field"
                            )));
                        }
                        _ => {
                            let ch = text[pos..].chars().next().unwrap();
                            pos += ch.len_utf8();
                            col += 1;
                        }
                    }
                }
                row.push(text[start..pos].to_owned());

                if pos >= bytes.len() {
                    break;
                }
                match bytes[pos] {
                    b',' => {
                        pos += 1;
                        col += 1;
                    }
                    b'\r' => {
                        pos += 1;
                        if pos < bytes.len() && bytes[pos] == b'\n' {
                            pos += 1;
                        }
                        line += 1;
                        col = 1;
                        break;
                    }
                    b'\n' => {
                        pos += 1;
                        line += 1;
                        col = 1;
                        break;
                    }
                    _ => unreachable!(),
                }
            }
        }
        rows.push(row);
    }

    Ok(rows)
}

/// Parses CSV text using the first row as column headers, returning a list of dictionaries.
pub fn csv_parse_with_header(text: &str) -> Result<Vec<HashMap<String, String>>, CsvError> {
    let rows = csv_parse(text)?;
    let mut iter = rows.into_iter();
    let Some(headers) = iter.next() else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for row in iter {
        let mut record = HashMap::with_capacity(headers.len());
        for (i, header) in headers.iter().enumerate() {
            let val = row.get(i).cloned().unwrap_or_default();
            record.insert(header.clone(), val);
        }
        out.push(record);
    }
    Ok(out)
}

/// Formats rows of string fields into RFC 4180 CSV text (quoting fields when required).
pub fn csv_stringify(rows: &[Vec<String>]) -> String {
    let mut out = String::new();
    for (r_idx, row) in rows.iter().enumerate() {
        if r_idx > 0 {
            out.push('\n');
        }
        for (c_idx, field) in row.iter().enumerate() {
            if c_idx > 0 {
                out.push(',');
            }
            if field.contains([',', '"', '\n', '\r']) {
                out.push('"');
                for ch in field.chars() {
                    if ch == '"' {
                        out.push_str("\"\"");
                    } else {
                        out.push(ch);
                    }
                }
                out.push('"');
            } else {
                out.push_str(field);
            }
        }
    }
    out
}

// ===========================================================================
// std.toml — General TOML parser & TomlValue
// ===========================================================================

/// Dynamic TOML value exposed to Baguette programs as `std.toml.TomlValue`.
#[derive(Clone, Debug, PartialEq)]
pub enum TomlValue {
    Str(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    Array(Vec<TomlValue>),
    Table(BTreeMap<String, TomlValue>),
}

impl TomlValue {
    /// Looks up a direct child key in a TOML table.
    #[inline]
    pub fn get(&self, key: &str) -> Option<TomlValue> {
        match self {
            Self::Table(map) => map.get(key).cloned(),
            _ => None,
        }
    }

    /// Traverses a dotted key path (e.g. `"database.host"`) through nested TOML tables.
    pub fn get_path(&self, dotted: &str) -> Option<TomlValue> {
        if dotted.is_empty() {
            return None;
        }
        let mut cur = self;
        for part in dotted.split('.') {
            match cur {
                Self::Table(map) => {
                    cur = map.get(part)?;
                }
                _ => return None,
            }
        }
        Some(cur.clone())
    }

    /// Returns the inner string if this value is a TOML string.
    #[inline]
    pub fn as_str(&self) -> Option<String> {
        match self {
            Self::Str(s) => Some(s.clone()),
            _ => None,
        }
    }

    /// Returns the inner integer if this value is a TOML integer.
    #[inline]
    pub fn as_int(&self) -> Option<i64> {
        match self {
            Self::Int(n) => Some(*n),
            _ => None,
        }
    }

    /// Returns the numeric value as `f64` if this value is a TOML float or integer.
    #[inline]
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Float(f) => Some(*f),
            Self::Int(n) => Some(*n as f64),
            _ => None,
        }
    }

    /// Returns the inner boolean if this value is a TOML boolean.
    #[inline]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// Returns a cloned `Vec<TomlValue>` if this value is a TOML array.
    #[inline]
    pub fn as_array(&self) -> Option<Vec<TomlValue>> {
        match self {
            Self::Array(items) => Some(items.clone()),
            _ => None,
        }
    }

    /// Returns the sorted keys of a TOML table, or an empty list for non-tables.
    #[inline]
    pub fn keys(&self) -> Vec<String> {
        match self {
            Self::Table(map) => map.keys().cloned().collect(),
            _ => Vec::new(),
        }
    }
}

/// Parses a TOML document into a root [`TomlValue::Table`].
pub fn toml_parse(text: &str) -> Result<TomlValue, TomlError> {
    let mut parser = TomlParser::new(text);
    parser.parse_document()
}

struct TomlParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    line: usize,
    col: usize,
}

impl<'a> TomlParser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            line: 1,
            col: 1,
        }
    }

    #[inline]
    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    #[inline]
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    #[inline]
    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    #[inline]
    fn advance_ascii(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        if b == b'\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(b)
    }

    fn next_char(&mut self) -> Option<char> {
        let ch = self.src[self.pos..].chars().next()?;
        self.pos += ch.len_utf8();
        if ch == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(ch)
    }

    fn err(&self, msg: &str) -> TomlError {
        TomlError::new(format!("TOML error at line {}, col {}: {msg}", self.line, self.col))
    }

    fn skip_inline_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t')) {
            self.advance_ascii();
        }
    }

    fn skip_comment(&mut self) {
        if self.peek() == Some(b'#') {
            while let Some(b) = self.peek() {
                if b == b'\n' {
                    break;
                }
                self.next_char();
            }
        }
    }

    fn skip_ws_and_comments(&mut self) {
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\r' | b'\n') => {
                    self.advance_ascii();
                }
                Some(b'#') => {
                    self.skip_comment();
                }
                _ => break,
            }
        }
    }

    fn expect_eol_or_eof(&mut self) -> Result<(), TomlError> {
        self.skip_inline_ws();
        self.skip_comment();
        match self.peek() {
            None => Ok(()),
            Some(b'\n') => {
                self.advance_ascii();
                Ok(())
            }
            Some(b'\r') => {
                self.advance_ascii();
                if self.peek() == Some(b'\n') {
                    self.advance_ascii();
                }
                Ok(())
            }
            Some(b) => Err(self.err(&format!("expected newline or EOF, found `{}`", b as char))),
        }
    }

    fn parse_document(&mut self) -> Result<TomlValue, TomlError> {
        let mut root: BTreeMap<String, TomlValue> = BTreeMap::new();
        let mut current_path: Vec<String> = Vec::new();
        let mut in_array_table = false;

        loop {
            self.skip_ws_and_comments();
            if self.is_eof() {
                break;
            }
            if self.peek() == Some(b'[') {
                if self.peek_at(1) == Some(b'[') {
                    // [[array.of.tables]]
                    self.advance_ascii();
                    self.advance_ascii();
                    let path = self.parse_key_path()?;
                    self.skip_inline_ws();
                    if self.peek() != Some(b']') || self.peek_at(1) != Some(b']') {
                        return Err(self.err("expected `]]` to close array-of-tables header"));
                    }
                    self.advance_ascii();
                    self.advance_ascii();
                    self.expect_eol_or_eof()?;
                    ensure_array_table_entry(&mut root, &path, self.line, self.col)?;
                    current_path = path;
                    in_array_table = true;
                } else {
                    // [table.path]
                    self.advance_ascii();
                    let path = self.parse_key_path()?;
                    self.skip_inline_ws();
                    if self.peek() != Some(b']') {
                        return Err(self.err("expected `]` to close table header"));
                    }
                    self.advance_ascii();
                    self.expect_eol_or_eof()?;
                    ensure_table_path(&mut root, &path, self.line, self.col)?;
                    current_path = path;
                    in_array_table = false;
                }
            } else {
                let key_path = self.parse_key_path()?;
                self.skip_inline_ws();
                if self.peek() != Some(b'=') {
                    return Err(self.err("expected `=` after key"));
                }
                self.advance_ascii();
                self.skip_inline_ws();
                let value = self.parse_value()?;
                self.expect_eol_or_eof()?;

                let target = if in_array_table {
                    get_last_array_table_mut(&mut root, &current_path, self.line, self.col)?
                } else {
                    ensure_table_path(&mut root, &current_path, self.line, self.col)?
                };
                insert_dotted_key(target, &key_path, value, self.line, self.col)?;
            }
        }

        Ok(TomlValue::Table(root))
    }

    fn parse_key_path(&mut self) -> Result<Vec<String>, TomlError> {
        let mut parts = Vec::new();
        loop {
            self.skip_inline_ws();
            parts.push(self.parse_single_key()?);
            self.skip_inline_ws();
            if self.peek() == Some(b'.') {
                self.advance_ascii();
            } else {
                break;
            }
        }
        Ok(parts)
    }

    fn parse_single_key(&mut self) -> Result<String, TomlError> {
        match self.peek() {
            Some(b'"') => self.parse_basic_string(),
            Some(b'\'') => self.parse_literal_string(),
            Some(b) if is_bare_key_byte(b) => {
                let start = self.pos;
                while let Some(c) = self.peek() {
                    if is_bare_key_byte(c) {
                        self.advance_ascii();
                    } else {
                        break;
                    }
                }
                Ok(self.src[start..self.pos].to_owned())
            }
            Some(b) => Err(self.err(&format!("invalid key character `{}`", b as char))),
            None => Err(self.err("unexpected end of input while parsing key")),
        }
    }

    fn parse_value(&mut self) -> Result<TomlValue, TomlError> {
        self.skip_inline_ws();
        match self.peek() {
            Some(b'"') => {
                if self.peek_at(1) == Some(b'"') && self.peek_at(2) == Some(b'"') {
                    self.parse_multiline_basic_string().map(TomlValue::Str)
                } else {
                    self.parse_basic_string().map(TomlValue::Str)
                }
            }
            Some(b'\'') => {
                if self.peek_at(1) == Some(b'\'') && self.peek_at(2) == Some(b'\'') {
                    self.parse_multiline_literal_string().map(TomlValue::Str)
                } else {
                    self.parse_literal_string().map(TomlValue::Str)
                }
            }
            Some(b'[') => self.parse_array(),
            Some(b'{') => self.parse_inline_table(),
            Some(b't') if self.src[self.pos..].starts_with("true") && is_toml_delim(self.peek_at(4)) => {
                for _ in 0..4 {
                    self.advance_ascii();
                }
                Ok(TomlValue::Bool(true))
            }
            Some(b'f') if self.src[self.pos..].starts_with("false") && is_toml_delim(self.peek_at(5)) => {
                for _ in 0..5 {
                    self.advance_ascii();
                }
                Ok(TomlValue::Bool(false))
            }
            Some(b'+' | b'-' | b'0'..=b'9' | b'i' | b'n') => self.parse_number(),
            Some(b) => Err(self.err(&format!("unexpected character `{}` in value", b as char))),
            None => Err(self.err("unexpected end of input while parsing value")),
        }
    }

    fn parse_basic_string(&mut self) -> Result<String, TomlError> {
        self.advance_ascii(); // '"'
        let mut out = String::new();
        while let Some(ch) = self.next_char() {
            match ch {
                '"' => return Ok(out),
                '\n' | '\r' => {
                    return Err(self.err("unterminated basic string before newline"));
                }
                '\\' => {
                    let escaped = self.parse_toml_escape()?;
                    out.push(escaped);
                }
                c => out.push(c),
            }
        }
        Err(self.err("unterminated basic string"))
    }

    fn parse_multiline_basic_string(&mut self) -> Result<String, TomlError> {
        for _ in 0..3 {
            self.advance_ascii();
        }
        // Trim immediate newline after opening delimiter per TOML spec.
        if self.peek() == Some(b'\r') && self.peek_at(1) == Some(b'\n') {
            self.advance_ascii();
            self.advance_ascii();
        } else if self.peek() == Some(b'\n') {
            self.advance_ascii();
        }
        let mut out = String::new();
        while !self.is_eof() {
            if self.peek() == Some(b'"')
                && self.peek_at(1) == Some(b'"')
                && self.peek_at(2) == Some(b'"')
            {
                for _ in 0..3 {
                    self.advance_ascii();
                }
                return Ok(out);
            }
            let ch = self.next_char().unwrap();
            if ch == '\\' {
                if matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
                    while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
                        self.advance_ascii();
                    }
                } else {
                    out.push(self.parse_toml_escape()?);
                }
            } else {
                out.push(ch);
            }
        }
        Err(self.err("unterminated multiline basic string"))
    }

    fn parse_toml_escape(&mut self) -> Result<char, TomlError> {
        let esc = self
            .next_char()
            .ok_or_else(|| self.err("unterminated escape sequence"))?;
        match esc {
            'b' => Ok('\x08'),
            't' => Ok('\t'),
            'n' => Ok('\n'),
            'f' => Ok('\x0c'),
            'r' => Ok('\r'),
            '"' => Ok('"'),
            '\\' => Ok('\\'),
            'u' => self.parse_toml_unicode_escape(4),
            'U' => self.parse_toml_unicode_escape(8),
            other => Err(self.err(&format!("invalid escape sequence `\\{other}`"))),
        }
    }

    fn parse_toml_unicode_escape(&mut self, digits: usize) -> Result<char, TomlError> {
        let mut val: u32 = 0;
        for _ in 0..digits {
            let b = self
                .advance_ascii()
                .ok_or_else(|| self.err("incomplete unicode escape"))?;
            let d = match b {
                b'0'..=b'9' => (b - b'0') as u32,
                b'a'..=b'f' => (b - b'a' + 10) as u32,
                b'A'..=b'F' => (b - b'A' + 10) as u32,
                _ => {
                    return Err(self.err(&format!(
                        "invalid hex digit `{}` in unicode escape",
                        b as char
                    )));
                }
            };
            val = (val << 4) | d;
        }
        char::from_u32(val)
            .ok_or_else(|| self.err(&format!("invalid unicode scalar U+{val:04X}")))
    }

    fn parse_literal_string(&mut self) -> Result<String, TomlError> {
        self.advance_ascii(); // '\''
        let mut out = String::new();
        while let Some(ch) = self.next_char() {
            match ch {
                '\'' => return Ok(out),
                '\n' | '\r' => {
                    return Err(self.err("unterminated literal string before newline"));
                }
                c => out.push(c),
            }
        }
        Err(self.err("unterminated literal string"))
    }

    fn parse_multiline_literal_string(&mut self) -> Result<String, TomlError> {
        for _ in 0..3 {
            self.advance_ascii();
        }
        if self.peek() == Some(b'\r') && self.peek_at(1) == Some(b'\n') {
            self.advance_ascii();
            self.advance_ascii();
        } else if self.peek() == Some(b'\n') {
            self.advance_ascii();
        }
        let mut out = String::new();
        while !self.is_eof() {
            if self.peek() == Some(b'\'')
                && self.peek_at(1) == Some(b'\'')
                && self.peek_at(2) == Some(b'\'')
            {
                for _ in 0..3 {
                    self.advance_ascii();
                }
                return Ok(out);
            }
            out.push(self.next_char().unwrap());
        }
        Err(self.err("unterminated multiline literal string"))
    }

    fn parse_number(&mut self) -> Result<TomlValue, TomlError> {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if is_toml_delim(Some(b)) {
                break;
            }
            self.advance_ascii();
        }
        let raw = &self.src[start..self.pos];
        if raw.is_empty() {
            return Err(self.err("expected number"));
        }

        // Special float literals
        match raw {
            "inf" | "+inf" => return Ok(TomlValue::Float(f64::INFINITY)),
            "-inf" => return Ok(TomlValue::Float(f64::NEG_INFINITY)),
            "nan" | "+nan" | "-nan" => return Ok(TomlValue::Float(f64::NAN)),
            _ => {}
        }

        // Prefixed integer bases (0x, 0o, 0b)
        if let Some(hex) = raw.strip_prefix("0x") {
            let cleaned = strip_toml_underscores(hex, self.line, self.col)?;
            let n = i64::from_str_radix(&cleaned, 16)
                .map_err(|e| self.err(&format!("invalid hex integer `{raw}`: {e}")))?;
            return Ok(TomlValue::Int(n));
        }
        if let Some(oct) = raw.strip_prefix("0o") {
            let cleaned = strip_toml_underscores(oct, self.line, self.col)?;
            let n = i64::from_str_radix(&cleaned, 8)
                .map_err(|e| self.err(&format!("invalid octal integer `{raw}`: {e}")))?;
            return Ok(TomlValue::Int(n));
        }
        if let Some(bin) = raw.strip_prefix("0b") {
            let cleaned = strip_toml_underscores(bin, self.line, self.col)?;
            let n = i64::from_str_radix(&cleaned, 2)
                .map_err(|e| self.err(&format!("invalid binary integer `{raw}`: {e}")))?;
            return Ok(TomlValue::Int(n));
        }

        let cleaned = strip_toml_underscores(raw, self.line, self.col)?;
        if cleaned.contains('.') || cleaned.contains('e') || cleaned.contains('E') {
            let f = cleaned
                .parse::<f64>()
                .map_err(|e| self.err(&format!("invalid float `{raw}`: {e}")))?;
            Ok(TomlValue::Float(f))
        } else {
            let n = cleaned
                .parse::<i64>()
                .map_err(|e| self.err(&format!("invalid integer `{raw}`: {e}")))?;
            Ok(TomlValue::Int(n))
        }
    }

    fn parse_array(&mut self) -> Result<TomlValue, TomlError> {
        self.advance_ascii(); // '['
        let mut items = Vec::new();
        loop {
            self.skip_ws_and_comments();
            if self.peek() == Some(b']') {
                self.advance_ascii();
                return Ok(TomlValue::Array(items));
            }
            let val = self.parse_value()?;
            items.push(val);
            self.skip_ws_and_comments();
            match self.peek() {
                Some(b',') => {
                    self.advance_ascii();
                }
                Some(b']') => {
                    self.advance_ascii();
                    return Ok(TomlValue::Array(items));
                }
                Some(_) => return Err(self.err("expected `,` or `]` in TOML array")),
                None => return Err(self.err("unterminated TOML array")),
            }
        }
    }

    fn parse_inline_table(&mut self) -> Result<TomlValue, TomlError> {
        self.advance_ascii(); // '{'
        let mut table: BTreeMap<String, TomlValue> = BTreeMap::new();
        self.skip_inline_ws();
        if self.peek() == Some(b'}') {
            self.advance_ascii();
            return Ok(TomlValue::Table(table));
        }
        loop {
            self.skip_inline_ws();
            let key_path = self.parse_key_path()?;
            self.skip_inline_ws();
            if self.peek() != Some(b'=') {
                return Err(self.err("expected `=` in inline table"));
            }
            self.advance_ascii();
            self.skip_inline_ws();
            let val = self.parse_value()?;
            insert_dotted_key(&mut table, &key_path, val, self.line, self.col)?;
            self.skip_inline_ws();
            match self.peek() {
                Some(b',') => {
                    self.advance_ascii();
                }
                Some(b'}') => {
                    self.advance_ascii();
                    return Ok(TomlValue::Table(table));
                }
                Some(_) => return Err(self.err("expected `,` or `}` in inline table")),
                None => return Err(self.err("unterminated inline table")),
            }
        }
    }
}

fn is_bare_key_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn is_toml_delim(b: Option<u8>) -> bool {
    matches!(
        b,
        None | Some(b' ' | b'\t' | b'\r' | b'\n' | b',' | b']' | b'}' | b'#')
    )
}

fn strip_toml_underscores(raw: &str, line: usize, col: usize) -> Result<String, TomlError> {
    if raw.starts_with('_') || raw.ends_with('_') || raw.contains("__") {
        return Err(TomlError::new(format!(
            "TOML error at line {line}, col {col}: invalid underscore placement in `{raw}`"
        )));
    }
    Ok(raw.replace('_', ""))
}

fn ensure_table_path<'a>(
    root: &'a mut BTreeMap<String, TomlValue>,
    path: &[String],
    line: usize,
    col: usize,
) -> Result<&'a mut BTreeMap<String, TomlValue>, TomlError> {
    let mut cur = root;
    for seg in path {
        let entry = cur
            .entry(seg.clone())
            .or_insert_with(|| TomlValue::Table(BTreeMap::new()));
        match entry {
            TomlValue::Table(sub) => {
                cur = sub;
            }
            TomlValue::Array(arr) => match arr.last_mut() {
                Some(TomlValue::Table(sub)) => cur = sub,
                _ => {
                    return Err(TomlError::new(format!(
                        "TOML error at line {line}, col {col}: key `{seg}` is not a table"
                    )));
                }
            },
            _ => {
                return Err(TomlError::new(format!(
                    "TOML error at line {line}, col {col}: key `{seg}` already defined as non-table"
                )));
            }
        }
    }
    Ok(cur)
}

fn ensure_array_table_entry(
    root: &mut BTreeMap<String, TomlValue>,
    path: &[String],
    line: usize,
    col: usize,
) -> Result<(), TomlError> {
    if path.is_empty() {
        return Err(TomlError::new(format!(
            "TOML error at line {line}, col {col}: empty array-of-tables header"
        )));
    }
    let parent = ensure_table_path(root, &path[..path.len() - 1], line, col)?;
    let last = &path[path.len() - 1];
    let entry = parent
        .entry(last.clone())
        .or_insert_with(|| TomlValue::Array(Vec::new()));
    match entry {
        TomlValue::Array(arr) => {
            arr.push(TomlValue::Table(BTreeMap::new()));
            Ok(())
        }
        _ => Err(TomlError::new(format!(
            "TOML error at line {line}, col {col}: key `{last}` is not an array of tables"
        ))),
    }
}

fn get_last_array_table_mut<'a>(
    root: &'a mut BTreeMap<String, TomlValue>,
    path: &[String],
    line: usize,
    col: usize,
) -> Result<&'a mut BTreeMap<String, TomlValue>, TomlError> {
    let parent = ensure_table_path(root, &path[..path.len() - 1], line, col)?;
    let last = &path[path.len() - 1];
    match parent.get_mut(last) {
        Some(TomlValue::Array(arr)) => match arr.last_mut() {
            Some(TomlValue::Table(tbl)) => Ok(tbl),
            _ => Err(TomlError::new(format!(
                "TOML error at line {line}, col {col}: array `{last}` has no table element"
            ))),
        },
        _ => Err(TomlError::new(format!(
            "TOML error at line {line}, col {col}: `{last}` is not an array of tables"
        ))),
    }
}

fn insert_dotted_key(
    table: &mut BTreeMap<String, TomlValue>,
    key_path: &[String],
    value: TomlValue,
    line: usize,
    col: usize,
) -> Result<(), TomlError> {
    if key_path.is_empty() {
        return Err(TomlError::new(format!(
            "TOML error at line {line}, col {col}: empty key"
        )));
    }
    let parent = ensure_table_path(table, &key_path[..key_path.len() - 1], line, col)?;
    let last = &key_path[key_path.len() - 1];
    if parent.contains_key(last) {
        return Err(TomlError::new(format!(
            "TOML error at line {line}, col {col}: duplicate key `{last}`"
        )));
    }
    parent.insert(last.clone(), value);
    Ok(())
}

// ===========================================================================
// Comprehensive Unit Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // --- RFC 8259 JSON tests ---

    #[test]
    fn json_parse_primitives_and_scientific_notation() {
        assert_eq!(json_parse("null").unwrap(), JsonValue::Null);
        assert!(json_parse("null").unwrap().is_null());
        assert_eq!(json_parse(" true ").unwrap().as_bool(), Some(true));
        assert_eq!(json_parse("\t\nfalse\r\n").unwrap().as_bool(), Some(false));
        assert_eq!(json_parse("0").unwrap().as_int(), Some(0));
        assert_eq!(json_parse("-42").unwrap().as_int(), Some(-42));
        assert_eq!(json_parse("42").unwrap().as_f64(), Some(42.0));
        assert_eq!(json_parse("1e-5").unwrap().as_f64(), Some(1e-5));
        assert_eq!(json_parse("-3.5E+2").unwrap().as_f64(), Some(-350.0));
        assert_eq!(json_parse("1e-5").unwrap().as_int(), None);
    }

    #[test]
    fn json_parse_unicode_escapes_and_surrogate_pairs() {
        // Basic BMP \uXXXX
        let v = json_parse(r#""caf\u00e9 \u0041""#).unwrap();
        assert_eq!(v.as_str().as_deref(), Some("café A"));

        // UTF-16 surrogate pair for U+1F600 (😀) = \uD83D\uDE00
        let emoji = json_parse(r#""hi \uD83D\uDE00!""#).unwrap();
        assert_eq!(emoji.as_str().as_deref(), Some("hi 😀!"));

        // Surrogate pair via raw helper used by BagFromJson for String
        assert_eq!(
            parse_json_string_raw(r#""\uD83E\uDD56""#).unwrap(),
            "🥖"
        );

        // Escapes: \b \f \n \r \t \/ \\ \"
        let escaped = parse_json_string_raw(r#""a\/b\bc\fd\ne\rf\tg\\h\"i""#).unwrap();
        assert_eq!(escaped, "a/b\x08c\x0cd\ne\rf\tg\\h\"i");
    }

    #[test]
    fn json_rejects_malformed_rfc8259_inputs_with_line_col() {
        let cases = [
            "",
            "{",
            "[1, 2,]",
            r#"{"a": 1,}"#,
            "01",
            "-01",
            "1.",
            "1e",
            "+1",
            r#""unterminated"#,
            "\"raw\nnewline\"",
            r#""\x20""#,
            r#""\uD83D""#,         // lone high surrogate
            r#""\uD83Dabc""#,      // high surrogate not followed by \u
            r#""\uD83D\u0041""#,   // high surrogate followed by non-low surrogate
            r#""\uDE00""#,         // lone low surrogate
            "true false",          // trailing token
            r#"{1: "a"}"#,         // non-string key
        ];
        for bad in cases {
            let err = json_parse(bad).expect_err(&format!("should reject: {bad:?}"));
            assert!(
                err.message.contains("line ") && err.message.contains("col "),
                "expected line/col in error for {bad:?}, got: {}",
                err.message
            );
        }
    }

    #[test]
    fn json_value_constructors_accessors_and_pretty_stringify() {
        let mut entries = HashMap::new();
        entries.insert("name".to_owned(), JsonValue::str("baguette"));
        entries.insert("version".to_owned(), JsonValue::int(6));
        entries.insert("ratio".to_owned(), JsonValue::float(2.75));
        entries.insert("ready".to_owned(), JsonValue::bool(true));
        entries.insert("extra".to_owned(), JsonValue::null());
        entries.insert(
            "nums".to_owned(),
            JsonValue::array(vec![JsonValue::int(10), JsonValue::int(20)]),
        );
        let obj = JsonValue::object(entries);

        assert_eq!(obj.len(), 6);
        assert_eq!(
            obj.keys(),
            vec!["extra", "name", "nums", "ratio", "ready", "version"]
        );
        assert_eq!(obj.get("name").unwrap().as_str().as_deref(), Some("baguette"));
        assert_eq!(obj.get("version").unwrap().as_int(), Some(6));
        assert_eq!(
            obj.get("nums").unwrap().get_index(1).unwrap().as_int(),
            Some(20)
        );
        assert!(obj.get("nums").unwrap().get_index(-1).is_none());
        assert!(obj.get("nums").unwrap().get_index(9).is_none());
        assert!(obj.get("missing").is_none());

        let compact = json_stringify(&obj);
        let parsed_back = json_parse(&compact).unwrap();
        assert_eq!(parsed_back, obj);

        let pretty = json_stringify_pretty(&obj);
        assert!(pretty.contains("\n  \"name\": \"baguette\""));
        assert_eq!(json_parse(&pretty).unwrap(), obj);

        // BagToJson / BagFromJson trait roundtrip
        let trait_json = obj.to_json();
        assert_eq!(JsonValue::from_json(&trait_json).unwrap(), obj);
    }

    #[test]
    fn json_raw_helpers_handle_nested_structures_and_errors() {
        let arr = parse_json_array_raw(r#" [ 1 , {"a": [true, "x,y"]} , null ] "#).unwrap();
        assert_eq!(arr.len(), 3);
        assert_eq!(arr[0], "1");
        assert_eq!(arr[1], r#"{"a": [true, "x,y"]}"#);
        assert_eq!(arr[2], "null");

        let obj = parse_json_object_raw(r#"{"k1": [1, 2], "k\u0032": "v"}"#).unwrap();
        assert_eq!(obj.get("k1").map(String::as_str), Some("[1, 2]"));
        assert_eq!(obj.get("k2").map(String::as_str), Some("\"v\""));

        assert!(parse_json_array_raw("[1,]").is_err());
        assert!(parse_json_object_raw(r#"{"a": 1,}"#).is_err());
    }

    // --- RFC 4180 CSV tests ---

    #[test]
    fn csv_parse_stringify_and_headers_roundtrip() {
        let input = "name,note,score\r\nAlice,\"hello, \"\"world\"\"\",95\r\nBob,\"line1\nline2\",88\r\n";
        let rows = csv_parse(input).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0], vec!["name", "note", "score"]);
        assert_eq!(rows[1], vec!["Alice", "hello, \"world\"", "95"]);
        assert_eq!(rows[2], vec!["Bob", "line1\nline2", "88"]);

        let formatted = csv_stringify(&rows);
        let reparsed = csv_parse(&formatted).unwrap();
        assert_eq!(reparsed, rows);

        let records = csv_parse_with_header(input).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].get("name").map(String::as_str), Some("Alice"));
        assert_eq!(
            records[0].get("note").map(String::as_str),
            Some("hello, \"world\"")
        );
        assert_eq!(records[1].get("score").map(String::as_str), Some("88"));
    }

    #[test]
    fn csv_rejects_malformed_quotes() {
        assert!(csv_parse("a,\"unterminated").is_err());
        assert!(csv_parse("a,\"ok\"extra,b").is_err());
        assert!(csv_parse("a,b\"c,d").is_err());
    }

    // --- TOML tests ---

    #[test]
    fn toml_parse_tables_arrays_inline_tables_and_comments() {
        let doc = r#"
# Top-level config
title = "Baguette\nConfig"
raw_path = 'C:\dev\baguette'
enabled = true
count = 1_000
ratio = 2.5

[database]
host = "localhost"
ports = [
  8001, # primary
  8002, # replica
]
meta = { env = "prod", retries = 3 }

[database.pool]
max_size = 16
"#;
        let root = toml_parse(doc).unwrap();
        assert_eq!(
            root.get("title").unwrap().as_str().as_deref(),
            Some("Baguette\nConfig")
        );
        assert_eq!(
            root.get("raw_path").unwrap().as_str().as_deref(),
            Some(r"C:\dev\baguette")
        );
        assert_eq!(root.get("enabled").unwrap().as_bool(), Some(true));
        assert_eq!(root.get("count").unwrap().as_int(), Some(1000));
        assert_eq!(root.get("ratio").unwrap().as_f64(), Some(2.5));
        assert_eq!(
            root.get_path("database.host").unwrap().as_str().as_deref(),
            Some("localhost")
        );
        assert_eq!(
            root.get_path("database.pool.max_size").unwrap().as_int(),
            Some(16)
        );
        assert_eq!(
            root.get_path("database.meta.env").unwrap().as_str().as_deref(),
            Some("prod")
        );
        assert_eq!(
            root.get_path("database.meta.retries").unwrap().as_int(),
            Some(3)
        );
        let ports = root.get_path("database.ports").unwrap().as_array().unwrap();
        assert_eq!(ports.len(), 2);
        assert_eq!(ports[0].as_int(), Some(8001));
        assert_eq!(ports[1].as_int(), Some(8002));
        assert_eq!(
            root.keys(),
            vec!["count", "database", "enabled", "ratio", "raw_path", "title"]
        );
    }

    #[test]
    fn toml_rejects_malformed_inputs() {
        assert!(toml_parse("a = 1\na = 2\n").is_err());
        assert!(toml_parse("[unclosed\n").is_err());
        assert!(toml_parse("k = \"unterminated\n").is_err());
        assert!(toml_parse("k = [1, 2\n").is_err());
        assert!(toml_parse("k = { a = 1\n").is_err());
        assert!(toml_parse("no_equals_sign\n").is_err());
    }
}
