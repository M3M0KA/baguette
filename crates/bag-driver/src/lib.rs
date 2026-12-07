//! Baguette compiler driver library (Lane F).
//!
//! Orchestrates `lex -> parse -> resolve -> typecheck -> lower -> ownership -> codegen-rust`
//! and (in Lane F) `bag.toml` loading, `cargo`/`rustc` invocation, and `bag-diagmap` reporting.

use bag_bir::{BagiInterface, BirModule};
use bag_codegen_rust::{CodegenConfig, CodegenOutput};
use bag_diag::DiagnosticBag;
use bag_diagmap::{SpanMapTable, SpanMapping};
use bag_ownership::OwnershipConfig;
use bag_span::SourceMap;
use bag_token::BlockStyle;

/// Compilation options passed to the driver pipeline.
#[derive(Clone, Debug, Default)]
pub struct CompileOptions {
    /// Promote lints (`implicit-clone`, `implicit-pointer`, etc.) to hard errors.
    pub strict: bool,
    /// Optional project default block style (emits `style-mismatch` if a file differs).
    pub project_style: Option<BlockStyle>,
    /// Codegen configuration.
    pub codegen: CodegenConfig,
}

/// Full result of compiling a single in-memory `.bag` source unit through the frontend + codegen.
#[derive(Clone, Debug)]
pub struct CompileResult {
    pub sources: SourceMap,
    pub style: BlockStyle,
    pub bir: BirModule,
    pub interface: BagiInterface,
    pub codegen: CodegenOutput,
    pub span_table: SpanMapTable,
    pub diagnostics: DiagnosticBag,
}

impl CompileResult {
    /// Returns `true` if no error diagnostics were emitted.
    pub fn ok(&self) -> bool {
        !self.diagnostics.has_errors()
    }
}

/// Compiles a single `.bag` source file through the full compiler pipeline.
///
/// Phase 0 wires all lane stubs together; Lane F expands this with project/package builds,
/// incremental caching, `rustc` execution, and `bag explain`.
pub fn compile_source(name: &str, source: &str, opts: &CompileOptions) -> CompileResult {
    let mut sources = SourceMap::new();
    let file_id = sources.add_file(name, source);
    let mut diagnostics = DiagnosticBag::with_strict(opts.strict);

    let lex_out = bag_lexer::lex(file_id, source, &mut diagnostics);
    let parse_out = bag_parser::parse(file_id, source, &lex_out.tokens, &mut diagnostics);
    let resolved = bag_resolve::resolve(&parse_out.arena, &parse_out.module, &mut diagnostics);
    let typed = bag_types::typecheck(
        &parse_out.arena,
        &parse_out.module,
        &resolved,
        &mut diagnostics,
    );

    let module_name = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .trim_end_matches(".bag");

    let mut bir = bag_lower::lower(
        module_name,
        &parse_out.arena,
        &parse_out.module,
        &resolved,
        &typed,
        &mut diagnostics,
    );

    bag_ownership::analyze(
        &mut bir,
        &OwnershipConfig {
            strict: opts.strict,
        },
        &mut diagnostics,
    );

    let interface = BagiInterface::from_module(&bir);
    let codegen = bag_codegen_rust::emit_rust(&bir, &opts.codegen, &mut diagnostics);

    let mappings = codegen
        .span_map
        .iter()
        .map(|g| SpanMapping {
            rs_line: g.rs_line,
            rs_col: g.rs_col,
            bag_span: g.bag_span,
        })
        .collect();
    let span_table = SpanMapTable::new(mappings);

    CompileResult {
        sources,
        style: lex_out.style,
        bir,
        interface,
        codegen,
        span_table,
        diagnostics,
    }
}
