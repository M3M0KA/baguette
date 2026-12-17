//! Baguette lexer.
//!
//! High-throughput, zero-copy `&[u8]` scanner with SWAR (`u64`) fast paths, `#! style:` /
//! first-block style detection, `E0001` mixed-style and mixed-tab/space enforcement, and
//! normalization of both `indent` and `braces` blocks into shared `BlockOpen` / `BlockClose` /
//! `Newline` tokens.

mod swar;

use bag_diag::{codes, DiagCode, Diagnostic, DiagnosticBag};
use bag_span::{FileId, Span};
use bag_token::{BlockStyle, Token, TokenKind};

/// Output of lexing a single `.bag` source file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LexOutput {
    pub tokens: Vec<Token>,
    pub style: BlockStyle,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum IndentChar {
    Spaces,
    Tabs,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum BlockKind {
    Normal,
    Struct,
    Enum,
    Match,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct IndentFrame {
    level: usize,
    kind: BlockKind,
    error_recovery: bool,
}

#[derive(Clone, Copy)]
struct StringStart {
    tok_start: usize,
    quote_pos: usize,
    quote: u8,
    raw: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Delim {
    Paren(u32),
    Bracket(u32),
    ExprBrace(u32),
    BlockBrace {
        kind: BlockKind,
        start: u32,
        is_expr_block: bool,
        saved_hdr: u32,
    },
    ErrorBlockBrace(u32),
}

// Bit-packed hot state flags (kept in a single `u32` register inside `lex_all`).
const FLAG_IN_GROUP: u32 = 1 << 0;
const FLAG_AT_STMT_START: u32 = 1 << 1;
const FLAG_EXPECTING_EXPR: u32 = 1 << 2;
const FLAG_CAN_END_EXPR: u32 = 1 << 3;
const FLAG_GROUP_SPAWN: u32 = 1 << 8;
const HEADER_SHIFT: u32 = 4;
const HEADER_MASK: u32 = 0xF << HEADER_SHIFT;
const KEEP_GROUP_HEADER_MASK: u32 = FLAG_IN_GROUP | HEADER_MASK;
// 4-bit header states encoded in bits 4..7 of `flags`.
const HDR_NONE: u32 = 0 << HEADER_SHIFT;
const HDR_DEF_PRE_PARAMS: u32 = 1 << HEADER_SHIFT;
const HDR_DEF_POST_PARAMS: u32 = 2 << HEADER_SHIFT;
const HDR_TYPE_PRE: u32 = 3 << HEADER_SHIFT;
const HDR_TYPE_POST: u32 = 4 << HEADER_SHIFT;
const HDR_IMPL_V: u32 = 5 << HEADER_SHIFT;
const HDR_COND_NORMAL_V: u32 = 6 << HEADER_SHIFT;
const HDR_COND_MATCH_V: u32 = 7 << HEADER_SHIFT;
const HDR_FOR_PRE_IN_V: u32 = 8 << HEADER_SHIFT;
const HDR_SIMPLE_STMT_V: u32 = 9 << HEADER_SHIFT;
const HDR_SIMPLE_EXPR_V: u32 = 10 << HEADER_SHIFT;
const HDR_EXCEPT_V: u32 = 11 << HEADER_SHIFT;
const HDR_WITH_V: u32 = 12 << HEADER_SHIFT;
const HDR_MATCH_ARM_V: u32 = 13 << HEADER_SHIFT;

/// Lexes `source` into a style-normalized token stream ending with [`TokenKind::Eof`].
pub fn lex(file: FileId, source: &str, diags: &mut DiagnosticBag) -> LexOutput {
    let bytes = source.as_bytes();
    let start_pos = if bytes.starts_with(b"\xEF\xBB\xBF") {
        3
    } else {
        0
    };
    let mut tokens = Vec::with_capacity((bytes.len() / 6).max(16));
    let mut lexer = Lexer::new(file, source, bytes, diags);
    lexer.lex_all(start_pos, &mut tokens);
    LexOutput {
        tokens,
        style: lexer.file_style.unwrap_or(BlockStyle::Indent),
    }
}

struct Lexer<'a, 'd> {
    file: FileId,
    source: &'a str,
    bytes: &'a [u8],
    diags: &'d mut DiagnosticBag,

    file_style: Option<BlockStyle>,
    style_origin: Option<Span>,
    seen_style_pragma: bool,

    indent_stack: Vec<IndentFrame>,
    top_indent: usize,
    top_indent_kind: BlockKind,
    indent_char: Option<IndentChar>,
    indent_char_span: Option<Span>,
    pending_block: Option<(Span, BlockKind)>,
    pending_decl_kind: BlockKind,
    inline_block_depth: u32,

    delim_stack: Vec<Delim>,
    err_brace_depth: u32,
    line_start_tokens: usize,
}

impl<'a, 'd> Lexer<'a, 'd> {
    fn new(file: FileId, source: &'a str, bytes: &'a [u8], diags: &'d mut DiagnosticBag) -> Self {
        let mut indent_stack = Vec::with_capacity(8);
        indent_stack.push(IndentFrame {
            level: 0,
            kind: BlockKind::Normal,
            error_recovery: false,
        });

        Self {
            file,
            source,
            bytes,
            diags,
            file_style: None,
            style_origin: None,
            seen_style_pragma: false,
            indent_stack,
            top_indent: 0,
            top_indent_kind: BlockKind::Normal,
            indent_char: None,
            indent_char_span: None,
            pending_block: None,
            pending_decl_kind: BlockKind::Normal,
            inline_block_depth: 0,
            delim_stack: Vec::with_capacity(8),
            err_brace_depth: 0,
            line_start_tokens: 0,
        }
    }

    #[inline(always)]
    fn span(&self, start: usize, end: usize) -> Span {
        Span::new(self.file, start as u32, end as u32)
    }

    #[inline(always)]
    fn sync_in_group(&self, flags: &mut u32) {
        if matches!(
            self.delim_stack.last(),
            Some(Delim::Paren(_) | Delim::Bracket(_) | Delim::ExprBrace(_))
        ) {
            *flags |= FLAG_IN_GROUP;
        } else {
            *flags &= !FLAG_IN_GROUP;
        }
    }

    #[inline(always)]
    fn push_delim(&mut self, delim: Delim, flags: &mut u32) {
        if matches!(
            delim,
            Delim::Paren(_) | Delim::Bracket(_) | Delim::ExprBrace(_)
        ) {
            *flags |= FLAG_IN_GROUP;
        } else {
            *flags &= !FLAG_IN_GROUP;
        }
        if matches!(delim, Delim::ErrorBlockBrace(_)) {
            self.err_brace_depth += 1;
        }
        self.delim_stack.push(delim);
    }

    #[inline(always)]
    fn pop_delim(&mut self, flags: &mut u32) -> Option<Delim> {
        let popped = self.delim_stack.pop()?;
        if matches!(popped, Delim::ErrorBlockBrace(_)) {
            self.err_brace_depth = self.err_brace_depth.saturating_sub(1);
        }
        self.sync_in_group(flags);
        Some(popped)
    }

    #[inline(always)]
    fn current_braces_block_kind(&self) -> BlockKind {
        for d in self.delim_stack.iter().rev() {
            if let Delim::BlockBrace { kind, .. } = *d {
                return kind;
            }
        }
        BlockKind::Normal
    }

    #[inline(always)]
    fn reset_flags_for_block(&self, kind: BlockKind, flags: &mut u32) {
        let in_grp = *flags & FLAG_IN_GROUP;
        *flags = if kind == BlockKind::Match {
            in_grp | FLAG_AT_STMT_START | FLAG_EXPECTING_EXPR | HDR_MATCH_ARM_V
        } else {
            in_grp | FLAG_AT_STMT_START | HDR_NONE
        };
    }

    #[inline(always)]
    fn emit_newline(&self, tokens: &mut Vec<Token>, start: usize, end: usize) {
        let suppress = matches!(
            tokens.last().map(|t| t.kind),
            None | Some(TokenKind::Newline | TokenKind::BlockOpen | TokenKind::StylePragma(_))
        );
        if !suppress {
            tokens.push(Token::new(TokenKind::Newline, self.span(start, end)));
        }
    }

    fn lex_all(&mut self, mut pos: usize, tokens: &mut Vec<Token>) {
        let bytes = self.bytes;
        let len = bytes.len();
        let file = self.file;
        let mut flags: u32 = FLAG_AT_STMT_START;

        if !self.handle_line_start(&mut pos, tokens, &mut flags) {
            self.finish_eof(tokens, &mut flags);
            return;
        }

        while pos < len {
            let start = pos;
            let b = bytes[start];

            match b {
                b' ' => {
                    let mut p = start + 1;
                    if p < len && bytes[p] == b' ' {
                        p += swar::scan_spaces(bytes, p);
                    }
                    pos = p;
                }
                b'\t' => {
                    pos = start + 1;
                }
                b'\n' | b'\r' => {
                    if b == b'\r' {
                        if bytes.get(start + 1) == Some(&b'\n') {
                            pos = start + 2;
                        } else {
                            pos = start + 1;
                            continue;
                        }
                    } else {
                        pos = start + 1;
                    }
                    if (flags & FLAG_IN_GROUP) != 0 {
                        continue;
                    }
                    if self.inline_block_depth > 0 {
                        self.close_inline_blocks(tokens, start);
                    }
                    if self.pending_block.is_none() && tokens.len() > self.line_start_tokens {
                        self.emit_newline(tokens, start, pos);
                    }

                    if self.file_style == Some(BlockStyle::Indent)
                        && self.err_brace_depth == 0
                        && self.indent_char == Some(IndentChar::Spaces)
                        && self.top_indent_kind == BlockKind::Normal
                    {
                        let sp = swar::scan_spaces(bytes, pos);
                        if pos + sp < len {
                            let nb = bytes[pos + sp];
                            if !matches!(nb, b' ' | b'\t' | b'\n' | b'\r' | b'#' | b'/') {
                                if let Some((colon_span, block_kind)) = self.pending_block {
                                    if sp > self.top_indent {
                                        self.pending_block = None;
                                        tokens.push(Token::new(TokenKind::BlockOpen, colon_span));
                                        self.indent_stack.push(IndentFrame {
                                            level: sp,
                                            kind: block_kind,
                                            error_recovery: false,
                                        });
                                        self.top_indent = sp;
                                        self.top_indent_kind = block_kind;
                                        pos += sp;
                                        flags = if block_kind == BlockKind::Match {
                                            FLAG_AT_STMT_START
                                                | FLAG_EXPECTING_EXPR
                                                | HDR_MATCH_ARM_V
                                        } else {
                                            FLAG_AT_STMT_START
                                        };
                                        self.line_start_tokens = tokens.len();
                                        continue;
                                    }
                                } else if sp == self.top_indent {
                                    pos += sp;
                                    flags = FLAG_AT_STMT_START;
                                    self.line_start_tokens = tokens.len();
                                    continue;
                                }
                            }
                        }
                    } else if self.file_style == Some(BlockStyle::Braces)
                        && self.pending_block.is_none()
                    {
                        let mut p = pos;
                        if p < len && bytes[p] == b' ' {
                            p += swar::scan_spaces(bytes, p);
                        }
                        if p < len {
                            let nb = bytes[p];
                            if !matches!(nb, b' ' | b'\t' | b'\n' | b'\r' | b'#' | b'/')
                                && self.current_braces_block_kind() != BlockKind::Match
                            {
                                pos = p;
                                flags = FLAG_AT_STMT_START;
                                self.line_start_tokens = tokens.len();
                                continue;
                            }
                        }
                    }

                    flags = FLAG_AT_STMT_START;
                    if !self.handle_line_start(&mut pos, tokens, &mut flags) {
                        break;
                    }
                }
                b'#' => {
                    pos = swar::find_eol(bytes, start + 1);
                }
                b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                    if matches!(b, b'c' | b'f' | b'r')
                        && self.try_prefixed_literal(start, b, &mut pos, tokens, &mut flags)
                    {
                        continue;
                    }
                    let mut end = swar::scan_ascii_ident_tail(bytes, start + 1);
                    if end < len && bytes[end] >= 0x80 {
                        end = self.scan_unicode_ident_tail(end);
                    }
                    pos = end;
                    let kind =
                        swar::lookup_keyword_fast(bytes, start, end).unwrap_or(TokenKind::Ident);
                    if kind == TokenKind::Ident && (flags & HEADER_MASK) == 0 {
                        tokens.push(Token::new(
                            TokenKind::Ident,
                            Span::new(file, start as u32, end as u32),
                        ));
                        flags = (flags & FLAG_IN_GROUP) | FLAG_CAN_END_EXPR;
                    } else {
                        self.emit_word_token(kind, start, end, tokens, &mut flags);
                    }
                }
                b'0'..=b'9' => {
                    let next = bytes.get(start + 1).copied();
                    if b != b'0' || !matches!(next, Some(b'x' | b'X' | b'b' | b'B' | b'o' | b'O')) {
                        let p = swar::scan_dec_digits_or_underscore(bytes, start + 1);
                        if p >= len
                            || !matches!(
                                bytes[p],
                                b'.' | b'e' | b'E' | b'a'..=b'z' | b'A'..=b'Z'
                            )
                        {
                            pos = p;
                            tokens.push(Token::new(
                                TokenKind::IntLit,
                                Span::new(file, start as u32, p as u32),
                            ));
                            flags = (flags & KEEP_GROUP_HEADER_MASK) | FLAG_CAN_END_EXPR;
                            continue;
                        }
                        if bytes[p] == b'.' && p + 1 < len && bytes[p + 1].is_ascii_digit() {
                            let fp = swar::scan_dec_digits_or_underscore(bytes, p + 2);
                            if fp >= len
                                || !matches!(bytes[fp], b'e' | b'E' | b'a'..=b'z' | b'A'..=b'Z')
                            {
                                pos = fp;
                                tokens.push(Token::new(
                                    TokenKind::FloatLit,
                                    Span::new(file, start as u32, fp as u32),
                                ));
                                flags = (flags & KEEP_GROUP_HEADER_MASK) | FLAG_CAN_END_EXPR;
                                continue;
                            }
                        }
                    }
                    let (kind, end) = self.lex_number(start);
                    pos = end;
                    tokens.push(Token::new(kind, Span::new(file, start as u32, end as u32)));
                    flags = (flags & KEEP_GROUP_HEADER_MASK) | FLAG_CAN_END_EXPR;
                }
                b'"' | b'\'' => {
                    if bytes.get(start + 1) != Some(&b) {
                        let stop = swar::find_string_stop(bytes, start + 1, b);
                        if stop < len && bytes[stop] == b {
                            pos = stop + 1;
                            tokens.push(Token::new(
                                TokenKind::StringLit,
                                Span::new(file, start as u32, pos as u32),
                            ));
                            flags = (flags & KEEP_GROUP_HEADER_MASK) | FLAG_CAN_END_EXPR;
                            continue;
                        }
                    }
                    self.lex_string_or_triple(
                        StringStart {
                            tok_start: start,
                            quote_pos: start,
                            quote: b,
                            raw: false,
                        },
                        &mut pos,
                        tokens,
                        &mut flags,
                    );
                }
                b'(' => {
                    pos = start + 1;
                    tokens.push(Token::new(
                        TokenKind::LParen,
                        Span::new(file, start as u32, pos as u32),
                    ));
                    self.push_delim(Delim::Paren(start as u32), &mut flags);
                    flags &= !(FLAG_CAN_END_EXPR | FLAG_AT_STMT_START | FLAG_GROUP_SPAWN);
                }
                b')' => {
                    pos = start + 1;
                    tokens.push(Token::new(
                        TokenKind::RParen,
                        Span::new(file, start as u32, pos as u32),
                    ));
                    self.pop_expected_delim(b')', start, &mut flags);
                    self.on_close_group(true, &mut flags);
                }
                b'[' => {
                    pos = start + 1;
                    tokens.push(Token::new(
                        TokenKind::LBracket,
                        Span::new(file, start as u32, pos as u32),
                    ));
                    self.push_delim(Delim::Bracket(start as u32), &mut flags);
                    flags &= !(FLAG_CAN_END_EXPR | FLAG_AT_STMT_START | FLAG_GROUP_SPAWN);
                }
                b']' => {
                    pos = start + 1;
                    tokens.push(Token::new(
                        TokenKind::RBracket,
                        Span::new(file, start as u32, pos as u32),
                    ));
                    self.pop_expected_delim(b']', start, &mut flags);
                    self.on_close_group(false, &mut flags);
                }
                b'{' => {
                    pos = start + 1;
                    self.handle_open_brace(start, tokens, &mut flags);
                }
                b'}' => {
                    pos = start + 1;
                    self.handle_close_brace(start, tokens, &mut flags);
                }
                b',' => {
                    pos = start + 1;
                    tokens.push(Token::new(
                        TokenKind::Comma,
                        Span::new(file, start as u32, pos as u32),
                    ));
                    flags = (flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
                }
                b':' => {
                    if bytes.get(start + 1) == Some(&b':') {
                        pos = start + 2;
                        tokens.push(Token::new(
                            TokenKind::ColonColon,
                            Span::new(file, start as u32, pos as u32),
                        ));
                        flags = (flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
                    } else {
                        pos = start + 1;
                        self.handle_colon(start, pos, tokens, &mut flags);
                    }
                }
                b';' => {
                    pos = start + 1;
                    tokens.push(Token::new(
                        TokenKind::Semicolon,
                        Span::new(file, start as u32, pos as u32),
                    ));
                    if (flags & FLAG_IN_GROUP) == 0 {
                        let kind = if self.file_style == Some(BlockStyle::Braces) {
                            self.current_braces_block_kind()
                        } else {
                            self.top_indent_kind
                        };
                        self.reset_flags_for_block(kind, &mut flags);
                    } else {
                        flags &= !FLAG_CAN_END_EXPR;
                    }
                }
                b'.' => {
                    if bytes.get(start + 1) == Some(&b'.') {
                        if bytes.get(start + 2) == Some(&b'=') {
                            pos = start + 3;
                            tokens.push(Token::new(
                                TokenKind::DotDotEq,
                                Span::new(file, start as u32, pos as u32),
                            ));
                        } else {
                            pos = start + 2;
                            tokens.push(Token::new(
                                TokenKind::DotDot,
                                Span::new(file, start as u32, pos as u32),
                            ));
                        }
                    } else {
                        pos = start + 1;
                        tokens.push(Token::new(
                            TokenKind::Dot,
                            Span::new(file, start as u32, pos as u32),
                        ));
                    }
                    flags = (flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
                }
                b'+' => {
                    let kind = if bytes.get(start + 1) == Some(&b'=') {
                        pos = start + 2;
                        TokenKind::PlusEq
                    } else {
                        pos = start + 1;
                        TokenKind::Plus
                    };
                    tokens.push(Token::new(kind, Span::new(file, start as u32, pos as u32)));
                    flags = (flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
                }
                b'-' => {
                    let kind = match bytes.get(start + 1) {
                        Some(&b'>') => {
                            pos = start + 2;
                            TokenKind::Arrow
                        }
                        Some(&b'=') => {
                            pos = start + 2;
                            TokenKind::MinusEq
                        }
                        _ => {
                            pos = start + 1;
                            TokenKind::Minus
                        }
                    };
                    tokens.push(Token::new(kind, Span::new(file, start as u32, pos as u32)));
                    flags = (flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
                }
                b'*' => {
                    let kind = if bytes.get(start + 1) == Some(&b'*') {
                        if bytes.get(start + 2) == Some(&b'=') {
                            pos = start + 3;
                            TokenKind::StarStarEq
                        } else {
                            pos = start + 2;
                            TokenKind::StarStar
                        }
                    } else if bytes.get(start + 1) == Some(&b'=') {
                        pos = start + 2;
                        TokenKind::StarEq
                    } else {
                        pos = start + 1;
                        TokenKind::Star
                    };
                    tokens.push(Token::new(kind, Span::new(file, start as u32, pos as u32)));
                    flags = (flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
                }
                b'/' => {
                    let next = bytes.get(start + 1).copied();
                    if next == Some(b'/') {
                        if bytes.get(start + 2) == Some(&b'!') || (flags & FLAG_CAN_END_EXPR) == 0 {
                            pos = swar::find_eol(bytes, start + 2);
                        } else {
                            let kind = if bytes.get(start + 2) == Some(&b'=') {
                                pos = start + 3;
                                TokenKind::SlashSlashEq
                            } else {
                                pos = start + 2;
                                TokenKind::SlashSlash
                            };
                            tokens
                                .push(Token::new(kind, Span::new(file, start as u32, pos as u32)));
                            flags = (flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
                        }
                    } else {
                        let kind = if next == Some(b'=') {
                            pos = start + 2;
                            TokenKind::SlashEq
                        } else {
                            pos = start + 1;
                            TokenKind::Slash
                        };
                        tokens.push(Token::new(kind, Span::new(file, start as u32, pos as u32)));
                        flags = (flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
                    }
                }
                b'%' => {
                    let kind = if bytes.get(start + 1) == Some(&b'=') {
                        pos = start + 2;
                        TokenKind::PercentEq
                    } else {
                        pos = start + 1;
                        TokenKind::Percent
                    };
                    tokens.push(Token::new(kind, Span::new(file, start as u32, pos as u32)));
                    flags = (flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
                }
                b'&' => {
                    let kind = if bytes.get(start + 1) == Some(&b'=') {
                        pos = start + 2;
                        TokenKind::AmpEq
                    } else {
                        pos = start + 1;
                        TokenKind::Amp
                    };
                    tokens.push(Token::new(kind, Span::new(file, start as u32, pos as u32)));
                    flags = (flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
                }
                b'|' => {
                    let kind = if bytes.get(start + 1) == Some(&b'=') {
                        pos = start + 2;
                        TokenKind::PipeEq
                    } else {
                        pos = start + 1;
                        TokenKind::Pipe
                    };
                    tokens.push(Token::new(kind, Span::new(file, start as u32, pos as u32)));
                    flags = (flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
                }
                b'^' => {
                    let kind = if bytes.get(start + 1) == Some(&b'=') {
                        pos = start + 2;
                        TokenKind::CaretEq
                    } else {
                        pos = start + 1;
                        TokenKind::Caret
                    };
                    tokens.push(Token::new(kind, Span::new(file, start as u32, pos as u32)));
                    flags = (flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
                }
                b'~' => {
                    pos = start + 1;
                    tokens.push(Token::new(
                        TokenKind::Tilde,
                        Span::new(file, start as u32, pos as u32),
                    ));
                    flags = (flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
                }
                b'<' => {
                    let kind = if bytes.get(start + 1) == Some(&b'<') {
                        if bytes.get(start + 2) == Some(&b'=') {
                            pos = start + 3;
                            TokenKind::ShlEq
                        } else {
                            pos = start + 2;
                            TokenKind::Shl
                        }
                    } else if bytes.get(start + 1) == Some(&b'=') {
                        pos = start + 2;
                        TokenKind::LtEq
                    } else {
                        pos = start + 1;
                        TokenKind::Lt
                    };
                    tokens.push(Token::new(kind, Span::new(file, start as u32, pos as u32)));
                    flags = (flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
                }
                b'>' => {
                    let kind = if bytes.get(start + 1) == Some(&b'>') {
                        if bytes.get(start + 2) == Some(&b'=') {
                            pos = start + 3;
                            TokenKind::ShrEq
                        } else {
                            pos = start + 2;
                            TokenKind::Shr
                        }
                    } else if bytes.get(start + 1) == Some(&b'=') {
                        pos = start + 2;
                        TokenKind::GtEq
                    } else {
                        pos = start + 1;
                        TokenKind::Gt
                    };
                    tokens.push(Token::new(kind, Span::new(file, start as u32, pos as u32)));
                    flags = (flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
                }
                b'=' => {
                    let kind = match bytes.get(start + 1) {
                        Some(&b'=') => {
                            pos = start + 2;
                            TokenKind::EqEq
                        }
                        Some(&b'>') => {
                            pos = start + 2;
                            TokenKind::FatArrow
                        }
                        _ => {
                            pos = start + 1;
                            TokenKind::Eq
                        }
                    };
                    tokens.push(Token::new(kind, Span::new(file, start as u32, pos as u32)));
                    flags = (flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
                }
                b'!' => {
                    let kind = if bytes.get(start + 1) == Some(&b'=') {
                        pos = start + 2;
                        TokenKind::BangEq
                    } else {
                        pos = start + 1;
                        TokenKind::Bang
                    };
                    tokens.push(Token::new(kind, Span::new(file, start as u32, pos as u32)));
                    flags = (flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
                }
                b'?' => {
                    pos = start + 1;
                    tokens.push(Token::new(
                        TokenKind::Question,
                        Span::new(file, start as u32, pos as u32),
                    ));
                    flags = (flags & KEEP_GROUP_HEADER_MASK) | FLAG_CAN_END_EXPR;
                }
                b'@' => {
                    pos = start + 1;
                    tokens.push(Token::new(
                        TokenKind::At,
                        Span::new(file, start as u32, pos as u32),
                    ));
                    flags = (flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
                }
                b'\\' => {
                    if !self.try_line_continuation(&mut pos, flags) {
                        pos = start + 1;
                        self.emit_error_static(
                            codes::E0005,
                            self.span(start, pos),
                            "unexpected `\\` outside string literal or line continuation",
                        );
                        tokens.push(Token::new(
                            TokenKind::Unknown,
                            Span::new(file, start as u32, pos as u32),
                        ));
                    }
                }
                _ => self.lex_non_ascii_or_invalid(start, &mut pos, tokens, &mut flags),
            }
        }

        self.finish_eof(tokens, &mut flags);
    }

    fn handle_line_start(
        &mut self,
        pos: &mut usize,
        tokens: &mut Vec<Token>,
        flags: &mut u32,
    ) -> bool {
        let bytes = self.bytes;
        let len = bytes.len();
        loop {
            if *pos >= len {
                return false;
            }

            let ws_start = *pos;
            let mut space_count = 0usize;
            let mut tab_count = 0usize;

            while *pos < len {
                match bytes[*pos] {
                    b' ' => {
                        let n = swar::scan_spaces(bytes, *pos);
                        space_count += n;
                        *pos += n;
                    }
                    b'\t' => {
                        tab_count += 1;
                        *pos += 1;
                    }
                    _ => break,
                }
            }
            let ws_end = *pos;

            if *pos >= len {
                return false;
            }

            let b = bytes[*pos];
            if b == b'\n' {
                *pos += 1;
                continue;
            }
            if b == b'\r' && bytes.get(*pos + 1) == Some(&b'\n') {
                *pos += 2;
                continue;
            }

            if b == b'#' {
                if bytes.get(*pos + 1) == Some(&b'!') {
                    let has_code = tokens
                        .iter()
                        .any(|t| !matches!(t.kind, TokenKind::StylePragma(_)));
                    if !has_code {
                        if bytes.get(*pos + 2) == Some(&b'/') {
                            *pos = swar::find_eol(bytes, *pos + 3);
                            self.consume_optional_eol(pos);
                            continue;
                        }
                        self.parse_style_pragma(*pos, pos, tokens);
                        self.consume_optional_eol(pos);
                        continue;
                    } else if self.looks_like_style_pragma(*pos + 2) {
                        let eol = swar::find_eol(bytes, *pos);
                        self.emit_error_static(
                            codes::E0006,
                            self.span(*pos, eol),
                            "`#! style:` pragma must appear before any code",
                        );
                        *pos = eol;
                        self.consume_optional_eol(pos);
                        continue;
                    }
                }
                *pos = swar::find_eol(bytes, *pos + 1);
                self.consume_optional_eol(pos);
                continue;
            }

            if b == b'/' && bytes.get(*pos + 1) == Some(&b'/') {
                *pos = swar::find_eol(bytes, *pos + 2);
                self.consume_optional_eol(pos);
                continue;
            }

            if self.file_style == Some(BlockStyle::Indent) && self.err_brace_depth == 0 {
                let ws_span = self.span(ws_start, ws_end);
                self.check_indent_chars(ws_span, space_count, tab_count);
                let indent = space_count + tab_count;
                if self.pending_block.is_some() || indent != self.top_indent {
                    self.apply_indent(ws_start, ws_span, indent, tokens);
                }
                self.reset_flags_for_block(self.top_indent_kind, flags);
            } else {
                if let Some((colon_span, _)) = self.pending_block.take() {
                    self.emit_error_static(
                        codes::E0002,
                        colon_span,
                        "expected an indented block after `:`",
                    );
                }
                let kind = self.current_braces_block_kind();
                self.reset_flags_for_block(kind, flags);
            }

            self.line_start_tokens = tokens.len();
            return true;
        }
    }

    #[inline(always)]
    fn consume_optional_eol(&self, pos: &mut usize) {
        if *pos < self.bytes.len() {
            if self.bytes[*pos] == b'\r' && self.bytes.get(*pos + 1) == Some(&b'\n') {
                *pos += 2;
            } else if self.bytes[*pos] == b'\n' {
                *pos += 1;
            }
        }
    }

    fn looks_like_style_pragma(&self, mut p: usize) -> bool {
        while p < self.bytes.len() && matches!(self.bytes[p], b' ' | b'\t') {
            p += 1;
        }
        self.bytes[p..].starts_with(b"style")
    }

    #[cold]
    #[inline(never)]
    fn parse_style_pragma(
        &mut self,
        pragma_start: usize,
        pos: &mut usize,
        tokens: &mut Vec<Token>,
    ) {
        let eol = swar::find_eol(self.bytes, pragma_start + 2);
        let raw_line = &self.source[pragma_start + 2..eol];
        *pos = eol;

        let trimmed = raw_line.trim_matches(|c| c == ' ' || c == '\t');
        let Some(after_style) = trimmed.strip_prefix("style") else {
            self.emit_error_static(
                codes::E0006,
                self.span(pragma_start, eol),
                "invalid pragma: expected `#! style: indent` or `#! style: braces`",
            );
            return;
        };
        let after_style = after_style.trim_start_matches([' ', '\t']);
        let Some(after_colon) = after_style.strip_prefix(':') else {
            self.emit_error_static(
                codes::E0006,
                self.span(pragma_start, eol),
                "invalid `#! style:` pragma (missing `:`)",
            );
            return;
        };

        let value_part = after_colon
            .split('#')
            .next()
            .unwrap_or(after_colon)
            .split("//")
            .next()
            .unwrap_or(after_colon)
            .trim_matches(|c| c == ' ' || c == '\t');

        let parsed = match value_part {
            "indent" => BlockStyle::Indent,
            "braces" => BlockStyle::Braces,
            _ => {
                self.emit_error_owned(
                    codes::E0006,
                    self.span(pragma_start, eol),
                    format!("invalid block style `{value_part}` in `#! style:` pragma; expected `indent` or `braces`"),
                );
                return;
            }
        };

        let pragma_span = self.span(pragma_start, eol);
        if let Some(existing) = self.file_style {
            if existing != parsed {
                self.emit_mixed_style_error(
                    pragma_span,
                    &format!("conflicting `#! style: {parsed}` pragma"),
                );
                return;
            }
        }
        if self.seen_style_pragma {
            self.emit_error_static(codes::E0006, pragma_span, "duplicate `#! style:` pragma");
            return;
        }

        self.seen_style_pragma = true;
        self.file_style = Some(parsed);
        self.style_origin = Some(pragma_span);
        tokens.push(Token::new(TokenKind::StylePragma(parsed), pragma_span));
    }

    #[inline(always)]
    fn check_indent_chars(&mut self, ws_span: Span, spaces: usize, tabs: usize) {
        if spaces > 0 && tabs > 0 {
            self.emit_error_static(
                codes::E0001,
                ws_span,
                "mixed tabs and spaces in indentation",
            );
            return;
        }
        if spaces > 0 {
            match self.indent_char {
                Some(IndentChar::Spaces) => {}
                Some(IndentChar::Tabs) => {
                    self.emit_mixed_indent_error(
                        ws_span,
                        "spaces used for indentation in a tab-indented file",
                    );
                }
                None => {
                    self.indent_char = Some(IndentChar::Spaces);
                    self.indent_char_span = Some(ws_span);
                }
            }
        } else if tabs > 0 {
            match self.indent_char {
                Some(IndentChar::Tabs) => {}
                Some(IndentChar::Spaces) => {
                    self.emit_mixed_indent_error(
                        ws_span,
                        "tabs used for indentation in a space-indented file",
                    );
                }
                None => {
                    self.indent_char = Some(IndentChar::Tabs);
                    self.indent_char_span = Some(ws_span);
                }
            }
        }
    }

    fn apply_indent(
        &mut self,
        ws_start: usize,
        ws_span: Span,
        indent: usize,
        tokens: &mut Vec<Token>,
    ) {
        if let Some((colon_span, block_kind)) = self.pending_block.take() {
            if indent > self.top_indent {
                tokens.push(Token::new(TokenKind::BlockOpen, colon_span));
                self.indent_stack.push(IndentFrame {
                    level: indent,
                    kind: block_kind,
                    error_recovery: false,
                });
                self.top_indent = indent;
                self.top_indent_kind = block_kind;
                return;
            }
            self.emit_missing_indent_error(ws_span, colon_span);
            tokens.push(Token::new(TokenKind::BlockOpen, colon_span));
            tokens.push(Token::new(TokenKind::BlockClose, colon_span));
        }

        if indent > self.top_indent {
            self.emit_error_static(codes::E0002, ws_span, "unexpected indentation");
            let kind = self.top_indent_kind;
            self.indent_stack.push(IndentFrame {
                level: indent,
                kind,
                error_recovery: true,
            });
            self.top_indent = indent;
        } else if indent < self.top_indent {
            let dedent_span = Span::point(self.file, ws_start as u32);
            while self.indent_stack.len() > 1
                && self.indent_stack.last().map_or(0, |f| f.level) > indent
            {
                let frame = self.indent_stack.pop().unwrap();
                if !frame.error_recovery {
                    tokens.push(Token::new(TokenKind::BlockClose, dedent_span));
                }
            }
            let new_top = self.indent_stack.last().copied().unwrap();
            self.top_indent = new_top.level;
            self.top_indent_kind = new_top.kind;
            if self.top_indent != indent {
                self.emit_error_static(
                    codes::E0002,
                    ws_span,
                    "unindent does not match any outer indentation level",
                );
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn close_inline_blocks(&mut self, tokens: &mut Vec<Token>, offset: usize) {
        while self.inline_block_depth > 0 {
            self.inline_block_depth -= 1;
            tokens.push(Token::new(
                TokenKind::BlockClose,
                Span::point(self.file, offset as u32),
            ));
        }
    }

    #[cold]
    #[inline(never)]
    fn try_line_continuation(&self, pos: &mut usize, flags: u32) -> bool {
        let mut p = *pos + 1;
        while p < self.bytes.len() && matches!(self.bytes[p], b' ' | b'\t') {
            p += 1;
        }
        if p < self.bytes.len() && self.bytes[p] == b'\r' && self.bytes.get(p + 1) == Some(&b'\n') {
            *pos = p + 2;
            if (flags & FLAG_IN_GROUP) == 0 {
                while *pos < self.bytes.len() && matches!(self.bytes[*pos], b' ' | b'\t') {
                    *pos += 1;
                }
            }
            return true;
        }
        if p < self.bytes.len() && self.bytes[p] == b'\n' {
            *pos = p + 1;
            if (flags & FLAG_IN_GROUP) == 0 {
                while *pos < self.bytes.len() && matches!(self.bytes[*pos], b' ' | b'\t') {
                    *pos += 1;
                }
            }
            return true;
        }
        false
    }

    fn finish_eof(&mut self, tokens: &mut Vec<Token>, flags: &mut u32) {
        let eof_pos = self.bytes.len();
        let eof_span = Span::point(self.file, eof_pos as u32);
        let line_had_tokens = tokens.len() > self.line_start_tokens;

        let closed_inline = self.inline_block_depth > 0;
        if closed_inline {
            self.close_inline_blocks(tokens, eof_pos);
        }

        if let Some((colon_span, _)) = self.pending_block.take() {
            self.emit_eof_missing_indent_error(eof_span, colon_span);
            tokens.push(Token::new(TokenKind::BlockOpen, colon_span));
            tokens.push(Token::new(TokenKind::BlockClose, eof_span));
        }

        if line_had_tokens
            && (closed_inline
                || !matches!(
                    tokens.last().map(|t| t.kind),
                    Some(TokenKind::Newline | TokenKind::BlockOpen | TokenKind::BlockClose)
                ))
            && (*flags & FLAG_IN_GROUP) == 0
        {
            self.emit_newline(tokens, eof_pos, eof_pos);
        }

        while let Some(delim) = self.pop_delim(flags) {
            match delim {
                Delim::Paren(start) => {
                    self.emit_error_static(
                        codes::E0005,
                        Span::new(self.file, start, start + 1),
                        "unclosed `(` delimiter",
                    );
                }
                Delim::Bracket(start) => {
                    self.emit_error_static(
                        codes::E0005,
                        Span::new(self.file, start, start + 1),
                        "unclosed `[` delimiter",
                    );
                }
                Delim::ExprBrace(start) => {
                    self.emit_error_static(
                        codes::E0005,
                        Span::new(self.file, start, start + 1),
                        "unclosed `{` literal",
                    );
                }
                Delim::BlockBrace { start, .. } => {
                    self.emit_error_static(
                        codes::E0005,
                        Span::new(self.file, start, start + 1),
                        "unclosed `{` block",
                    );
                    tokens.push(Token::new(TokenKind::BlockClose, eof_span));
                }
                Delim::ErrorBlockBrace(_) => {
                    tokens.push(Token::new(TokenKind::BlockClose, eof_span));
                }
            }
        }

        while self.indent_stack.len() > 1 {
            let frame = self.indent_stack.pop().unwrap();
            if !frame.error_recovery {
                tokens.push(Token::new(TokenKind::BlockClose, eof_span));
            }
        }

        tokens.push(Token::new(TokenKind::Eof, eof_span));
    }

    #[cold]
    #[inline(never)]
    fn lex_non_ascii_or_invalid(
        &mut self,
        start: usize,
        pos: &mut usize,
        tokens: &mut Vec<Token>,
        flags: &mut u32,
    ) {
        let ch = self.source[start..].chars().next().unwrap();
        let next = start + ch.len_utf8();
        if ch.is_alphabetic() {
            let end = self.scan_unicode_ident_tail(next);
            *pos = end;
            self.emit_word_token(TokenKind::Ident, start, end, tokens, flags);
            return;
        }
        *pos = next;
        self.emit_error_owned(
            codes::E0005,
            self.span(start, next),
            format!("unexpected character `{}`", ch.escape_default()),
        );
        tokens.push(Token::new(TokenKind::Unknown, self.span(start, next)));
        *flags &= !(FLAG_AT_STMT_START | FLAG_CAN_END_EXPR);
    }

    fn scan_unicode_ident_tail(&self, mut pos: usize) -> usize {
        while pos < self.bytes.len() {
            let b = self.bytes[pos];
            if b < 0x80 {
                if swar::is_ascii_ident_continue(b) {
                    pos += 1;
                } else {
                    break;
                }
            } else {
                let ch = self.source[pos..].chars().next().unwrap();
                if ch.is_alphanumeric() || ch == '_' {
                    pos += ch.len_utf8();
                } else {
                    break;
                }
            }
        }
        pos
    }

    #[inline(always)]
    fn set_header(&self, flags: &mut u32, hdr: u32) {
        *flags = (*flags & !HEADER_MASK) | hdr;
    }

    fn emit_word_token(
        &mut self,
        kind: TokenKind,
        start: usize,
        end: usize,
        tokens: &mut Vec<Token>,
        flags: &mut u32,
    ) {
        tokens.push(Token::new(kind, self.span(start, end)));

        let can_end = matches!(
            kind,
            TokenKind::Ident
                | TokenKind::KwTrue
                | TokenKind::KwFalse
                | TokenKind::KwNone
                | TokenKind::KwSelf
        );

        if (*flags & FLAG_IN_GROUP) != 0 {
            if matches!(kind, TokenKind::KwSpawn | TokenKind::KwUnsafe) {
                *flags = (*flags & !FLAG_CAN_END_EXPR) | FLAG_GROUP_SPAWN;
                return;
            }
            *flags &= !FLAG_GROUP_SPAWN;
            if can_end {
                *flags |= FLAG_CAN_END_EXPR;
            } else {
                *flags &= !FLAG_CAN_END_EXPR;
            }
            return;
        }

        if (*flags & FLAG_AT_STMT_START) != 0 {
            match kind {
                TokenKind::KwPub | TokenKind::KwAsync => {
                    *flags &= !FLAG_CAN_END_EXPR;
                    return;
                }
                TokenKind::KwDef => {
                    *flags = (*flags & FLAG_IN_GROUP) | HDR_DEF_PRE_PARAMS;
                    return;
                }
                TokenKind::KwStruct => {
                    self.pending_decl_kind = BlockKind::Struct;
                    *flags = (*flags & FLAG_IN_GROUP) | FLAG_EXPECTING_EXPR | HDR_TYPE_PRE;
                    return;
                }
                TokenKind::KwEnum => {
                    self.pending_decl_kind = BlockKind::Enum;
                    *flags = (*flags & FLAG_IN_GROUP) | FLAG_EXPECTING_EXPR | HDR_TYPE_PRE;
                    return;
                }
                TokenKind::KwProtocol => {
                    self.pending_decl_kind = BlockKind::Normal;
                    *flags = (*flags & FLAG_IN_GROUP) | FLAG_EXPECTING_EXPR | HDR_TYPE_PRE;
                    return;
                }
                TokenKind::KwImpl => {
                    *flags = (*flags & FLAG_IN_GROUP) | FLAG_EXPECTING_EXPR | HDR_IMPL_V;
                    return;
                }
                TokenKind::KwIf | TokenKind::KwElif | TokenKind::KwWhile => {
                    *flags = (*flags & FLAG_IN_GROUP) | FLAG_EXPECTING_EXPR | HDR_COND_NORMAL_V;
                    return;
                }
                TokenKind::KwMatch => {
                    *flags = (*flags & FLAG_IN_GROUP) | FLAG_EXPECTING_EXPR | HDR_COND_MATCH_V;
                    return;
                }
                TokenKind::KwFor => {
                    *flags = (*flags & FLAG_IN_GROUP) | FLAG_EXPECTING_EXPR | HDR_FOR_PRE_IN_V;
                    return;
                }
                TokenKind::KwElse
                | TokenKind::KwTry
                | TokenKind::KwFinally
                | TokenKind::KwSpawn
                | TokenKind::KwUnsafe => {
                    *flags = (*flags & FLAG_IN_GROUP) | HDR_SIMPLE_STMT_V;
                    return;
                }
                TokenKind::KwExcept => {
                    *flags = (*flags & FLAG_IN_GROUP) | HDR_EXCEPT_V;
                    return;
                }
                TokenKind::KwWith => {
                    *flags = (*flags & FLAG_IN_GROUP) | FLAG_EXPECTING_EXPR | HDR_WITH_V;
                    return;
                }
                _ => {
                    *flags &= !FLAG_AT_STMT_START;
                }
            }
        }

        if matches!(kind, TokenKind::KwSpawn | TokenKind::KwUnsafe) {
            *flags = (*flags & FLAG_IN_GROUP) | HDR_SIMPLE_EXPR_V;
            return;
        }

        let hdr = *flags & HEADER_MASK;
        match hdr {
            HDR_TYPE_PRE => {
                if kind == TokenKind::Ident {
                    self.set_header(flags, HDR_TYPE_POST);
                    *flags &= !FLAG_EXPECTING_EXPR;
                }
            }
            HDR_DEF_PRE_PARAMS | HDR_DEF_POST_PARAMS => match kind {
                TokenKind::KwRaises => *flags |= FLAG_EXPECTING_EXPR,
                TokenKind::Ident | TokenKind::KwSelfType => *flags &= !FLAG_EXPECTING_EXPR,
                _ => {}
            },
            HDR_IMPL_V => match kind {
                TokenKind::KwFor => *flags |= FLAG_EXPECTING_EXPR,
                TokenKind::Ident | TokenKind::KwSelfType => *flags &= !FLAG_EXPECTING_EXPR,
                _ => {}
            },
            HDR_FOR_PRE_IN_V => {
                if kind == TokenKind::KwIn {
                    self.set_header(flags, HDR_COND_NORMAL_V);
                    *flags |= FLAG_EXPECTING_EXPR;
                }
            }
            HDR_COND_NORMAL_V | HDR_COND_MATCH_V | HDR_WITH_V | HDR_MATCH_ARM_V => match kind {
                TokenKind::Ident
                | TokenKind::KwSelfType
                | TokenKind::KwTrue
                | TokenKind::KwFalse
                | TokenKind::KwNone
                | TokenKind::KwSelf => {
                    *flags &= !FLAG_EXPECTING_EXPR;
                }
                TokenKind::KwAnd
                | TokenKind::KwOr
                | TokenKind::KwNot
                | TokenKind::KwAwait
                | TokenKind::KwIs
                | TokenKind::KwIn
                | TokenKind::KwIf
                | TokenKind::KwElse
                | TokenKind::KwAs => {
                    *flags |= FLAG_EXPECTING_EXPR;
                }
                _ => {}
            },
            HDR_EXCEPT_V => match kind {
                TokenKind::KwAs => *flags |= FLAG_EXPECTING_EXPR,
                TokenKind::Ident | TokenKind::KwSelfType => *flags &= !FLAG_EXPECTING_EXPR,
                _ => {}
            },
            _ => {}
        }

        if can_end {
            *flags |= FLAG_CAN_END_EXPR;
        } else {
            *flags &= !FLAG_CAN_END_EXPR;
        }
    }

    #[inline(always)]
    fn on_close_group(&mut self, is_paren: bool, flags: &mut u32) {
        *flags = (*flags | FLAG_CAN_END_EXPR) & !FLAG_AT_STMT_START;
        if (*flags & FLAG_IN_GROUP) == 0 {
            if is_paren && (*flags & HEADER_MASK) == HDR_DEF_PRE_PARAMS {
                self.set_header(flags, HDR_DEF_POST_PARAMS);
            }
            *flags &= !FLAG_EXPECTING_EXPR;
        }
    }

    #[inline(always)]
    fn pop_expected_delim(&mut self, close: u8, pos: usize, flags: &mut u32) {
        let expected_match = match close {
            b')' => matches!(self.delim_stack.last(), Some(Delim::Paren(_))),
            b']' => matches!(self.delim_stack.last(), Some(Delim::Bracket(_))),
            _ => false,
        };
        if expected_match {
            self.pop_delim(flags);
            return;
        }
        self.pop_mismatched_delim(close, pos, flags);
    }

    #[cold]
    #[inline(never)]
    fn pop_mismatched_delim(&mut self, close: u8, pos: usize, flags: &mut u32) {
        let found = self.delim_stack.iter().rposition(|d| match close {
            b')' => matches!(d, Delim::Paren(_)),
            b']' => matches!(d, Delim::Bracket(_)),
            _ => false,
        });
        let ch = close as char;
        if let Some(idx) = found {
            self.emit_error_owned(
                codes::E0005,
                self.span(pos, pos + 1),
                format!("mismatched closing delimiter `{ch}`"),
            );
            self.delim_stack.truncate(idx);
            self.err_brace_depth = self
                .delim_stack
                .iter()
                .filter(|d| matches!(d, Delim::ErrorBlockBrace(_)))
                .count() as u32;
            self.sync_in_group(flags);
        } else {
            self.emit_error_owned(
                codes::E0005,
                self.span(pos, pos + 1),
                format!("unmatched closing delimiter `{ch}`"),
            );
        }
    }

    fn block_header_target(&self, flags: u32) -> Option<(BlockKind, bool)> {
        let expecting = (flags & FLAG_EXPECTING_EXPR) != 0;
        match flags & HEADER_MASK {
            HDR_DEF_POST_PARAMS if !expecting => Some((BlockKind::Normal, false)),
            HDR_TYPE_POST if !expecting => Some((self.pending_decl_kind, false)),
            HDR_IMPL_V if !expecting => Some((BlockKind::Normal, false)),
            HDR_COND_NORMAL_V if !expecting => Some((BlockKind::Normal, false)),
            HDR_COND_MATCH_V if !expecting => Some((BlockKind::Match, false)),
            HDR_SIMPLE_STMT_V => Some((BlockKind::Normal, false)),
            HDR_SIMPLE_EXPR_V => Some((BlockKind::Normal, true)),
            HDR_EXCEPT_V if !expecting => Some((BlockKind::Normal, false)),
            HDR_WITH_V if !expecting => Some((BlockKind::Normal, false)),
            HDR_MATCH_ARM_V if !expecting => Some((BlockKind::Normal, false)),
            _ => None,
        }
    }

    fn handle_colon(
        &mut self,
        start: usize,
        after_colon: usize,
        tokens: &mut Vec<Token>,
        flags: &mut u32,
    ) {
        if (*flags & FLAG_IN_GROUP) != 0 {
            tokens.push(Token::new(TokenKind::Colon, self.span(start, after_colon)));
            *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
            return;
        }

        if tokens.last().map(|t| t.kind) == Some(TokenKind::KwRust)
            && self.next_non_ws_is_raw_string(after_colon)
        {
            tokens.push(Token::new(TokenKind::Colon, self.span(start, after_colon)));
            *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
            return;
        }

        let is_trailing = self.is_trailing_before_eol_or_comment(after_colon);
        let header_block_kind = match *flags & HEADER_MASK {
            HDR_DEF_POST_PARAMS | HDR_IMPL_V | HDR_SIMPLE_STMT_V | HDR_SIMPLE_EXPR_V
            | HDR_EXCEPT_V | HDR_WITH_V | HDR_MATCH_ARM_V | HDR_COND_NORMAL_V => {
                Some(BlockKind::Normal)
            }
            HDR_TYPE_POST => Some(self.pending_decl_kind),
            HDR_COND_MATCH_V => Some(BlockKind::Match),
            _ => {
                if is_trailing {
                    Some(BlockKind::Normal)
                } else {
                    None
                }
            }
        };

        let Some(block_kind) = header_block_kind else {
            tokens.push(Token::new(TokenKind::Colon, self.span(start, after_colon)));
            *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
            return;
        };

        let colon_span = self.span(start, after_colon);
        if self.file_style == Some(BlockStyle::Braces) {
            self.emit_mixed_style_error(
                colon_span,
                "mixed block styles: `:` block header in a braces-style file",
            );
            tokens.push(Token::new(TokenKind::Colon, colon_span));
            *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
            return;
        }

        if self.file_style.is_none() {
            self.file_style = Some(BlockStyle::Indent);
            self.style_origin = Some(colon_span);
        }

        if is_trailing {
            self.pending_block = Some((colon_span, block_kind));
            *flags = (*flags & FLAG_IN_GROUP) | FLAG_AT_STMT_START;
        } else {
            tokens.push(Token::new(TokenKind::BlockOpen, colon_span));
            self.inline_block_depth += 1;
            *flags = (*flags & FLAG_IN_GROUP) | FLAG_AT_STMT_START;
        }
    }

    fn handle_open_brace(&mut self, start: usize, tokens: &mut Vec<Token>, flags: &mut u32) {
        let brace_span = self.span(start, start + 1);
        let (block_kind, is_expr_block) = if (*flags & FLAG_IN_GROUP) != 0 {
            if (*flags & FLAG_GROUP_SPAWN) != 0 {
                *flags &= !FLAG_GROUP_SPAWN;
                (BlockKind::Normal, true)
            } else {
                tokens.push(Token::new(TokenKind::LBrace, brace_span));
                self.push_delim(Delim::ExprBrace(start as u32), flags);
                *flags &= !(FLAG_CAN_END_EXPR | FLAG_AT_STMT_START);
                return;
            }
        } else if let Some(target) = self.block_header_target(*flags) {
            target
        } else {
            tokens.push(Token::new(TokenKind::LBrace, brace_span));
            self.push_delim(Delim::ExprBrace(start as u32), flags);
            *flags &= !(FLAG_CAN_END_EXPR | FLAG_AT_STMT_START | FLAG_EXPECTING_EXPR);
            return;
        };

        if self.file_style == Some(BlockStyle::Indent) {
            self.emit_mixed_style_error(
                brace_span,
                "mixed block styles: `{` block delimiter in an indent-style file",
            );
            tokens.push(Token::new(TokenKind::BlockOpen, brace_span));
            self.push_delim(Delim::ErrorBlockBrace(start as u32), flags);
            self.reset_flags_for_block(block_kind, flags);
            return;
        }

        if self.file_style.is_none() {
            self.file_style = Some(BlockStyle::Braces);
            self.style_origin = Some(brace_span);
        }

        let saved_hdr = if (*flags & FLAG_IN_GROUP) != 0 {
            *flags & HEADER_MASK
        } else {
            HDR_NONE
        };
        tokens.push(Token::new(TokenKind::BlockOpen, brace_span));
        self.push_delim(
            Delim::BlockBrace {
                kind: block_kind,
                start: start as u32,
                is_expr_block,
                saved_hdr,
            },
            flags,
        );
        self.reset_flags_for_block(block_kind, flags);
    }

    fn handle_close_brace(&mut self, start: usize, tokens: &mut Vec<Token>, flags: &mut u32) {
        let brace_span = self.span(start, start + 1);
        match self.delim_stack.last().copied() {
            Some(Delim::ExprBrace(_)) => {
                self.pop_delim(flags);
                tokens.push(Token::new(TokenKind::RBrace, brace_span));
                self.on_close_group(false, flags);
            }
            Some(Delim::BlockBrace {
                is_expr_block,
                saved_hdr,
                ..
            }) => {
                self.pop_delim(flags);
                tokens.push(Token::new(TokenKind::BlockClose, brace_span));
                if (*flags & FLAG_IN_GROUP) == 0 {
                    let enclosing = self.current_braces_block_kind();
                    self.reset_flags_for_block(enclosing, flags);
                } else {
                    *flags = (*flags & !HEADER_MASK) | saved_hdr;
                }
                if is_expr_block {
                    *flags |= FLAG_CAN_END_EXPR;
                } else {
                    *flags &= !FLAG_CAN_END_EXPR;
                }
            }
            Some(Delim::ErrorBlockBrace(_)) => {
                self.pop_delim(flags);
                tokens.push(Token::new(TokenKind::BlockClose, brace_span));
                self.reset_flags_for_block(self.top_indent_kind, flags);
            }
            Some(Delim::Paren(_)) | Some(Delim::Bracket(_)) | None => {
                self.handle_unmatched_close_brace(start, tokens, flags);
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn handle_unmatched_close_brace(
        &mut self,
        start: usize,
        tokens: &mut Vec<Token>,
        flags: &mut u32,
    ) {
        let found_block = self
            .delim_stack
            .iter()
            .rposition(|d| matches!(d, Delim::BlockBrace { .. } | Delim::ExprBrace(_)));
        self.emit_error_static(
            codes::E0005,
            self.span(start, start + 1),
            "unmatched closing `}`",
        );
        if let Some(idx) = found_block {
            let popped = self.delim_stack[idx];
            self.delim_stack.truncate(idx);
            self.err_brace_depth = self
                .delim_stack
                .iter()
                .filter(|d| matches!(d, Delim::ErrorBlockBrace(_)))
                .count() as u32;
            self.sync_in_group(flags);
            if matches!(popped, Delim::BlockBrace { .. }) {
                tokens.push(Token::new(
                    TokenKind::BlockClose,
                    self.span(start, start + 1),
                ));
            } else {
                tokens.push(Token::new(TokenKind::RBrace, self.span(start, start + 1)));
            }
        } else {
            tokens.push(Token::new(TokenKind::Unknown, self.span(start, start + 1)));
        }
    }

    fn next_non_ws_is_raw_string(&self, mut p: usize) -> bool {
        while p < self.bytes.len() && matches!(self.bytes[p], b' ' | b'\t') {
            p += 1;
        }
        let rest = &self.bytes[p..];
        rest.starts_with(b"\"\"\"")
            || rest.starts_with(b"'''")
            || rest.starts_with(b"r\"")
            || rest.starts_with(b"r'")
            || rest.starts_with(b"r#")
    }

    fn is_trailing_before_eol_or_comment(&self, mut p: usize) -> bool {
        while p < self.bytes.len() && matches!(self.bytes[p], b' ' | b'\t') {
            p += 1;
        }
        if p >= self.bytes.len() {
            return true;
        }
        match self.bytes[p] {
            b'\n' | b'\r' | b'#' => true,
            b'/' if self.bytes.get(p + 1) == Some(&b'/') => true,
            _ => false,
        }
    }

    #[inline(always)]
    fn try_prefixed_literal(
        &mut self,
        start: usize,
        first: u8,
        pos: &mut usize,
        tokens: &mut Vec<Token>,
        flags: &mut u32,
    ) -> bool {
        let next = self.bytes.get(start + 1).copied();
        match first {
            b'f' if matches!(next, Some(b'"' | b'\'' | b'r')) => {
                if matches!(next, Some(b'"' | b'\'')) {
                    let q = next.unwrap();
                    self.lex_fstring(
                        StringStart {
                            tok_start: start,
                            quote_pos: start + 1,
                            quote: q,
                            raw: false,
                        },
                        pos,
                        tokens,
                        flags,
                    );
                    return true;
                }
                if matches!(self.bytes.get(start + 2), Some(b'"' | b'\'')) {
                    let q = self.bytes[start + 2];
                    self.lex_fstring(
                        StringStart {
                            tok_start: start,
                            quote_pos: start + 2,
                            quote: q,
                            raw: true,
                        },
                        pos,
                        tokens,
                        flags,
                    );
                    return true;
                }
            }
            b'r' if matches!(next, Some(b'"' | b'\'' | b'f' | b'#')) => {
                if matches!(next, Some(b'"' | b'\'')) {
                    let q = next.unwrap();
                    self.lex_string_or_triple(
                        StringStart {
                            tok_start: start,
                            quote_pos: start + 1,
                            quote: q,
                            raw: true,
                        },
                        pos,
                        tokens,
                        flags,
                    );
                    return true;
                }
                if next == Some(b'f') && matches!(self.bytes.get(start + 2), Some(b'"' | b'\'')) {
                    let q = self.bytes[start + 2];
                    self.lex_fstring(
                        StringStart {
                            tok_start: start,
                            quote_pos: start + 2,
                            quote: q,
                            raw: true,
                        },
                        pos,
                        tokens,
                        flags,
                    );
                    return true;
                }
                if next == Some(b'#') {
                    return self.try_rust_style_raw_string(start, pos, tokens, flags);
                }
            }
            b'c' if next == Some(b'\'') => {
                self.lex_char_literal(start, pos, tokens, flags);
                return true;
            }
            _ => {}
        }
        false
    }

    #[cold]
    #[inline(never)]
    fn try_rust_style_raw_string(
        &mut self,
        start: usize,
        pos: &mut usize,
        tokens: &mut Vec<Token>,
        flags: &mut u32,
    ) -> bool {
        let mut p = start + 1;
        let mut hashes = 0usize;
        while p < self.bytes.len() && self.bytes[p] == b'#' {
            hashes += 1;
            p += 1;
        }
        if self.bytes.get(p) != Some(&b'"') {
            return false;
        }
        p += 1;
        loop {
            p = swar::find_byte(self.bytes, p, b'"');
            if p >= self.bytes.len() {
                *pos = self.bytes.len();
                self.emit_error_static(
                    codes::E0003,
                    self.span(start, *pos),
                    "unterminated raw string literal",
                );
                tokens.push(Token::new(TokenKind::RawStringLit, self.span(start, *pos)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_CAN_END_EXPR;
                return true;
            }
            p += 1;
            let mut matched = 0usize;
            while matched < hashes
                && p + matched < self.bytes.len()
                && self.bytes[p + matched] == b'#'
            {
                matched += 1;
            }
            if matched == hashes {
                *pos = p + matched;
                tokens.push(Token::new(TokenKind::RawStringLit, self.span(start, *pos)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_CAN_END_EXPR;
                return true;
            }
        }
    }

    fn lex_string_or_triple(
        &mut self,
        start: StringStart,
        pos: &mut usize,
        tokens: &mut Vec<Token>,
        flags: &mut u32,
    ) {
        let StringStart {
            tok_start,
            quote_pos: q_pos,
            quote,
            raw,
        } = start;
        let is_triple =
            self.bytes.get(q_pos + 1) == Some(&quote) && self.bytes.get(q_pos + 2) == Some(&quote);

        if is_triple {
            let mut p = q_pos + 3;
            if raw {
                loop {
                    p = swar::find_byte(self.bytes, p, quote);
                    if p >= self.bytes.len() {
                        *pos = self.bytes.len();
                        self.emit_error_static(
                            codes::E0003,
                            self.span(tok_start, *pos),
                            "unterminated raw triple-quoted string literal",
                        );
                        tokens.push(Token::new(
                            TokenKind::RawStringLit,
                            self.span(tok_start, *pos),
                        ));
                        *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_CAN_END_EXPR;
                        return;
                    }
                    if self.bytes.get(p + 1) == Some(&quote)
                        && self.bytes.get(p + 2) == Some(&quote)
                    {
                        *pos = p + 3;
                        tokens.push(Token::new(
                            TokenKind::RawStringLit,
                            self.span(tok_start, *pos),
                        ));
                        *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_CAN_END_EXPR;
                        return;
                    }
                    p += 1;
                }
            } else {
                loop {
                    p = swar::find_quote_or_backslash(self.bytes, p, quote);
                    if p >= self.bytes.len() {
                        *pos = self.bytes.len();
                        self.emit_error_static(
                            codes::E0003,
                            self.span(tok_start, *pos),
                            "unterminated triple-quoted string literal",
                        );
                        tokens.push(Token::new(
                            TokenKind::RawStringLit,
                            self.span(tok_start, *pos),
                        ));
                        *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_CAN_END_EXPR;
                        return;
                    }
                    if self.bytes[p] == b'\\' {
                        p = if p + 1 < self.bytes.len() {
                            p + 1 + self.utf8_char_len(p + 1)
                        } else {
                            p + 1
                        };
                        continue;
                    }
                    if self.bytes.get(p + 1) == Some(&quote)
                        && self.bytes.get(p + 2) == Some(&quote)
                    {
                        *pos = p + 3;
                        tokens.push(Token::new(
                            TokenKind::RawStringLit,
                            self.span(tok_start, *pos),
                        ));
                        *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_CAN_END_EXPR;
                        return;
                    }
                    p += 1;
                }
            }
        }

        let mut p = q_pos + 1;
        if raw {
            p = swar::find_raw_string_stop(self.bytes, p, quote);
            if p >= self.bytes.len() || self.bytes[p] == b'\n' || self.bytes[p] == b'\r' {
                *pos = p;
                self.emit_error_static(
                    codes::E0003,
                    self.span(tok_start, p),
                    "unterminated raw string literal",
                );
                tokens.push(Token::new(TokenKind::RawStringLit, self.span(tok_start, p)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_CAN_END_EXPR;
                return;
            }
            *pos = p + 1;
            tokens.push(Token::new(
                TokenKind::RawStringLit,
                self.span(tok_start, *pos),
            ));
            *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_CAN_END_EXPR;
        } else {
            loop {
                p = swar::find_string_stop(self.bytes, p, quote);
                if p >= self.bytes.len() || self.bytes[p] == b'\n' || self.bytes[p] == b'\r' {
                    *pos = p;
                    self.emit_error_static(
                        codes::E0003,
                        self.span(tok_start, p),
                        "unterminated string literal",
                    );
                    tokens.push(Token::new(TokenKind::StringLit, self.span(tok_start, p)));
                    *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_CAN_END_EXPR;
                    return;
                }
                if self.bytes[p] == b'\\' {
                    p = self.consume_escape(p);
                    continue;
                }
                *pos = p + 1;
                tokens.push(Token::new(TokenKind::StringLit, self.span(tok_start, *pos)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_CAN_END_EXPR;
                return;
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn lex_char_literal(
        &mut self,
        start: usize,
        pos: &mut usize,
        tokens: &mut Vec<Token>,
        flags: &mut u32,
    ) {
        let mut p = start + 2;
        let len = self.bytes.len();
        let mut count = 0usize;

        while p < len {
            let b = self.bytes[p];
            if b == b'\'' {
                *pos = p + 1;
                if count == 0 {
                    self.emit_error_static(
                        codes::E0005,
                        self.span(start, *pos),
                        "empty character literal",
                    );
                } else if count > 1 {
                    self.emit_error_static(
                        codes::E0005,
                        self.span(start, *pos),
                        "character literal may only contain one codepoint",
                    );
                }
                tokens.push(Token::new(TokenKind::CharLit, self.span(start, *pos)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_CAN_END_EXPR;
                return;
            }
            if b == b'\n' || b == b'\r' {
                break;
            }
            if b == b'\\' {
                p = self.consume_escape(p);
                count += 1;
            } else {
                p += self.utf8_char_len(p);
                count += 1;
            }
        }

        *pos = p;
        self.emit_error_static(
            codes::E0003,
            self.span(start, p),
            "unterminated character literal",
        );
        tokens.push(Token::new(TokenKind::CharLit, self.span(start, p)));
        *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_CAN_END_EXPR;
    }

    fn lex_fstring(
        &mut self,
        start: StringStart,
        pos: &mut usize,
        tokens: &mut Vec<Token>,
        flags: &mut u32,
    ) {
        let StringStart {
            tok_start: prefix_start,
            quote_pos,
            quote,
            raw,
        } = start;
        let multiline = self.bytes.get(quote_pos + 1) == Some(&quote)
            && self.bytes.get(quote_pos + 2) == Some(&quote);
        let delim_len = if multiline { 3 } else { 1 };
        let start_end = quote_pos + delim_len;

        tokens.push(Token::new(
            TokenKind::FStringStart,
            self.span(prefix_start, start_end),
        ));
        *pos = start_end;

        let mut text_start = *pos;
        loop {
            let stop = swar::find_fstring_text_stop(self.bytes, *pos, quote, multiline);
            if stop >= self.bytes.len() {
                if stop > text_start {
                    tokens.push(Token::new(
                        TokenKind::FStringText,
                        self.span(text_start, stop),
                    ));
                }
                *pos = stop;
                self.emit_error_static(
                    codes::E0003,
                    self.span(prefix_start, stop),
                    "unterminated f-string literal",
                );
                tokens.push(Token::new(TokenKind::FStringEnd, self.span(stop, stop)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_CAN_END_EXPR;
                return;
            }

            let b = self.bytes[stop];
            if !multiline && (b == b'\n' || b == b'\r') {
                if stop > text_start {
                    tokens.push(Token::new(
                        TokenKind::FStringText,
                        self.span(text_start, stop),
                    ));
                }
                *pos = stop;
                self.emit_error_static(
                    codes::E0003,
                    self.span(prefix_start, stop),
                    "unterminated f-string literal",
                );
                tokens.push(Token::new(TokenKind::FStringEnd, self.span(stop, stop)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_CAN_END_EXPR;
                return;
            }

            if b == quote {
                if !multiline
                    || (self.bytes.get(stop + 1) == Some(&quote)
                        && self.bytes.get(stop + 2) == Some(&quote))
                {
                    if stop > text_start {
                        tokens.push(Token::new(
                            TokenKind::FStringText,
                            self.span(text_start, stop),
                        ));
                    }
                    let end = stop + delim_len;
                    *pos = end;
                    tokens.push(Token::new(TokenKind::FStringEnd, self.span(stop, end)));
                    *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_CAN_END_EXPR;
                    return;
                }
                *pos = stop + 1;
                continue;
            }

            if b == b'\\' {
                if raw {
                    if matches!(self.bytes.get(stop + 1), Some(&c) if c == quote || c == b'\\') {
                        *pos = stop + 2;
                    } else {
                        *pos = stop + 1;
                    }
                } else {
                    *pos = self.consume_escape(stop);
                }
                continue;
            }

            if b == b'{' {
                if self.bytes.get(stop + 1) == Some(&b'{') {
                    *pos = stop + 2;
                    continue;
                }
                if stop > text_start {
                    tokens.push(Token::new(
                        TokenKind::FStringText,
                        self.span(text_start, stop),
                    ));
                }
                tokens.push(Token::new(
                    TokenKind::FStringExprStart,
                    self.span(stop, stop + 1),
                ));
                *pos = stop + 1;
                if !self.lex_fstring_interpolation(prefix_start, multiline, pos, tokens, flags) {
                    return;
                }
                text_start = *pos;
                continue;
            }

            if b == b'}' {
                if self.bytes.get(stop + 1) == Some(&b'}') {
                    *pos = stop + 2;
                    continue;
                }
                self.emit_error_static(
                    codes::E0005,
                    self.span(stop, stop + 1),
                    "single `}` is not allowed in f-string; use `}}` for a literal brace",
                );
                *pos = stop + 1;
            }
        }
    }

    fn lex_fstring_interpolation(
        &mut self,
        fstr_start: usize,
        multiline: bool,
        pos: &mut usize,
        tokens: &mut Vec<Token>,
        flags: &mut u32,
    ) -> bool {
        let base_delim_depth = self.delim_stack.len();
        self.push_delim(Delim::ExprBrace((*pos - 1) as u32), flags);

        loop {
            if *pos >= self.bytes.len() {
                self.delim_stack.truncate(base_delim_depth);
                self.sync_in_group(flags);
                self.emit_error_static(
                    codes::E0003,
                    self.span(fstr_start, *pos),
                    "unterminated f-string interpolation",
                );
                tokens.push(Token::new(TokenKind::FStringExprEnd, self.span(*pos, *pos)));
                tokens.push(Token::new(TokenKind::FStringEnd, self.span(*pos, *pos)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_CAN_END_EXPR;
                return false;
            }

            let b = self.bytes[*pos];
            if matches!(b, b' ' | b'\t') {
                *pos += 1;
                continue;
            }
            if b == b'\n' || b == b'\r' {
                if multiline {
                    if b == b'\r' && self.bytes.get(*pos + 1) == Some(&b'\n') {
                        *pos += 2;
                    } else {
                        *pos += 1;
                    }
                    continue;
                }
                self.delim_stack.truncate(base_delim_depth);
                self.sync_in_group(flags);
                self.emit_error_static(
                    codes::E0003,
                    self.span(fstr_start, *pos),
                    "unterminated f-string interpolation before end of line",
                );
                tokens.push(Token::new(TokenKind::FStringExprEnd, self.span(*pos, *pos)));
                tokens.push(Token::new(TokenKind::FStringEnd, self.span(*pos, *pos)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_CAN_END_EXPR;
                return false;
            }
            if b == b'#' {
                *pos = swar::find_eol(self.bytes, *pos + 1);
                continue;
            }
            if b == b'/'
                && self.bytes.get(*pos + 1) == Some(&b'/')
                && (self.bytes.get(*pos + 2) == Some(&b'!') || (*flags & FLAG_CAN_END_EXPR) == 0)
            {
                *pos = swar::find_eol(self.bytes, *pos + 2);
                continue;
            }

            let at_hole_top = self.delim_stack.len() == base_delim_depth + 1;
            if at_hole_top && b == b'}' {
                let end = *pos + 1;
                self.pop_delim(flags);
                tokens.push(Token::new(TokenKind::FStringExprEnd, self.span(*pos, end)));
                *pos = end;
                return true;
            }

            if at_hole_top && b == b':' && self.bytes.get(*pos + 1) != Some(&b':') {
                let spec_start = *pos;
                let mut p = *pos + 1;
                while p < self.bytes.len() {
                    let sb = self.bytes[p];
                    if sb == b'}' {
                        break;
                    }
                    if !multiline && (sb == b'\n' || sb == b'\r') {
                        break;
                    }
                    p += 1;
                }
                tokens.push(Token::new(
                    TokenKind::FStringFormatSpec,
                    self.span(spec_start, p),
                ));
                *pos = p;
                if p < self.bytes.len() && self.bytes[p] == b'}' {
                    self.pop_delim(flags);
                    tokens.push(Token::new(TokenKind::FStringExprEnd, self.span(p, p + 1)));
                    *pos = p + 1;
                    return true;
                }
                continue;
            }

            self.lex_one_expr_token(pos, tokens, flags);
        }
    }

    fn lex_one_expr_token(&mut self, pos: &mut usize, tokens: &mut Vec<Token>, flags: &mut u32) {
        let start = *pos;
        let b = self.bytes[start];
        match b {
            b'c' | b'f' | b'r' => {
                if !self.try_prefixed_literal(start, b, pos, tokens, flags) {
                    let end = swar::scan_ascii_ident_tail(self.bytes, start + 1);
                    *pos = end;
                    let kind = swar::lookup_keyword_fast(self.bytes, start, end)
                        .unwrap_or(TokenKind::Ident);
                    self.emit_word_token(kind, start, end, tokens, flags);
                }
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                let mut end = swar::scan_ascii_ident_tail(self.bytes, start + 1);
                if end < self.bytes.len() && self.bytes[end] >= 0x80 {
                    end = self.scan_unicode_ident_tail(end);
                }
                *pos = end;
                let kind =
                    swar::lookup_keyword_fast(self.bytes, start, end).unwrap_or(TokenKind::Ident);
                self.emit_word_token(kind, start, end, tokens, flags);
            }
            b'0'..=b'9' => {
                let (kind, end) = self.lex_number(start);
                *pos = end;
                tokens.push(Token::new(kind, self.span(start, end)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_CAN_END_EXPR;
            }
            b'"' | b'\'' => {
                self.lex_string_or_triple(
                    StringStart {
                        tok_start: start,
                        quote_pos: start,
                        quote: b,
                        raw: false,
                    },
                    pos,
                    tokens,
                    flags,
                );
            }
            b'(' => {
                *pos = start + 1;
                tokens.push(Token::new(TokenKind::LParen, self.span(start, *pos)));
                self.push_delim(Delim::Paren(start as u32), flags);
                *flags &= !FLAG_CAN_END_EXPR;
            }
            b')' => {
                *pos = start + 1;
                tokens.push(Token::new(TokenKind::RParen, self.span(start, *pos)));
                self.pop_expected_delim(b')', start, flags);
                *flags |= FLAG_CAN_END_EXPR;
            }
            b'[' => {
                *pos = start + 1;
                tokens.push(Token::new(TokenKind::LBracket, self.span(start, *pos)));
                self.push_delim(Delim::Bracket(start as u32), flags);
                *flags &= !FLAG_CAN_END_EXPR;
            }
            b']' => {
                *pos = start + 1;
                tokens.push(Token::new(TokenKind::RBracket, self.span(start, *pos)));
                self.pop_expected_delim(b']', start, flags);
                *flags |= FLAG_CAN_END_EXPR;
            }
            b'{' => {
                *pos = start + 1;
                tokens.push(Token::new(TokenKind::LBrace, self.span(start, *pos)));
                self.push_delim(Delim::ExprBrace(start as u32), flags);
                *flags &= !FLAG_CAN_END_EXPR;
            }
            b'}' => {
                *pos = start + 1;
                self.handle_close_brace(start, tokens, flags);
            }
            b',' => {
                *pos = start + 1;
                tokens.push(Token::new(TokenKind::Comma, self.span(start, *pos)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
            }
            b':' => {
                if self.bytes.get(start + 1) == Some(&b':') {
                    *pos = start + 2;
                    tokens.push(Token::new(TokenKind::ColonColon, self.span(start, *pos)));
                } else {
                    *pos = start + 1;
                    tokens.push(Token::new(TokenKind::Colon, self.span(start, *pos)));
                }
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
            }
            b'.' => {
                let kind = if self.bytes.get(start + 1) == Some(&b'.') {
                    if self.bytes.get(start + 2) == Some(&b'=') {
                        *pos = start + 3;
                        TokenKind::DotDotEq
                    } else {
                        *pos = start + 2;
                        TokenKind::DotDot
                    }
                } else {
                    *pos = start + 1;
                    TokenKind::Dot
                };
                tokens.push(Token::new(kind, self.span(start, *pos)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
            }
            b'+' => {
                *pos = start + 1;
                tokens.push(Token::new(TokenKind::Plus, self.span(start, *pos)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
            }
            b'-' => {
                *pos = start + 1;
                tokens.push(Token::new(TokenKind::Minus, self.span(start, *pos)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
            }
            b'*' => {
                let kind = if self.bytes.get(start + 1) == Some(&b'*') {
                    *pos = start + 2;
                    TokenKind::StarStar
                } else {
                    *pos = start + 1;
                    TokenKind::Star
                };
                tokens.push(Token::new(kind, self.span(start, *pos)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
            }
            b'/' => {
                let kind = if self.bytes.get(start + 1) == Some(&b'/') {
                    *pos = start + 2;
                    TokenKind::SlashSlash
                } else {
                    *pos = start + 1;
                    TokenKind::Slash
                };
                tokens.push(Token::new(kind, self.span(start, *pos)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
            }
            b'%' => {
                *pos = start + 1;
                tokens.push(Token::new(TokenKind::Percent, self.span(start, *pos)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
            }
            b'&' => {
                *pos = start + 1;
                tokens.push(Token::new(TokenKind::Amp, self.span(start, *pos)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
            }
            b'|' => {
                *pos = start + 1;
                tokens.push(Token::new(TokenKind::Pipe, self.span(start, *pos)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
            }
            b'^' => {
                *pos = start + 1;
                tokens.push(Token::new(TokenKind::Caret, self.span(start, *pos)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
            }
            b'~' => {
                *pos = start + 1;
                tokens.push(Token::new(TokenKind::Tilde, self.span(start, *pos)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
            }
            b'<' => {
                let kind = if self.bytes.get(start + 1) == Some(&b'<') {
                    *pos = start + 2;
                    TokenKind::Shl
                } else if self.bytes.get(start + 1) == Some(&b'=') {
                    *pos = start + 2;
                    TokenKind::LtEq
                } else {
                    *pos = start + 1;
                    TokenKind::Lt
                };
                tokens.push(Token::new(kind, self.span(start, *pos)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
            }
            b'>' => {
                let kind = if self.bytes.get(start + 1) == Some(&b'>') {
                    *pos = start + 2;
                    TokenKind::Shr
                } else if self.bytes.get(start + 1) == Some(&b'=') {
                    *pos = start + 2;
                    TokenKind::GtEq
                } else {
                    *pos = start + 1;
                    TokenKind::Gt
                };
                tokens.push(Token::new(kind, self.span(start, *pos)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
            }
            b'=' => {
                let kind = if self.bytes.get(start + 1) == Some(&b'=') {
                    *pos = start + 2;
                    TokenKind::EqEq
                } else {
                    *pos = start + 1;
                    TokenKind::Eq
                };
                tokens.push(Token::new(kind, self.span(start, *pos)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
            }
            b'!' => {
                let kind = if self.bytes.get(start + 1) == Some(&b'=') {
                    *pos = start + 2;
                    TokenKind::BangEq
                } else {
                    *pos = start + 1;
                    TokenKind::Bang
                };
                tokens.push(Token::new(kind, self.span(start, *pos)));
                *flags = (*flags & KEEP_GROUP_HEADER_MASK) | FLAG_EXPECTING_EXPR;
            }
            b'?' => {
                *pos = start + 1;
                tokens.push(Token::new(TokenKind::Question, self.span(start, *pos)));
                *flags |= FLAG_CAN_END_EXPR;
            }
            _ => self.lex_non_ascii_or_invalid(start, pos, tokens, flags),
        }
    }

    fn consume_escape(&mut self, backslash_pos: usize) -> usize {
        let len = self.bytes.len();
        let next = backslash_pos + 1;
        if next >= len {
            return len;
        }
        match self.bytes[next] {
            b'n' | b'r' | b't' | b'\\' | b'"' | b'\'' | b'0' => next + 1,
            b'\n' => next + 1,
            b'\r' if self.bytes.get(next + 1) == Some(&b'\n') => next + 2,
            b'x' => {
                if next + 2 < len
                    && self.bytes[next + 1].is_ascii_hexdigit()
                    && self.bytes[next + 2].is_ascii_hexdigit()
                {
                    next + 3
                } else {
                    self.emit_error_static(
                        codes::E0005,
                        self.span(backslash_pos, (next + 1).min(len)),
                        "invalid `\\x` hex escape (expected two hex digits)",
                    );
                    next + 1
                }
            }
            b'u' => {
                if self.bytes.get(next + 1) == Some(&b'{') {
                    let mut p = next + 2;
                    let mut hex_count = 0usize;
                    let mut val = 0u32;
                    while p < len && self.bytes[p] != b'}' {
                        if let Some(d) = (self.bytes[p] as char).to_digit(16) {
                            val = val.saturating_mul(16).saturating_add(d);
                            hex_count += 1;
                            p += 1;
                        } else if self.bytes[p] == b'_' {
                            p += 1;
                        } else {
                            break;
                        }
                    }
                    if p < len
                        && self.bytes[p] == b'}'
                        && (1..=6).contains(&hex_count)
                        && char::from_u32(val).is_some()
                    {
                        p + 1
                    } else {
                        let end = if p < len && self.bytes[p] == b'}' {
                            p + 1
                        } else {
                            p
                        };
                        self.emit_error_static(
                            codes::E0005,
                            self.span(backslash_pos, end),
                            "invalid `\\u{...}` Unicode escape",
                        );
                        end
                    }
                } else if next + 4 < len
                    && self.bytes[next + 1..next + 5]
                        .iter()
                        .all(|b| b.is_ascii_hexdigit())
                {
                    next + 5
                } else {
                    self.emit_error_static(
                        codes::E0005,
                        self.span(backslash_pos, next + 1),
                        "invalid `\\u` escape sequence",
                    );
                    next + 1
                }
            }
            _ => {
                let c_len = self.utf8_char_len(next);
                let esc = &self.source[backslash_pos..next + c_len];
                self.emit_error_owned(
                    codes::E0005,
                    self.span(backslash_pos, next + c_len),
                    format!("unknown escape sequence `{esc}`"),
                );
                next + c_len
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn lex_number(&mut self, start: usize) -> (TokenKind, usize) {
        let len = self.bytes.len();
        if self.bytes[start] == b'0' && start + 1 < len {
            match self.bytes[start + 1] {
                b'x' | b'X' => return self.lex_radix_int(start, 16),
                b'b' | b'B' => return self.lex_radix_int(start, 2),
                b'o' | b'O' => return self.lex_radix_int(start, 8),
                _ => {}
            }
        }

        let mut p = swar::scan_dec_digits_or_underscore(self.bytes, start);
        let mut is_float = false;

        if p < len && self.bytes[p] == b'.' {
            let next = self.bytes.get(p + 1).copied();
            let take_dot = match next {
                Some(b'0'..=b'9') => true,
                Some(b'.') => false,
                Some(b) if b.is_ascii_alphabetic() || b == b'_' => false,
                Some(b) if b >= 0x80 => {
                    let ch = self.source[p + 1..].chars().next().unwrap();
                    !ch.is_alphabetic()
                }
                _ => true,
            };
            if take_dot {
                is_float = true;
                p = swar::scan_dec_digits_or_underscore(self.bytes, p + 1);
            }
        }

        if p < len && matches!(self.bytes[p], b'e' | b'E') {
            is_float = true;
            p += 1;
            if p < len && matches!(self.bytes[p], b'+' | b'-') {
                p += 1;
            }
            let exp_start = p;
            p = swar::scan_dec_digits_or_underscore(self.bytes, p);
            let has_digit = self.bytes[exp_start..p].iter().any(|b| b.is_ascii_digit());
            if !has_digit {
                self.emit_error_static(
                    codes::E0004,
                    self.span(start, p),
                    "expected digits in floating-point exponent",
                );
            }
        }

        if p < len && self.bytes[p].is_ascii_alphabetic() {
            let suf_start = p;
            p = swar::scan_ascii_ident_tail(self.bytes, p + 1);
            let suf = &self.bytes[suf_start..p];
            if is_float {
                if !is_valid_float_suffix(suf) {
                    self.emit_error_owned(
                        codes::E0004,
                        self.span(start, p),
                        format!(
                            "invalid float literal suffix `{}`",
                            &self.source[suf_start..p]
                        ),
                    );
                }
            } else if is_valid_float_suffix(suf) {
                is_float = true;
            } else if !is_valid_int_suffix(suf) {
                self.emit_error_owned(
                    codes::E0004,
                    self.span(start, p),
                    format!(
                        "invalid integer literal suffix `{}`",
                        &self.source[suf_start..p]
                    ),
                );
            }
        }

        let kind = if is_float {
            TokenKind::FloatLit
        } else {
            TokenKind::IntLit
        };
        (kind, p)
    }

    fn lex_radix_int(&mut self, start: usize, radix: u32) -> (TokenKind, usize) {
        let len = self.bytes.len();
        let mut p = start + 2;
        let mut digits = 0usize;
        while p < len {
            let b = self.bytes[p];
            let valid = match radix {
                2 => matches!(b, b'0' | b'1'),
                8 => matches!(b, b'0'..=b'7'),
                16 => b.is_ascii_hexdigit(),
                _ => false,
            };
            if valid {
                digits += 1;
                p += 1;
            } else if b == b'_' {
                p += 1;
            } else {
                break;
            }
        }

        if p < len && self.bytes[p].is_ascii_digit() {
            let bad_end = swar::scan_ascii_ident_tail(self.bytes, p + 1);
            self.emit_error_owned(
                codes::E0004,
                self.span(start, bad_end),
                format!("invalid digit for base-{radix} integer literal"),
            );
            return (TokenKind::IntLit, bad_end);
        }

        if p < len && self.bytes[p].is_ascii_alphabetic() {
            let suf_start = p;
            p = swar::scan_ascii_ident_tail(self.bytes, p + 1);
            let suf = &self.bytes[suf_start..p];
            if !is_valid_int_suffix(suf) {
                self.emit_error_owned(
                    codes::E0004,
                    self.span(start, p),
                    format!(
                        "invalid suffix `{}` on base-{radix} integer literal",
                        &self.source[suf_start..p]
                    ),
                );
                return (TokenKind::IntLit, p);
            }
        }

        if digits == 0 {
            self.emit_error_owned(
                codes::E0004,
                self.span(start, p),
                format!("expected digits after base-{radix} prefix"),
            );
        }

        (TokenKind::IntLit, p)
    }

    #[inline(always)]
    fn utf8_char_len(&self, idx: usize) -> usize {
        let b = self.bytes[idx];
        if b < 0x80 {
            1
        } else if b < 0xE0 {
            2
        } else if b < 0xF0 {
            3
        } else {
            4
        }
    }

    #[cold]
    #[inline(never)]
    fn emit_error_static(&mut self, code: DiagCode, span: Span, msg: &'static str) {
        self.diags
            .emit(Diagnostic::error(code, msg).with_primary_label(span, ""));
    }

    #[cold]
    #[inline(never)]
    fn emit_error_owned(&mut self, code: DiagCode, span: Span, msg: String) {
        self.diags
            .emit(Diagnostic::error(code, msg).with_primary_label(span, ""));
    }

    #[cold]
    #[inline(never)]
    fn emit_missing_indent_error(&mut self, ws_span: Span, colon_span: Span) {
        let diag = Diagnostic::error(codes::E0002, "expected an indented block after `:`")
            .with_primary_label(ws_span, "expected indentation deeper than parent block")
            .with_secondary_label(colon_span, "block header started here");
        self.diags.emit(diag);
    }

    #[cold]
    #[inline(never)]
    fn emit_eof_missing_indent_error(&mut self, eof_span: Span, colon_span: Span) {
        let diag = Diagnostic::error(codes::E0002, "expected an indented block after `:`")
            .with_primary_label(eof_span, "unexpected end of file")
            .with_secondary_label(colon_span, "block header started here");
        self.diags.emit(diag);
    }

    #[cold]
    #[inline(never)]
    fn emit_mixed_style_error(&mut self, span: Span, msg: &str) {
        let mut diag = Diagnostic::error(codes::E0001, msg)
            .with_primary_label(span, "incompatible block style here")
            .with_help("use a single block style (`indent` or `braces`) per file");
        if let Some(origin) = self.style_origin {
            let origin_msg = match self.file_style {
                Some(BlockStyle::Indent) => "indent style established here",
                Some(BlockStyle::Braces) => "braces style established here",
                None => "file style established here",
            };
            diag = diag.with_secondary_label(origin, origin_msg);
        }
        self.diags.emit(diag);
    }

    #[cold]
    #[inline(never)]
    fn emit_mixed_indent_error(&mut self, span: Span, msg: &'static str) {
        let mut diag = Diagnostic::error(codes::E0001, msg)
            .with_primary_label(span, "inconsistent indentation character");
        if let Some(origin) = self.indent_char_span {
            diag = diag.with_secondary_label(origin, "indentation style established here");
        }
        self.diags.emit(diag);
    }
}

#[inline(always)]
fn is_valid_int_suffix(suf: &[u8]) -> bool {
    matches!(
        suf,
        b"i8" | b"i16" | b"i32" | b"i64" | b"isize" | b"u8" | b"u16" | b"u32" | b"u64" | b"usize"
    )
}

#[inline(always)]
fn is_valid_float_suffix(suf: &[u8]) -> bool {
    matches!(suf, b"f32" | b"f64")
}
