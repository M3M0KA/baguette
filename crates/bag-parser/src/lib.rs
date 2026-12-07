//! Baguette recursive-descent + Pratt parser (Lane B).
//!
//! Consumes style-agnostic tokens from `bag-lexer` and builds an arena-allocated [`Module`] AST.

use bag_ast::{AstArena, Module};
use bag_diag::DiagnosticBag;
use bag_span::{FileId, Span};
use bag_token::Token;

/// Output of parsing a single `.bag` token stream.
#[derive(Clone, Debug)]
pub struct ParseOutput {
    pub arena: AstArena,
    pub module: Module,
}

/// Parses `tokens` (with backing `source` for zero-copy identifier/literal slices) into an AST.
///
/// Phase 0 stub — Lane B replaces this implementation.
pub fn parse(
    file: FileId,
    source: &str,
    _tokens: &[Token],
    _diags: &mut DiagnosticBag,
) -> ParseOutput {
    ParseOutput {
        arena: AstArena::new(),
        module: Module {
            file,
            items: Vec::new(),
            span: Span::new(file, 0, source.len() as u32),
        },
    }
}
