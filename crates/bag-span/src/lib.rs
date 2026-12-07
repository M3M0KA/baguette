//! Source locations, zero-copy byte-offset spans, and source file mapping for Baguette.

use std::fmt;
use std::ops::Range;

/// Opaque identifier for a source file registered in a [`SourceMap`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct FileId(pub u32);

impl FileId {
    /// Sentinel file id used for synthetic or dummy spans.
    pub const DUMMY: FileId = FileId(u32::MAX);

    /// Returns the numeric index of this file id.
    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    /// Returns `true` if this is the dummy sentinel [`FileId::DUMMY`].
    #[inline]
    pub const fn is_dummy(self) -> bool {
        self.0 == u32::MAX
    }
}

impl fmt::Display for FileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_dummy() {
            f.write_str("<dummy>")
        } else {
            write!(f, "file#{}", self.0)
        }
    }
}

/// Zero-copy half-open byte range `[start, end)` within a [`SourceFile`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct Span {
    /// The file containing this span.
    pub file: FileId,
    /// Inclusive start byte offset.
    pub start: u32,
    /// Exclusive end byte offset.
    pub end: u32,
}

impl Span {
    /// Creates a new span in `file` covering byte range `[start, end)`.
    #[inline]
    pub const fn new(file: FileId, start: u32, end: u32) -> Self {
        Self { file, start, end }
    }

    /// Creates a zero-length point span at `offset`.
    #[inline]
    pub const fn point(file: FileId, offset: u32) -> Self {
        Self {
            file,
            start: offset,
            end: offset,
        }
    }

    /// Creates a dummy span not attached to any source file.
    #[inline]
    pub const fn dummy() -> Self {
        Self {
            file: FileId::DUMMY,
            start: 0,
            end: 0,
        }
    }

    /// Returns `true` if this span is a dummy span.
    #[inline]
    pub const fn is_dummy(self) -> bool {
        self.file.is_dummy()
    }

    /// Byte length of this span.
    #[inline]
    pub const fn len(self) -> u32 {
        self.end.saturating_sub(self.start)
    }

    /// Returns `true` if this span covers zero bytes.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.start >= self.end
    }

    /// Converts byte offsets to a `Range<usize>` suitable for string slicing.
    #[inline]
    pub const fn range(self) -> Range<usize> {
        (self.start as usize)..(self.end as usize)
    }

    /// Merges two spans into the smallest enclosing span.
    ///
    /// If one span is dummy, returns the other. If both belong to different real files,
    /// returns `self`.
    #[inline]
    pub const fn merge(self, other: Span) -> Span {
        if self.is_dummy() {
            return other;
        }
        if other.is_dummy() || self.file.0 != other.file.0 {
            return self;
        }
        let start = if self.start < other.start {
            self.start
        } else {
            other.start
        };
        let end = if self.end > other.end {
            self.end
        } else {
            other.end
        };
        Span {
            file: self.file,
            start,
            end,
        }
    }
}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}..{}", self.file, self.start, self.end)
    }
}

/// 1-indexed line and column location in a source file.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LineCol {
    /// 1-indexed line number.
    pub line: u32,
    /// 1-indexed column (Unicode scalar count from start of line).
    pub col: u32,
}

impl LineCol {
    /// Creates a new 1-indexed `LineCol`.
    #[inline]
    pub const fn new(line: u32, col: u32) -> Self {
        Self { line, col }
    }
}

impl fmt::Display for LineCol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.line, self.col)
    }
}

/// An in-memory source file with precomputed line-start byte offsets for O(log L) lookups.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceFile {
    id: FileId,
    name: String,
    source: String,
    line_starts: Vec<u32>,
}

impl SourceFile {
    /// Constructs a new `SourceFile` and indexes line starts.
    pub fn new(id: FileId, name: impl Into<String>, source: impl Into<String>) -> Self {
        let source = source.into();
        let line_starts = compute_line_starts(&source);
        Self {
            id,
            name: name.into(),
            source,
            line_starts,
        }
    }

