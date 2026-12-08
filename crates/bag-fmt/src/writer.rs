//! Indentation- and newline-aware output buffer for the Baguette formatter.

/// Structured source writer enforcing clean indentation and safe comment termination.
pub(crate) struct Writer {
    buf: String,
    indent_unit: String,
    indent_level: usize,
    at_line_start: bool,
    pending_blank_line: bool,
}

impl Writer {
    pub fn new(indent_width: usize, use_tabs: bool, capacity_hint: usize) -> Self {
        let indent_unit = if use_tabs {
            "\t".to_string()
        } else {
            " ".repeat(indent_width)
        };
        Self {
            buf: String::with_capacity(capacity_hint),
            indent_unit,
            indent_level: 0,
            at_line_start: true,
            pending_blank_line: false,
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    #[inline]
    pub fn at_line_start(&self) -> bool {
        self.at_line_start
    }

    #[inline]
    pub fn indent(&mut self) {
        self.indent_level += 1;
    }

    #[inline]
    pub fn dedent(&mut self) {
        self.indent_level = self.indent_level.saturating_sub(1);
    }

    /// Requests a single blank line before the next emitted line (collapsed if repeated).
    pub fn blank_line(&mut self) {
        if !self.buf.is_empty() {
            self.pending_blank_line = true;
        }
    }

    /// Discards any pending blank line (e.g. immediately before closing a block).
    pub fn cancel_pending_blank_line(&mut self) {
        self.pending_blank_line = false;
    }

    fn prepare_write(&mut self) {
        if self.at_line_start {
            if self.pending_blank_line {
                self.pending_blank_line = false;
                if !self.buf.is_empty() && !self.buf.ends_with("\n\n") {
                    self.buf.push('\n');
                }
            }
            for _ in 0..self.indent_level {
                self.buf.push_str(&self.indent_unit);
            }
            self.at_line_start = false;
        } else {
            self.pending_blank_line = false;
        }
    }

    pub fn push_str(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        self.prepare_write();
        self.buf.push_str(s);
    }

    pub fn push_char(&mut self, c: char) {
        self.prepare_write();
        self.buf.push(c);
    }

    /// Appends multi-line raw literal content verbatim without adding indentation to inner lines.
    pub fn push_raw_multiline(&mut self, s: &str) {
        self.prepare_write();
        self.buf.push_str(s);
    }

    pub fn newline(&mut self) {
        self.buf.push('\n');
        self.at_line_start = true;
    }

    pub fn ensure_newline(&mut self) {
        if !self.at_line_start {
            self.newline();
        }
    }

    /// Writes a standalone comment line, optionally preceded by a blank line.
    pub fn write_standalone_comment(&mut self, text: &str, blank_before: bool) {
        if blank_before && !self.buf.is_empty() {
            self.blank_line();
        }
        self.ensure_newline();
        self.push_str(text);
        self.newline();
    }

    /// Writes a trailing inline comment and terminates the line.
    pub fn write_inline_comment(&mut self, text: &str) {
        if self.at_line_start {
            self.write_standalone_comment(text, false);
        } else {
            self.buf.push(' ');
            self.buf.push_str(text);
            self.newline();
        }
    }

    pub fn finish(mut self) -> String {
        self.pending_blank_line = false;
        if !self.buf.is_empty() && !self.buf.ends_with('\n') {
            self.buf.push('\n');
        }
        self.buf
    }
}
