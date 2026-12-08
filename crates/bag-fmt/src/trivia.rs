//! Extraction and cursor-based placement of comments, `//!` directives, and `#! style:` pragmas.

use bag_span::Span;
use bag_token::{Token, TokenKind};

/// Extracted `#! style:` pragma from the file header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StylePragma {
    pub span: Span,
    pub line: usize,
    pub trailing_comment: Option<String>,
    pub blank_lines_before: usize,
}

/// A single `#` or `//` comment (including `//!` spec directives).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Comment {
    pub start: u32,
    pub end: u32,
    pub text: String,
    pub line: usize,
    pub col_indent: usize,
    pub is_inline: bool,
    pub is_directive: bool,
    pub blank_lines_before: usize,
}

/// All non-AST trivia extracted from a Baguette source buffer.
#[derive(Clone, Debug)]
pub(crate) struct Trivia {
    pub style_pragma: Option<StylePragma>,
    pub comments: Vec<Comment>,
    line_starts: Vec<u32>,
}

impl Trivia {
    /// Extracts comments, `//!` directives, `#! style:` pragmas, and line-offset tables.
    pub fn extract(source: &str, tokens: &[Token]) -> Self {
        let bytes = source.as_bytes();
        let len = bytes.len();

        let mut line_starts = vec![0u32];
        for (i, &b) in bytes.iter().enumerate() {
            if b == b'\n' {
                line_starts.push((i + 1) as u32);
            }
        }

        // Collect sorted, non-overlapping spans where `#` or `//` must not be treated as comments.
        let mut opaque: Vec<(u32, u32, bool)> = Vec::new();
        for tok in tokens {
            let is_pragma = matches!(tok.kind, TokenKind::StylePragma(_));
            let keep = is_pragma
                || matches!(
                    tok.kind,
                    TokenKind::StringLit
                        | TokenKind::RawStringLit
                        | TokenKind::CharLit
                        | TokenKind::FStringStart
                        | TokenKind::FStringText
                        | TokenKind::FStringFormatSpec
                        | TokenKind::FStringEnd
                        | TokenKind::SlashSlash
                        | TokenKind::SlashSlashEq
                );
            if keep && tok.span.end > tok.span.start {
                opaque.push((tok.span.start, tok.span.end, is_pragma));
            }
        }
        opaque.sort_by_key(|&(s, _, _)| s);

        let mut pos = if bytes.starts_with(b"\xEF\xBB\xBF") {
            3
        } else {
            0
        };
        let mut opq_idx = 0usize;
        let mut line = 0usize;
        let mut col_ws = 0usize;
        let mut in_leading_ws = true;
        let mut saw_code_on_line = false;
        let mut saw_any_code = false;
        let mut blank_lines = 0usize;

        let mut style_pragma: Option<StylePragma> = None;
        let mut comments: Vec<Comment> = Vec::new();

        while pos < len {
            while opq_idx < opaque.len() && opaque[opq_idx].1 as usize <= pos {
                opq_idx += 1;
            }

            if opq_idx < opaque.len() && opaque[opq_idx].0 as usize == pos {
                let (s, e, is_pragma) = opaque[opq_idx];
                let end = (e as usize).min(len);
                if is_pragma {
                    let raw = source[s as usize..end].trim_end_matches('\r');
                    style_pragma = Some(StylePragma {
                        span: Span::new(bag_span::FileId(0), s, end as u32),
                        line,
                        trailing_comment: extract_pragma_trailing_comment(raw),
                        blank_lines_before: blank_lines,
                    });
                    blank_lines = 0;
                    in_leading_ws = false;
                } else {
                    for &b in &bytes[pos..end] {
                        if b == b'\n' {
                            line += 1;
                        }
                    }
                    saw_code_on_line = true;
                    saw_any_code = true;
                    in_leading_ws = false;
                    blank_lines = 0;
                }
                pos = end;
                opq_idx += 1;
                continue;
            }

            let b = bytes[pos];
            match b {
                b' ' | b'\t' => {
                    if in_leading_ws {
                        col_ws += 1;
                    }
                    pos += 1;
                }
                b'\r' => {
                    pos += 1;
                }
                b'\n' => {
                    if !saw_code_on_line && in_leading_ws {
                        blank_lines += 1;
                    }
                    line += 1;
                    col_ws = 0;
                    in_leading_ws = true;
                    saw_code_on_line = false;
                    pos += 1;
                }
                b'#' => {
                    let eol = find_eol(bytes, pos + 1);
                    let raw = source[pos..eol].trim_end_matches('\r');
                    let is_inline = saw_code_on_line;
                    comments.push(Comment {
                        start: pos as u32,
                        end: (pos + raw.len()) as u32,
                        text: raw.to_string(),
                        line,
                        col_indent: if is_inline { 0 } else { col_ws },
                        is_inline,
                        is_directive: false,
                        blank_lines_before: if is_inline { 0 } else { blank_lines },
                    });
                    blank_lines = 0;
                    in_leading_ws = false;
                    pos = eol;
                }
                b'/' if bytes.get(pos + 1) == Some(&b'/') => {
                    let eol = find_eol(bytes, pos + 2);
                    let raw = source[pos..eol].trim_end_matches('\r');
                    let is_inline = saw_code_on_line;
                    let is_directive = !is_inline && !saw_any_code && raw.starts_with("//!");
                    comments.push(Comment {
                        start: pos as u32,
                        end: (pos + raw.len()) as u32,
                        text: raw.to_string(),
                        line,
                        col_indent: if is_inline { 0 } else { col_ws },
                        is_inline,
                        is_directive,
                        blank_lines_before: if is_inline { 0 } else { blank_lines },
                    });
                    blank_lines = 0;
                    in_leading_ws = false;
                    pos = eol;
                }
                _ => {
                    in_leading_ws = false;
                    saw_code_on_line = true;
                    saw_any_code = true;
                    blank_lines = 0;
                    pos += 1;
                }
            }
        }

        Self {
            style_pragma,
            comments,
            line_starts,
        }
    }

