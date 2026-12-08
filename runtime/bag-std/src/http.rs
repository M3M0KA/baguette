//! Lane 6 (`lib-http`) runtime module: `std.http` HTTP/1.1 client & threaded server.
//!
//! Zero-dependency plain HTTP/1.1 implementation built strictly on `std::net::{TcpListener, TcpStream}`.
//! Requests targeting `https://` return an explicit [`HttpError`] pointing users to `bag.toml`
//! `[dependencies]` (such as `reqwest`) for TLS support.

use std::collections::HashMap;
use std::fmt;
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::errors::HttpError;

const MAX_HEADER_BYTES: usize = 1024 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(30);

type RouteHandler = Arc<dyn Fn(Request) -> Response + Send + Sync + 'static>;

/// Incoming HTTP/1.1 request received by [`Server`] route handlers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: String,
    pub body: String,
    pub headers: HashMap<String, String>,
}

impl Request {
    /// Performs a case-insensitive header lookup by name.
    pub fn header(&self, name: &str) -> Option<String> {
        lookup_header(&self.headers, name)
    }

    /// Returns the URL-decoded value of query parameter `name`, if present.
    pub fn query_param(&self, name: &str) -> Option<String> {
        let raw_query = self.query.strip_prefix('?').unwrap_or(&self.query);
        if raw_query.is_empty() {
            return None;
        }
        for pair in raw_query.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (raw_k, raw_v) = pair.split_once('=').unwrap_or((pair, ""));
            if percent_decode_query(raw_k) == name {
                return Some(percent_decode_query(raw_v));
            }
        }
        None
    }
}

impl fmt::Display for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.query.is_empty() {
            write!(f, "{} {}", self.method, self.path)
        } else {
            write!(f, "{} {}?{}", self.method, self.path, self.query)
        }
    }
}

/// HTTP/1.1 response returned by client calls and server route handlers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    pub status: i32,
    pub body: String,
    pub headers: HashMap<String, String>,
}

impl Response {
    /// Creates a `200 OK` response with `Content-Type: text/plain`.
    pub fn ok(body: &str) -> Self {
        Self::text(200, body)
    }

    /// Creates a `200 OK` response with `Content-Type: application/json`.
    pub fn json(body: &str) -> Self {
        let mut headers = HashMap::new();
        headers.insert("Content-Type".to_owned(), "application/json".to_owned());
        Self {
            status: 200,
            body: body.to_owned(),
            headers,
        }
    }

    /// Creates a response with the given status code and `Content-Type: text/plain`.
    pub fn text(status: i32, body: &str) -> Self {
        let mut headers = HashMap::new();
        headers.insert("Content-Type".to_owned(), "text/plain".to_owned());
        Self {
            status,
            body: body.to_owned(),
            headers,
        }
    }

    /// Creates a `404 Not Found` response with `Content-Type: text/plain`.
    pub fn not_found(body: &str) -> Self {
        Self::text(404, body)
    }

    /// Returns a copy of this response with header `key` set (case-insensitively replacing any existing entry).
    pub fn with_header(&self, key: &str, value: &str) -> Self {
        let mut copy = self.clone();
        set_header_ci(&mut copy.headers, key, value);
        copy
    }

    /// Performs a case-insensitive header lookup by name.
    pub fn header(&self, key: &str) -> Option<String> {
        lookup_header(&self.headers, key)
    }

    /// Returns `true` if `status` is in the `2xx` success range (`200..300`).
    pub fn is_ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

impl fmt::Display for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "HTTP/1.1 {} ({} bytes)", self.status, self.body.len())
    }
}

#[derive(Clone)]
struct Route {
    method: String,
    path: String,
    handler: RouteHandler,
}

struct ServerInner {
    listener: TcpListener,
    local_addr: String,
    routes: Mutex<Vec<Route>>,
}

/// Multi-threaded HTTP/1.1 server with closure-based route handlers.
#[derive(Clone)]
pub struct Server {
    inner: Arc<ServerInner>,
}

