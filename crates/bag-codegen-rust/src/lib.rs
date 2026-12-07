//! Rust code generator consuming BIR (Lane E).
//!
//! Writes emitted Rust directly into a pre-sized `String` buffer without a `syn`/`quote`
//! round-trip and records generated-line to `.bag` [`Span`] mappings for `bag-diagmap`.

use bag_bir::BirModule;
use bag_diag::DiagnosticBag;
use bag_span::Span;

/// Configuration for Rust code emission.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct CodegenConfig {
    /// Emit `// @bag:file:line:col` source mapping comments.
    pub emit_line_directives: bool,
    /// Pretty-format generated Rust (optional `--pretty` flag).
    pub pretty: bool,
}

/// Mapping from a 1-indexed generated Rust `(line, col)` to its original `.bag` [`Span`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct GeneratedSpan {
    pub rs_line: u32,
    pub rs_col: u32,
    pub bag_span: Span,
}

/// Output of Rust code generation.
#[derive(Clone, Debug, Default)]
pub struct CodegenOutput {
    pub rust_source: String,
    pub span_map: Vec<GeneratedSpan>,
}

/// Emits Rust source code for `module`.
///
/// Phase 0 stub — Lane E replaces this implementation.
pub fn emit_rust(
    module: &BirModule,
    _config: &CodegenConfig,
    _diags: &mut DiagnosticBag,
) -> CodegenOutput {
    CodegenOutput {
        rust_source: format!("// generated stub for Baguette module `{}`\n", module.name),
        span_map: Vec::new(),
    }
}
