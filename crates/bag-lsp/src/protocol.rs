//! JSON-RPC 2.0 and LSP `Content-Length` byte-stream framing.

use std::io::{self, BufRead, ErrorKind, Write};

use crate::json::JsonValue;

/// Standard JSON-RPC 2.0 error codes.
pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const SERVER_NOT_INITIALIZED: i64 = -32002;

/// Reads one LSP-framed message (`Content-Length: N\r\n\r\n<N bytes>`) from `reader`.
///
/// Returns `Ok(None)` on a clean EOF before any header line is read.
pub fn read_message<R: BufRead>(reader: &mut R) -> io::Result<Option<String>> {
    let mut content_length: Option<usize> = None;
    let mut saw_any_header = false;
    let mut line = String::new();

    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            if !saw_any_header {
                return Ok(None);
            }
            return Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "unexpected EOF while reading LSP headers",
            ));
        }

        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if saw_any_header {
                break;
            }
            // Ignore leading blank lines if any.
            continue;
        }
        saw_any_header = true;

        if let Some((name, value)) = trimmed.split_once(':') {
            if name.trim().eq_ignore_ascii_case("Content-Length") {
                let len = value.trim().parse::<usize>().map_err(|e| {
                    io::Error::new(
                        ErrorKind::InvalidData,
                        format!("invalid Content-Length header: {e}"),
                    )
                })?;
                content_length = Some(len);
            }
        }
    }

    let len = content_length.ok_or_else(|| {
        io::Error::new(ErrorKind::InvalidData, "missing Content-Length header")
    })?;

    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    let text = String::from_utf8(body).map_err(|e| {
        io::Error::new(ErrorKind::InvalidData, format!("invalid UTF-8 body: {e}"))
    })?;
    Ok(Some(text))
}

/// Writes one LSP-framed JSON-RPC 2.0 message to `writer` and flushes.
pub fn write_message<W: Write>(writer: &mut W, payload: &JsonValue) -> io::Result<()> {
    let json = payload.to_json_string();
    write!(writer, "Content-Length: {}\r\n\r\n{}", json.len(), json)?;
    writer.flush()
}

/// Encodes a JSON value into a `Content-Length`-framed byte string (useful in tests).
#[cfg(test)]
pub fn encode_frame(payload: &JsonValue) -> Vec<u8> {
    let mut buf = Vec::new();
    let _ = write_message(&mut buf, payload);
    buf
}

/// Constructs a JSON-RPC 2.0 success response.
pub fn response_ok(id: JsonValue, result: JsonValue) -> JsonValue {
    JsonValue::object([
        ("jsonrpc", JsonValue::from("2.0")),
        ("id", id),
        ("result", result),
    ])
}

/// Constructs a JSON-RPC 2.0 error response.
pub fn response_err(id: JsonValue, code: i64, message: impl Into<String>) -> JsonValue {
    JsonValue::object([
        ("jsonrpc", JsonValue::from("2.0")),
        ("id", id),
        (
            "error",
            JsonValue::object([
                ("code", JsonValue::from(code)),
                ("message", JsonValue::from(message.into())),
            ]),
        ),
    ])
}

/// Constructs a JSON-RPC 2.0 notification.
pub fn notification(method: &str, params: JsonValue) -> JsonValue {
    JsonValue::object([
        ("jsonrpc", JsonValue::from("2.0")),
        ("method", JsonValue::from(method)),
        ("params", params),
    ])
}