    /// Returns the 0-based line index containing byte `offset`.
    pub fn line_of(&self, offset: u32) -> usize {
        self.line_starts
            .partition_point(|&s| s <= offset)
            .saturating_sub(1)
    }

    /// Returns the leading whitespace count (spaces + tabs) on the line containing `offset`.
    pub fn line_indent(&self, source: &str, offset: u32) -> usize {
        let line = self.line_of(offset);
        let start = self.line_starts[line] as usize;
        let bytes = source.as_bytes();
        let mut p = start;
        if line == 0 && bytes.starts_with(b"\xEF\xBB\xBF") {
            p = 3;
        }
        let mut count = 0usize;
        while p < bytes.len() && matches!(bytes[p], b' ' | b'\t') {
            count += 1;
            p += 1;
        }
        count
    }
}

/// Cursor walking sequentially through [`Trivia::comments`].
pub(crate) struct CommentCursor<'a> {
    comments: &'a [Comment],
    next: usize,
}

impl<'a> CommentCursor<'a> {
    pub fn new(comments: &'a [Comment]) -> Self {
        Self { comments, next: 0 }
    }

    pub fn peek(&self) -> Option<&'a Comment> {
        self.comments.get(self.next)
    }

    pub fn advance(&mut self) -> Option<&'a Comment> {
        let c = self.comments.get(self.next)?;
        self.next += 1;
        Some(c)
    }

    /// Returns `true` if any unconsumed comment falls strictly inside `(start..end)`.
    pub fn has_any_in_range(&self, start: u32, end: u32) -> bool {
        let mut idx = self.next;
        while let Some(c) = self.comments.get(idx) {
            if c.start >= end {
                break;
            }
            if c.start >= start {
                return true;
            }
            idx += 1;
        }
        false
    }

    /// Returns `true` if any unconsumed comment starts before `offset`.
    pub fn has_any_before(&self, offset: u32) -> bool {
        matches!(self.peek(), Some(c) if c.start < offset)
    }
}

fn find_eol(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() && bytes[pos] != b'\n' {
        pos += 1;
    }
    pos
}

fn extract_pragma_trailing_comment(raw_pragma: &str) -> Option<String> {
    let rest = raw_pragma.strip_prefix("#!")?;
    let colon_idx = rest.find(':')?;
    let after_colon = &rest[colon_idx + 1..];
    let hash_pos = after_colon.find('#');
    let slash_pos = after_colon.find("//");
    let comment_pos = match (hash_pos, slash_pos) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }?;
    let comment = after_colon[comment_pos..].trim_end();
    if comment.is_empty() {
        None
    } else {
        Some(comment.to_string())
    }
}
