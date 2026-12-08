//! UTF-16 LSP position & range conversions backed by [`bag_span::SourceFile`].

use bag_span::{SourceFile, Span};

use crate::json::JsonValue;

/// 0-indexed LSP position using UTF-16 code units for `character`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LspPosition {
    pub line: u32,
    pub character: u32,
}

impl LspPosition {
    pub const ZERO: LspPosition = LspPosition {
        line: 0,
        character: 0,
    };

    pub const fn new(line: u32, character: u32) -> Self {
        Self { line, character }
    }

    pub fn from_json(val: &JsonValue) -> Option<Self> {
        Some(Self {
            line: val.get_u32("line")?,
            character: val.get_u32("character")?,
        })
    }

    pub fn to_json(self) -> JsonValue {
        JsonValue::object([
            ("line", JsonValue::from(self.line)),
            ("character", JsonValue::from(self.character)),
        ])
    }
}

/// Half-open LSP range `[start, end)`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct LspRange {
    pub start: LspPosition,
    pub end: LspPosition,
}

impl LspRange {
    pub const ZERO: LspRange = LspRange {
        start: LspPosition::ZERO,
        end: LspPosition::ZERO,
    };

    pub const fn new(start: LspPosition, end: LspPosition) -> Self {
        Self { start, end }
    }

    pub fn from_json(val: &JsonValue) -> Option<Self> {
        Some(Self {
            start: LspPosition::from_json(val.get("start")?)?,
            end: LspPosition::from_json(val.get("end")?)?,
        })
    }

    pub fn to_json(self) -> JsonValue {
        JsonValue::object([
            ("start", self.start.to_json()),
            ("end", self.end.to_json()),
        ])
    }

    pub fn contains_position(self, pos: LspPosition) -> bool {
        pos >= self.start && pos <= self.end
    }
}

/// Converts a UTF-8 byte offset in `file` to an LSP UTF-16 [`LspPosition`].
pub fn offset_to_position(file: &SourceFile, offset: u32) -> LspPosition {
    let source = file.source();
    let clamped = (offset as usize).min(source.len());
    let line_starts = file.line_starts();
    let line_idx = match line_starts.binary_search(&(clamped as u32)) {
        Ok(idx) => idx,
        Err(next) => next.saturating_sub(1),
    };
    let line_start = line_starts[line_idx] as usize;
    let mut safe_end = clamped;
    while safe_end > line_start && !source.is_char_boundary(safe_end) {
        safe_end -= 1;
    }
    let utf16_col: u32 = source[line_start..safe_end]
        .chars()
        .map(|c| c.len_utf16() as u32)
        .sum();
    LspPosition::new(line_idx as u32, utf16_col)
}

/// Converts a [`Span`] in `file` to an LSP [`LspRange`].
pub fn span_to_range(file: &SourceFile, span: Span) -> LspRange {
    if span.is_dummy() {
        return LspRange::ZERO;
    }
    let start = offset_to_position(file, span.start);
    let end = offset_to_position(file, span.end.max(span.start));
    LspRange::new(start, end)
}

/// Converts an LSP UTF-16 [`LspPosition`] back to a UTF-8 byte offset in `file`.
pub fn position_to_offset(file: &SourceFile, pos: LspPosition) -> u32 {
    let Some((line_start, line_end)) = file.line_byte_range(pos.line + 1) else {
        return file.len() as u32;
    };
    let Some(line_str) = file.source().get(line_start as usize..line_end as usize) else {
        return line_end;
    };
    let mut utf16_seen: u32 = 0;
    let mut rel_bytes: usize = 0;
    for ch in line_str.chars() {
        if utf16_seen >= pos.character {
            return line_start + rel_bytes as u32;
        }
        utf16_seen += ch.len_utf16() as u32;
        rel_bytes += ch.len_utf8();
    }
    line_end
}

/// Returns the LSP range covering the entire document.
pub fn full_document_range(file: &SourceFile) -> LspRange {
    LspRange::new(LspPosition::ZERO, offset_to_position(file, file.len() as u32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bag_span::FileId;

    #[test]
    fn utf16_emoji_roundtrip() {
        // 🥖 is U+1F956: 4 UTF-8 bytes, 2 UTF-16 code units.
        let file = SourceFile::new(FileId(0), "emoji.bag", "x = \"🥖\" + y\nnext");
        let emoji_start = file.source().find('🥖').unwrap() as u32;
        let emoji_end = emoji_start + '🥖'.len_utf8() as u32;

        let pos_start = offset_to_position(&file, emoji_start);
        let pos_end = offset_to_position(&file, emoji_end);
        assert_eq!(pos_start, LspPosition::new(0, 5));
        assert_eq!(pos_end, LspPosition::new(0, 7));

        assert_eq!(position_to_offset(&file, pos_start), emoji_start);
        assert_eq!(position_to_offset(&file, pos_end), emoji_end);

        let y_off = file.source().find('y').unwrap() as u32;
        let y_pos = offset_to_position(&file, y_off);
        assert_eq!(position_to_offset(&file, y_pos), y_off);
    }
}
