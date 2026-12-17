//! Diagnostics, error/lint codes, diagnostic collection, and terminal rendering for Baguette.

use std::fmt;
use std::str::FromStr;

use bag_span::{SourceMap, Span};

/// Severity level of a compiler diagnostic.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Severity {
    Note,
    Lint,
    Warning,
    Error,
}

impl Severity {
    /// Returns the lowercase human-readable label for this severity.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Lint => "lint",
            Severity::Note => "note",
        }
    }
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// First-class Baguette lint categories.
///
/// Lints default to warnings/lint notices and are promoted to errors under `--strict`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum LintKind {
    /// An automatic `.clone()` was inserted to satisfy ownership after a move.
    ImplicitClone,
    /// An automatic smart pointer (`Box`/`Rc`/`RefCell`/`Arc`/`Mutex`/`RwLock`) was inserted.
    ImplicitPointer,
    /// A `pub` item is missing explicit type annotations (opt-in lint).
    MissingPubTypes,
    /// A file's block style differs from the project default in `bag.toml`.
    StyleMismatch,
}

impl LintKind {
    /// Returns the canonical kebab-case lint name used on the CLI and in spec headers.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            LintKind::ImplicitClone => "implicit-clone",
            LintKind::ImplicitPointer => "implicit-pointer",
            LintKind::MissingPubTypes => "missing-pub-types",
            LintKind::StyleMismatch => "style-mismatch",
        }
    }

    /// Returns the default [`DiagCode`] associated with this lint.
    #[inline]
    pub const fn code(self) -> DiagCode {
        match self {
            LintKind::ImplicitClone => codes::L0001,
            LintKind::ImplicitPointer => codes::L0002,
            LintKind::MissingPubTypes => codes::L0003,
            LintKind::StyleMismatch => codes::L0004,
        }
    }
}

impl fmt::Display for LintKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for LintKind {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "implicit-clone" => Ok(LintKind::ImplicitClone),
            "implicit-pointer" => Ok(LintKind::ImplicitPointer),
            "missing-pub-types" => Ok(LintKind::MissingPubTypes),
            "style-mismatch" => Ok(LintKind::StyleMismatch),
            _ => Err(()),
        }
    }
}

/// Stable diagnostic code (e.g. `E0001`, `L0001`).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct DiagCode(pub &'static str);

impl DiagCode {
    /// Returns the string representation of this code.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

impl fmt::Display for DiagCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

/// Catalog of stable Baguette diagnostic codes.
pub mod codes {
    use super::DiagCode;

    // --- Lexer errors (E0001-E0099) ---
    /// Mixed block styles (`indent` vs `braces`) in one file, or mixed tabs/spaces in indent mode.
    pub const E0001: DiagCode = DiagCode("E0001");
    /// Invalid indentation or dedent does not match any outer indentation level.
    pub const E0002: DiagCode = DiagCode("E0002");
    /// Unterminated string, raw string, or f-string literal.
    pub const E0003: DiagCode = DiagCode("E0003");
    /// Invalid numeric literal or integer literal overflow.
    pub const E0004: DiagCode = DiagCode("E0004");
    /// Unexpected character or invalid token.
    pub const E0005: DiagCode = DiagCode("E0005");
    /// Invalid `#! style:` pragma.
    pub const E0006: DiagCode = DiagCode("E0006");

    // --- Parser errors (E0100-E0199) ---
    /// Unexpected token / syntax error.
    pub const E0100: DiagCode = DiagCode("E0100");
    /// Expected indented or braced block.
    pub const E0101: DiagCode = DiagCode("E0101");
    /// Expected expression.
    pub const E0102: DiagCode = DiagCode("E0102");
    /// Expected type annotation.
    pub const E0103: DiagCode = DiagCode("E0103");
    /// Expected pattern.
    pub const E0104: DiagCode = DiagCode("E0104");
    /// Expected identifier.
    pub const E0105: DiagCode = DiagCode("E0105");

    // --- Resolution errors (E0200-E0299) ---
    /// Unresolved name or symbol.
    pub const E0200: DiagCode = DiagCode("E0200");
    /// Duplicate definition in the same scope.
    pub const E0201: DiagCode = DiagCode("E0201");
    /// Unresolved module or import path.
    pub const E0202: DiagCode = DiagCode("E0202");
    /// Access to a private item from another module.
    pub const E0203: DiagCode = DiagCode("E0203");
    /// Invalid use of `self` outside of a method.
    pub const E0204: DiagCode = DiagCode("E0204");