impl Server {
    /// Binds a TCP listener to `addr` (supports `"127.0.0.1:0"` ephemeral ports).
    pub fn bind(addr: &str) -> Result<Self, HttpError> {
        let listener = TcpListener::bind(addr)
            .map_err(|e| HttpError::new(format!("failed to bind HTTP server to `{addr}`: {e}")))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| HttpError::new(format!("failed to query bound local address: {e}")))?
            .to_string();
        Ok(Self {
            inner: Arc::new(ServerInner {
                listener,
                local_addr,
                routes: Mutex::new(Vec::new()),
            }),
        })
    }

    /// Returns the actual bound socket address (e.g. `"127.0.0.1:54321"`).
    pub fn local_addr(&self) -> String {
        self.inner.local_addr.clone()
    }

    /// Registers a `GET` route handler for `path`.
    pub fn get(
        &self,
        path: &str,
        handler: impl Fn(Request) -> Response + Send + Sync + 'static,
    ) {
        self.route("GET", path, handler);
    }

    /// Registers a `POST` route handler for `path`.
    pub fn post(
        &self,
        path: &str,
        handler: impl Fn(Request) -> Response + Send + Sync + 'static,
    ) {
        self.route("POST", path, handler);
    }

    /// Registers a route handler for `method` and `path`.
    pub fn route(
        &self,
        method: &str,
        path: &str,
        handler: impl Fn(Request) -> Response + Send + Sync + 'static,
    ) {
        let norm_method = method.trim().to_ascii_uppercase();
        let norm_path = if path.is_empty() { "/" } else { path }.to_owned();
        let handler: RouteHandler = Arc::new(handler);
        let mut routes = self
            .inner
            .routes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(existing) = routes
            .iter_mut()
            .find(|r| r.method == norm_method && r.path == norm_path)
        {
            existing.handler = handler;
        } else {
            routes.push(Route {
                method: norm_method,
                path: norm_path,
                handler,
            });
        }
    }

    /// Accepts and handles a single HTTP/1.1 request, then returns.
    pub fn serve_one(&self) -> Result<(), HttpError> {
        let (stream, _) = self
            .inner
            .listener
            .accept()
            .map_err(|e| HttpError::new(format!("HTTP accept failed: {e}")))?;
        handle_connection(&self.inner, stream);
        Ok(())
    }

    /// Accepts `count` requests, dispatches each on a worker thread, and waits for all to finish.
    pub fn serve_n(&self, count: i32) -> Result<(), HttpError> {
        if count < 0 {
            return Err(HttpError::new(format!(
                "serve_n count must be non-negative, got {count}"
            )));
        }
        let mut handles = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let (stream, _) = self
                .inner
                .listener
                .accept()
                .map_err(|e| HttpError::new(format!("HTTP accept failed: {e}")))?;
            let inner = Arc::clone(&self.inner);
            handles.push(thread::spawn(move || {
                handle_connection(&inner, stream);
            }));
        }
        for handle in handles {
            if handle.join().is_err() {
                return Err(HttpError::new("HTTP server worker thread panicked"));
            }
        }
        Ok(())
    }

    /// Runs the threaded accept loop indefinitely.
    pub fn serve(&self) -> Result<(), HttpError> {
        loop {
            let (stream, _) = self
                .inner
                .listener
                .accept()
                .map_err(|e| HttpError::new(format!("HTTP accept failed: {e}")))?;
            let inner = Arc::clone(&self.inner);
            thread::spawn(move || {
                handle_connection(&inner, stream);
            });
        }
    }
}

impl fmt::Debug for Server {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let route_count = self.inner.routes.lock().map(|r| r.len()).unwrap_or(0);
        f.debug_struct("Server")
            .field("local_addr", &self.inner.local_addr)
            .field("routes", &route_count)
            .finish()
    }
}

impl fmt::Display for Server {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "http.Server({})", self.inner.local_addr)
    }
}

/// Sends an HTTP/1.1 `GET` request to `url`.
pub fn get(url: &str) -> Result<Response, HttpError> {
    request("GET", url, "", &HashMap::new())
}

/// Sends an HTTP/1.1 `POST` request with a `text/plain` body to `url`.
pub fn post(url: &str, body: &str) -> Result<Response, HttpError> {
    let mut headers = HashMap::new();
    headers.insert("Content-Type".to_owned(), "text/plain".to_owned());
    request("POST", url, body, &headers)
}

/// Sends an HTTP/1.1 `POST` request with `Content-Type: application/json` to `url`.
pub fn post_json(url: &str, json_body: &str) -> Result<Response, HttpError> {
    let mut headers = HashMap::new();
    headers.insert("Content-Type".to_owned(), "application/json".to_owned());
    request("POST", url, json_body, &headers)
}

/// Sends an HTTP/1.1 request with custom `method`, `url`, `body`, and `headers`.
pub fn request(
    method: &str,
    url: &str,
    body: &str,
    headers: &HashMap<String, String>,
) -> Result<Response, HttpError> {
    let norm_method = normalize_http_method(method)?;
    let parsed = parse_http_url(url)?;

    let wire_bytes = build_request_bytes(&norm_method, &parsed, body, headers)?;
    let mut stream = TcpStream::connect(&parsed.connect_addr).map_err(|e| {
        HttpError::new(format!(
            "failed to connect to `{}`: {e}",
            parsed.connect_addr
        ))
    })?;
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

    stream
        .write_all(&wire_bytes)
        .and_then(|()| stream.flush())
        .map_err(|e| HttpError::new(format!("failed to send HTTP request: {e}")))?;

    read_response(&mut stream, norm_method == "HEAD")
}