    /// Returns this file's [`FileId`].
    #[inline]
    pub fn id(&self) -> FileId {
        self.id
    }

    /// Returns the display name or path of this file.
    #[inline]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the full UTF-8 source text.
    #[inline]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Returns the byte length of the source text.
    #[inline]
    pub fn len(&self) -> usize {
        self.source.len()
    }

    /// Returns `true` if the source file is empty.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.source.is_empty()
    }

    /// Number of lines in the file (at least 1).
    #[inline]
    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    /// Returns the 0-based line start offsets table.
    #[inline]
    pub fn line_starts(&self) -> &[u32] {
        &self.line_starts
    }

    /// Maps a byte offset to a 1-indexed [`LineCol`].
    ///
    /// Clamps offsets past EOF to the end of the file.
    pub fn line_col(&self, offset: u32) -> LineCol {
        let clamped = (offset as usize).min(self.source.len());
        let line_idx = match self.line_starts.binary_search(&(clamped as u32)) {
            Ok(idx) => idx,
            Err(next) => next.saturating_sub(1),
        };
        let line_start = self.line_starts[line_idx] as usize;
        // Guard against slicing mid-codepoint if a caller passes an arbitrary byte offset.
        let mut safe_end = clamped;
        while safe_end > line_start && !self.source.is_char_boundary(safe_end) {
            safe_end -= 1;
        }
        let col = self.source[line_start..safe_end].chars().count() as u32 + 1;
        LineCol::new(line_idx as u32 + 1, col)
    }

    /// Returns the byte range `(start, end)` of a 1-indexed line, excluding trailing `\r\n` or `\n`.
    pub fn line_byte_range(&self, line_1based: u32) -> Option<(u32, u32)> {
        if line_1based == 0 {
            return None;
        }
        let idx = (line_1based - 1) as usize;
        let start = *self.line_starts.get(idx)?;
        let mut end = self
            .line_starts
            .get(idx + 1)
            .copied()
            .unwrap_or(self.source.len() as u32);
        let bytes = self.source.as_bytes();
        if end > start && bytes[(end - 1) as usize] == b'\n' {
            end -= 1;
            if end > start && bytes[(end - 1) as usize] == b'\r' {
                end -= 1;
            }
        }
        Some((start, end))
    }

    /// Returns the text of a 1-indexed line without trailing newline characters.
    pub fn line_text(&self, line_1based: u32) -> Option<&str> {
        let (start, end) = self.line_byte_range(line_1based)?;
        self.source.get((start as usize)..(end as usize))
    }

    /// Converts a 1-indexed `(line, col)` back to a byte offset.
    pub fn offset_of(&self, line_1based: u32, col_1based: u32) -> Option<u32> {
        if col_1based == 0 {
            return None;
        }
        let (start, end) = self.line_byte_range(line_1based)?;
        let line_str = self.source.get((start as usize)..(end as usize))?;
        let target_chars = (col_1based - 1) as usize;
        let mut rel_bytes = 0usize;
        for (i, ch) in line_str.chars().enumerate() {
            if i == target_chars {
                return Some(start + rel_bytes as u32);
            }
            rel_bytes += ch.len_utf8();
        }
        Some(end)
    }

    /// Slices the source text for `span` if it belongs to this file and lies on UTF-8 boundaries.
    pub fn slice(&self, span: Span) -> Option<&str> {
        if span.file != self.id || span.start > span.end {
            return None;
        }
        self.source.get(span.range())
    }
}

fn compute_line_starts(source: &str) -> Vec<u32> {
    let mut starts = vec![0u32];
    for (i, b) in source.bytes().enumerate() {
        if b == b'\n' {
            starts.push((i + 1) as u32);
        }
    }
    starts
}

/// Collection of all [`SourceFile`]s loaded during a compilation session.
#[derive(Clone, Debug, Default)]
pub struct SourceMap {
    files: Vec<SourceFile>,
}

