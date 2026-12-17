//! Maps `rustc --error-format=json` diagnostics back to original `.bag` spans (Lane F).

pub mod json;
mod translate;

use bag_diag::{DiagnosticBag, Label, Severity};
use bag_span::Span;

use crate::json::{parse_json, JsonValue};
use crate::translate::{build_base_diagnostic, translate_span_label};

/// Single mapping entry from a generated `.rs` line/column to a `.bag` [`Span`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SpanMapping {
    pub rs_line: u32,
    pub rs_col: u32,
    pub bag_span: Span,
}

/// Lookup table mapping generated Rust locations back to Baguette source spans.
#[derive(Clone, Debug, Default)]
pub struct SpanMapTable {
    entries: Vec<SpanMapping>,
}

impl SpanMapTable {
    pub fn new(entries: Vec<SpanMapping>) -> Self {
        Self { entries }
    }

    /// Returns all recorded span mappings.
    pub fn entries(&self) -> &[SpanMapping] {
        &self.entries
    }

    /// Returns `true` if no mappings have been recorded.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Number of recorded mappings.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Looks up the closest mapped `.bag` span on or before `(rs_line, rs_col)`.
    pub fn lookup(&self, rs_line: u32, rs_col: u32) -> Option<Span> {
        self.entries
            .iter()
            .filter(|e| e.rs_line < rs_line || (e.rs_line == rs_line && e.rs_col <= rs_col))
            .max_by_key(|e| (e.rs_line, e.rs_col))
            .map(|e| e.bag_span)
    }

    /// Looks up the best `.bag` span for a generated Rust range `[line_start:col_start .. line_end:col_end]`.
    ///
    /// Prefers an entry on `line_start` (using `lookup` when `rs_col <= col_start`, or the earliest
    /// mapping on `line_start` when `rustc` starts the span before the mapped column), then falls
    /// back to the closest preceding line or any mapping within `line_start..=line_end`.
    pub fn lookup_range(
        &self,
        line_start: u32,
        col_start: u32,
        line_end: u32,
        _col_end: u32,
    ) -> Option<Span> {
        if let Some(exact_or_before) = self
            .entries
            .iter()
            .filter(|e| e.rs_line == line_start && e.rs_col <= col_start)
            .max_by_key(|e| e.rs_col)
        {
            return Some(exact_or_before.bag_span);
        }

        if let Some(first_on_line) = self
            .entries
            .iter()
            .filter(|e| e.rs_line == line_start)
            .min_by_key(|e| e.rs_col)
        {
            return Some(first_on_line.bag_span);
        }

        if let Some(preceding) = self.lookup(line_start, col_start) {
            return Some(preceding);
        }

        self.entries
            .iter()
            .filter(|e| e.rs_line >= line_start && e.rs_line <= line_end)
            .min_by_key(|e| (e.rs_line, e.rs_col))
            .map(|e| e.bag_span)
    }
}

/// Parsed representation of a single `rustc --error-format=json` span.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RustcSpan {
    pub file_name: String,
    pub line_start: u32,
    pub line_end: u32,
    pub column_start: u32,
    pub column_end: u32,
    pub is_primary: bool,
    pub label: Option<String>,
}

/// Parsed representation of a single `rustc --error-format=json` message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RustcDiagnostic {
    pub level: String,
    pub code: Option<String>,
    pub message: String,
    pub spans: Vec<RustcSpan>,
    pub children: Vec<RustcDiagnostic>,
    pub rendered: Option<String>,
}

/// Parses a single `rustc --error-format=json` line into a [`RustcDiagnostic`], returning `None`
/// for non-diagnostic lines (such as artifact notifications or blank lines).
pub fn parse_rustc_json_line(line: &str) -> Option<RustcDiagnostic> {
    let trimmed = line.trim();
    if trimmed.is_empty() || !trimmed.starts_with('{') {
        return None;
    }
    let val = parse_json(trimmed).ok()?;
    if let Some(msg_type) = val.get("$message_type").and_then(JsonValue::as_str) {
        if msg_type != "diagnostic" {
            return None;
        }
    }
    parse_diag_object(&val)
}