// ----------------------------------------------------------------------------
// URL & Query Helpers
// ----------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
struct ParsedHttpUrl {
    connect_addr: String,
    host_header: String,
    target: String,
}

fn parse_http_url(url: &str) -> Result<ParsedHttpUrl, HttpError> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(HttpError::new("URL must not be empty"));
    }
    if trimmed
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
    {
        return Err(HttpError::new(
            "HTTPS/TLS is not supported by zero-dependency `std.http` (plain HTTP/1.1 only); \
             add `reqwest` under `[dependencies]` in `bag.toml` and `import rust.reqwest` for HTTPS support",
        ));
    }
    let Some(prefix) = trimmed.get(..7) else {
        return Err(HttpError::new(format!(
            "invalid HTTP URL `{trimmed}` (expected `http://host[:port][/path]`)"
        )));
    };
    if !prefix.eq_ignore_ascii_case("http://") {
        return Err(HttpError::new(format!(
            "unsupported URL scheme in `{trimmed}` (only plain `http://` is supported by `std.http`; \
             for other schemes/TLS add a crate dependency such as `reqwest` in `bag.toml` `[dependencies]`)"
        )));
    }

    let after_scheme = &trimmed[7..];
    let without_fragment = after_scheme.split('#').next().unwrap_or(after_scheme);
    if without_fragment.chars().any(char::is_whitespace) {
        return Err(HttpError::new(format!(
            "invalid whitespace in URL `{trimmed}`"
        )));
    }

    let slash_idx = without_fragment.find('/');
    let query_idx = without_fragment.find('?');
    let (authority, target) = match (slash_idx, query_idx) {
        (Some(s), Some(q)) if q < s => (
            &without_fragment[..q],
            format!("/{}", &without_fragment[q..]),
        ),
        (Some(s), _) => (&without_fragment[..s], without_fragment[s..].to_owned()),
        (None, Some(q)) => (
            &without_fragment[..q],
            format!("/{}", &without_fragment[q..]),
        ),
        (None, None) => (without_fragment, "/".to_owned()),
    };

    if authority.is_empty() {
        return Err(HttpError::new(format!("missing host in URL `{trimmed}`")));
    }
    if authority.contains('@') {
        return Err(HttpError::new(format!(
            "userinfo (`user@host`) is not supported in URL `{trimmed}`"
        )));
    }

    let (host, port) = parse_host_port(authority, trimmed)?;
    let connect_addr = format!("{host}:{port}");
    let host_header = if port == 80 {
        host.to_owned()
    } else {
        format!("{host}:{port}")
    };

    Ok(ParsedHttpUrl {
        connect_addr,
        host_header,
        target,
    })
}

fn parse_host_port<'a>(authority: &'a str, full_url: &str) -> Result<(&'a str, u16), HttpError> {
    if authority.starts_with('[') {
        let Some(end_bracket) = authority.find(']') else {
            return Err(HttpError::new(format!(
                "unterminated IPv6 host in URL `{full_url}`"
            )));
        };
        let host = &authority[..=end_bracket];
        if host.len() <= 2 {
            return Err(HttpError::new(format!(
                "empty IPv6 host in URL `{full_url}`"
            )));
        }
        let rest = &authority[end_bracket + 1..];
        if rest.is_empty() {
            return Ok((host, 80));
        }
        let Some(port_str) = rest.strip_prefix(':') else {
            return Err(HttpError::new(format!(
                "invalid authority `{authority}` in URL `{full_url}`"
            )));
        };
        let port = parse_port(port_str, full_url)?;
        return Ok((host, port));
    }

    match authority.split_once(':') {
        Some((host, port_str)) => {
            if host.is_empty() || port_str.contains(':') {
                return Err(HttpError::new(format!(
                    "invalid host/port `{authority}` in URL `{full_url}`"
                )));
            }
            let port = parse_port(port_str, full_url)?;
            Ok((host, port))
        }
        None => Ok((authority, 80)),
    }
}

fn parse_port(port_str: &str, full_url: &str) -> Result<u16, HttpError> {
    if port_str.is_empty() {
        return Err(HttpError::new(format!("empty port in URL `{full_url}`")));
    }
    let port: u16 = port_str
        .parse()
        .map_err(|_| HttpError::new(format!("invalid port `{port_str}` in URL `{full_url}`")))?;
    if port == 0 {
        return Err(HttpError::new(format!(
            "port 0 is not valid in URL `{full_url}`"
        )));
    }
    Ok(port)
}

fn percent_decode_query(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                    continue;
                }
                out.push(b'%');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

// ----------------------------------------------------------------------------
// Header & Serialization Helpers
// ----------------------------------------------------------------------------

