//! Baguette lexer (Lane A).
//!
//! Responsible for byte-oriented lexing, `#! style:` / first-block style detection, `E0001` mixed
//! style enforcement, and normalizing both indent and brace blocks to `BlockOpen` / `BlockClose`
//! / `Newline` tokens.

use bag_diag::DiagnosticBag;
use bag_span::{FileId, Span};
use bag_token::{BlockStyle, Token, TokenKind};

/// Output of lexing a single `.bag` source file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LexOutput {
    pub tokens: Vec<Token>,
    pub style: BlockStyle,
}

/// Lexes `source` into a style-normalized token stream ending with [`TokenKind::Eof`].
///
/// Phase 0 stub — Lane A replaces this implementation.
pub fn lex(file: FileId, source: &str, _diags: &mut DiagnosticBag) -> LexOutput {
    let end = source.len() as u32;
    LexOutput {
        tokens: vec![Token::new(TokenKind::Eof, Span::point(file, end))],
        style: BlockStyle::Indent,
    }
}