fn parse_diag_object(val: &JsonValue) -> Option<RustcDiagnostic> {
    let level = val.get("level")?.as_str()?.to_owned();
    let message = val.get("message")?.as_str()?.to_owned();
    let code = val
        .get("code")
        .and_then(|c| c.get("code"))
        .and_then(JsonValue::as_str)
        .map(str::to_owned);
    let rendered = val
        .get("rendered")
        .and_then(JsonValue::as_str)
        .map(str::to_owned);

    let mut spans = Vec::new();
    if let Some(arr) = val.get("spans").and_then(JsonValue::as_array) {
        for s in arr {
            if let Some(parsed_span) = parse_span_object(s) {
                spans.push(parsed_span);
            }
        }
    }

    let mut children = Vec::new();
    if let Some(arr) = val.get("children").and_then(JsonValue::as_array) {
        for child in arr {
            if let Some(parsed_child) = parse_diag_object(child) {
                children.push(parsed_child);
            }
        }
    }

    Some(RustcDiagnostic {
        level,
        code,
        message,
        spans,
        children,
        rendered,
    })
}

fn parse_span_object(val: &JsonValue) -> Option<RustcSpan> {
    // If rustc points into a macro expansion, unwrap to the outermost call-site span if available
    // when the inner span has no useful file_name, otherwise read the span directly.
    let target = val;
    let file_name = target
        .get("file_name")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_owned();
    let line_start = target.get("line_start").and_then(JsonValue::as_u32)?;
    let line_end = target
        .get("line_end")
        .and_then(JsonValue::as_u32)
        .unwrap_or(line_start);
    let column_start = target
        .get("column_start")
        .and_then(JsonValue::as_u32)
        .unwrap_or(1);
    let column_end = target
        .get("column_end")
        .and_then(JsonValue::as_u32)
        .unwrap_or(column_start);
    let is_primary = target
        .get("is_primary")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    let label = target
        .get("label")
        .and_then(JsonValue::as_str)
        .map(str::to_owned);

    Some(RustcSpan {
        file_name,
        line_start,
        line_end,
        column_start,
        column_end,
        is_primary,
        label,
    })
}

fn map_level(level: &str) -> Option<Severity> {
    match level {
        "error" | "error: internal compiler error" => Some(Severity::Error),
        "warning" => Some(Severity::Warning),
        "note" | "failure-note" | "help" => Some(Severity::Note),
        _ => None,
    }
}

fn is_rustc_summary_noise(diag: &RustcDiagnostic) -> bool {
    if diag.code.is_some() || !diag.spans.is_empty() {
        return false;
    }
    diag.message.starts_with("aborting due to ")
        || diag
            .message
            .starts_with("For more information about this error")
        || diag
            .message
            .starts_with("Some errors have detailed explanations:")
}