fn lookup_header(headers: &HashMap<String, String>, name: &str) -> Option<String> {
    if let Some(exact) = headers.get(name) {
        return Some(exact.clone());
    }
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.clone())
}

fn set_header_ci(
    headers: &mut HashMap<String, String>,
    key: impl Into<String>,
    value: impl Into<String>,
) {
    let key = key.into();
    let value = value.into();
    let stale_keys: Vec<String> = headers
        .keys()
        .filter(|existing| existing.eq_ignore_ascii_case(&key))
        .cloned()
        .collect();
    for stale in stale_keys {
        headers.remove(&stale);
    }
    headers.insert(key, value);
}

fn append_parsed_header(
    headers: &mut HashMap<String, String>,
    raw_name: &str,
    raw_val: &str,
) -> Result<(), HttpError> {
    let name = raw_name.trim_end();
    if name.is_empty() || name.bytes().any(|b| b <= 0x20 || b == b':') {
        return Err(HttpError::new(format!("invalid HTTP header name `{raw_name}`")));
    }
    let val = raw_val.trim();
    if val.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
        return Err(HttpError::new(format!(
            "invalid control character in header `{name}`"
        )));
    }

    if let Some(existing_key) = headers
        .keys()
        .find(|k| k.eq_ignore_ascii_case(name))
        .cloned()
    {
        if name.eq_ignore_ascii_case("content-length") {
            let prev = &headers[&existing_key];
            if prev != val {
                return Err(HttpError::new(
                    "conflicting Content-Length headers in HTTP message",
                ));
            }
            return Ok(());
        }
        if let Some(slot) = headers.get_mut(&existing_key) {
            slot.push_str(", ");
            slot.push_str(val);
        }
    } else {
        headers.insert(name.to_owned(), val.to_owned());
    }
    Ok(())
}

fn validate_header_pair(key: &str, value: &str) -> Result<(), HttpError> {
    if key.is_empty() || key.bytes().any(|b| b <= 0x20 || b == b':' || b == 0x7f) {
        return Err(HttpError::new(format!("invalid HTTP header name `{key}`")));
    }
    if value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
        return Err(HttpError::new(format!(
            "invalid CR/LF/NUL byte in HTTP header `{key}`"
        )));
    }
    Ok(())
}

fn normalize_http_method(method: &str) -> Result<String, HttpError> {
    let trimmed = method.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(HttpError::new(format!("invalid HTTP method `{method}`")));
    }
    Ok(trimmed.to_ascii_uppercase())
}

fn write_sorted_headers(
    buf: &mut Vec<u8>,
    headers: &HashMap<String, String>,
    skip_keys: &[&str],
) -> Result<(), HttpError> {
    let mut sorted: Vec<(&String, &String)> = headers.iter().collect();
    sorted.sort_by_key(|(k, _)| *k);
    for (k, v) in sorted {
        if skip_keys.iter().any(|skip| k.eq_ignore_ascii_case(skip)) {
            continue;
        }
        validate_header_pair(k, v)?;
        let _ = write!(buf, "{k}: {v}\r\n");
    }
    Ok(())
}

fn build_request_bytes(
    method: &str,
    url: &ParsedHttpUrl,
    body: &str,
    headers: &HashMap<String, String>,
) -> Result<Vec<u8>, HttpError> {
    let mut buf = Vec::with_capacity(256 + body.len());
    let _ = write!(&mut buf, "{method} {} HTTP/1.1\r\n", url.target);

    if lookup_header(headers, "Host").is_none() {
        let _ = write!(&mut buf, "Host: {}\r\n", url.host_header);
    }
    let _ = write!(&mut buf, "Connection: close\r\n");

    let send_content_length =
        !body.is_empty() || matches!(method, "POST" | "PUT" | "PATCH");
    if send_content_length {
        let _ = write!(&mut buf, "Content-Length: {}\r\n", body.len());
    }

    write_sorted_headers(&mut buf, headers, &["connection", "content-length"])?;

    buf.extend_from_slice(b"\r\n");
    buf.extend_from_slice(body.as_bytes());
    Ok(buf)
}

fn serialize_response(resp: &Response) -> Result<Vec<u8>, HttpError> {
    let mut buf = Vec::with_capacity(128 + resp.body.len());
    let reason = status_reason(resp.status);
    let _ = write!(&mut buf, "HTTP/1.1 {} {reason}\r\n", resp.status);
    let _ = write!(&mut buf, "Content-Length: {}\r\n", resp.body.len());
    let _ = write!(&mut buf, "Connection: close\r\n");

    write_sorted_headers(
        &mut buf,
        &resp.headers,
        &["content-length", "connection", "transfer-encoding"],
    )?;

    buf.extend_from_slice(b"\r\n");
    buf.extend_from_slice(resp.body.as_bytes());
    Ok(buf)
}

