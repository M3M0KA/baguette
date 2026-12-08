//! Core parser state, token cursor, interning, and error-recovery helpers.

use bag_ast::{AstArena, Symbol};
use bag_diag::{codes, DiagCode, Diagnostic, DiagnosticBag};
use bag_span::{FileId, Span};
use bag_token::{Token, TokenKind};

/// Style-agnostic recursive-descent + Pratt parser for Baguette v0.
pub(crate) struct Parser<'src, 'tok, 'diag> {
    pub file: FileId,
    pub source: &'src str,
    pub tokens: &'tok [Token],
    pub pos: usize,
    pub arena: AstArena,
    pub diags: &'diag mut DiagnosticBag,
    pub in_stored_field_type: bool,
    pub allow_as_cast: bool,
}

impl<'src, 'tok, 'diag> Parser<'src, 'tok, 'diag> {
    pub fn new(
        file: FileId,
        source: &'src str,
        tokens: &'tok [Token],
        diags: &'diag mut DiagnosticBag,
    ) -> Self {
        Self {
            file,
            source,
            tokens,
            pos: 0,
            arena: AstArena::new(),
            diags,
            in_stored_field_type: false,
            allow_as_cast: true,
        }
    }

    #[inline]
    pub fn eof_span(&self) -> Span {
        if let Some(last) = self.tokens.last() {
            Span::new(self.file, last.span.end, last.span.end)
        } else {
            Span::new(self.file, 0, 0)
        }
    }

    #[inline]
    pub fn peek(&self) -> Token {
        self.tokens
            .get(self.pos)
            .copied()
            .unwrap_or_else(|| Token::new(TokenKind::Eof, self.eof_span()))
    }

    #[inline]
    pub fn peek_kind(&self) -> TokenKind {
        self.peek().kind
    }

    #[inline]
    pub fn peek_nth(&self, offset: usize) -> Token {
        self.tokens
            .get(self.pos + offset)
            .copied()
            .unwrap_or_else(|| Token::new(TokenKind::Eof, self.eof_span()))
    }

    #[inline]
    pub fn peek_nth_kind(&self, offset: usize) -> TokenKind {
        self.peek_nth(offset).kind
    }

    #[inline]
    pub fn current_span(&self) -> Span {
        self.peek().span
    }

    #[inline]
    pub fn prev_span(&self) -> Span {
        if self.pos > 0 {
            self.tokens[self.pos - 1].span
        } else {
            self.current_span()
        }
    }

    #[inline]
    pub fn prev_kind(&self) -> Option<TokenKind> {
        self.pos
            .checked_sub(1)
            .and_then(|i| self.tokens.get(i))
            .map(|t| t.kind)
    }

    #[inline]
    pub fn at(&self, kind: TokenKind) -> bool {
        self.peek_kind() == kind
    }

    #[inline]
    pub fn at_eof(&self) -> bool {
        self.peek_kind() == TokenKind::Eof
    }

    #[inline]
    pub fn advance(&mut self) -> Token {
        let tok = self.peek();
        if self.pos < self.tokens.len() && tok.kind != TokenKind::Eof {
            self.pos += 1;
        }
        tok
    }

    #[inline]
    pub fn eat(&mut self, kind: TokenKind) -> Option<Token> {
        if self.at(kind) {
            Some(self.advance())
        } else {
            None
        }
    }

    pub fn expect(&mut self, kind: TokenKind) -> Option<Token> {
        if self.at(kind) {
            Some(self.advance())
        } else {
            let tok = self.peek();
            self.error(
                codes::E0100,
                tok.span,
                format!("expected `{}`, found `{}`", kind, tok.kind),
            );
            None
        }
    }

    pub fn expect_ident(&mut self) -> Option<(Symbol, Span)> {
        if self.at(TokenKind::Ident) {
            let tok = self.advance();
            let sym = self.intern_span(tok.span);
            Some((sym, tok.span))
        } else {
            let tok = self.peek();
            self.error(
                codes::E0105,
                tok.span,
                format!("expected identifier, found `{}`", tok.kind),
            );
            None
        }
    }

    /// Accepts an identifier or a contextual module/member keyword (`rust`, `async`) in
    /// dotted module paths (`std.async`), member chains (`std.async.sleep_ms`), and qualified
    /// type paths (`std.async.Task[int]`).
    pub fn expect_ident_or_path_kw(&mut self) -> Option<(Symbol, Span)> {
        match self.peek_kind() {
            TokenKind::Ident => {
                let tok = self.advance();
                let sym = self.intern_span(tok.span);
                Some((sym, tok.span))
            }
            TokenKind::KwRust => {
                let tok = self.advance();
                Some((self.arena.intern("rust"), tok.span))
            }
            TokenKind::KwAsync => {
                let tok = self.advance();
                Some((self.arena.intern("async"), tok.span))
            }
            _ => self.expect_ident(),
        }
    }

    #[inline]
    pub fn slice(&self, span: Span) -> &'src str {
        let start = (span.start as usize).min(self.source.len());
        let end = (span.end as usize).min(self.source.len());
        if start <= end {
            &self.source[start..end]
        } else {
            ""
        }
    }

    #[inline]
    pub fn intern_span(&mut self, span: Span) -> Symbol {
        let text = self.slice(span);
        self.arena.intern(text)
    }

    #[inline]
    pub fn skip_newlines(&mut self) {
        while matches!(
            self.peek_kind(),
            TokenKind::Newline | TokenKind::StylePragma(_)
        ) {
            self.advance();
        }
    }

    #[inline]
    pub fn skip_stmt_seps(&mut self) {
        while matches!(self.peek_kind(), TokenKind::Newline | TokenKind::Semicolon) {
            self.advance();
        }
    }

    #[inline]
    pub fn at_stmt_end(&self) -> bool {
        matches!(
            self.peek_kind(),
            TokenKind::Newline
                | TokenKind::Semicolon
                | TokenKind::BlockClose
                | TokenKind::RBrace
                | TokenKind::Eof
        )
    }

    #[inline]
    pub fn at_item_start(&self) -> bool {
        matches!(
            self.peek_kind(),
            TokenKind::KwPub
                | TokenKind::KwAsync
                | TokenKind::KwDef
                | TokenKind::KwStruct
                | TokenKind::KwEnum
                | TokenKind::KwProtocol
                | TokenKind::KwImpl
                | TokenKind::KwType
                | TokenKind::KwConst
                | TokenKind::KwImport
                | TokenKind::KwFrom
                | TokenKind::KwRust
        )
    }

    pub fn error(&mut self, code: DiagCode, span: Span, msg: impl Into<String>) {
        let msg = msg.into();
        self.diags
            .emit(Diagnostic::error(code, msg.clone()).with_primary_label(span, msg));
    }

    /// Synchronize to the next statement boundary (`Newline`, `Semicolon`, `BlockClose`, `Eof`).
    pub fn sync_to_stmt_end(&mut self) {
        while !self.at_stmt_end() {
            self.advance();
        }
    }

    /// Synchronize to the next top-level item or block close.
    pub fn sync_to_item(&mut self) {
        while !self.at_eof()
            && !self.at(TokenKind::BlockClose)
            && !self.at(TokenKind::Newline)
            && !self.at_item_start()
        {
            self.advance();
        }
        if self.at(TokenKind::Newline) {
            self.advance();
        }
    }
}