    // --- Type checking errors (E0300-E0399) ---
    /// Type mismatch.
    pub const E0300: DiagCode = DiagCode("E0300");
    /// Cannot infer type or conflicting call sites require an explicit annotation.
    pub const E0301: DiagCode = DiagCode("E0301");
    /// Missing protocol / trait bound.
    pub const E0302: DiagCode = DiagCode("E0302");
    /// Wrong number of arguments in call.
    pub const E0303: DiagCode = DiagCode("E0303");
    /// Unhandled `raises` error or invalid `raise` outside a fallible function.
    pub const E0304: DiagCode = DiagCode("E0304");
    /// Non-exhaustive `match` expression/statement.
    pub const E0305: DiagCode = DiagCode("E0305");
    /// Unknown field or method on type.
    pub const E0306: DiagCode = DiagCode("E0306");
    /// Stored reference inside a struct is not supported in v1.
    pub const E0307: DiagCode = DiagCode("E0307");
    /// `await` used outside of an `async def` function.
    pub const E0308: DiagCode = DiagCode("E0308");

    // --- Ownership & lowering errors (E0400-E0499) ---
    /// General ownership or borrow inference error.
    pub const E0400: DiagCode = DiagCode("E0400");
    /// Cannot move out of a borrowed value.
    pub const E0401: DiagCode = DiagCode("E0401");
    /// Cannot mutate an immutable or shared value.
    pub const E0402: DiagCode = DiagCode("E0402");
    /// Value captured by `spawn` is not thread-safe (`Send`/`Sync`).
    pub const E0403: DiagCode = DiagCode("E0403");

    // --- Codegen, driver & backend errors (E0500-E0599) ---
    /// Backend codegen failure.
    pub const E0500: DiagCode = DiagCode("E0500");
    /// Underlying `rustc` compilation error mapped to Baguette source.
    pub const E0501: DiagCode = DiagCode("E0501");
    /// Project configuration (`bag.toml`) error.
    pub const E0502: DiagCode = DiagCode("E0502");

    // --- Lint codes (L0001-L0099) ---
    /// `implicit-clone` lint.
    pub const L0001: DiagCode = DiagCode("L0001");
    /// `implicit-pointer` lint.
    pub const L0002: DiagCode = DiagCode("L0002");
    /// `missing-pub-types` lint.
    pub const L0003: DiagCode = DiagCode("L0003");
    /// `style-mismatch` lint.
    pub const L0004: DiagCode = DiagCode("L0004");
}

/// Visual style for a span label.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum LabelStyle {
    Primary,
    Secondary,
}

/// An annotated source span attached to a [`Diagnostic`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Label {
    pub span: Span,
    pub message: String,
    pub style: LabelStyle,
}

impl Label {
    /// Creates a primary span label (`^^^`).
    pub fn primary(span: Span, message: impl Into<String>) -> Self {
        Self {
            span,
            message: message.into(),
            style: LabelStyle::Primary,
        }
    }

    /// Creates a secondary context label (`---`).
    pub fn secondary(span: Span, message: impl Into<String>) -> Self {
        Self {
            span,
            message: message.into(),
            style: LabelStyle::Secondary,
        }
    }
}

/// A structured compiler diagnostic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: Option<DiagCode>,
    pub lint: Option<LintKind>,
    pub message: String,
    pub labels: Vec<Label>,
    pub notes: Vec<String>,
    pub help: Option<String>,
}

impl Diagnostic {
    /// Creates an error diagnostic with a required [`DiagCode`].
    pub fn error(code: DiagCode, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Error,
            code: Some(code),
            lint: None,
            message: message.into(),
            labels: Vec::new(),
            notes: Vec::new(),
            help: None,
        }
    }

    /// Creates a warning diagnostic.
    pub fn warning(message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Warning,
            code: None,
            lint: None,
            message: message.into(),
            labels: Vec::new(),
            notes: Vec::new(),
            help: None,
        }
    }

    /// Creates a lint diagnostic for `kind`, automatically setting its lint code.
    pub fn lint(kind: LintKind, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Lint,
            code: Some(kind.code()),
            lint: Some(kind),
            message: message.into(),
            labels: Vec::new(),
            notes: Vec::new(),
            help: None,
        }
    }

    /// Creates a note diagnostic.
    pub fn note(message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Note,
            code: None,
            lint: None,
            message: message.into(),
            labels: Vec::new(),
            notes: Vec::new(),
            help: None,
        }
    }

    /// Attaches a diagnostic code.
    pub fn with_code(mut self, code: DiagCode) -> Self {
        self.code = Some(code);
        self
    }

    /// Attaches a [`Label`].
    pub fn with_label(mut self, label: Label) -> Self {
        self.labels.push(label);
        self
    }

    /// Attaches a primary label at `span`.
    pub fn with_primary_label(mut self, span: Span, message: impl Into<String>) -> Self {
        self.labels.push(Label::primary(span, message));
        self
    }

    /// Attaches a secondary label at `span`.
    pub fn with_secondary_label(mut self, span: Span, message: impl Into<String>) -> Self {
        self.labels.push(Label::secondary(span, message));
        self
    }

    /// Appends a note line.
    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.notes.push(note.into());
        self
    }

    /// Sets a suggested fix / help line.
    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    /// Promotes a lint diagnostic to an error (used when `--strict` is active).
    pub fn promote_lint_to_error(&mut self) {
        if self.severity == Severity::Lint {
            self.severity = Severity::Error;
        }
    }
}

