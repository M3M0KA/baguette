//! Lexical token definitions and block-style metadata for Baguette.
//!
//! Both indentation-style and brace-style `.bag` files normalize their block structure to
//! [`TokenKind::BlockOpen`], [`TokenKind::BlockClose`], and [`TokenKind::Newline`] so the parser
//! and every downstream compiler phase remain completely style-agnostic.

use std::fmt;
use std::str::FromStr;

use bag_span::Span;

/// Block delimiter style enforced per `.bag` file.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum BlockStyle {
    /// Python-style indentation blocks (`:` + indent/dedent).
    Indent,
    /// C/Rust-style curly-brace blocks (`{` ... `}`).
    Braces,
}

impl BlockStyle {
    /// Returns `"indent"` or `"braces"`.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            BlockStyle::Indent => "indent",
            BlockStyle::Braces => "braces",
        }
    }
}

impl fmt::Display for BlockStyle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for BlockStyle {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "indent" => Ok(BlockStyle::Indent),
            "braces" => Ok(BlockStyle::Braces),
            _ => Err(()),
        }
    }
}

/// A single lexical token with a zero-copy byte [`Span`] into the source file.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

impl Token {
    /// Creates a new token.
    #[inline]
    pub const fn new(kind: TokenKind, span: Span) -> Self {
        Self { kind, span }
    }

    /// Returns `true` if this is the terminal [`TokenKind::Eof`] token.
    #[inline]
    pub const fn is_eof(self) -> bool {
        matches!(self.kind, TokenKind::Eof)
    }
}

/// Token discriminant emitted by `bag-lexer` and consumed by `bag-parser`.
///
/// Designed to be `Copy` and compact (zero per-token heap allocation); literal and identifier text
/// is sliced zero-copy from the source buffer via [`Token::span`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum TokenKind {
    // --- Layout & block structure (style-agnostic) ---
    /// Opens a block (indent increase in `Indent` mode, `{` in `Braces` mode).
    BlockOpen,
    /// Closes a block (dedent in `Indent` mode, `}` in `Braces` mode).
    BlockClose,
    /// Logical statement separator (end-of-line outside grouping delimiters).
    Newline,
    /// Explicit file-level `#! style: indent` or `#! style: braces` directive.
    StylePragma(BlockStyle),
    /// End of file.
    Eof,

    // --- Identifiers & literals (text stored zero-copy via Span) ---
    /// Identifier (`foo`, `Point`, `i32`).
    Ident,
    /// Integer literal (`42`, `0xff`, `1_000`, `42i64`).
    IntLit,
    /// Floating-point literal (`3.14`, `1e-5`, `2.0f32`).
    FloatLit,
    /// Quoted string literal (`"hello"`, `'hello'`).
    StringLit,
    /// Raw or triple-quoted string literal (`r"..."`, `"""..."""`, used for inline `rust:` blocks).
    RawStringLit,
    /// Character literal (if used with explicit char prefix, e.g. `c'a'`).
    CharLit,

    // --- F-string structured tokens ---
    /// Opening delimiter of an interpolated f-string (`f"` or `f'`).
    FStringStart,
    /// Literal text segment inside an f-string.
    FStringText,
    /// Opening `{` of an interpolated expression inside an f-string.
    FStringExprStart,
    /// Optional `:spec` format specifier inside an f-string interpolation.
    FStringFormatSpec,
    /// Closing `}` of an interpolated expression inside an f-string.
    FStringExprEnd,
    /// Closing delimiter of an f-string (`"` or `'`).
    FStringEnd,

    // --- Keywords ---
    KwDef,
    KwStruct,
    KwEnum,
    KwProtocol,
    KwImpl,
    KwType,
    KwConst,
    KwPub,
    KwImport,
    KwFrom,
    KwAs,
    KwIf,
    KwElif,
    KwElse,
    KwWhile,
    KwFor,
    KwIn,
    KwMatch,
    KwBreak,
    KwContinue,
    KwReturn,
    KwPass,
    KwRaises,
    KwRaise,
    KwTry,
    KwExcept,
    KwFinally,
    KwWith,
    KwSpawn,
    KwUnsafe,
    KwRust,
    KwAnd,
    KwOr,
    KwNot,
    KwIs,
    KwTrue,
    KwFalse,
    KwNone,
    KwSelf,
    KwSelfType,
    KwLet,
    KwAsync,
    KwAwait,

    // --- Operators ---
    Plus,         // +
    Minus,        // -
    Star,         // *
    Slash,        // /
    SlashSlash,   // //
    Percent,      // %
    StarStar,     // **
    Amp,          // &
    Pipe,         // |
    Caret,        // ^
    Tilde,        // ~
    Shl,          // <<
    Shr,          // >>
    EqEq,         // ==
    BangEq,       // !=
    Lt,           // <
    LtEq,         // <=
    Gt,           // >
    GtEq,         // >=
    Eq,           // =
    PlusEq,       // +=
    MinusEq,      // -=
    StarEq,       // *=
    SlashEq,      // /=
    SlashSlashEq, // //=
    PercentEq,    // %=
    StarStarEq,   // **=
    AmpEq,        // &=
    PipeEq,       // |=
    CaretEq,      // ^=
    ShlEq,        // <<=
    ShrEq,        // >>=

    // --- Delimiters & punctuation ---
    LParen,     // (
    RParen,     // )
    LBracket,   // [
    RBracket,   // ]
    LBrace,     // { (dict/set literal, NOT block open)
    RBrace,     // } (dict/set literal, NOT block close)
    Comma,      // ,
    Colon,      // :
    ColonColon, // ::
    Semicolon,  // ;
    Dot,        // .
    DotDot,     // ..
    DotDotEq,   // ..=
    Arrow,      // ->
    FatArrow,   // =>
    Question,   // ?
    At,         // @
    Bang,       // !

    /// Lexer error-recovery placeholder token.
    Unknown,
}

