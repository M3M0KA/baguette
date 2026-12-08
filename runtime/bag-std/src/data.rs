//! Lane 4 (`lib-data`) runtime module: `std.json`, `std.csv`, `std.toml`.
//!
//! Phase M6-0 ships minimal, self-contained JSON escaping and raw container splitting helpers
//! (`json_escape_string`, `parse_json_string_raw`, `parse_json_array_raw`, `parse_json_object_raw`)
//! used by [`crate::json_traits`]. Lane 4 upgrades these to a full RFC 8259 JSON engine plus
//! `JsonValue`, CSV, and TOML implementations while keeping these function signatures intact.

use std::collections::HashMap;

use crate::errors::JsonError;

/// Escapes `s` as a JSON string literal surrounded by double quotes.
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

/// Parses a JSON string literal (`"..."`) into an unescaped Rust `String`.
pub fn parse_json_string_raw(s: &str) -> Result<String, JsonError> {
    let trimmed = s.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'"' || bytes[bytes.len() - 1] != b'"' {
        return Err(JsonError::new(format!(
            "expected JSON string, found `{trimmed}`"
        )));
    }
    let inner = &trimmed[1..trimmed.len() - 1];
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            let esc = chars
                .next()
                .ok_or_else(|| JsonError::new("unterminated escape sequence in JSON string"))?;
            match esc {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'b' => out.push('\x08'),
                'f' => out.push('\x0c'),
                'u' => {
                    let mut hex = String::with_capacity(4);
                    for _ in 0..4 {
                        let h = chars.next().ok_or_else(|| {
                            JsonError::new("incomplete \\uXXXX escape in JSON string")
                        })?;
                        hex.push(h);
                    }
                    let code = u32::from_str_radix(&hex, 16)
                        .map_err(|_| JsonError::new(format!("invalid \\u escape `\\u{hex}`")))?;
                    let decoded = char::from_u32(code).ok_or_else(|| {
                        JsonError::new(format!("invalid unicode scalar U+{code:04X}"))
                    })?;
                    out.push(decoded);
                }
                other => {
                    return Err(JsonError::new(format!(
                        "invalid escape sequence `\\{other}` in JSON string"
                    )))
                }
            }
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}

/// Splits a JSON array (`[...]`) into raw top-level JSON element slices.
pub fn parse_json_array_raw(s: &str) -> Result<Vec<String>, JsonError> {
    let trimmed = s.trim();
    if !trimmed.starts_with('[') || !trimmed.ends_with(']') {
        return Err(JsonError::new(format!(
            "expected JSON array, found `{trimmed}`"
        )));
    }
    let inner = trimmed[1..trimmed.len() - 1].trim();
    if inner.is_empty() {
        return Ok(Vec::new());
    }
    let mut parts = Vec::new();
    let bytes = inner.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut in_str = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_str = false;
            }
        } else {
            match b {
                b'"' => in_str = true,
                b'[' | b'{' => depth += 1,
                b']' | b'}' => {
                    if depth == 0 {
                        return Err(JsonError::new("unbalanced closing delimiter in JSON array"));
                    }
                    depth -= 1;
                }
                b',' if depth == 0 => {
                    let elem = inner[start..i].trim();
                    if elem.is_empty() {
                        return Err(JsonError::new("empty element in JSON array"));
                    }
                    parts.push(elem.to_owned());
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    if in_str || depth != 0 {
        return Err(JsonError::new("unterminated string or nested value in JSON array"));
    }
    let last = inner[start..].trim();
    if last.is_empty() {
        return Err(JsonError::new("trailing comma in JSON array"));
    }
    parts.push(last.to_owned());
    Ok(parts)
}

/// Splits a JSON object (`{...}`) into a map of decoded key -> raw JSON value string.
pub fn parse_json_object_raw(s: &str) -> Result<HashMap<String, String>, JsonError> {
    let trimmed = s.trim();
    if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
        return Err(JsonError::new(format!(
            "expected JSON object, found `{trimmed}`"
        )));
    }
    let inner = trimmed[1..trimmed.len() - 1].trim();
    if inner.is_empty() {
        return Ok(HashMap::new());
    }
    let mut out = HashMap::new();
    let bytes = inner.as_bytes();
    let mut pos = 0usize;

    while pos < bytes.len() {
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        if bytes[pos] != b'"' {
            return Err(JsonError::new("expected quoted string key in JSON object"));
        }
        let key_start = pos;
        pos += 1;
        while pos < bytes.len() {
            if bytes[pos] == b'\\' {
                pos += 2;
                continue;
            }
            if bytes[pos] == b'"' {
                pos += 1;
                break;
            }
            pos += 1;
        }
        if pos > bytes.len() || bytes.get(pos - 1) != Some(&b'"') {
            return Err(JsonError::new("unterminated key string in JSON object"));
        }
        let key = parse_json_string_raw(&inner[key_start..pos])?;

        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if bytes.get(pos) != Some(&b':') {
            return Err(JsonError::new(format!(
                "expected `:` after JSON key `{key}`"
            )));
        }
        pos += 1;
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }

        let val_start = pos;
        let mut depth = 0usize;
        let mut in_str = false;
        while pos < bytes.len() {
            let b = bytes[pos];
            if in_str {
                if b == b'\\' {
                    pos += 2;
                    continue;
                }
                if b == b'"' {
                    in_str = false;
                }
            } else {
                match b {
                    b'"' => in_str = true,
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        if depth == 0 {
                            return Err(JsonError::new("unbalanced delimiter in JSON object"));
                        }
                        depth -= 1;
                    }
                    b',' if depth == 0 => break,
                    _ => {}
                }
            }
            pos += 1;
        }
        if in_str || depth != 0 {
            return Err(JsonError::new(format!(
                "unterminated JSON value for key `{key}`"
            )));
        }
        let val = inner[val_start..pos].trim();
        if val.is_empty() {
            return Err(JsonError::new(format!("missing value for JSON key `{key}`")));
        }
        out.insert(key, val.to_owned());

        if pos < bytes.len() && bytes[pos] == b',' {
            pos += 1;
            if inner[pos..].trim().is_empty() {
                return Err(JsonError::new("trailing comma in JSON object"));
            }
        }
    }

    Ok(out)
}