/// Parses newline-delimited JSON messages from `rustc` and emits mapped diagnostics into `diags`.
pub fn map_rustc_json(rustc_json: &str, table: &SpanMapTable, diags: &mut DiagnosticBag) {
    for line in rustc_json.lines() {
        let Some(rustc_diag) = parse_rustc_json_line(line) else {
            continue;
        };
        if is_rustc_summary_noise(&rustc_diag) {
            continue;
        }
        let Some(severity) = map_level(&rustc_diag.level) else {
            continue;
        };

        let (mut diag, default_help) =
            build_base_diagnostic(severity, rustc_diag.code.as_deref(), &rustc_diag.message);

        let mut mapped_any_span = false;
        for sp in &rustc_diag.spans {
            if let Some(bag_span) =
                table.lookup_range(sp.line_start, sp.column_start, sp.line_end, sp.column_end)
            {
                mapped_any_span = true;
                let label_text = sp
                    .label
                    .as_deref()
                    .map(translate_span_label)
                    .unwrap_or_default();
                let label = if sp.is_primary {
                    Label::primary(bag_span, label_text)
                } else {
                    Label::secondary(bag_span, label_text)
                };
                diag = diag.with_label(label);
            }
        }

        if !mapped_any_span && !rustc_diag.spans.is_empty() {
            if let Some(primary) = rustc_diag
                .spans
                .iter()
                .find(|s| s.is_primary)
                .or_else(|| rustc_diag.spans.first())
            {
                diag = diag.with_note(format!(
                    "generated Rust location: {}:{}:{}",
                    primary.file_name, primary.line_start, primary.column_start
                ));
            }
        }

        let mut help_from_child: Option<String> = None;
        for child in &rustc_diag.children {
            if child.level == "help" {
                if help_from_child.is_none() {
                    help_from_child = Some(child.message.clone());
                } else {
                    diag = diag.with_note(format!("help: {}", child.message));
                }
            } else {
                diag = diag.with_note(child.message.clone());
            }

            for sp in &child.spans {
                if let Some(bag_span) =
                    table.lookup_range(sp.line_start, sp.column_start, sp.line_end, sp.column_end)
                {
                    let label_text = sp
                        .label
                        .as_deref()
                        .map(translate_span_label)
                        .unwrap_or_else(|| child.message.clone());
                    diag = diag.with_secondary_label(bag_span, label_text);
                }
            }
        }

        if let Some(help) = help_from_child.or(default_help) {
            diag = diag.with_help(help);
        }

        diags.emit(diag);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bag_diag::codes;
    use bag_span::{FileId, SourceMap};

    fn make_source_and_table() -> (SourceMap, FileId, SpanMapTable) {
        let mut sm = SourceMap::new();
        let src = "\
def main():
    a = \"hello\"
    b = a
    print(a)
    x: int = \"bad\"
    spawn:
        print(rc_val)
";
        let fid = sm.add_file("demo.bag", src);
        let a_use_off = src.find("print(a)").unwrap() as u32 + 6;
        let b_move_off = src.find("b = a").unwrap() as u32 + 4;
        let bad_off = src.find("\"bad\"").unwrap() as u32;
        let spawn_off = src.find("print(rc_val)").unwrap() as u32;

        let table = SpanMapTable::new(vec![
            SpanMapping {
                rs_line: 3,
                rs_col: 5,
                bag_span: Span::new(fid, b_move_off, b_move_off + 1),
            },
            SpanMapping {
                rs_line: 4,
                rs_col: 11,
                bag_span: Span::new(fid, a_use_off, a_use_off + 1),
            },
            SpanMapping {
                rs_line: 8,
                rs_col: 14,
                bag_span: Span::new(fid, bad_off, bad_off + 5),
            },
            SpanMapping {
                rs_line: 12,
                rs_col: 9,
                bag_span: Span::new(fid, spawn_off, spawn_off + 13),
            },
        ]);
        (sm, fid, table)
    }

    #[test]
    fn maps_e0382_use_after_move_to_bag_span() {
        let (sm, fid, table) = make_source_and_table();
        let json = concat!(
            r#"{"$message_type":"diagnostic","message":"borrow of moved value: `a`","code":{"code":"E0382","explanation":null},"level":"error","spans":[{"file_name":"out.rs","line_start":3,"line_end":3,"column_start":9,"column_end":10,"is_primary":false,"label":"value moved here"},{"file_name":"out.rs","line_start":4,"line_end":4,"column_start":11,"column_end":12,"is_primary":true,"label":"value borrowed here after move"}],"children":[{"message":"move occurs because `a` has type `String`","code":null,"level":"note","spans":[],"children":[]}],"rendered":"..."}"#,
            "\n",
            r#"{"$message_type":"diagnostic","message":"aborting due to 1 previous error","code":null,"level":"error","spans":[],"children":[],"rendered":"..."}"#,
            "\n"
        );

        let mut diags = DiagnosticBag::new();
        map_rustc_json(json, &table, &mut diags);

        assert_eq!(diags.error_count(), 1);
        let d = &diags.diagnostics()[0];
        assert_eq!(d.code, Some(codes::E0501));
        assert!(d.message.contains("used after being moved"));
        assert_eq!(d.labels.len(), 2);
        assert_eq!(d.labels[0].span.file, fid);
        assert_eq!(d.labels[1].span.file, fid);
        assert_eq!(sm.slice(d.labels[1].span), Some("a"));
        assert_eq!(d.labels[1].message, "value used here after move");

        let rendered = diags.render_all(&sm);
        assert!(rendered.contains("demo.bag:4:11"));
    }

    #[test]
    fn maps_e0502_and_e0499_borrow_conflicts() {
        let (_sm, _fid, table) = make_source_and_table();
        let json = concat!(
            r#"{"message":"cannot borrow `v` as mutable because it is also borrowed as immutable","code":{"code":"E0502","explanation":null},"level":"error","spans":[{"file_name":"out.rs","line_start":3,"line_end":3,"column_start":5,"column_end":6,"is_primary":false,"label":"immutable borrow occurs here"},{"file_name":"out.rs","line_start":4,"line_end":4,"column_start":11,"column_end":12,"is_primary":true,"label":"mutable borrow occurs here"}],"children":[]}"#,
            "\n",
            r#"{"message":"cannot borrow `v` as mutable more than once at a time","code":{"code":"E0499","explanation":null},"level":"error","spans":[{"file_name":"out.rs","line_start":4,"line_end":4,"column_start":11,"column_end":12,"is_primary":true,"label":"second mutable borrow occurs here"}],"children":[]}"#,
            "\n"
        );

        let mut diags = DiagnosticBag::new();
        map_rustc_json(json, &table, &mut diags);

        assert_eq!(diags.error_count(), 2);
        assert!(diags.diagnostics()[0]
            .message
            .contains("shared borrow is still active"));
        assert_eq!(
            diags.diagnostics()[0].labels[0].message,
            "shared borrow occurs here"
        );
        assert!(diags.diagnostics()[1]
            .message
            .contains("mutably borrow value more than once"));
    }

    #[test]
    fn maps_e0277_send_sync_to_e0403_and_trait_bounds() {
        let (sm, _fid, table) = make_source_and_table();
        let json = concat!(
            r#"{"message":"`Rc<i32>` cannot be sent between threads safely","code":{"code":"E0277","explanation":null},"level":"error","spans":[{"file_name":"out.rs","line_start":12,"line_end":12,"column_start":9,"column_end":20,"is_primary":true,"label":"`Rc<i32>` cannot be sent between threads safely"}],"children":[{"message":"the trait `Send` is not implemented for `Rc<i32>`","code":null,"level":"help","spans":[],"children":[]}]}"#,
            "\n",
            r#"{"message":"the trait bound `Foo: Display` is not satisfied","code":{"code":"E0277","explanation":null},"level":"error","spans":[{"file_name":"out.rs","line_start":8,"line_end":8,"column_start":14,"column_end":19,"is_primary":true,"label":"`Foo` cannot be formatted"}],"children":[]}"#,
            "\n"
        );

        let mut diags = DiagnosticBag::new();
        map_rustc_json(json, &table, &mut diags);

        assert_eq!(diags.error_count(), 2);
        assert_eq!(diags.diagnostics()[0].code, Some(codes::E0403));
        assert!(diags.diagnostics()[0].message.contains("thread-safe"));
        assert_eq!(
            sm.slice(diags.diagnostics()[0].labels[0].span),
            Some("print(rc_val)")
        );

        assert_eq!(diags.diagnostics()[1].code, Some(codes::E0501));
        assert!(diags.diagnostics()[1]
            .message
            .contains("protocol or trait requirement not satisfied"));
    }

    #[test]
    fn maps_e0308_type_mismatch_and_ignores_artifacts_and_invalid_lines() {
        let (sm, _fid, table) = make_source_and_table();
        let json = concat!(
            r#"{"$message_type":"artifact","artifact":"out.exe","emit":"link"}"#,
            "\n",
            "not valid json at all\n",
            r#"{"$message_type":"diagnostic","message":"mismatched types","code":{"code":"E0308","explanation":null},"level":"error","spans":[{"file_name":"out.rs","line_start":8,"line_end":8,"column_start":14,"column_end":19,"is_primary":true,"label":"expected `i32`, found `&str`"}],"children":[{"message":"expected `i32`, found `&str`","code":null,"level":"note","spans":[],"children":[]}]}"#,
            "\n"
        );

        let mut diags = DiagnosticBag::new();
        map_rustc_json(json, &table, &mut diags);

        assert_eq!(diags.error_count(), 1);
        let d = &diags.diagnostics()[0];
        assert!(d.message.contains("type mismatch"));
        assert_eq!(sm.slice(d.labels[0].span), Some("\"bad\""));
    }

    #[test]
    fn json_parser_handles_escapes_and_surrogate_pairs() {
        let parsed =
            parse_json(r#"{"msg":"hello \"baguette\" \uD83E\uDD56\nline2","n":42,"ok":true}"#)
                .unwrap();
        assert_eq!(
            parsed.get("msg").and_then(JsonValue::as_str),
            Some("hello \"baguette\" 🥖\nline2")
        );
        assert_eq!(parsed.get("n").and_then(JsonValue::as_u32), Some(42));
        assert_eq!(parsed.get("ok").and_then(JsonValue::as_bool), Some(true));
    }

    #[test]
    fn unmapped_span_falls_back_to_generated_location_note() {
        let empty = SpanMapTable::default();
        let json = r#"{"message":"cannot find value `z` in this scope","code":{"code":"E0425","explanation":null},"level":"error","spans":[{"file_name":"out.rs","line_start":15,"line_end":15,"column_start":5,"column_end":6,"is_primary":true,"label":"not found in this scope"}],"children":[]}"#;

        let mut diags = DiagnosticBag::new();
        map_rustc_json(json, &empty, &mut diags);

        assert_eq!(diags.error_count(), 1);
        let d = &diags.diagnostics()[0];
        assert!(d.labels.is_empty());
        assert!(d
            .notes
            .iter()
            .any(|n| n.contains("generated Rust location: out.rs:15:5")));
    }
}