impl SourceMap {
    /// Creates an empty `SourceMap`.
    pub fn new() -> Self {
        Self { files: Vec::new() }
    }

    /// Adds a file to the map and returns its assigned [`FileId`].
    pub fn add_file(&mut self, name: impl Into<String>, source: impl Into<String>) -> FileId {
        let id = FileId(self.files.len() as u32);
        self.files.push(SourceFile::new(id, name, source));
        id
    }

    /// Looks up a [`SourceFile`] by [`FileId`].
    pub fn get(&self, id: FileId) -> Option<&SourceFile> {
        if id.is_dummy() {
            return None;
        }
        self.files.get(id.index())
    }

    /// Returns a reference to the [`SourceFile`] for `id`.
    ///
    /// # Panics
    /// Panics if `id` is not present in this `SourceMap`.
    pub fn file(&self, id: FileId) -> &SourceFile {
        self.get(id)
            .unwrap_or_else(|| panic!("invalid FileId: {id}"))
    }

    /// Returns all registered files.
    pub fn files(&self) -> &[SourceFile] {
        &self.files
    }

    /// Returns the number of registered files.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Returns `true` if no files are registered.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Resolves the start of `span` to a 1-indexed [`LineCol`].
    pub fn line_col(&self, span: Span) -> Option<LineCol> {
        Some(self.get(span.file)?.line_col(span.start))
    }

    /// Returns the source text slice covered by `span`.
    pub fn slice(&self, span: Span) -> Option<&str> {
        self.get(span.file)?.slice(span)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_col_and_crlf() {
        let mut map = SourceMap::new();
        let id = map.add_file("test.bag", "def main():\r\n    print(\"🥖\")\n    return 0");
        let file = map.file(id);

        assert_eq!(file.line_count(), 3);
        assert_eq!(file.line_text(1), Some("def main():"));
        assert_eq!(file.line_text(2), Some("    print(\"🥖\")"));
        assert_eq!(file.line_text(3), Some("    return 0"));
        assert_eq!(file.line_text(0), None);
        assert_eq!(file.line_text(4), None);

        // Start of line 1
        assert_eq!(file.line_col(0), LineCol::new(1, 1));
        // 'p' of print on line 2 (after "def main():\r\n" = 13 bytes + 4 spaces = 17)
        assert_eq!(file.line_col(17), LineCol::new(2, 5));
        // Offset after 4-byte emoji '🥖' (17 + 7 = 24 is emoji start, 28 is closing quote)
        let emoji_start = file.source().find('🥖').unwrap() as u32;
        let after_emoji = emoji_start + '🥖'.len_utf8() as u32;
        assert_eq!(
            file.line_col(after_emoji).col,
            file.line_col(emoji_start).col + 1
        );

        let span = Span::new(id, 17, 22);
        assert_eq!(map.slice(span), Some("print"));
        assert_eq!(map.line_col(span), Some(LineCol::new(2, 5)));
    }

    #[test]
    fn span_merge_and_dummy() {
        let f = FileId(0);
        let a = Span::new(f, 10, 15);
        let b = Span::new(f, 4, 12);
        assert_eq!(a.merge(b), Span::new(f, 4, 15));
        assert_eq!(Span::dummy().merge(a), a);
        assert_eq!(a.merge(Span::dummy()), a);
        assert!(Span::dummy().is_dummy());
        assert_eq!(a.len(), 5);
        assert!(Span::point(f, 7).is_empty());
    }

    #[test]
    fn offset_of_roundtrip() {
        let mut map = SourceMap::new();
        let id = map.add_file("a.bag", "alpha\nbeta\ngamma");
        let file = map.file(id);
        let off = file.offset_of(2, 3).unwrap();
        assert_eq!(file.line_col(off), LineCol::new(2, 3));
        assert_eq!(&file.source()[off as usize..off as usize + 2], "ta");
    }
}