fn status_reason(status: i32) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        422 => "Unprocessable Entity",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ if (200..300).contains(&status) => "OK",
        _ => "Status",
    }
}

// ----------------------------------------------------------------------------
// HTTP/1.1 Wire Parser (Shared Between Client & Server)
// ----------------------------------------------------------------------------

enum HeaderBlock {
    Head {
        start_line: String,
        headers: HashMap<String, String>,
    },
    Eof,
}

fn read_line_crlf(
    reader: &mut impl BufRead,
    total_read: &mut usize,
) -> Result<Option<String>, HttpError> {
    let mut raw = Vec::new();
    let n = reader
        .read_until(b'\n', &mut raw)
        .map_err(|e| HttpError::new(format!("HTTP I/O error reading headers: {e}")))?;
    if n == 0 {
        return Ok(None);
    }
    *total_read += n;
    if *total_read > MAX_HEADER_BYTES {
        return Err(HttpError::new("HTTP header section exceeded 1 MiB limit"));
    }
    while matches!(raw.last(), Some(b'\n' | b'\r')) {
        raw.pop();
    }
    let line = String::from_utf8(raw)
        .map_err(|e| HttpError::new(format!("HTTP header contains invalid UTF-8: {e}")))?;
    Ok(Some(line))
}

fn read_header_block(reader: &mut impl BufRead) -> Result<HeaderBlock, HttpError> {
    let mut total_read = 0usize;
    let Some(start_line) = read_line_crlf(reader, &mut total_read)? else {
        return Ok(HeaderBlock::Eof);
    };
    if start_line.is_empty() {
        return Err(HttpError::new("empty HTTP start-line"));
    }

    let mut headers = HashMap::new();
    loop {
        let Some(line) = read_line_crlf(reader, &mut total_read)? else {
            return Err(HttpError::new("unexpected EOF while reading HTTP headers"));
        };
        if line.is_empty() {
            break;
        }
        let Some((name, val)) = line.split_once(':') else {
            return Err(HttpError::new(format!("malformed HTTP header line `{line}`")));
        };
        append_parsed_header(&mut headers, name, val)?;
    }

    Ok(HeaderBlock::Head {
        start_line,
        headers,
    })
}

fn has_chunked_encoding(headers: &HashMap<String, String>) -> bool {
    let Some(te) = lookup_header(headers, "Transfer-Encoding") else {
        return false;
    };
    te.split(',')
        .any(|token| token.trim().eq_ignore_ascii_case("chunked"))
}

fn read_body_bytes(
    reader: &mut impl BufRead,
    headers: &HashMap<String, String>,
    eof_allowed: bool,
) -> Result<Vec<u8>, HttpError> {
    if has_chunked_encoding(headers) {
        return decode_chunked_body(reader);
    }

    if let Some(cl_raw) = lookup_header(headers, "Content-Length") {
        let len: usize = cl_raw.trim().parse().map_err(|_| {
            HttpError::new(format!("invalid Content-Length header `{cl_raw}`"))
        })?;
        let mut buf = vec![0u8; len];
        reader
            .read_exact(&mut buf)
            .map_err(|e| HttpError::new(format!("failed to read HTTP body ({len} bytes): {e}")))?;
        return Ok(buf);
    }

    if eof_allowed {
        let mut buf = Vec::new();
        reader
            .read_to_end(&mut buf)
            .map_err(|e| HttpError::new(format!("failed to read HTTP response body: {e}")))?;
        return Ok(buf);
    }

    Ok(Vec::new())
}

fn decode_chunked_body(reader: &mut impl BufRead) -> Result<Vec<u8>, HttpError> {
    let mut out = Vec::new();
    let mut dummy_total = 0usize;
    loop {
        let Some(size_line) = read_line_crlf(reader, &mut dummy_total)? else {
            return Err(HttpError::new("unexpected EOF reading chunked size line"));
        };
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        if hex_part.is_empty() {
            return Err(HttpError::new("empty chunk size in chunked body"));
        }
        let chunk_size = usize::from_str_radix(hex_part, 16).map_err(|_| {
            HttpError::new(format!("invalid hex chunk size `{hex_part}`"))
        })?;

        if chunk_size == 0 {
            // Drain optional trailing headers until blank line.
            while let Some(trailer) = read_line_crlf(reader, &mut dummy_total)? {
                if trailer.is_empty() {
                    break;
                }
            }
            break;
        }

        let start = out.len();
        out.resize(start + chunk_size, 0);
        reader.read_exact(&mut out[start..start + chunk_size]).map_err(|e| {
            HttpError::new(format!("unexpected EOF inside HTTP chunk ({chunk_size} bytes): {e}"))
        })?;

        let mut crlf = [0u8; 1];
        reader
            .read_exact(&mut crlf)
            .map_err(|e| HttpError::new(format!("unexpected EOF after HTTP chunk: {e}")))?;
        if crlf[0] == b'\r' {
            let mut lf = [0u8; 1];
            reader
                .read_exact(&mut lf)
                .map_err(|e| HttpError::new(format!("unexpected EOF after chunk CR: {e}")))?;
            if lf[0] != b'\n' {
                return Err(HttpError::new("expected LF after CR following HTTP chunk"));
            }
        } else if crlf[0] != b'\n' {
            return Err(HttpError::new("expected CRLF terminator after HTTP chunk"));
        }
    }
    Ok(out)
}