impl TokenKind {
    /// Looks up a keyword by exact identifier text.
    ///
    /// Contextual type constructors like `box` and `shared` remain [`TokenKind::Ident`] so they
    /// may still be used as variable names in expression position.
    pub fn lookup_keyword(ident: &str) -> Option<TokenKind> {
        Some(match ident {
            "def" => TokenKind::KwDef,
            "struct" => TokenKind::KwStruct,
            "enum" => TokenKind::KwEnum,
            "protocol" => TokenKind::KwProtocol,
            "impl" => TokenKind::KwImpl,
            "type" => TokenKind::KwType,
            "const" => TokenKind::KwConst,
            "pub" => TokenKind::KwPub,
            "import" => TokenKind::KwImport,
            "from" => TokenKind::KwFrom,
            "as" => TokenKind::KwAs,
            "if" => TokenKind::KwIf,
            "elif" => TokenKind::KwElif,
            "else" => TokenKind::KwElse,
            "while" => TokenKind::KwWhile,
            "for" => TokenKind::KwFor,
            "in" => TokenKind::KwIn,
            "match" => TokenKind::KwMatch,
            "break" => TokenKind::KwBreak,
            "continue" => TokenKind::KwContinue,
            "return" => TokenKind::KwReturn,
            "pass" => TokenKind::KwPass,
            "raises" => TokenKind::KwRaises,
            "raise" => TokenKind::KwRaise,
            "try" => TokenKind::KwTry,
            "except" => TokenKind::KwExcept,
            "finally" => TokenKind::KwFinally,
            "with" => TokenKind::KwWith,
            "spawn" => TokenKind::KwSpawn,
            "unsafe" => TokenKind::KwUnsafe,
            "rust" => TokenKind::KwRust,
            "and" => TokenKind::KwAnd,
            "or" => TokenKind::KwOr,
            "not" => TokenKind::KwNot,
            "is" => TokenKind::KwIs,
            "true" => TokenKind::KwTrue,
            "false" => TokenKind::KwFalse,
            "None" => TokenKind::KwNone,
            "self" => TokenKind::KwSelf,
            "Self" => TokenKind::KwSelfType,
            "let" => TokenKind::KwLet,
            "async" => TokenKind::KwAsync,
            "await" => TokenKind::KwAwait,
            _ => return None,
        })
    }