/// Collector of diagnostics emitted across compiler phases.
#[derive(Clone, Debug, Default)]
pub struct DiagnosticBag {
    diagnostics: Vec<Diagnostic>,
    strict: bool,
}

impl DiagnosticBag {
    /// Creates an empty `DiagnosticBag` with default (non-strict) lint handling.
    pub fn new() -> Self {
        Self {
            diagnostics: Vec::new(),
            strict: false,
        }
    }

    /// Creates an empty `DiagnosticBag` with `strict` mode configured.
    ///
    /// When `strict` is `true`, emitted [`Severity::Lint`] diagnostics are promoted to errors.
    pub fn with_strict(strict: bool) -> Self {
        Self {
            diagnostics: Vec::new(),
            strict,
        }
    }

    /// Returns whether strict lint promotion is enabled.
    #[inline]
    pub fn is_strict(&self) -> bool {
        self.strict
    }

    /// Emits a diagnostic into the bag, promoting lints to errors if strict mode is active.
    pub fn emit(&mut self, mut diag: Diagnostic) {
        if self.strict {
            diag.promote_lint_to_error();
        }
        self.diagnostics.push(diag);
    }

    /// Appends all diagnostics from another bag.
    pub fn extend(&mut self, other: DiagnosticBag) {
        for diag in other.diagnostics {
            self.emit(diag);
        }
    }

    /// Returns `true` if any error diagnostic has been recorded.
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
    }

    /// Number of error diagnostics recorded.
    pub fn error_count(&self) -> usize {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .count()
    }

    /// Number of warning diagnostics recorded.
    pub fn warning_count(&self) -> usize {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Warning)
            .count()
    }

    /// Number of lint diagnostics recorded (including lints promoted to errors).
    pub fn lint_count(&self) -> usize {
        self.diagnostics.iter().filter(|d| d.lint.is_some()).count()
    }

    /// Returns a slice of all recorded diagnostics.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// Consumes the bag and returns the recorded diagnostics.
    pub fn into_diagnostics(self) -> Vec<Diagnostic> {
        self.diagnostics
    }

    /// Returns `true` if no diagnostics were emitted.
    pub fn is_empty(&self) -> bool {
        self.diagnostics.is_empty()
    }

    /// Total number of recorded diagnostics.
    pub fn len(&self) -> usize {
        self.diagnostics.len()
    }

    /// Renders all recorded diagnostics against `sources`.
    pub fn render_all(&self, sources: &SourceMap) -> String {
        render_all(&self.diagnostics, sources)
    }
}