fn read_response(stream: &mut TcpStream, is_head_request: bool) -> Result<Response, HttpError> {
    let mut reader = BufReader::new(stream);
    let HeaderBlock::Head {
        start_line,
        headers,
    } = read_header_block(&mut reader)?
    else {
        return Err(HttpError::new(
            "server closed connection without sending an HTTP response",
        ));
    };

    let status = parse_status_line(&start_line)?;
    let no_body =
        is_head_request || (100..200).contains(&status) || status == 204 || status == 304;
    let body_bytes = if no_body {
        Vec::new()
    } else {
        read_body_bytes(&mut reader, &headers, true)?
    };
    let body = String::from_utf8(body_bytes)
        .map_err(|e| HttpError::new(format!("HTTP response body is not valid UTF-8: {e}")))?;

    Ok(Response {
        status,
        body,
        headers,
    })
}

fn parse_status_line(line: &str) -> Result<i32, HttpError> {
    let mut parts = line.splitn(3, ' ');
    let Some(version) = parts.next() else {
        return Err(HttpError::new("empty HTTP status line"));
    };
    if !version.starts_with("HTTP/1.") {
        return Err(HttpError::new(format!(
            "unsupported HTTP response version `{version}`"
        )));
    }
    let Some(code_str) = parts.next() else {
        return Err(HttpError::new(format!(
            "missing status code in HTTP status line `{line}`"
        )));
    };
    let status: i32 = code_str.trim().parse().map_err(|_| {
        HttpError::new(format!("invalid HTTP status code `{code_str}`"))
    })?;
    if !(100..=599).contains(&status) {
        return Err(HttpError::new(format!(
            "HTTP status code out of range: {status}"
        )));
    }
    Ok(status)
}

fn read_request(stream: &mut TcpStream) -> Result<Option<Request>, HttpError> {
    let mut reader = BufReader::new(stream);
    let HeaderBlock::Head {
        start_line,
        headers,
    } = read_header_block(&mut reader)?
    else {
        return Ok(None);
    };

    let (method, raw_target) = parse_request_line(&start_line)?;
    let (path, query) = match raw_target.split_once('?') {
        Some((p, q)) => (p.to_owned(), q.to_owned()),
        None => (raw_target.to_owned(), String::new()),
    };

    let body_bytes = read_body_bytes(&mut reader, &headers, false)?;
    let body = String::from_utf8(body_bytes)
        .map_err(|e| HttpError::new(format!("HTTP request body is not valid UTF-8: {e}")))?;

    Ok(Some(Request {
        method,
        path,
        query,
        body,
        headers,
    }))
}

fn parse_request_line(line: &str) -> Result<(String, String), HttpError> {
    let mut parts = line.split_whitespace();
    let Some(method) = parts.next() else {
        return Err(HttpError::new("empty HTTP request line"));
    };
    let Some(target) = parts.next() else {
        return Err(HttpError::new(format!(
            "missing request target in `{line}`"
        )));
    };
    let Some(version) = parts.next() else {
        return Err(HttpError::new(format!(
            "missing HTTP version in `{line}`"
        )));
    };
    if parts.next().is_some() || !version.starts_with("HTTP/1.") {
        return Err(HttpError::new(format!("malformed HTTP request line `{line}`")));
    }
    Ok((method.to_ascii_uppercase(), target.to_owned()))
}