    /// Returns `true` if this token kind is a language keyword.
    pub const fn is_keyword(self) -> bool {
        matches!(
            self,
            TokenKind::KwDef
                | TokenKind::KwStruct
                | TokenKind::KwEnum
                | TokenKind::KwProtocol
                | TokenKind::KwImpl
                | TokenKind::KwType
                | TokenKind::KwConst
                | TokenKind::KwPub
                | TokenKind::KwImport
                | TokenKind::KwFrom
                | TokenKind::KwAs
                | TokenKind::KwIf
                | TokenKind::KwElif
                | TokenKind::KwElse
                | TokenKind::KwWhile
                | TokenKind::KwFor
                | TokenKind::KwIn
                | TokenKind::KwMatch
                | TokenKind::KwBreak
                | TokenKind::KwContinue
                | TokenKind::KwReturn
                | TokenKind::KwPass
                | TokenKind::KwRaises
                | TokenKind::KwRaise
                | TokenKind::KwTry
                | TokenKind::KwExcept
                | TokenKind::KwFinally
                | TokenKind::KwWith
                | TokenKind::KwSpawn
                | TokenKind::KwUnsafe
                | TokenKind::KwRust
                | TokenKind::KwAnd
                | TokenKind::KwOr
                | TokenKind::KwNot
                | TokenKind::KwIs
                | TokenKind::KwTrue
                | TokenKind::KwFalse
                | TokenKind::KwNone
                | TokenKind::KwSelf
                | TokenKind::KwSelfType
                | TokenKind::KwLet
                | TokenKind::KwAsync
                | TokenKind::KwAwait
        )
    }

    /// Returns a human-readable description suitable for diagnostics and golden dumps.
    pub const fn as_str(self) -> &'static str {
        match self {
            TokenKind::BlockOpen => "BLOCK_OPEN",
            TokenKind::BlockClose => "BLOCK_CLOSE",
            TokenKind::Newline => "NEWLINE",
            TokenKind::StylePragma(BlockStyle::Indent) => "STYLE_PRAGMA(indent)",
            TokenKind::StylePragma(BlockStyle::Braces) => "STYLE_PRAGMA(braces)",
            TokenKind::Eof => "EOF",
            TokenKind::Ident => "IDENT",
            TokenKind::IntLit => "INT",
            TokenKind::FloatLit => "FLOAT",
            TokenKind::StringLit => "STRING",
            TokenKind::RawStringLit => "RAW_STRING",
            TokenKind::CharLit => "CHAR",
            TokenKind::FStringStart => "FSTR_START",
            TokenKind::FStringText => "FSTR_TEXT",
            TokenKind::FStringExprStart => "FSTR_EXPR_START",
            TokenKind::FStringFormatSpec => "FSTR_FMT_SPEC",
            TokenKind::FStringExprEnd => "FSTR_EXPR_END",
            TokenKind::FStringEnd => "FSTR_END",
            TokenKind::KwDef => "def",
            TokenKind::KwStruct => "struct",
            TokenKind::KwEnum => "enum",
            TokenKind::KwProtocol => "protocol",
            TokenKind::KwImpl => "impl",
            TokenKind::KwType => "type",
            TokenKind::KwConst => "const",
            TokenKind::KwPub => "pub",
            TokenKind::KwImport => "import",
            TokenKind::KwFrom => "from",
            TokenKind::KwAs => "as",
            TokenKind::KwIf => "if",
            TokenKind::KwElif => "elif",
            TokenKind::KwElse => "else",
            TokenKind::KwWhile => "while",
            TokenKind::KwFor => "for",
            TokenKind::KwIn => "in",
            TokenKind::KwMatch => "match",
            TokenKind::KwBreak => "break",
            TokenKind::KwContinue => "continue",
            TokenKind::KwReturn => "return",
            TokenKind::KwPass => "pass",
            TokenKind::KwRaises => "raises",
            TokenKind::KwRaise => "raise",
            TokenKind::KwTry => "try",
            TokenKind::KwExcept => "except",
            TokenKind::KwFinally => "finally",
            TokenKind::KwWith => "with",
            TokenKind::KwSpawn => "spawn",
            TokenKind::KwUnsafe => "unsafe",
            TokenKind::KwRust => "rust",
            TokenKind::KwAnd => "and",
            TokenKind::KwOr => "or",
            TokenKind::KwNot => "not",
            TokenKind::KwIs => "is",
            TokenKind::KwTrue => "true",
            TokenKind::KwFalse => "false",
            TokenKind::KwNone => "None",
            TokenKind::KwSelf => "self",
            TokenKind::KwSelfType => "Self",
            TokenKind::KwLet => "let",
            TokenKind::KwAsync => "async",
            TokenKind::KwAwait => "await",
            TokenKind::Plus => "+",
            TokenKind::Minus => "-",
            TokenKind::Star => "*",
            TokenKind::Slash => "/",
            TokenKind::SlashSlash => "//",
            TokenKind::Percent => "%",
            TokenKind::StarStar => "**",
            TokenKind::Amp => "&",
            TokenKind::Pipe => "|",
            TokenKind::Caret => "^",
            TokenKind::Tilde => "~",
            TokenKind::Shl => "<<",
            TokenKind::Shr => ">>",
            TokenKind::EqEq => "==",
            TokenKind::BangEq => "!=",
            TokenKind::Lt => "<",
            TokenKind::LtEq => "<=",
            TokenKind::Gt => ">",
            TokenKind::GtEq => ">=",
            TokenKind::Eq => "=",
            TokenKind::PlusEq => "+=",
            TokenKind::MinusEq => "-=",
            TokenKind::StarEq => "*=",
            TokenKind::SlashEq => "/=",
            TokenKind::SlashSlashEq => "//=",
            TokenKind::PercentEq => "%=",
            TokenKind::StarStarEq => "**=",
            TokenKind::AmpEq => "&=",
            TokenKind::PipeEq => "|=",
            TokenKind::CaretEq => "^=",
            TokenKind::ShlEq => "<<=",
            TokenKind::ShrEq => ">>=",
            TokenKind::LParen => "(",
            TokenKind::RParen => ")",
            TokenKind::LBracket => "[",
            TokenKind::RBracket => "]",
            TokenKind::LBrace => "{",
            TokenKind::RBrace => "}",
            TokenKind::Comma => ",",
            TokenKind::Colon => ":",
            TokenKind::ColonColon => "::",
            TokenKind::Semicolon => ";",
            TokenKind::Dot => ".",
            TokenKind::DotDot => "..",
            TokenKind::DotDotEq => "..=",
            TokenKind::Arrow => "->",
            TokenKind::FatArrow => "=>",
            TokenKind::Question => "?",
            TokenKind::At => "@",
            TokenKind::Bang => "!",
            TokenKind::Unknown => "UNKNOWN",
        }
    }
}

