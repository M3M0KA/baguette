//! Baguette Language Server Protocol (LSP 3.17) implementation.
//!
//! Zero-dependency JSON-RPC 2.0 server backed by the full Baguette compiler frontend:
//! `bag-lexer` -> `bag-parser` -> `bag-resolve` -> `bag-types` -> `bag-lower` -> `bag-ownership`.

mod analysis;
mod features;
mod json;
mod position;
mod protocol;

use std::collections::HashMap;
use std::io::{self, BufRead, Write};

use crate::analysis::{analyze_document_with_workspace, diagnostics_to_lsp, AnalyzedDocument};
use crate::json::{parse_json, JsonValue};
use crate::position::{LspPosition, LspRange};
use crate::protocol::{
    notification, read_message, response_err, response_ok, write_message, INVALID_PARAMS,
    INVALID_REQUEST, METHOD_NOT_FOUND, PARSE_ERROR, SERVER_NOT_INITIALIZED,
};

/// Stateful LSP 3.17 server handling JSON-RPC 2.0 messages over a byte stream.
#[derive(Debug, Default)]
pub struct LspServer {
    documents: HashMap<String, AnalyzedDocument>,
    initialized: bool,
    shutdown_requested: bool,
}

impl LspServer {
    /// Creates a new [`LspServer`] instance.
    pub fn new() -> Self {
        Self::default()
    }