fn handle_connection(inner: &ServerInner, mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

    let resp = match read_request(&mut stream) {
        Ok(None) => return,
        Ok(Some(req)) => {
            let matched = {
                let routes = inner
                    .routes
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                routes
                    .iter()
                    .find(|r| r.method.eq_ignore_ascii_case(&req.method) && r.path == req.path)
                    .map(|r| Arc::clone(&r.handler))
            };
            match matched {
                Some(handler) => handler(req),
                None => Response::not_found(&format!("404 Not Found: {} {}", req.method, req.path)),
            }
        }
        Err(err) => Response::text(400, &format!("Bad Request: {}", err.message)),
    };

    if let Ok(bytes) = serialize_response(&resp) {
        let _ = stream.write_all(&bytes);
        let _ = stream.flush();
    }
    let _ = stream.shutdown(Shutdown::Both);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Read};

    #[test]
    fn url_parsing_handles_ports_paths_queries_and_ipv6() {
        let u1 = parse_http_url("http://example.com").unwrap();
        assert_eq!(u1.connect_addr, "example.com:80");
        assert_eq!(u1.host_header, "example.com");
        assert_eq!(u1.target, "/");

        let u2 = parse_http_url("http://127.0.0.1:8080/api/items?a=1&b=two#frag").unwrap();
        assert_eq!(u2.connect_addr, "127.0.0.1:8080");
        assert_eq!(u2.host_header, "127.0.0.1:8080");
        assert_eq!(u2.target, "/api/items?a=1&b=two");

        let u3 = parse_http_url("http://127.0.0.1:8080?x=1").unwrap();
        assert_eq!(u3.target, "/?x=1");

        let u4 = parse_http_url("http://[::1]:9000/status").unwrap();
        assert_eq!(u4.connect_addr, "[::1]:9000");
        assert_eq!(u4.host_header, "[::1]:9000");
        assert_eq!(u4.target, "/status");

        let u5 = parse_http_url("HTTP://localhost/ping").unwrap();
        assert_eq!(u5.connect_addr, "localhost:80");
        assert_eq!(u5.target, "/ping");
    }

    #[test]
    fn url_parsing_rejects_https_with_reqwest_guidance() {
        let err = parse_http_url("https://example.com/secret").unwrap_err();
        assert!(err.message.contains("HTTPS"));
        assert!(err.message.contains("bag.toml"));
        assert!(err.message.contains("[dependencies]"));
        assert!(err.message.contains("reqwest"));

        let res = get("https://example.com");
        assert!(res.is_err());
        assert!(res.unwrap_err().message.contains("reqwest"));
    }

    #[test]
    fn chunked_transfer_decoding_handles_extensions_and_trailers() {
        let wire = concat!(
            "HTTP/1.1 200 OK\r\n",
            "Transfer-Encoding: gzip, chunked\r\n",
            "X-Test: alpha\r\n",
            "\r\n",
            "5;ext=1\r\n",
            "Hello\r\n",
            "8\r\n",
            ", World!\r\n",
            "0\r\n",
            "X-Trailer: ignored\r\n",
            "\r\n",
        );
        let mut cursor = Cursor::new(wire.as_bytes());
        let HeaderBlock::Head {
            start_line,
            headers,
        } = read_header_block(&mut cursor).unwrap()
        else {
            panic!("expected headers");
        };
        assert_eq!(parse_status_line(&start_line).unwrap(), 200);
        assert_eq!(lookup_header(&headers, "x-test").as_deref(), Some("alpha"));
        let body = read_body_bytes(&mut cursor, &headers, true).unwrap();
        assert_eq!(String::from_utf8(body).unwrap(), "Hello, World!");
    }

    #[test]
    fn request_and_response_header_lookup_and_query_params_work() {
        let mut headers = HashMap::new();
        headers.insert("Content-Type".to_owned(), "application/json".to_owned());
        headers.insert("X-Trace-Id".to_owned(), "abc-123".to_owned());
        let req = Request {
            method: "GET".to_owned(),
            path: "/search".to_owned(),
            query: "q=rust+lang&tag=v1%2E0&flag".to_owned(),
            body: String::new(),
            headers,
        };
        assert_eq!(req.header("content-type").as_deref(), Some("application/json"));
        assert_eq!(req.header("X-TRACE-ID").as_deref(), Some("abc-123"));
        assert_eq!(req.header("missing"), None);
        assert_eq!(req.query_param("q").as_deref(), Some("rust lang"));
        assert_eq!(req.query_param("tag").as_deref(), Some("v1.0"));
        assert_eq!(req.query_param("flag").as_deref(), Some(""));
        assert_eq!(req.query_param("nope"), None);

        let resp = Response::ok("ok").with_header("content-type", "text/html");
        assert!(resp.is_ok());
        assert_eq!(resp.header("Content-Type").as_deref(), Some("text/html"));
        assert_eq!(resp.headers.len(), 1);
        assert!(!Response::not_found("missing").is_ok());
    }

    #[test]
    fn server_get_post_echo_and_404_work_end_to_end() {
        let server = Server::bind("127.0.0.1:0").unwrap();
        let addr = server.local_addr();
        let greeting = "Bonjour".to_owned();
        server.get("/hello", move |req| {
            let who = req.query_param("name").unwrap_or_else(|| "world".to_owned());
            Response::ok(&format!("{greeting} {who} ({})", req.path))
                .with_header("X-Served-By", "baguette")
        });
        server.post("/echo", |req| {
            let ct = req.header("content-type").unwrap_or_default();
            Response::json(&req.body).with_header("X-Echo-Type", &ct)
        });

        let srv_handle = server.clone();
        let join = thread::spawn(move || srv_handle.serve_n(4).unwrap());

        let r1 = get(&format!("http://{addr}/hello?name=Alice")).unwrap();
        assert_eq!(r1.status, 200);
        assert!(r1.is_ok());
        assert_eq!(r1.body, "Bonjour Alice (/hello)");
        assert_eq!(r1.header("x-served-by").as_deref(), Some("baguette"));

        let r2 = post_json(&format!("http://{addr}/echo"), r#"{"ok":true}"#).unwrap();
        assert_eq!(r2.status, 200);
        assert_eq!(r2.body, r#"{"ok":true}"#);
        assert_eq!(r2.header("content-type").as_deref(), Some("application/json"));
        assert_eq!(r2.header("x-echo-type").as_deref(), Some("application/json"));

        let mut custom_headers = HashMap::new();
        custom_headers.insert("X-Custom".to_owned(), "42".to_owned());
        let r3 = request("POST", &format!("http://{addr}/echo"), "plain", &custom_headers).unwrap();
        assert_eq!(r3.status, 200);
        assert_eq!(r3.body, "plain");

        let r4 = get(&format!("http://{addr}/does-not-exist")).unwrap();
        assert_eq!(r4.status, 404);
        assert!(!r4.is_ok());

        join.join().unwrap();
    }

    #[test]
    fn client_handles_chunked_server_response_over_tcp() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 512];
            let _ = stream.read(&mut buf);
            let raw = concat!(
                "HTTP/1.1 200 OK\r\n",
                "Transfer-Encoding: chunked\r\n",
                "X-Mode: chunked\r\n",
                "\r\n",
                "3\r\n",
                "bag\r\n",
                "5\r\n",
                "uette\r\n",
                "0\r\n",
                "\r\n",
            );
            stream.write_all(raw.as_bytes()).unwrap();
            stream.flush().unwrap();
        });

        let resp = get(&format!("http://{addr}/chunk")).unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, "baguette");
        assert_eq!(resp.header("x-mode").as_deref(), Some("chunked"));
        handle.join().unwrap();
    }

    #[test]
    fn server_handles_concurrent_requests_across_worker_threads() {
        use std::sync::Barrier;

        let server = Server::bind("127.0.0.1:0").unwrap();
        let addr = server.local_addr();
        let barrier = Arc::new(Barrier::new(2));
        let handler_barrier = Arc::clone(&barrier);
        server.get("/sync", move |_| {
            handler_barrier.wait();
            Response::ok("concurrent-ok")
        });

        let srv_handle = server.clone();
        let srv_join = thread::spawn(move || srv_handle.serve_n(2).unwrap());

        let addr1 = addr.clone();
        let c1 = thread::spawn(move || get(&format!("http://{addr1}/sync")).unwrap());
        let addr2 = addr;
        let c2 = thread::spawn(move || get(&format!("http://{addr2}/sync")).unwrap());

        let r1 = c1.join().unwrap();
        let r2 = c2.join().unwrap();
        assert_eq!(r1.body, "concurrent-ok");
        assert_eq!(r2.body, "concurrent-ok");
        srv_join.join().unwrap();
    }

    #[test]
    fn server_returns_400_on_malformed_request_and_rejects_invalid_inputs() {
        assert!(parse_http_url("").is_err());
        assert!(parse_http_url("ftp://example.com").is_err());
        assert!(parse_http_url("http://127.0.0.1:0/bad").is_err());
        assert!(parse_http_url("http://user:pass@example.com").is_err());
        assert!(normalize_http_method("BAD METHOD").is_err());

        let mut bad_hdrs = HashMap::new();
        bad_hdrs.insert("X-Bad".to_owned(), "val\r\nInjected: 1".to_owned());
        assert!(request("GET", "http://127.0.0.1:1/", "", &bad_hdrs).is_err());

        let server = Server::bind("127.0.0.1:0").unwrap();
        assert!(server.serve_n(-1).is_err());
        assert!(format!("{server}").contains("http.Server("));
        assert!(format!("{server:?}").contains("Server"));

        let addr = server.local_addr();
        let srv_handle = server.clone();
        let join = thread::spawn(move || srv_handle.serve_one().unwrap());

        let mut raw_stream = TcpStream::connect(&addr).unwrap();
        raw_stream.write_all(b"GARBAGE_NOT_HTTP\r\n\r\n").unwrap();
        raw_stream.flush().unwrap();
        let mut raw_resp = String::new();
        raw_stream.read_to_string(&mut raw_resp).unwrap();
        assert!(raw_resp.starts_with("HTTP/1.1 400 Bad Request"));
        join.join().unwrap();
    }
}