impl fmt::Display for TokenKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bag_span::FileId;

    #[test]
    fn token_is_compact_and_copy() {
        // Keep tokens cache-friendly for >= 1 GB/s lexer throughput.
        assert!(std::mem::size_of::<TokenKind>() <= 4);
        assert!(std::mem::size_of::<Token>() <= 16);

        let tok = Token::new(TokenKind::BlockOpen, Span::new(FileId(0), 0, 1));
        let copy = tok;
        assert_eq!(tok, copy);
        assert!(!tok.is_eof());
    }

    #[test]
    fn keyword_lookup_roundtrip() {
        let keywords = [
            "def", "struct", "enum", "protocol", "pub", "raises", "raise", "try", "except",
            "match", "with", "spawn", "unsafe", "rust", "None", "self", "Self", "true", "false",
            "async", "await",
        ];
        for kw in keywords {
            let kind = TokenKind::lookup_keyword(kw).expect(kw);
            assert!(kind.is_keyword());
            assert_eq!(kind.as_str(), kw);
        }
        assert_eq!(TokenKind::lookup_keyword("box"), None);
        assert_eq!(TokenKind::lookup_keyword("shared"), None);
        assert_eq!(TokenKind::lookup_keyword("my_var"), None);
    }

    #[test]
    fn block_style_parse_and_display() {
        assert_eq!("indent".parse::<BlockStyle>(), Ok(BlockStyle::Indent));
        assert_eq!("braces".parse::<BlockStyle>(), Ok(BlockStyle::Braces));
        assert!("tabs".parse::<BlockStyle>().is_err());
        assert_eq!(BlockStyle::Indent.to_string(), "indent");
        assert_eq!(BlockStyle::Braces.to_string(), "braces");
    }
}