/// Renders a single [`Diagnostic`] into a clean, rustc-style plain-text terminal report.
pub fn render_diagnostic(diag: &Diagnostic, sources: &SourceMap) -> String {
    let mut out = String::new();

    // Header: `error[E0001]: message` or `lint[implicit-clone]: message`
    out.push_str(diag.severity.as_str());
    if let Some(lint) = diag.lint {
        out.push('[');
        out.push_str(lint.as_str());
        if let Some(code) = diag.code {
            out.push_str(" / ");
            out.push_str(code.as_str());
        }
        out.push(']');
    } else if let Some(code) = diag.code {
        out.push('[');
        out.push_str(code.as_str());
        out.push(']');
    }
    out.push_str(": ");
    out.push_str(&diag.message);
    out.push('\n');

    // Find max line number width across labels for aligned gutters.
    let mut max_line: u32 = 1;
    for label in &diag.labels {
        if let Some(lc) = sources.line_col(label.span) {
            if lc.line > max_line {
                max_line = lc.line;
            }
        }
    }
    let gutter_width = max_line.to_string().len();

    for label in &diag.labels {
        if label.span.is_dummy() {
            if !label.message.is_empty() {
                out.push_str("  = ");
                out.push_str(&label.message);
                out.push('\n');
            }
            continue;
        }

        let Some(file) = sources.get(label.span.file) else {
            continue;
        };
        let start_lc = file.line_col(label.span.start);
        let end_lc = file.line_col(label.span.end.max(label.span.start));

        // Location header: ` --> path:line:col`
        out.push_str(&format!(
            "{:>width$}--> {}:{}:{}\n",
            "",
            file.name(),
            start_lc.line,
            start_lc.col,
            width = gutter_width
        ));

        if let Some(line_text) = file.line_text(start_lc.line) {
            out.push_str(&format!("{:>width$} |\n", "", width = gutter_width));
            out.push_str(&format!(
                "{:>width$} | {}\n",
                start_lc.line,
                line_text,
                width = gutter_width
            ));

            let caret_char = match label.style {
                LabelStyle::Primary => '^',
                LabelStyle::Secondary => '-',
            };
            let pad = start_lc.col.saturating_sub(1) as usize;
            let caret_len = if end_lc.line == start_lc.line && end_lc.col > start_lc.col {
                (end_lc.col - start_lc.col) as usize
            } else {
                let remaining = line_text.chars().count().saturating_sub(pad);
                remaining.max(1)
            };

            out.push_str(&format!("{:>width$} | ", "", width = gutter_width));
            for _ in 0..pad {
                out.push(' ');
            }
            for _ in 0..caret_len {
                out.push(caret_char);
            }
            if !label.message.is_empty() {
                out.push(' ');
                out.push_str(&label.message);
            }
            out.push('\n');
        }
    }

    for note in &diag.notes {
        out.push_str(&format!(
            "{:>width$} = note: {}\n",
            "",
            note,
            width = gutter_width
        ));
    }

    if let Some(help) = &diag.help {
        out.push_str(&format!(
            "{:>width$} = help: {}\n",
            "",
            help,
            width = gutter_width
        ));
    }

    out
}

/// Renders a slice of diagnostics separated by blank lines.
pub fn render_all(diags: &[Diagnostic], sources: &SourceMap) -> String {
    let mut out = String::new();
    for (idx, diag) in diags.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&render_diagnostic(diag, sources));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_error_with_primary_and_secondary_labels() {
        let mut sources = SourceMap::new();
        let file = sources.add_file(
            "mixed.bag",
            "def main():\n    if true {\n        pass\n    }\n",
        );
        let brace_pos = sources.file(file).source().find('{').unwrap() as u32;
        let colon_pos = sources.file(file).source().find(':').unwrap() as u32;

        let diag = Diagnostic::error(codes::E0001, "mixed block styles in file")
            .with_primary_label(
                Span::new(file, brace_pos, brace_pos + 1),
                "unexpected `{` in indent-style file",
            )
            .with_secondary_label(
                Span::new(file, colon_pos, colon_pos + 1),
                "indent style established here",
            )
            .with_help("use `bag fmt --style braces` or convert this block to indentation");

        let rendered = render_diagnostic(&diag, &sources);
        assert!(rendered.contains("error[E0001]: mixed block styles in file"));
        assert!(rendered.contains("--> mixed.bag:2:13"));
        assert!(rendered.contains("^ unexpected `{` in indent-style file"));
        assert!(rendered.contains("- indent style established here"));
        assert!(rendered.contains("help: use `bag fmt --style braces`"));
    }

    #[test]
    fn strict_mode_promotes_lints_to_errors() {
        let mut normal = DiagnosticBag::new();
        normal.emit(Diagnostic::lint(
            LintKind::ImplicitClone,
            "implicit `.clone()` inserted on `names`",
        ));
        assert!(!normal.has_errors());
        assert_eq!(normal.lint_count(), 1);

        let mut strict = DiagnosticBag::with_strict(true);
        strict.emit(Diagnostic::lint(
            LintKind::ImplicitClone,
            "implicit `.clone()` inserted on `names`",
        ));
        assert!(strict.has_errors());
        assert_eq!(strict.error_count(), 1);
        assert_eq!(strict.lint_count(), 1);
    }

    #[test]
    fn lint_kind_roundtrips() {
        for kind in [
            LintKind::ImplicitClone,
            LintKind::ImplicitPointer,
            LintKind::MissingPubTypes,
            LintKind::StyleMismatch,
        ] {
            let parsed: LintKind = kind.as_str().parse().unwrap();
            assert_eq!(parsed, kind);
        }
    }
}
