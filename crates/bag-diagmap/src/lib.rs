//! Maps `rustc --error-format=json` diagnostics back to original `.bag` spans (Lane F).

use bag_diag::DiagnosticBag;
use bag_span::Span;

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

    /// Looks up the closest mapped `.bag` span on or before `rs_line`.
    pub fn lookup(&self, rs_line: u32, rs_col: u32) -> Option<Span> {
        self.entries
            .iter()
            .filter(|e| e.rs_line < rs_line || (e.rs_line == rs_line && e.rs_col <= rs_col))
            .max_by_key(|e| (e.rs_line, e.rs_col))
            .map(|e| e.bag_span)
    }
}

/// Parses newline-delimited JSON messages from `rustc` and emits mapped diagnostics into `diags`.
///
/// Phase 0 stub — Lane F replaces this implementation.
pub fn map_rustc_json(_rustc_json: &str, _table: &SpanMapTable, _diags: &mut DiagnosticBag) {}
