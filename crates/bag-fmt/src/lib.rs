//! Baguette source code formatter (`bag fmt`).

use bag_diag::DiagnosticBag;
use bag_token::BlockStyle;

/// Configuration options for formatting Baguette source code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormatOptions {
    /// Target block style (`None` preserves the detected file style).
    pub style: Option<BlockStyle>,
    /// Number of spaces per indentation level when `use_tabs` is `false`.
    pub indent_width: usize,
    /// Use tabs instead of spaces for indentation.
    pub use_tabs: bool,
    /// Emit or preserve `#! style:` pragma at the top of the file.
    pub emit_style_pragma: bool,
}

impl Default for FormatOptions {
    fn default() -> Self {
        Self {
            style: None,
            indent_width: 4,
            use_tabs: false,
            emit_style_pragma: false,
        }
    }
}

/// Output produced by [`format_source`].
#[derive(Clone, Debug)]
pub struct FormatOutput {
    pub formatted: String,
    pub detected_style: BlockStyle,
    pub output_style: BlockStyle,
    pub changed: bool,
    pub diagnostics: DiagnosticBag,
}

/// Formats a Baguette source file according to `opts`.
pub fn format_source(source: &str, filename: &str, opts: &FormatOptions) -> FormatOutput {
    let _ = filename;
    let detected_style = BlockStyle::Indent;
    let output_style = opts.style.unwrap_or(detected_style);
    FormatOutput {
        formatted: source.to_string(),
        detected_style,
        output_style,
        changed: false,
        diagnostics: DiagnosticBag::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_options_and_stub_format() {
        let opts = FormatOptions::default();
        assert_eq!(opts.style, None);
        assert_eq!(opts.indent_width, 4);
        assert!(!opts.use_tabs);
        assert!(!opts.emit_style_pragma);

        let out = format_source("def main():\n    pass\n", "test.bag", &opts);
        assert!(!out.changed);
        assert!(!out.diagnostics.has_errors());
        assert_eq!(out.formatted, "def main():\n    pass\n");
    }
}