    /// Runs the LSP JSON-RPC loop over the provided buffered reader and writer.
    pub fn run_io<R: BufRead, W: Write>(&mut self, mut reader: R, mut writer: W) -> io::Result<()> {
        while let Some(raw) = read_message(&mut reader)? {
            let msg = match parse_json(&raw) {
                Ok(v) => v,
                Err(e) => {
                    let err =
                        response_err(JsonValue::Null, PARSE_ERROR, format!("parse error: {e}"));
                    write_message(&mut writer, &err)?;
                    continue;
                }
            };

            let Some(method) = msg.get_str("method") else {
                if let Some(id) = msg.get("id").cloned() {
                    let err = response_err(id, INVALID_REQUEST, "missing JSON-RPC method");
                    write_message(&mut writer, &err)?;
                }
                continue;
            };

            let id = msg.get("id").cloned();
            let params = msg.get("params");

            if method == "exit" {
                break;
            }

            if !self.initialized && method != "initialize" && method != "shutdown" {
                if let Some(req_id) = id {
                    let err = response_err(
                        req_id,
                        SERVER_NOT_INITIALIZED,
                        "server has not been initialized",
                    );
                    write_message(&mut writer, &err)?;
                }
                continue;
            }

            match id {
                Some(req_id) => {
                    let reply = self.handle_request(req_id, method, params);
                    write_message(&mut writer, &reply)?;
                }
                None => {
                    if let Some(notif) = self.handle_notification(method, params) {
                        write_message(&mut writer, &notif)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn handle_request(
        &mut self,
        id: JsonValue,
        method: &str,
        params: Option<&JsonValue>,
    ) -> JsonValue {
        match method {
            "initialize" => {
                self.initialized = true;
                response_ok(id, server_initialize_result())
            }
            "shutdown" => {
                self.shutdown_requested = true;
                response_ok(id, JsonValue::Null)
            }
            "textDocument/hover" => self.handle_hover(id, params),
            "textDocument/inlayHint" => self.handle_inlay_hint(id, params),
            "textDocument/definition" => self.handle_definition(id, params),
            "textDocument/documentSymbol" => self.handle_document_symbol(id, params),
            "textDocument/formatting" => self.handle_formatting(id, params),
            other => response_err(id, METHOD_NOT_FOUND, format!("method not found: {other}")),
        }
    }

    fn handle_notification(
        &mut self,
        method: &str,
        params: Option<&JsonValue>,
    ) -> Option<JsonValue> {
        match method {
            "initialized" => None,
            "textDocument/didOpen" => {
                let td = params?.get("textDocument")?;
                let uri = td.get_str("uri")?.to_owned();
                let version = td.get_i64("version");
                let text = td.get_str("text")?.to_owned();
                let open_sources = self.open_sources_snapshot();
                let doc =
                    analyze_document_with_workspace(uri.clone(), version, text, &open_sources);
                let notif = publish_diagnostics_notification(&doc);
                self.documents.insert(uri, doc);
                Some(notif)
            }
            "textDocument/didChange" => {
                let p = params?;
                let td = p.get("textDocument")?;
                let uri = td.get_str("uri")?.to_owned();
                let version = td.get_i64("version");
                let changes = p.get("contentChanges")?.as_array()?;
                let new_text = changes.last()?.get_str("text")?.to_owned();
                let open_sources = self.open_sources_snapshot();
                let doc =
                    analyze_document_with_workspace(uri.clone(), version, new_text, &open_sources);
                let notif = publish_diagnostics_notification(&doc);
                self.documents.insert(uri, doc);
                Some(notif)
            }
            "textDocument/didClose" => {
                let uri = params?.get("textDocument")?.get_str("uri")?.to_owned();
                self.documents.remove(&uri);
                Some(notification(
                    "textDocument/publishDiagnostics",
                    JsonValue::object([
                        ("uri", JsonValue::from(uri)),
                        ("diagnostics", JsonValue::Array(Vec::new())),
                    ]),
                ))
            }
            _ => None,
        }
    }

    fn open_sources_snapshot(&self) -> HashMap<String, String> {
        self.documents
            .iter()
            .map(|(u, d)| (u.clone(), d.file.source().to_owned()))
            .collect()
    }

    fn handle_hover(&self, id: JsonValue, params: Option<&JsonValue>) -> JsonValue {
        let Some((uri, pos)) = extract_text_doc_position(params) else {
            return response_err(id, INVALID_PARAMS, "invalid textDocument/hover params");
        };
        let result = self
            .documents
            .get(uri)
            .and_then(|doc| features::hover(doc, pos))
            .unwrap_or(JsonValue::Null);
        response_ok(id, result)
    }

    fn handle_inlay_hint(&self, id: JsonValue, params: Option<&JsonValue>) -> JsonValue {
        let Some(p) = params else {
            return response_err(id, INVALID_PARAMS, "missing textDocument/inlayHint params");
        };
        let Some(uri) = p.get("textDocument").and_then(|td| td.get_str("uri")) else {
            return response_err(id, INVALID_PARAMS, "missing textDocument.uri");
        };
        let range = p.get("range").and_then(LspRange::from_json);
        let hints = self
            .documents
            .get(uri)
            .map(|doc| features::inlay_hints(doc, range))
            .unwrap_or_default();
        response_ok(id, JsonValue::Array(hints))
    }

    fn handle_definition(&self, id: JsonValue, params: Option<&JsonValue>) -> JsonValue {
        let Some((uri, pos)) = extract_text_doc_position(params) else {
            return response_err(id, INVALID_PARAMS, "invalid textDocument/definition params");
        };
        let result = self
            .documents
            .get(uri)
            .and_then(|doc| features::goto_definition(doc, pos))
            .unwrap_or(JsonValue::Null);
        response_ok(id, result)
    }

    fn handle_document_symbol(&self, id: JsonValue, params: Option<&JsonValue>) -> JsonValue {
        let Some(uri) = params
            .and_then(|p| p.get("textDocument"))
            .and_then(|td| td.get_str("uri"))
        else {
            return response_err(id, INVALID_PARAMS, "missing textDocument.uri");
        };
        let symbols = self
            .documents
            .get(uri)
            .map(features::document_symbols)
            .unwrap_or_default();
        response_ok(id, JsonValue::Array(symbols))
    }

    fn handle_formatting(&self, id: JsonValue, params: Option<&JsonValue>) -> JsonValue {
        let Some(p) = params else {
            return response_err(id, INVALID_PARAMS, "missing textDocument/formatting params");
        };
        let Some(uri) = p.get("textDocument").and_then(|td| td.get_str("uri")) else {
            return response_err(id, INVALID_PARAMS, "missing textDocument.uri");
        };
        let options = p.get("options");
        let edits = self
            .documents
            .get(uri)
            .map(|doc| features::format_document(doc, options))
            .unwrap_or_default();
        response_ok(id, JsonValue::Array(edits))
    }
}

fn extract_text_doc_position(params: Option<&JsonValue>) -> Option<(&str, LspPosition)> {
    let p = params?;
    let uri = p.get("textDocument")?.get_str("uri")?;
    let pos = LspPosition::from_json(p.get("position")?)?;
    Some((uri, pos))
}

fn publish_diagnostics_notification(doc: &AnalyzedDocument) -> JsonValue {
    let mut entries = vec![
        ("uri", JsonValue::from(doc.uri.as_str())),
        ("diagnostics", JsonValue::Array(diagnostics_to_lsp(doc))),
    ];
    if let Some(v) = doc.version {
        entries.push(("version", JsonValue::from(v)));
    }
    notification(
        "textDocument/publishDiagnostics",
        JsonValue::object(entries),
    )
}

fn server_initialize_result() -> JsonValue {
    JsonValue::object([
        (
            "capabilities",
            JsonValue::object([
                ("textDocumentSync", JsonValue::from(1u32)),
                ("hoverProvider", JsonValue::from(true)),
                ("definitionProvider", JsonValue::from(true)),
                ("documentSymbolProvider", JsonValue::from(true)),
                ("inlayHintProvider", JsonValue::from(true)),
                ("documentFormattingProvider", JsonValue::from(true)),
            ]),
        ),
        (
            "serverInfo",
            JsonValue::object([
                ("name", JsonValue::from("bag-lsp")),
                ("version", JsonValue::from(env!("CARGO_PKG_VERSION"))),
            ]),
        ),
    ])
}

/// Runs a [`LspServer`] on process standard input and standard output.
pub fn run_stdio() -> io::Result<()> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut server = LspServer::new();
    server.run_io(stdin.lock(), stdout.lock())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::encode_frame;
    use std::io::Cursor;

    fn req(id: i64, method: &str, params: JsonValue) -> Vec<u8> {
        encode_frame(&JsonValue::object([
            ("jsonrpc", JsonValue::from("2.0")),
            ("id", JsonValue::from(id)),
            ("method", JsonValue::from(method)),
            ("params", params),
        ]))
    }

    fn notif(method: &str, params: JsonValue) -> Vec<u8> {
        encode_frame(&notification(method, params))
    }

    fn run_session(frames: Vec<Vec<u8>>) -> Vec<JsonValue> {
        let mut input_bytes = Vec::new();
        for f in frames {
            input_bytes.extend_from_slice(&f);
        }
        let mut server = LspServer::new();
        let mut output_bytes = Vec::new();
        server
            .run_io(Cursor::new(input_bytes), &mut output_bytes)
            .unwrap();

        let mut cursor = Cursor::new(output_bytes);
        let mut messages = Vec::new();
        while let Some(raw) = read_message(&mut cursor).unwrap() {
            messages.push(parse_json(&raw).unwrap());
        }
        messages
    }

    fn find_response(msgs: &[JsonValue], id: i64) -> &JsonValue {
        msgs.iter()
            .find(|m| m.get_i64("id") == Some(id))
            .unwrap_or_else(|| panic!("no response with id={id} in {msgs:#?}"))
    }

    fn find_all_diagnostics(msgs: &[JsonValue]) -> Vec<&JsonValue> {
        msgs.iter()
            .filter(|m| m.get_str("method") == Some("textDocument/publishDiagnostics"))
            .collect()
    }

    #[test]
    fn stub_server_runs_empty_io() {
        let mut server = LspServer::new();
        let input = Cursor::new(Vec::<u8>::new());
        let mut output = Vec::<u8>::new();
        server.run_io(input, &mut output).unwrap();
        assert!(output.is_empty());
    }

    #[test]
    fn lifecycle_initialize_shutdown_exit_and_unknown_methods() {
        let msgs = run_session(vec![
            // Unknown request before initialize -> SERVER_NOT_INITIALIZED (-32002)
            req(
                0,
                "textDocument/hover",
                JsonValue::object(Vec::<(&str, JsonValue)>::new()),
            ),
            // Initialize
            req(
                1,
                "initialize",
                JsonValue::object(Vec::<(&str, JsonValue)>::new()),
            ),
            // Initialized notification
            notif(
                "initialized",
                JsonValue::object(Vec::<(&str, JsonValue)>::new()),
            ),
            // Unknown notification -> ignored (no output)
            notif("$/customPing", JsonValue::Null),
            // Unknown request -> MethodNotFound (-32601)
            req(2, "baguette/doesNotExist", JsonValue::Null),
            // Shutdown
            req(3, "shutdown", JsonValue::Null),
            // Exit
            notif("exit", JsonValue::Null),
        ]);

        let r0 = find_response(&msgs, 0);
        assert_eq!(
            r0.get("error").and_then(|e| e.get_i64("code")),
            Some(SERVER_NOT_INITIALIZED)
        );

        let r1 = find_response(&msgs, 1);
        let caps = r1
            .get("result")
            .and_then(|r| r.get("capabilities"))
            .unwrap();
        assert_eq!(caps.get_u32("textDocumentSync"), Some(1));
        assert_eq!(caps.get_bool("hoverProvider"), Some(true));
        assert_eq!(caps.get_bool("definitionProvider"), Some(true));
        assert_eq!(caps.get_bool("documentSymbolProvider"), Some(true));
        assert_eq!(caps.get_bool("inlayHintProvider"), Some(true));
        assert_eq!(caps.get_bool("documentFormattingProvider"), Some(true));

        let r2 = find_response(&msgs, 2);
        assert_eq!(
            r2.get("error").and_then(|e| e.get_i64("code")),
            Some(METHOD_NOT_FOUND)
        );

        let r3 = find_response(&msgs, 3);
        assert_eq!(r3.get("result"), Some(&JsonValue::Null));
    }

    #[test]
    fn did_open_hover_inlay_hints_definition_symbols_and_auto_clone_lint() {
        let uri = "file:///workspace/demo.bag";
        let source = "\
struct Point:
    x: f64
    y: f64

    def scale(self, k: f64):
        self.x *= k

def add(a, b):
    return a + b

def greet(name: str):
    println(name)

def consume(s: str) -> str:
    return s

def main():
    p = Point(x=1.0, y=2.0)
    p.scale(2.0)
    total = add(1, 2)
    greet(\"baguette\")
    msg = \"hello\"
    a = consume(msg)
    b = consume(msg)
    println(a)
    println(b)
";

        // Locate exact positions for queries.
        let file = bag_span::SourceFile::new(bag_span::FileId(0), "demo.bag", source);
        let add_call_off = source.find("add(1, 2)").unwrap() as u32;
        let add_call_pos = crate::position::offset_to_position(&file, add_call_off + 1);
        let greet_decl_off = source.find("def greet").unwrap() as u32 + 4;
        let greet_decl_pos = crate::position::offset_to_position(&file, greet_decl_off);
        let scale_call_off = source.find("p.scale(2.0)").unwrap() as u32 + 2;
        let scale_call_pos = crate::position::offset_to_position(&file, scale_call_off);

        let msgs = run_session(vec![
            req(
                1,
                "initialize",
                JsonValue::object(Vec::<(&str, JsonValue)>::new()),
            ),
            notif(
                "initialized",
                JsonValue::object(Vec::<(&str, JsonValue)>::new()),
            ),
            notif(
                "textDocument/didOpen",
                JsonValue::object([(
                    "textDocument",
                    JsonValue::object([
                        ("uri", JsonValue::from(uri)),
                        ("languageId", JsonValue::from("baguette")),
                        ("version", JsonValue::from(1i64)),
                        ("text", JsonValue::from(source)),
                    ]),
                )]),
            ),
            // Hover on `add` call
            req(
                2,
                "textDocument/hover",
                JsonValue::object([
                    (
                        "textDocument",
                        JsonValue::object([("uri", JsonValue::from(uri))]),
                    ),
                    ("position", add_call_pos.to_json()),
                ]),
            ),
            // Hover on `greet` declaration (checks inferred borrow mode `&str`)
            req(
                3,
                "textDocument/hover",
                JsonValue::object([
                    (
                        "textDocument",
                        JsonValue::object([("uri", JsonValue::from(uri))]),
                    ),
                    ("position", greet_decl_pos.to_json()),
                ]),
            ),
            // Go-to-definition from `add(1, 2)` -> `def add(a, b):`
            req(
                4,
                "textDocument/definition",
                JsonValue::object([
                    (
                        "textDocument",
                        JsonValue::object([("uri", JsonValue::from(uri))]),
                    ),
                    ("position", add_call_pos.to_json()),
                ]),
            ),
            // Go-to-definition from `p.scale(2.0)` -> `def scale`
            req(
                5,
                "textDocument/definition",
                JsonValue::object([
                    (
                        "textDocument",
                        JsonValue::object([("uri", JsonValue::from(uri))]),
                    ),
                    ("position", scale_call_pos.to_json()),
                ]),
            ),
            // Inlay hints across document
            req(
                6,
                "textDocument/inlayHint",
                JsonValue::object([(
                    "textDocument",
                    JsonValue::object([("uri", JsonValue::from(uri))]),
                )]),
            ),
            // Document symbols
            req(
                7,
                "textDocument/documentSymbol",
                JsonValue::object([(
                    "textDocument",
                    JsonValue::object([("uri", JsonValue::from(uri))]),
                )]),
            ),
            req(8, "shutdown", JsonValue::Null),
            notif("exit", JsonValue::Null),
        ]);

        // 1. publishDiagnostics should include L0001 (auto-clone) and 0 hard errors.
        let diag_notifs = find_all_diagnostics(&msgs);
        assert_eq!(diag_notifs.len(), 1);
        let diags = diag_notifs[0]
            .get("params")
            .and_then(|p| p.get("diagnostics"))
            .and_then(|d| d.as_array())
            .unwrap();
        assert!(
            !diags.iter().any(|d| d.get_u32("severity") == Some(1)),
            "unexpected hard errors: {diags:#?}"
        );
        assert!(
            diags.iter().any(|d| d.get_str("code") == Some("L0001")),
            "expected L0001 implicit-clone lint in {diags:#?}"
        );

        // 2. Hover on `add` shows inferred signature.
        let hover_add = find_response(&msgs, 2)
            .get("result")
            .and_then(|r| r.get("contents"))
            .and_then(|c| c.get_str("value"))
            .unwrap();
        assert!(
            hover_add.contains("def add") && hover_add.contains("->"),
            "unexpected hover for add: {hover_add}"
        );

        // 3. Hover on `greet` shows inferred borrow mode (`&str` / shared borrow).
        let hover_greet = find_response(&msgs, 3)
            .get("result")
            .and_then(|r| r.get("contents"))
            .and_then(|c| c.get_str("value"))
            .unwrap();
        assert!(
            hover_greet.contains("def greet") && hover_greet.contains("&str"),
            "expected inferred &str borrow mode in greet hover, got: {hover_greet}"
        );

        // 4. Definition on `add` resolves to `def add` line (line 7, 0-based).
        let def_add = find_response(&msgs, 4).get("result").unwrap();
        assert_eq!(def_add.get_str("uri"), Some(uri));
        let def_add_line = def_add
            .get("range")
            .and_then(|r| r.get("start"))
            .and_then(|s| s.get_u32("line"));
        let expected_add_line =
            crate::position::offset_to_position(&file, source.find("def add").unwrap() as u32).line;
        assert_eq!(def_add_line, Some(expected_add_line));

        // 5. Definition on `p.scale` resolves to `def scale`.
        let def_scale = find_response(&msgs, 5).get("result").unwrap();
        let def_scale_line = def_scale
            .get("range")
            .and_then(|r| r.get("start"))
            .and_then(|s| s.get_u32("line"));
        let expected_scale_line =
            crate::position::offset_to_position(&file, source.find("def scale").unwrap() as u32)
                .line;
        assert_eq!(def_scale_line, Some(expected_scale_line));

        // 6. Inlay hints emit parameter, return type, and local hints.
        let hints = find_response(&msgs, 6)
            .get("result")
            .and_then(|r| r.as_array())
            .unwrap();
        let labels: Vec<&str> = hints.iter().filter_map(|h| h.get_str("label")).collect();
        assert!(
            labels.iter().any(|l| l.starts_with("-> ")),
            "expected return type inlay hint, got: {labels:?}"
        );
        assert!(
            labels.iter().any(|l| l.contains("Point")),
            "expected local `p: mut Point` inlay hint, got: {labels:?}"
        );
        assert!(
            labels.iter().any(|l| l.contains("i32")),
            "expected param/local i32 inlay hint, got: {labels:?}"
        );

        // 7. Document symbols include `Point` (with children `x`, `y`, `scale`) and `add`, `greet`, `main`.
        let symbols = find_response(&msgs, 7)
            .get("result")
            .and_then(|r| r.as_array())
            .unwrap();
        let point_sym = symbols
            .iter()
            .find(|s| s.get_str("name") == Some("Point"))
            .expect("expected Point document symbol");
        let point_children: Vec<&str> = point_sym
            .get("children")
            .and_then(|c| c.as_array())
            .unwrap()
            .iter()
            .filter_map(|c| c.get_str("name"))
            .collect();
        assert!(point_children.contains(&"x"));
        assert!(point_children.contains(&"y"));
        assert!(point_children.contains(&"scale"));
        assert!(symbols.iter().any(|s| s.get_str("name") == Some("add")));
        assert!(symbols.iter().any(|s| s.get_str("name") == Some("main")));
    }

    #[test]
    fn did_change_updates_and_clears_e0001_diagnostics() {
        let uri = "file:///workspace/style.bag";
        let valid = "def main():\n    x = 1\n    println(x)\n";
        let mixed_style_err = "def main():\n    if true {\n        pass\n    }\n";

        let msgs = run_session(vec![
            req(
                1,
                "initialize",
                JsonValue::object(Vec::<(&str, JsonValue)>::new()),
            ),
            notif(
                "initialized",
                JsonValue::object(Vec::<(&str, JsonValue)>::new()),
            ),
            notif(
                "textDocument/didOpen",
                JsonValue::object([(
                    "textDocument",
                    JsonValue::object([
                        ("uri", JsonValue::from(uri)),
                        ("version", JsonValue::from(1i64)),
                        ("text", JsonValue::from(valid)),
                    ]),
                )]),
            ),
            notif(
                "textDocument/didChange",
                JsonValue::object([
                    (
                        "textDocument",
                        JsonValue::object([
                            ("uri", JsonValue::from(uri)),
                            ("version", JsonValue::from(2i64)),
                        ]),
                    ),
                    (
                        "contentChanges",
                        JsonValue::Array(vec![JsonValue::object([(
                            "text",
                            JsonValue::from(mixed_style_err),
                        )])]),
                    ),
                ]),
            ),
            notif(
                "textDocument/didChange",
                JsonValue::object([
                    (
                        "textDocument",
                        JsonValue::object([
                            ("uri", JsonValue::from(uri)),
                            ("version", JsonValue::from(3i64)),
                        ]),
                    ),
                    (
                        "contentChanges",
                        JsonValue::Array(vec![JsonValue::object([(
                            "text",
                            JsonValue::from(valid),
                        )])]),
                    ),
                ]),
            ),
            notif(
                "textDocument/didClose",
                JsonValue::object([(
                    "textDocument",
                    JsonValue::object([("uri", JsonValue::from(uri))]),
                )]),
            ),
            req(2, "shutdown", JsonValue::Null),
            notif("exit", JsonValue::Null),
        ]);

        let diag_notifs = find_all_diagnostics(&msgs);
        assert_eq!(diag_notifs.len(), 4);

        let d1 = diag_notifs[0]
            .get("params")
            .unwrap()
            .get("diagnostics")
            .unwrap()
            .as_array()
            .unwrap();
        assert!(
            d1.is_empty(),
            "valid file should have 0 diagnostics: {d1:#?}"
        );

        let d2 = diag_notifs[1]
            .get("params")
            .unwrap()
            .get("diagnostics")
            .unwrap()
            .as_array()
            .unwrap();
        assert!(
            d2.iter()
                .any(|d| d.get_str("code") == Some("E0001") && d.get_u32("severity") == Some(1)),
            "expected E0001 mixed-style error, got: {d2:#?}"
        );

        let d3 = diag_notifs[2]
            .get("params")
            .unwrap()
            .get("diagnostics")
            .unwrap()
            .as_array()
            .unwrap();
        assert!(
            d3.is_empty(),
            "fixing error should clear diagnostics: {d3:#?}"
        );

        let d4 = diag_notifs[3]
            .get("params")
            .unwrap()
            .get("diagnostics")
            .unwrap()
            .as_array()
            .unwrap();
        assert!(d4.is_empty(), "didClose should publish empty diagnostics");
    }

    #[test]
    fn formatting_request_returns_valid_response() {
        let uri = "file:///workspace/fmt.bag";
        let source = "def main():\n    pass\n";

        let msgs = run_session(vec![
            req(
                1,
                "initialize",
                JsonValue::object(Vec::<(&str, JsonValue)>::new()),
            ),
            notif(
                "initialized",
                JsonValue::object(Vec::<(&str, JsonValue)>::new()),
            ),
            notif(
                "textDocument/didOpen",
                JsonValue::object([(
                    "textDocument",
                    JsonValue::object([
                        ("uri", JsonValue::from(uri)),
                        ("version", JsonValue::from(1i64)),
                        ("text", JsonValue::from(source)),
                    ]),
                )]),
            ),
            req(
                2,
                "textDocument/formatting",
                JsonValue::object([
                    (
                        "textDocument",
                        JsonValue::object([("uri", JsonValue::from(uri))]),
                    ),
                    (
                        "options",
                        JsonValue::object([
                            ("tabSize", JsonValue::from(4u32)),
                            ("insertSpaces", JsonValue::from(true)),
                        ]),
                    ),
                ]),
            ),
            req(3, "shutdown", JsonValue::Null),
            notif("exit", JsonValue::Null),
        ]);

        let r2 = find_response(&msgs, 2);
        assert!(
            r2.get("result").and_then(|r| r.as_array()).is_some(),
            "expected array result from textDocument/formatting, got: {r2:#?}"
        );
    }

    #[test]
    fn recursive_struct_smart_ptr_and_mut_local_hover() {
        let uri = "file:///workspace/node.bag";
        let source = "\
struct Node:
    val: i32
    next: Node?

def main():
    count = 0
    count += 1
    println(count)
";
        let file = bag_span::SourceFile::new(bag_span::FileId(0), "node.bag", source);
        let next_field_off = source.find("next: Node?").unwrap() as u32;
        let next_pos = crate::position::offset_to_position(&file, next_field_off + 1);
        let count_off = source.find("count = 0").unwrap() as u32;
        let count_pos = crate::position::offset_to_position(&file, count_off + 1);

        let msgs = run_session(vec![
            req(
                1,
                "initialize",
                JsonValue::object(Vec::<(&str, JsonValue)>::new()),
            ),
            notif(
                "initialized",
                JsonValue::object(Vec::<(&str, JsonValue)>::new()),
            ),
            notif(
                "textDocument/didOpen",
                JsonValue::object([(
                    "textDocument",
                    JsonValue::object([
                        ("uri", JsonValue::from(uri)),
                        ("version", JsonValue::from(1i64)),
                        ("text", JsonValue::from(source)),
                    ]),
                )]),
            ),
            req(
                2,
                "textDocument/hover",
                JsonValue::object([
                    (
                        "textDocument",
                        JsonValue::object([("uri", JsonValue::from(uri))]),
                    ),
                    ("position", next_pos.to_json()),
                ]),
            ),
            req(
                3,
                "textDocument/hover",
                JsonValue::object([
                    (
                        "textDocument",
                        JsonValue::object([("uri", JsonValue::from(uri))]),
                    ),
                    ("position", count_pos.to_json()),
                ]),
            ),
            req(4, "shutdown", JsonValue::Null),
            notif("exit", JsonValue::Null),
        ]);

        let hover_next = find_response(&msgs, 2)
            .get("result")
            .and_then(|r| r.get("contents"))
            .and_then(|c| c.get_str("value"))
            .unwrap();
        assert!(
            hover_next.contains("Box"),
            "expected Box smart pointer on recursive field `next`, got: {hover_next}"
        );

        let hover_count = find_response(&msgs, 3)
            .get("result")
            .and_then(|r| r.get("contents"))
            .and_then(|c| c.get_str("value"))
            .unwrap();
        assert!(
            hover_count.contains("mut count") && hover_count.contains("i32"),
            "expected `mut count: i32` in hover, got: {hover_count}"
        );
    }

    #[test]
    fn document_symbols_enum_protocol_impl_const_type_alias_and_raises_hover() {
        let uri = "file:///workspace/shapes.bag";
        let source = "\
const PI = 3.14159
type Meter = f64

protocol Area:
    def area(self) -> f64

enum Shape:
    Circle(r: f64)
    Unit

    def is_unit(self) -> bool:
        return true

def parse_dim(raw: str) -> f64 raises str:
    if raw == \"\":
        raise \"empty\"
    return 1.0
";
        let file = bag_span::SourceFile::new(bag_span::FileId(0), "shapes.bag", source);
        let parse_dim_off = source.find("def parse_dim").unwrap() as u32 + 4;
        let parse_dim_pos = crate::position::offset_to_position(&file, parse_dim_off);

        let msgs = run_session(vec![
            req(
                1,
                "initialize",
                JsonValue::object(Vec::<(&str, JsonValue)>::new()),
            ),
            notif(
                "initialized",
                JsonValue::object(Vec::<(&str, JsonValue)>::new()),
            ),
            notif(
                "textDocument/didOpen",
                JsonValue::object([(
                    "textDocument",
                    JsonValue::object([
                        ("uri", JsonValue::from(uri)),
                        ("version", JsonValue::from(1i64)),
                        ("text", JsonValue::from(source)),
                    ]),
                )]),
            ),
            req(
                2,
                "textDocument/documentSymbol",
                JsonValue::object([(
                    "textDocument",
                    JsonValue::object([("uri", JsonValue::from(uri))]),
                )]),
            ),
            req(
                3,
                "textDocument/hover",
                JsonValue::object([
                    (
                        "textDocument",
                        JsonValue::object([("uri", JsonValue::from(uri))]),
                    ),
                    ("position", parse_dim_pos.to_json()),
                ]),
            ),
            // Range-filtered inlayHint covering only line 0 (`const PI = 3.14159`)
            req(
                4,
                "textDocument/inlayHint",
                JsonValue::object([
                    (
                        "textDocument",
                        JsonValue::object([("uri", JsonValue::from(uri))]),
                    ),
                    (
                        "range",
                        LspRange::new(LspPosition::new(0, 0), LspPosition::new(0, 30)).to_json(),
                    ),
                ]),
            ),
            req(5, "shutdown", JsonValue::Null),
            notif("exit", JsonValue::Null),
        ]);

        let symbols = find_response(&msgs, 2)
            .get("result")
            .and_then(|r| r.as_array())
            .unwrap();
        let names: Vec<&str> = symbols.iter().filter_map(|s| s.get_str("name")).collect();
        assert!(names.contains(&"PI"));
        assert!(names.contains(&"Meter"));
        assert!(names.contains(&"Area"));
        assert!(names.contains(&"Shape"));
        assert!(names.contains(&"parse_dim"));

        let shape = symbols
            .iter()
            .find(|s| s.get_str("name") == Some("Shape"))
            .unwrap();
        let shape_children: Vec<&str> = shape
            .get("children")
            .and_then(|c| c.as_array())
            .unwrap()
            .iter()
            .filter_map(|c| c.get_str("name"))
            .collect();
        assert!(shape_children.contains(&"Circle"));
        assert!(shape_children.contains(&"Unit"));
        assert!(shape_children.contains(&"is_unit"));

        let hover_parse = find_response(&msgs, 3)
            .get("result")
            .and_then(|r| r.get("contents"))
            .and_then(|c| c.get_str("value"))
            .unwrap();
        assert!(
            hover_parse.contains("def parse_dim") && hover_parse.contains("raises str"),
            "expected raises str in hover, got: {hover_parse}"
        );

        let line0_hints = find_response(&msgs, 4)
            .get("result")
            .and_then(|r| r.as_array())
            .unwrap();
        assert_eq!(line0_hints.len(), 1);
        assert_eq!(line0_hints[0].get_str("label"), Some(": f64"));
    }

    #[test]
    fn malformed_json_returns_parse_error_and_continues() {
        let bad_body = "{not valid json";
        let bad_frame =
            format!("Content-Length: {}\r\n\r\n{}", bad_body.len(), bad_body).into_bytes();
        let msgs = run_session(vec![
            bad_frame,
            req(
                1,
                "initialize",
                JsonValue::object(Vec::<(&str, JsonValue)>::new()),
            ),
            req(2, "shutdown", JsonValue::Null),
            notif("exit", JsonValue::Null),
        ]);

        assert_eq!(
            msgs[0].get("error").and_then(|e| e.get_i64("code")),
            Some(PARSE_ERROR)
        );
        assert!(find_response(&msgs, 1).get("result").is_some());
        assert_eq!(
            find_response(&msgs, 2).get("result"),
            Some(&JsonValue::Null)
        );
    }

    #[test]
    fn async_def_await_hover_inlay_hints_symbols_and_e0308_diagnostic() {
        let uri = "file:///workspace/async_demo.bag";
        let source = "\
struct Client:
    id: i32

    async def ping(self) -> i32:
        return self.id

async def compute(a, b):
    return a + b

async def fetch(ok: bool) -> i32 raises IoError:
    if ok:
        return await compute(10, 32)
    raise IoError.new(\"fail\")

async def main():
    val = await compute(19, 23)
    fut = compute(1, 2)
    out = await fut
    println(val)
    println(out)
";
        let file = bag_span::SourceFile::new(bag_span::FileId(0), "async_demo.bag", source);
        let compute_decl_off = source.find("async def compute").unwrap() as u32 + 10;
        let compute_decl_pos = crate::position::offset_to_position(&file, compute_decl_off);
        let fetch_decl_off = source.find("async def fetch").unwrap() as u32 + 10;
        let fetch_decl_pos = crate::position::offset_to_position(&file, fetch_decl_off);
        let await_kw_off = source.find("await fut").unwrap() as u32 + 1;
        let await_kw_pos = crate::position::offset_to_position(&file, await_kw_off);

        let msgs = run_session(vec![
            req(1, "initialize", JsonValue::object(Vec::<(&str, JsonValue)>::new())),
            notif("initialized", JsonValue::object(Vec::<(&str, JsonValue)>::new())),
            notif(
                "textDocument/didOpen",
                JsonValue::object([(
                    "textDocument",
                    JsonValue::object([
                        ("uri", JsonValue::from(uri)),
                        ("version", JsonValue::from(1i64)),
                        ("text", JsonValue::from(source)),
                    ]),
                )]),
            ),
            req(
                2,
                "textDocument/hover",
                JsonValue::object([
                    ("textDocument", JsonValue::object([("uri", JsonValue::from(uri))])),
                    ("position", compute_decl_pos.to_json()),
                ]),
            ),
            req(
                3,
                "textDocument/hover",
                JsonValue::object([
                    ("textDocument", JsonValue::object([("uri", JsonValue::from(uri))])),
                    ("position", fetch_decl_pos.to_json()),
                ]),
            ),
            req(
                4,
                "textDocument/hover",
                JsonValue::object([
                    ("textDocument", JsonValue::object([("uri", JsonValue::from(uri))])),
                    ("position", await_kw_pos.to_json()),
                ]),
            ),
            req(
                5,
                "textDocument/inlayHint",
                JsonValue::object([(
                    "textDocument",
                    JsonValue::object([("uri", JsonValue::from(uri))]),
                )]),
            ),
            req(
                6,
                "textDocument/documentSymbol",
                JsonValue::object([(
                    "textDocument",
                    JsonValue::object([("uri", JsonValue::from(uri))]),
                )]),
            ),
            // Now introduce an E0308 diagnostic (`await` outside `async def`).
            notif(
                "textDocument/didChange",
                JsonValue::object([
                    (
                        "textDocument",
                        JsonValue::object([
                            ("uri", JsonValue::from(uri)),
                            ("version", JsonValue::from(2i64)),
                        ]),
                    ),
                    (
                        "contentChanges",
                        JsonValue::Array(vec![JsonValue::object([(
                            "text",
                            JsonValue::from("async def f() -> i32:\n    return 1\n\ndef bad():\n    x = await f()\n    println(x)\n"),
                        )])]),
                    ),
                ]),
            ),
            req(7, "shutdown", JsonValue::Null),
            notif("exit", JsonValue::Null),
        ]);

        // 1. Valid async file has 0 hard errors.
        let diag_notifs = find_all_diagnostics(&msgs);
        assert_eq!(diag_notifs.len(), 2);
        let d1 = diag_notifs[0]
            .get("params")
            .unwrap()
            .get("diagnostics")
            .unwrap()
            .as_array()
            .unwrap();
        assert!(
            !d1.iter().any(|d| d.get_u32("severity") == Some(1)),
            "unexpected hard errors on valid async file: {d1:#?}"
        );

        // 2. Hover on `async def compute` shows `async def` + `Future[...]`.
        let hover_compute = find_response(&msgs, 2)
            .get("result")
            .and_then(|r| r.get("contents"))
            .and_then(|c| c.get_str("value"))
            .unwrap();
        assert!(
            hover_compute.contains("async def compute") && hover_compute.contains("Future["),
            "expected async def + Future[...] in hover, got: {hover_compute}"
        );

        // 3. Hover on `async def fetch` shows `raises IoError` + `Future[Result[...]]`.
        let hover_fetch = find_response(&msgs, 3)
            .get("result")
            .and_then(|r| r.get("contents"))
            .and_then(|c| c.get_str("value"))
            .unwrap();
        assert!(
            hover_fetch.contains("async def fetch")
                && hover_fetch.contains("raises IoError")
                && hover_fetch.contains("Future[Result["),
            "expected async raises Future[Result[...]] hover, got: {hover_fetch}"
        );

        // 4. Hover on `await fut` shows unwrapped type AND awaited `Future[...]`.
        let hover_await = find_response(&msgs, 4)
            .get("result")
            .and_then(|r| r.get("contents"))
            .and_then(|c| c.get_str("value"))
            .unwrap();
        assert!(
            hover_await.contains("(await)") && hover_await.contains("Future["),
            "expected unwrapped await hover with Future[...], got: {hover_await}"
        );

        // 5. Inlay hints include async param/return hints and unwrapped `await` local binding hints.
        let hints = find_response(&msgs, 5)
            .get("result")
            .and_then(|r| r.as_array())
            .unwrap();
        let labels: Vec<&str> = hints.iter().filter_map(|h| h.get_str("label")).collect();
        assert!(
            labels.iter().any(|l| l.starts_with("-> ")),
            "expected async return inlay hint, got: {labels:?}"
        );
        assert!(
            labels.iter().any(|l| l.contains("i32")),
            "expected i32 inlay hint on async params/await local, got: {labels:?}"
        );

        // 6. Document symbols tag `async def` functions and methods cleanly.
        let symbols = find_response(&msgs, 6)
            .get("result")
            .and_then(|r| r.as_array())
            .unwrap();
        let compute_sym = symbols
            .iter()
            .find(|s| s.get_str("name") == Some("compute"))
            .unwrap();
        assert!(
            compute_sym
                .get_str("detail")
                .is_some_and(|d| d.contains("async def compute")),
            "expected async def detail on compute symbol: {compute_sym:#?}"
        );
        let client_sym = symbols
            .iter()
            .find(|s| s.get_str("name") == Some("Client"))
            .unwrap();
        let ping_sym = client_sym
            .get("children")
            .and_then(|c| c.as_array())
            .unwrap()
            .iter()
            .find(|c| c.get_str("name") == Some("ping"))
            .unwrap();
        assert!(
            ping_sym
                .get_str("detail")
                .is_some_and(|d| d.contains("async def ping")),
            "expected async def detail on Client.ping method symbol: {ping_sym:#?}"
        );

        // 7. `didChange` with `await` outside `async def` reports E0308.
        let d2 = diag_notifs[1]
            .get("params")
            .unwrap()
            .get("diagnostics")
            .unwrap()
            .as_array()
            .unwrap();
        assert!(
            d2.iter().any(|d| d.get_str("code") == Some("E0308")),
            "expected E0308 diagnostic for await outside async def, got: {d2:#?}"
        );
    }

    #[test]
    fn closure_parameter_inlay_hints() {
        let uri = "file:///workspace/closures.bag";
        let source = "\
from std.iter import map, fold

def main():
    mapped = map([1, 2, 3], |x| x + 1)
    total = fold(mapped, 0, |acc, n| acc + n)
    println(total)
";
        let msgs = run_session(vec![
            req(
                1,
                "initialize",
                JsonValue::object(Vec::<(&str, JsonValue)>::new()),
            ),
            notif(
                "initialized",
                JsonValue::object(Vec::<(&str, JsonValue)>::new()),
            ),
            notif(
                "textDocument/didOpen",
                JsonValue::object([(
                    "textDocument",
                    JsonValue::object([
                        ("uri", JsonValue::from(uri)),
                        ("version", JsonValue::from(1i64)),
                        ("text", JsonValue::from(source)),
                    ]),
                )]),
            ),
            req(
                2,
                "textDocument/inlayHint",
                JsonValue::object([(
                    "textDocument",
                    JsonValue::object([("uri", JsonValue::from(uri))]),
                )]),
            ),
            req(3, "shutdown", JsonValue::Null),
            notif("exit", JsonValue::Null),
        ]);

        let hints = find_response(&msgs, 2)
            .get("result")
            .and_then(|r| r.as_array())
            .unwrap();
        // Line 3 (`mapped = map([1, 2, 3], |x| x + 1)`) should have a hint for closure param `x`.
        let closure_x_hints: Vec<&str> = hints
            .iter()
            .filter(|h| {
                h.get("position").and_then(|p| p.get_u32("line")) == Some(3)
                    && h.get("position")
                        .and_then(|p| p.get_u32("character"))
                        .unwrap_or(0)
                        > 20
            })
            .filter_map(|h| h.get_str("label"))
            .collect();
        assert!(
            closure_x_hints.iter().any(|l| l.contains("i32")),
            "expected `: i32` inlay hint on closure parameter `x`, got: {hints:#?}"
        );

        // Line 4 (`total = fold(mapped, 0, |acc, n| acc + n)`) should have hints for `acc` and `n`.
        let closure_fold_hints: Vec<&str> = hints
            .iter()
            .filter(|h| {
                h.get("position").and_then(|p| p.get_u32("line")) == Some(4)
                    && h.get("position")
                        .and_then(|p| p.get_u32("character"))
                        .unwrap_or(0)
                        > 25
            })
            .filter_map(|h| h.get_str("label"))
            .collect();
        assert!(
            closure_fold_hints.len() >= 2 && closure_fold_hints.iter().all(|l| l.contains("i32")),
            "expected `: i32` inlay hints on `acc` and `n`, got: {closure_fold_hints:?}"
        );
    }

    #[test]
    fn std_registry_and_operator_overload_hover() {
        let uri = "file:///workspace/std_hover.bag";
        let source = "\
import std.fs
from std.path import Path
from std.time import Duration

def demo() raises IoError:
    content = std.fs.read(\"README.md\")
    base = Path.new(\"workspace\")
    p = base / \"src\"
    s = p.as_str()
    d = Duration.from_millis(100)
    scaled = 3 * d
    println(content)
    println(s)
    println(scaled.as_millis())
";
        let file = bag_span::SourceFile::new(bag_span::FileId(0), "std_hover.bag", source);
        let read_off = source.find("std.fs.read").unwrap() as u32 + 8;
        let read_pos = crate::position::offset_to_position(&file, read_off);
        let path_off = source.find("Path.new").unwrap() as u32 + 1;
        let path_pos = crate::position::offset_to_position(&file, path_off);
        let as_str_off = source.find("p.as_str").unwrap() as u32 + 3;
        let as_str_pos = crate::position::offset_to_position(&file, as_str_off);
        let div_op_off = source.find("base / \"src\"").unwrap() as u32 + 5;
        let div_op_pos = crate::position::offset_to_position(&file, div_op_off);
        let mul_op_off = source.find("3 * d").unwrap() as u32 + 2;
        let mul_op_pos = crate::position::offset_to_position(&file, mul_op_off);

        let msgs = run_session(vec![
            req(
                1,
                "initialize",
                JsonValue::object(Vec::<(&str, JsonValue)>::new()),
            ),
            notif(
                "initialized",
                JsonValue::object(Vec::<(&str, JsonValue)>::new()),
            ),
            notif(
                "textDocument/didOpen",
                JsonValue::object([(
                    "textDocument",
                    JsonValue::object([
                        ("uri", JsonValue::from(uri)),
                        ("version", JsonValue::from(1i64)),
                        ("text", JsonValue::from(source)),
                    ]),
                )]),
            ),
            req(
                2,
                "textDocument/hover",
                JsonValue::object([
                    (
                        "textDocument",
                        JsonValue::object([("uri", JsonValue::from(uri))]),
                    ),
                    ("position", read_pos.to_json()),
                ]),
            ),
            req(
                3,
                "textDocument/hover",
                JsonValue::object([
                    (
                        "textDocument",
                        JsonValue::object([("uri", JsonValue::from(uri))]),
                    ),
                    ("position", path_pos.to_json()),
                ]),
            ),
            req(
                4,
                "textDocument/hover",
                JsonValue::object([
                    (
                        "textDocument",
                        JsonValue::object([("uri", JsonValue::from(uri))]),
                    ),
                    ("position", as_str_pos.to_json()),
                ]),
            ),
            req(
                5,
                "textDocument/hover",
                JsonValue::object([
                    (
                        "textDocument",
                        JsonValue::object([("uri", JsonValue::from(uri))]),
                    ),
                    ("position", div_op_pos.to_json()),
                ]),
            ),
            req(
                6,
                "textDocument/hover",
                JsonValue::object([
                    (
                        "textDocument",
                        JsonValue::object([("uri", JsonValue::from(uri))]),
                    ),
                    ("position", mul_op_pos.to_json()),
                ]),
            ),
            req(7, "shutdown", JsonValue::Null),
            notif("exit", JsonValue::Null),
        ]);

        let hover_read = find_response(&msgs, 2)
            .get("result")
            .and_then(|r| r.get("contents"))
            .and_then(|c| c.get_str("value"))
            .unwrap();
        assert!(
            hover_read.contains("std.fs.read") && hover_read.contains("raises IoError"),
            "expected std.fs.read signature with raises IoError, got: {hover_read}"
        );

        let hover_path = find_response(&msgs, 3)
            .get("result")
            .and_then(|r| r.get("contents"))
            .and_then(|c| c.get_str("value"))
            .unwrap();
        assert!(
            hover_path.contains("std.path.Path"),
            "expected std.path.Path hover, got: {hover_path}"
        );

        let hover_as_str = find_response(&msgs, 4)
            .get("result")
            .and_then(|r| r.get("contents"))
            .and_then(|c| c.get_str("value"))
            .unwrap();
        assert!(
            hover_as_str.contains("Path.as_str") && hover_as_str.contains("-> str"),
            "expected Path.as_str method hover, got: {hover_as_str}"
        );

        let hover_div = find_response(&msgs, 5)
            .get("result")
            .and_then(|r| r.get("contents"))
            .and_then(|c| c.get_str("value"))
            .unwrap();
        assert!(
            hover_div.contains("operator `/`")
                && hover_div.contains("Path")
                && hover_div.contains("StdRegistry op:"),
            "expected StdOpSpec `/` hover on Path / str, got: {hover_div}"
        );

        let hover_mul = find_response(&msgs, 6)
            .get("result")
            .and_then(|r| r.get("contents"))
            .and_then(|c| c.get_str("value"))
            .unwrap();
        assert!(
            hover_mul.contains("operator `*`")
                && hover_mul.contains("Duration")
                && hover_mul.contains("StdRegistry op:"),
            "expected StdOpSpec `*` reverse hover on 3 * Duration, got: {hover_mul}"
        );
    }

    #[test]
    fn cross_module_goto_definition_and_hover_across_files() {
        let unique = format!(
            "bag_lsp_xmod_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        let models_dir = root.join("models");
        std::fs::create_dir_all(&models_dir).unwrap();

        let utils_src = "\
pub def greet(name: str) -> str:
    return f\"hello, {name}\"

pub def helper(x: i32) -> i32:
    return x * 2
";
        let user_src = "\
pub struct User:
    pub name: str

    pub def describe(self) -> str:
        return self.name
";
        let main_src = "\
import utils
from utils import helper
import models.user

def main():
    msg = utils.greet(\"baguette\")
    n = helper(21)
    u = models.user.User(name=\"alice\")
    d = u.describe()
    println(msg)
    println(n)
    println(d)
";
        let utils_path = root.join("utils.bag");
        let user_path = models_dir.join("user.bag");
        let main_path = root.join("main.bag");
        std::fs::write(&utils_path, utils_src).unwrap();
        std::fs::write(&user_path, user_src).unwrap();
        std::fs::write(&main_path, main_src).unwrap();

        let main_uri = crate::analysis::path_to_uri(&main_path);
        let expected_utils_uri = crate::analysis::path_to_uri(&utils_path);
        let expected_user_uri = crate::analysis::path_to_uri(&user_path);

        let main_file = bag_span::SourceFile::new(bag_span::FileId(0), "main.bag", main_src);
        let utils_file = bag_span::SourceFile::new(bag_span::FileId(0), "utils.bag", utils_src);
        let user_file = bag_span::SourceFile::new(bag_span::FileId(0), "user.bag", user_src);

        let greet_call_off = main_src.find("utils.greet").unwrap() as u32 + 7;
        let greet_call_pos = crate::position::offset_to_position(&main_file, greet_call_off);
        let helper_call_off = main_src.find("helper(21)").unwrap() as u32 + 2;
        let helper_call_pos = crate::position::offset_to_position(&main_file, helper_call_off);
        let user_ctor_off = main_src.find("models.user.User").unwrap() as u32 + 13;
        let user_ctor_pos = crate::position::offset_to_position(&main_file, user_ctor_off);
        let describe_off = main_src.find("u.describe()").unwrap() as u32 + 3;
        let describe_pos = crate::position::offset_to_position(&main_file, describe_off);

        let msgs = run_session(vec![
            req(
                1,
                "initialize",
                JsonValue::object(Vec::<(&str, JsonValue)>::new()),
            ),
            notif(
                "initialized",
                JsonValue::object(Vec::<(&str, JsonValue)>::new()),
            ),
            notif(
                "textDocument/didOpen",
                JsonValue::object([(
                    "textDocument",
                    JsonValue::object([
                        ("uri", JsonValue::from(main_uri.as_str())),
                        ("version", JsonValue::from(1i64)),
                        ("text", JsonValue::from(main_src)),
                    ]),
                )]),
            ),
            // Go-to-definition on `utils.greet`
            req(
                2,
                "textDocument/definition",
                JsonValue::object([
                    (
                        "textDocument",
                        JsonValue::object([("uri", JsonValue::from(main_uri.as_str()))]),
                    ),
                    ("position", greet_call_pos.to_json()),
                ]),
            ),
            // Go-to-definition on `helper(21)` (`from utils import helper`)
            req(
                3,
                "textDocument/definition",
                JsonValue::object([
                    (
                        "textDocument",
                        JsonValue::object([("uri", JsonValue::from(main_uri.as_str()))]),
                    ),
                    ("position", helper_call_pos.to_json()),
                ]),
            ),
            // Go-to-definition on `models.user.User`
            req(
                4,
                "textDocument/definition",
                JsonValue::object([
                    (
                        "textDocument",
                        JsonValue::object([("uri", JsonValue::from(main_uri.as_str()))]),
                    ),
                    ("position", user_ctor_pos.to_json()),
                ]),
            ),
            // Go-to-definition on `u.describe()`
            req(
                5,
                "textDocument/definition",
                JsonValue::object([
                    (
                        "textDocument",
                        JsonValue::object([("uri", JsonValue::from(main_uri.as_str()))]),
                    ),
                    ("position", describe_pos.to_json()),
                ]),
            ),
            // Cross-module hover on `utils.greet`
            req(
                6,
                "textDocument/hover",
                JsonValue::object([
                    (
                        "textDocument",
                        JsonValue::object([("uri", JsonValue::from(main_uri.as_str()))]),
                    ),
                    ("position", greet_call_pos.to_json()),
                ]),
            ),
            // Cross-module hover on `helper(21)`
            req(
                7,
                "textDocument/hover",
                JsonValue::object([
                    (
                        "textDocument",
                        JsonValue::object([("uri", JsonValue::from(main_uri.as_str()))]),
                    ),
                    ("position", helper_call_pos.to_json()),
                ]),
            ),
            req(8, "shutdown", JsonValue::Null),
            notif("exit", JsonValue::Null),
        ]);

        // Clean up temp dir before assertions so we never leak temp files.
        let _ = std::fs::remove_dir_all(&root);

        // 0. Multi-file analysis produces 0 hard errors.
        let diag_notifs = find_all_diagnostics(&msgs);
        let diags = diag_notifs[0]
            .get("params")
            .unwrap()
            .get("diagnostics")
            .unwrap()
            .as_array()
            .unwrap();
        assert!(
            !diags.iter().any(|d| d.get_u32("severity") == Some(1)),
            "unexpected hard errors on cross-module project: {diags:#?}"
        );

        // 1. `utils.greet` -> `utils.bag` exact URI and line/col of `pub def greet`.
        let def_greet = find_response(&msgs, 2).get("result").unwrap();
        assert_eq!(def_greet.get_str("uri"), Some(expected_utils_uri.as_str()));
        let expected_greet_pos = crate::position::offset_to_position(
            &utils_file,
            utils_src.find("pub def greet").unwrap() as u32,
        );
        assert_eq!(
            def_greet
                .get("range")
                .and_then(|r| r.get("start"))
                .and_then(|s| s.get_u32("line")),
            Some(expected_greet_pos.line)
        );
        assert_eq!(
            def_greet
                .get("range")
                .and_then(|r| r.get("start"))
                .and_then(|s| s.get_u32("character")),
            Some(expected_greet_pos.character)
        );

        // 2. `helper(21)` -> `utils.bag` exact URI and line/col of `pub def helper`.
        let def_helper = find_response(&msgs, 3).get("result").unwrap();
        assert_eq!(def_helper.get_str("uri"), Some(expected_utils_uri.as_str()));
        let expected_helper_pos = crate::position::offset_to_position(
            &utils_file,
            utils_src.find("pub def helper").unwrap() as u32,
        );
        assert_eq!(
            def_helper
                .get("range")
                .and_then(|r| r.get("start"))
                .and_then(|s| s.get_u32("line")),
            Some(expected_helper_pos.line)
        );
        assert_eq!(
            def_helper
                .get("range")
                .and_then(|r| r.get("start"))
                .and_then(|s| s.get_u32("character")),
            Some(expected_helper_pos.character)
        );

        // 3. `models.user.User` -> `models/user.bag` exact URI and line of `pub struct User`.
        let def_user = find_response(&msgs, 4).get("result").unwrap();
        assert_eq!(def_user.get_str("uri"), Some(expected_user_uri.as_str()));
        let expected_user_pos = crate::position::offset_to_position(
            &user_file,
            user_src.find("pub struct User").unwrap() as u32,
        );
        assert_eq!(
            def_user
                .get("range")
                .and_then(|r| r.get("start"))
                .and_then(|s| s.get_u32("line")),
            Some(expected_user_pos.line)
        );

        // 4. `u.describe()` -> `models/user.bag` exact URI and line of `pub def describe`.
        let def_desc = find_response(&msgs, 5).get("result").unwrap();
        assert_eq!(def_desc.get_str("uri"), Some(expected_user_uri.as_str()));
        let expected_desc_pos = crate::position::offset_to_position(
            &user_file,
            user_src.find("pub def describe").unwrap() as u32,
        );
        assert_eq!(
            def_desc
                .get("range")
                .and_then(|r| r.get("start"))
                .and_then(|s| s.get_u32("line")),
            Some(expected_desc_pos.line)
        );

        // 5. Cross-module hover on `utils.greet` and `helper`.
        let hover_greet = find_response(&msgs, 6)
            .get("result")
            .and_then(|r| r.get("contents"))
            .and_then(|c| c.get_str("value"))
            .unwrap();
        assert!(
            hover_greet.contains("pub def greet(name: str) -> str"),
            "expected cross-module hover for greet, got: {hover_greet}"
        );

        let hover_helper = find_response(&msgs, 7)
            .get("result")
            .and_then(|r| r.get("contents"))
            .and_then(|c| c.get_str("value"))
            .unwrap();
        assert!(
            hover_helper.contains("pub def helper(x: i32) -> i32"),
            "expected cross-module hover for helper, got: {hover_helper}"
        );
    }
}
