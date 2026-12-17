//! Canonical AST formatter supporting both `BlockStyle::Indent` and `BlockStyle::Braces`.

use bag_ast::{
    AstArena, AugAssignOp, BinaryOp, Block, CallArg, CompClause, ConstDecl, EnumDecl, ExceptClause,
    ExprId, ExprKind, FStringSegment, FieldDecl, FieldPattern, FnDecl, GenericParam, ImplDecl,
    ImportDecl, ImportKind, ItemId, ItemKind, Literal, Module, Param, PatternId, PatternKind,
    ProtocolDecl, SelfParam, StmtId, StmtKind, StructDecl, Symbol, TypeAliasDecl, TypeId, TypeKind,
    UnaryOp, VariantDecl, VariantFields, Visibility, WithItem,
};
use bag_token::{BlockStyle, Token, TokenKind};

use crate::trivia::{CommentCursor, Trivia};
use crate::writer::Writer;

pub(crate) struct Formatter<'a> {
    source: &'a str,
    tokens: &'a [Token],
    arena: &'a AstArena,
    trivia: &'a Trivia,
    cursor: CommentCursor<'a>,
    detected_style: BlockStyle,
    target_style: BlockStyle,
    emit_style_pragma: bool,
    w: Writer,
}

impl<'a> Formatter<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        source: &'a str,
        tokens: &'a [Token],
        arena: &'a AstArena,
        trivia: &'a Trivia,
        detected_style: BlockStyle,
        target_style: BlockStyle,
        indent_width: usize,
        use_tabs: bool,
        emit_style_pragma: bool,
    ) -> Self {
        Self {
            source,
            tokens,
            arena,
            trivia,
            cursor: CommentCursor::new(&trivia.comments),
            detected_style,
            target_style,
            emit_style_pragma,
            w: Writer::new(indent_width, use_tabs, source.len()),
        }
    }

    pub fn format_module(mut self, module: &Module) -> String {
        self.emit_file_header();

        let has_header = !self.w.is_empty();
        let mut prev_was_import = false;

        for (idx, &item_id) in module.items.iter().enumerate() {
            let item = self.arena.item(item_id);
            let is_import = matches!(item.kind, ItemKind::Import(_));

            if idx == 0 {
                if has_header {
                    if let Some(c) = self.cursor.peek() {
                        if c.start < item.span.start {
                            if c.blank_lines_before > 0 {
                                self.w.blank_line();
                            }
                        } else {
                            self.w.blank_line();
                        }
                    } else {
                        self.w.blank_line();
                    }
                }
            } else if !(prev_was_import && is_import) {
                self.w.blank_line();
            }

            self.emit_comments_before(item.span.start);
            self.format_item(item_id);
            prev_was_import = is_import;
        }

        self.emit_remaining_comments();
        self.w.finish()
    }

    fn emit_file_header(&mut self) {
        let mut pragma_emitted = false;
        let pragma_text = match &self.trivia.style_pragma {
            Some(p) => {
                let mut s = format!("#! style: {}", self.target_style.as_str());
                if let Some(tc) = &p.trailing_comment {
                    s.push(' ');
                    s.push_str(tc);
                }
                Some((p.line, p.blank_lines_before > 0, s))
            }
            None if self.emit_style_pragma => Some((
                0,
                false,
                format!("#! style: {}", self.target_style.as_str()),
            )),
            None => None,
        };

        if self.trivia.style_pragma.is_none() {
            if let Some((_, _, text)) = &pragma_text {
                self.w.push_str(text);
                self.w.newline();
                pragma_emitted = true;
            }
        }

        while let Some(c) = self.cursor.peek() {
            if !c.is_directive {
                break;
            }
            if !pragma_emitted {
                if let Some((p_line, p_blank, p_text)) = &pragma_text {
                    if c.line > *p_line {
                        if *p_blank && !self.w.is_empty() {
                            self.w.blank_line();
                        }
                        self.w.push_str(p_text);
                        self.w.newline();
                        pragma_emitted = true;
                    }
                }
            }
            let c = self.cursor.advance().unwrap();
            let blank = c.blank_lines_before > 0 && !self.w.is_empty();
            self.w.write_standalone_comment(&c.text, blank);
        }

        if !pragma_emitted {
            if let Some((_, p_blank, p_text)) = &pragma_text {
                if *p_blank && !self.w.is_empty() {
                    self.w.blank_line();
                }
                self.w.push_str(p_text);
                self.w.newline();
            }
        }
    }

    fn emit_remaining_comments(&mut self) {
        while let Some(c) = self.cursor.advance() {
            let blank = c.blank_lines_before > 0 && !self.w.is_empty();
            self.w.write_standalone_comment(&c.text, blank);
        }
    }

    fn emit_comments_before(&mut self, limit: u32) {
        while let Some(c) = self.cursor.peek() {
            if c.start >= limit {
                break;
            }
            let c = self.cursor.advance().unwrap();
            let blank = c.blank_lines_before > 0 && !self.w.is_empty();
            self.w.write_standalone_comment(&c.text, blank);
        }
    }

    fn emit_comments_at_block_end(&mut self, block_end: u32, header_col_indent: usize) {
        while let Some(c) = self.cursor.peek() {
            if c.start >= block_end {
                break;
            }
            if self.detected_style == BlockStyle::Indent
                && !c.is_inline
                && c.col_indent <= header_col_indent
            {
                break;
            }
            let c = self.cursor.advance().unwrap();
            let blank = c.blank_lines_before > 0 && !self.w.is_empty();
            self.w.write_standalone_comment(&c.text, blank);
        }
    }

    fn finish_line_with_comments(&mut self, node_end: u32, end_line: usize) {
        if self.w.at_line_start() {
            return;
        }
        let mut emitted_inline = false;
        while let Some(c) = self.cursor.peek() {
            if c.start >= node_end && !(c.is_inline && c.line == end_line) {
                break;
            }
            if !c.is_inline && c.start >= node_end {
                break;
            }
            let c = self.cursor.advance().unwrap();
            if !emitted_inline {
                self.w.write_inline_comment(&c.text);
                emitted_inline = true;
            } else {
                self.w
                    .write_standalone_comment(&c.text, c.blank_lines_before > 0);
            }
        }
        if !emitted_inline {
            self.w.newline();
        }
    }

    fn finish_closing_brace_line(&mut self, block_end: u32) {
        if self.detected_style == BlockStyle::Braces && block_end > 0 {
            let close_line = self.trivia.line_of(block_end - 1);
            if let Some(c) = self.cursor.peek() {
                if c.is_inline && c.line == close_line {
                    let c = self.cursor.advance().unwrap();
                    self.w.write_inline_comment(&c.text);
                    return;
                }
            }
        }
        self.w.newline();
    }

    fn emit_header_open_and_inline_comment(&mut self, open_line: Option<usize>) {
        match self.target_style {
            BlockStyle::Indent => self.w.push_char(':'),
            BlockStyle::Braces => self.w.push_str(" {"),
        }
        if let Some(line) = open_line {
            if let Some(c) = self.cursor.peek() {
                if c.is_inline && c.line == line {
                    let c = self.cursor.advance().unwrap();
                    self.w.write_inline_comment(&c.text);
                    return;
                }
            }
        }
        self.w.newline();
    }

    fn find_token_after(&self, start: u32, kind: TokenKind) -> Option<Token> {
        let idx = self.tokens.partition_point(|t| t.span.start < start);
        self.tokens[idx..].iter().copied().find(|t| t.kind == kind)
    }

    fn find_matching_rparen_after(&self, start: u32) -> Option<(Token, Token)> {
        let idx = self.tokens.partition_point(|t| t.span.start < start);
        let lp_rel = self.tokens[idx..]
            .iter()
            .position(|t| t.kind == TokenKind::LParen)?;
        let lp_idx = idx + lp_rel;
        let lp = self.tokens[lp_idx];
        let mut depth = 0usize;
        for &tok in &self.tokens[lp_idx..] {
            match tok.kind {
                TokenKind::LParen => depth += 1,
                TokenKind::RParen => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Some((lp, tok));
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn sym(&self, s: Symbol) -> &str {
        self.arena.resolve(s)
    }

    fn push_sym(&mut self, s: Symbol) {
        self.w.push_str(self.arena.resolve(s));
    }

    fn is_type_name_expr(&self, expr_id: ExprId) -> bool {
        match &self.arena.expr(expr_id).kind {
            ExprKind::Ident(sym) => self
                .arena
                .resolve(*sym)
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_uppercase()),
            ExprKind::Field { field, .. } => self
                .arena
                .resolve(*field)
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_uppercase()),
            _ => false,
        }
    }

    // =========================================================================
    // Items
    // =========================================================================

    fn format_item(&mut self, item_id: ItemId) {
        let item = self.arena.item(item_id).clone();
        match &item.kind {
            ItemKind::Fn(decl) => self.format_fn_decl(decl),
            ItemKind::Struct(decl) => self.format_struct_decl(decl),
            ItemKind::Enum(decl) => self.format_enum_decl(decl),
            ItemKind::Protocol(decl) => self.format_protocol_decl(decl),
            ItemKind::Impl(decl) => self.format_impl_decl(decl),
            ItemKind::TypeAlias(decl) => self.format_type_alias(decl),
            ItemKind::Const(decl) => self.format_const_decl(decl),
            ItemKind::Import(decl) => self.format_import_decl(decl),
            ItemKind::InlineRust { code } => {
                self.format_inline_rust(*code);
                self.finish_line_with_comments(item.span.end, self.trivia.line_of(item.span.end));
            }
            ItemKind::Error => {
                self.w.push_str("# <syntax error>");
                self.w.newline();
            }
        }
    }

    fn format_visibility(&mut self, vis: Visibility) {
        if vis.is_pub() {
            self.w.push_str("pub ");
        }
    }

    fn format_generic_params(&mut self, generics: &[GenericParam]) {
        if generics.is_empty() {
            return;
        }
        let start = generics.first().unwrap().span.start;
        let end = generics.last().unwrap().span.end;
        let has_comments = self.cursor.has_any_in_range(start, end);

        self.w.push_char('[');
        if has_comments {
            self.w.newline();
            self.w.indent();
            for gp in generics {
                self.emit_comments_before(gp.span.start);
                self.format_generic_param(gp);
                self.w.push_char(',');
                self.finish_line_with_comments(gp.span.end, self.trivia.line_of(gp.span.end));
            }
            self.emit_comments_before(end);
            self.w.dedent();
        } else {
            for (i, gp) in generics.iter().enumerate() {
                if i > 0 {
                    self.w.push_str(", ");
                }
                self.format_generic_param(gp);
            }
        }
        self.w.push_char(']');
    }

    fn format_generic_param(&mut self, gp: &GenericParam) {
        self.push_sym(gp.name);
        if !gp.bounds.is_empty() {
            self.w.push_str(": ");
            for (i, &b) in gp.bounds.iter().enumerate() {
                if i > 0 {
                    self.w.push_str(" + ");
                }
                self.format_type(b);
            }
        }
    }

    fn format_fn_decl(&mut self, decl: &FnDecl) {
        let header_indent = self.trivia.line_indent(self.source, decl.span.start);
        self.format_visibility(decl.vis);
        if decl.is_async {
            self.w.push_str("async ");
        }
        self.w.push_str("def ");
        self.push_sym(decl.name);
        self.format_generic_params(&decl.generics);

        let search_after = decl.generics.last().map_or(decl.span.start, |g| g.span.end);
        let (lparen, rparen) = match self.find_matching_rparen_after(search_after) {
            Some((lp, rp)) => (Some(lp), Some(rp)),
            None => (None, None),
        };
        self.format_fn_params(
            decl.self_param,
            &decl.params,
            lparen.map(|t| t.span.start),
            rparen.map(|t| t.span.end),
        );

        if let Some(ret_ty) = decl.ret_ty {
            self.w.push_str(" -> ");
            self.format_type(ret_ty);
        }
        if let Some(raises_ty) = decl.raises_ty {
            self.w.push_str(" raises ");
            self.format_type(raises_ty);
        }

        if let Some(body) = &decl.body {
            self.format_block(body, header_indent);
        } else {
            let end_off = decl.span.end;
            self.finish_line_with_comments(end_off, self.trivia.line_of(end_off));
        }
    }

    fn format_fn_params(
        &mut self,
        self_param: Option<SelfParam>,
        params: &[Param],
        lparen_start: Option<u32>,
        rparen_end: Option<u32>,
    ) {
        let has_comments = match (lparen_start, rparen_end) {
            (Some(s), Some(e)) => self.cursor.has_any_in_range(s, e),
            _ => false,
        };

        self.w.push_char('(');
        if has_comments && (self_param.is_some() || !params.is_empty()) {
            let lp_line = lparen_start.map(|s| self.trivia.line_of(s));
            if let Some(line) = lp_line {
                if let Some(c) = self.cursor.peek() {
                    if c.is_inline && c.line == line {
                        let c = self.cursor.advance().unwrap();
                        self.w.write_inline_comment(&c.text);
                    } else {
                        self.w.newline();
                    }
                } else {
                    self.w.newline();
                }
            } else {
                self.w.newline();
            }
            self.w.indent();
            if let Some(sp) = self_param {
                self.emit_comments_before(sp.span.start);
                self.w.push_str("self,");
                self.finish_line_with_comments(sp.span.end, self.trivia.line_of(sp.span.end));
            }
            for p in params {
                self.emit_comments_before(p.span.start);
                self.format_param(p);
                self.w.push_char(',');
                self.finish_line_with_comments(p.span.end, self.trivia.line_of(p.span.end));
            }
            if let Some(end) = rparen_end {
                self.emit_comments_before(end);
            }
            self.w.dedent();
        } else {
            let mut first = true;
            if self_param.is_some() {
                self.w.push_str("self");
                first = false;
            }
            for p in params {
                if !first {
                    self.w.push_str(", ");
                }
                first = false;
                self.format_param(p);
            }
        }
        self.w.push_char(')');
    }

    fn format_param(&mut self, p: &Param) {
        self.push_sym(p.name);
        if let Some(ty) = p.ty {
            self.w.push_str(": ");
            self.format_type(ty);
        }
        if let Some(default) = p.default {
            self.w.push_str(" = ");
            self.format_expr(default);
        }
    }

    fn format_struct_decl(&mut self, decl: &StructDecl) {
        let header_indent = self.trivia.line_indent(self.source, decl.span.start);
        self.format_visibility(decl.vis);
        self.w.push_str("struct ");
        self.push_sym(decl.name);
        self.format_generic_params(&decl.generics);

        if !decl.protocols.is_empty() {
            self.w.push_char('(');
            self.format_type_list_inline(&decl.protocols);
            self.w.push_char(')');
        }

        let open_tok = self.find_token_after(decl.span.start, TokenKind::BlockOpen);
        let open_line = open_tok.map(|t| self.trivia.line_of(t.span.start));

        if decl.fields.is_empty() && decl.methods.is_empty() {
            self.format_empty_decl_body(decl.span.end, header_indent, open_line);
            return;
        }

        self.emit_header_open_and_inline_comment(open_line);
        self.w.indent();

        for f in &decl.fields {
            self.emit_comments_before(f.span.start);
            self.format_field_decl(f);
            self.finish_line_with_comments(f.span.end, self.trivia.line_of(f.span.end));
        }

        if !decl.fields.is_empty() && !decl.methods.is_empty() {
            self.w.blank_line();
        }

        for (i, m) in decl.methods.iter().enumerate() {
            if i > 0 {
                self.w.blank_line();
            }
            self.emit_comments_before(m.span.start);
            self.format_fn_decl(m);
        }

        self.emit_comments_at_block_end(decl.span.end, header_indent);
        self.w.cancel_pending_blank_line();
        self.w.dedent();

        if self.target_style == BlockStyle::Braces {
            self.w.ensure_newline();
            self.w.push_char('}');
            self.finish_closing_brace_line(decl.span.end);
        }
    }

    fn format_field_decl(&mut self, f: &FieldDecl) {
        self.format_visibility(f.vis);
        self.push_sym(f.name);
        if let Some(ty) = f.ty {
            self.w.push_str(": ");
            self.format_type(ty);
        }
        if let Some(default) = f.default {
            self.w.push_str(" = ");
            self.format_expr(default);
        }
    }

    fn format_enum_decl(&mut self, decl: &EnumDecl) {
        let header_indent = self.trivia.line_indent(self.source, decl.span.start);
        self.format_visibility(decl.vis);
        self.w.push_str("enum ");
        self.push_sym(decl.name);
        self.format_generic_params(&decl.generics);

        let open_tok = self.find_token_after(decl.span.start, TokenKind::BlockOpen);
        let open_line = open_tok.map(|t| self.trivia.line_of(t.span.start));

        if decl.variants.is_empty() && decl.methods.is_empty() {
            self.format_empty_decl_body(decl.span.end, header_indent, open_line);
            return;
        }

        self.emit_header_open_and_inline_comment(open_line);
        self.w.indent();

        for v in &decl.variants {
            self.emit_comments_before(v.span.start);
            self.format_variant_decl(v);
        }

        if !decl.variants.is_empty() && !decl.methods.is_empty() {
            self.w.blank_line();
        }

        for (i, m) in decl.methods.iter().enumerate() {
            if i > 0 {
                self.w.blank_line();
            }
            self.emit_comments_before(m.span.start);
            self.format_fn_decl(m);
        }

        self.emit_comments_at_block_end(decl.span.end, header_indent);
        self.w.cancel_pending_blank_line();
        self.w.dedent();

        if self.target_style == BlockStyle::Braces {
            self.w.ensure_newline();
            self.w.push_char('}');
            self.finish_closing_brace_line(decl.span.end);
        }
    }

    fn format_variant_decl(&mut self, v: &VariantDecl) {
        let v_indent = self.trivia.line_indent(self.source, v.span.start);
        self.push_sym(v.name);
        match &v.fields {
            VariantFields::Unit => {
                self.finish_line_with_comments(v.span.end, self.trivia.line_of(v.span.end));
            }
            VariantFields::Tuple(fields) => {
                let has_comments = self.cursor.has_any_in_range(v.span.start, v.span.end);
                self.w.push_char('(');
                if has_comments && !fields.is_empty() {
                    self.w.newline();
                    self.w.indent();
                    for vf in fields {
                        self.emit_comments_before(vf.span.start);
                        if let Some(name) = vf.name {
                            self.push_sym(name);
                            self.w.push_str(": ");
                        }
                        self.format_type(vf.ty);
                        self.w.push_char(',');
                        self.finish_line_with_comments(
                            vf.span.end,
                            self.trivia.line_of(vf.span.end),
                        );
                    }
                    self.emit_comments_before(v.span.end);
                    self.w.dedent();
                } else {
                    for (i, vf) in fields.iter().enumerate() {
                        if i > 0 {
                            self.w.push_str(", ");
                        }
                        if let Some(name) = vf.name {
                            self.push_sym(name);
                            self.w.push_str(": ");
                        }
                        self.format_type(vf.ty);
                    }
                }
                self.w.push_char(')');
                self.finish_line_with_comments(v.span.end, self.trivia.line_of(v.span.end));
            }
            VariantFields::Struct(fields) => {
                let open_tok = self.find_token_after(v.span.start, TokenKind::BlockOpen);
                let open_line = open_tok.map(|t| self.trivia.line_of(t.span.start));
                if fields.is_empty() {
                    self.format_empty_decl_body(v.span.end, v_indent, open_line);
                    return;
                }
                self.emit_header_open_and_inline_comment(open_line);
                self.w.indent();
                for f in fields {
                    self.emit_comments_before(f.span.start);
                    self.format_field_decl(f);
                    self.finish_line_with_comments(f.span.end, self.trivia.line_of(f.span.end));
                }
                self.emit_comments_at_block_end(v.span.end, v_indent);
                self.w.cancel_pending_blank_line();
                self.w.dedent();
                if self.target_style == BlockStyle::Braces {
                    self.w.ensure_newline();
                    self.w.push_char('}');
                    self.finish_closing_brace_line(v.span.end);
                }
            }
        }
    }

    fn format_protocol_decl(&mut self, decl: &ProtocolDecl) {
        let header_indent = self.trivia.line_indent(self.source, decl.span.start);
        self.format_visibility(decl.vis);
        self.w.push_str("protocol ");
        self.push_sym(decl.name);
        self.format_generic_params(&decl.generics);

        if !decl.super_protocols.is_empty() {
            self.w.push_char('(');
            self.format_type_list_inline(&decl.super_protocols);
            self.w.push_char(')');
        }

        let open_tok = self.find_token_after(decl.span.start, TokenKind::BlockOpen);
        let open_line = open_tok.map(|t| self.trivia.line_of(t.span.start));

        if decl.methods.is_empty() {
            self.format_empty_decl_body(decl.span.end, header_indent, open_line);
            return;
        }

        self.emit_header_open_and_inline_comment(open_line);
        self.w.indent();
        let mut prev_has_body = false;
        for (i, m) in decl.methods.iter().enumerate() {
            if i > 0 && (prev_has_body || m.body.is_some()) {
                self.w.blank_line();
            }
            self.emit_comments_before(m.span.start);
            self.format_fn_decl(m);
            prev_has_body = m.body.is_some();
        }
        self.emit_comments_at_block_end(decl.span.end, header_indent);
        self.w.cancel_pending_blank_line();
        self.w.dedent();

        if self.target_style == BlockStyle::Braces {
            self.w.ensure_newline();
            self.w.push_char('}');
            self.finish_closing_brace_line(decl.span.end);
        }
    }

    fn format_impl_decl(&mut self, decl: &ImplDecl) {
        let header_indent = self.trivia.line_indent(self.source, decl.span.start);
        self.w.push_str("impl");
        self.format_generic_params(&decl.generics);
        self.w.push_char(' ');
        if let Some(proto) = decl.protocol {
            self.format_type(proto);
            self.w.push_str(" for ");
        }
        self.format_type(decl.target);

        let open_tok = self.find_token_after(decl.span.start, TokenKind::BlockOpen);
        let open_line = open_tok.map(|t| self.trivia.line_of(t.span.start));

        if decl.methods.is_empty() {
            self.format_empty_decl_body(decl.span.end, header_indent, open_line);
            return;
        }

        self.emit_header_open_and_inline_comment(open_line);
        self.w.indent();
        for (i, m) in decl.methods.iter().enumerate() {
            if i > 0 {
                self.w.blank_line();
            }
            self.emit_comments_before(m.span.start);
            self.format_fn_decl(m);
        }
        self.emit_comments_at_block_end(decl.span.end, header_indent);
        self.w.cancel_pending_blank_line();
        self.w.dedent();

        if self.target_style == BlockStyle::Braces {
            self.w.ensure_newline();
            self.w.push_char('}');
            self.finish_closing_brace_line(decl.span.end);
        }
    }

    fn format_empty_decl_body(
        &mut self,
        decl_end: u32,
        header_indent: usize,
        open_line: Option<usize>,
    ) {
        let has_inner_comments = self.has_block_end_comments(decl_end, header_indent);
        match self.target_style {
            BlockStyle::Indent => {
                self.emit_header_open_and_inline_comment(open_line);
                self.w.indent();
                self.emit_comments_at_block_end(decl_end, header_indent);
                self.w.push_str("pass");
                self.w.newline();
                self.w.dedent();
            }
            BlockStyle::Braces => {
                if has_inner_comments {
                    self.emit_header_open_and_inline_comment(open_line);
                    self.w.indent();
                    self.emit_comments_at_block_end(decl_end, header_indent);
                    self.w.cancel_pending_blank_line();
                    self.w.dedent();
                    self.w.push_char('}');
                } else {
                    self.w.push_str(" {}");
                }
                self.finish_closing_brace_line(decl_end);
            }
        }
    }

    fn has_block_end_comments(&self, block_end: u32, header_col_indent: usize) -> bool {
        let Some(c) = self.cursor.peek() else {
            return false;
        };
        if c.start >= block_end {
            return false;
        }
        if self.detected_style == BlockStyle::Indent
            && !c.is_inline
            && c.col_indent <= header_col_indent
        {
            return false;
        }
        true
    }

    fn format_type_alias(&mut self, decl: &TypeAliasDecl) {
        self.format_visibility(decl.vis);
        self.w.push_str("type ");
        self.push_sym(decl.name);
        self.format_generic_params(&decl.generics);
        self.w.push_str(" = ");
        self.format_type(decl.ty);
        self.finish_line_with_comments(decl.span.end, self.trivia.line_of(decl.span.end));
    }

    fn format_const_decl(&mut self, decl: &ConstDecl) {
        self.format_visibility(decl.vis);
        self.w.push_str("const ");
        self.push_sym(decl.name);
        if let Some(ty) = decl.ty {
            self.w.push_str(": ");
            self.format_type(ty);
        }
        self.w.push_str(" = ");
        self.format_expr(decl.value);
        self.finish_line_with_comments(decl.span.end, self.trivia.line_of(decl.span.end));
    }

    fn format_import_decl(&mut self, decl: &ImportDecl) {
        match &decl.kind {
            ImportKind::Module { path, alias } => {
                self.w.push_str("import ");
                self.format_dot_path(path);
                if let Some(a) = alias {
                    self.w.push_str(" as ");
                    self.push_sym(*a);
                }
            }
            ImportKind::From {
                path,
                items,
                wildcard,
            } => {
                self.w.push_str("from ");
                self.format_dot_path(path);
                self.w.push_str(" import ");
                if *wildcard {
                    self.w.push_char('*');
                } else {
                    for (i, item) in items.iter().enumerate() {
                        if i > 0 {
                            self.w.push_str(", ");
                        }
                        self.push_sym(item.name);
                        if let Some(a) = item.alias {
                            self.w.push_str(" as ");
                            self.push_sym(a);
                        }
                    }
                }
            }
        }
        self.finish_line_with_comments(decl.span.end, self.trivia.line_of(decl.span.end));
    }

    fn format_dot_path(&mut self, path: &[Symbol]) {
        for (i, &seg) in path.iter().enumerate() {
            if i > 0 {
                self.w.push_char('.');
            }
            self.push_sym(seg);
        }
    }

    fn format_colon_path(&mut self, path: &[Symbol]) {
        for (i, &seg) in path.iter().enumerate() {
            if i > 0 {
                self.w.push_str("::");
            }
            self.push_sym(seg);
        }
    }

    fn format_inline_rust(&mut self, code_sym: Symbol) {
        let code = self.sym(code_sym).to_string();
        self.w.push_str("rust: ");
        if !code.contains("\"\"\"") && !code.ends_with('"') {
            self.w.push_str("\"\"\"");
            self.w.push_raw_multiline(&code);
            self.w.push_str("\"\"\"");
        } else {
            let mut hashes = 1usize;
            loop {
                let mut closing = String::with_capacity(1 + hashes);
                closing.push('"');
                for _ in 0..hashes {
                    closing.push('#');
                }
                if !code.contains(&closing) {
                    self.w.push_char('r');
                    for _ in 0..hashes {
                        self.w.push_char('#');
                    }
                    self.w.push_char('"');
                    self.w.push_raw_multiline(&code);
                    self.w.push_str(&closing);
                    break;
                }
                hashes += 1;
            }
        }
    }

    // =========================================================================
    // Blocks & Statements
    // =========================================================================

    fn format_block(&mut self, block: &Block, header_indent: usize) {
        let is_inline_single = block.stmts.len() == 1
            && block.tail.is_none()
            && block.span == self.arena.stmt(block.stmts[0]).span;
        let open_line = if is_inline_single {
            None
        } else {
            Some(self.trivia.line_of(block.span.start))
        };

        if block.stmts.is_empty() && block.tail.is_none() {
            self.format_empty_decl_body(block.span.end, header_indent, open_line);
            return;
        }

        self.emit_header_open_and_inline_comment(open_line);
        self.w.indent();

        for &stmt_id in &block.stmts {
            let stmt_start = self.arena.stmt(stmt_id).span.start;
            self.emit_comments_before(stmt_start);
            self.format_stmt(stmt_id);
        }

        if let Some(tail) = block.tail {
            let tail_span = self.arena.expr(tail).span;
            self.emit_comments_before(tail_span.start);
            self.format_expr(tail);
            if !self.w.at_line_start() {
                self.finish_line_with_comments(tail_span.end, self.trivia.line_of(tail_span.end));
            }
        }

        self.emit_comments_at_block_end(block.span.end, header_indent);
        self.w.cancel_pending_blank_line();
        self.w.dedent();

        if self.target_style == BlockStyle::Braces {
            self.w.ensure_newline();
            self.w.push_char('}');
            if !is_inline_single {
                self.finish_closing_brace_line(block.span.end);
            } else {
                self.w.newline();
            }
        }
    }

    /// Formats a block inside `if`/`elif`/`else`/`try`/`except`/`finally` where Braces mode
    /// may attach the next clause on the closing `}` line.
    fn format_chained_block(
        &mut self,
        block: &Block,
        header_indent: usize,
        next_clause_start: Option<u32>,
    ) {
        let is_inline_single = block.stmts.len() == 1
            && block.tail.is_none()
            && block.span == self.arena.stmt(block.stmts[0]).span;
        let open_line = if is_inline_single {
            None
        } else {
            Some(self.trivia.line_of(block.span.start))
        };

        let attach_next_on_close_line = self.target_style == BlockStyle::Braces
            && next_clause_start.is_some_and(|next_start| !self.cursor.has_any_before(next_start));

        if block.stmts.is_empty() && block.tail.is_none() {
            let has_inner = self.has_block_end_comments(block.span.end, header_indent);
            match self.target_style {
                BlockStyle::Indent => {
                    self.emit_header_open_and_inline_comment(open_line);
                    self.w.indent();
                    self.emit_comments_at_block_end(block.span.end, header_indent);
                    self.w.push_str("pass");
                    self.w.newline();
                    self.w.dedent();
                }
                BlockStyle::Braces => {
                    if has_inner {
                        self.emit_header_open_and_inline_comment(open_line);
                        self.w.indent();
                        self.emit_comments_at_block_end(block.span.end, header_indent);
                        self.w.cancel_pending_blank_line();
                        self.w.dedent();
                        self.w.push_char('}');
                    } else {
                        self.w.push_str(" {}");
                    }
                    if attach_next_on_close_line {
                        self.w.push_char(' ');
                    } else if !is_inline_single {
                        self.finish_closing_brace_line(block.span.end);
                    } else {
                        self.w.newline();
                    }
                }
            }
            return;
        }

        self.emit_header_open_and_inline_comment(open_line);
        self.w.indent();

        for &stmt_id in &block.stmts {
            let stmt_start = self.arena.stmt(stmt_id).span.start;
            self.emit_comments_before(stmt_start);
            self.format_stmt(stmt_id);
        }

        if let Some(tail) = block.tail {
            let tail_span = self.arena.expr(tail).span;
            self.emit_comments_before(tail_span.start);
            self.format_expr(tail);
            if !self.w.at_line_start() {
                self.finish_line_with_comments(tail_span.end, self.trivia.line_of(tail_span.end));
            }
        }

        self.emit_comments_at_block_end(block.span.end, header_indent);
        self.w.cancel_pending_blank_line();
        self.w.dedent();

        if self.target_style == BlockStyle::Braces {
            self.w.ensure_newline();
            self.w.push_char('}');
            let should_attach =
                next_clause_start.is_some_and(|next_start| !self.cursor.has_any_before(next_start));
            if should_attach {
                self.w.push_char(' ');
            } else if !is_inline_single {
                self.finish_closing_brace_line(block.span.end);
            } else {
                self.w.newline();
            }
        }
    }

    fn format_inline_stmt(&mut self, stmt_id: StmtId) {
        let stmt = self.arena.stmt(stmt_id).clone();
        match &stmt.kind {
            StmtKind::Let { pattern, ty, value } => {
                self.w.push_str("let ");
                self.format_pattern(*pattern);
                if let Some(t) = ty {
                    self.w.push_str(": ");
                    self.format_type(*t);
                }
                self.w.push_str(" = ");
                self.format_expr(*value);
            }
            StmtKind::Assign { target, ty, value } => {
                self.format_expr(*target);
                if let Some(t) = ty {
                    self.w.push_str(": ");
                    self.format_type(*t);
                }
                self.w.push_str(" = ");
                self.format_expr(*value);
            }
            StmtKind::AugAssign { target, op, value } => {
                self.format_expr(*target);
                self.w.push_char(' ');
                self.w.push_str(aug_assign_op_str(*op));
                self.w.push_char(' ');
                self.format_expr(*value);
            }
            StmtKind::Expr(expr) => self.format_expr(*expr),
            StmtKind::Return(opt_expr) => {
                self.w.push_str("return");
                if let Some(e) = opt_expr {
                    self.w.push_char(' ');
                    self.format_expr(*e);
                }
            }
            StmtKind::Raise(expr) => {
                self.w.push_str("raise ");
                self.format_expr(*expr);
            }
            StmtKind::Break(opt_expr) => {
                self.w.push_str("break");
                if let Some(e) = opt_expr {
                    self.w.push_char(' ');
                    self.format_expr(*e);
                }
            }
            StmtKind::Continue => self.w.push_str("continue"),
            StmtKind::Pass => self.w.push_str("pass"),
            _ => self.format_stmt(stmt_id),
        }
    }

    fn format_stmt(&mut self, stmt_id: StmtId) {
        let stmt = self.arena.stmt(stmt_id).clone();
        let stmt_indent = self.trivia.line_indent(self.source, stmt.span.start);
        match &stmt.kind {
            StmtKind::Let { pattern, ty, value } => {
                self.w.push_str("let ");
                self.format_pattern(*pattern);
                if let Some(t) = ty {
                    self.w.push_str(": ");
                    self.format_type(*t);
                }
                self.w.push_str(" = ");
                self.format_expr(*value);
                if !self.w.at_line_start() {
                    self.finish_line_with_comments(
                        stmt.span.end,
                        self.trivia.line_of(stmt.span.end),
                    );
                }
            }
            StmtKind::Assign { target, ty, value } => {
                self.format_expr(*target);
                if let Some(t) = ty {
                    self.w.push_str(": ");
                    self.format_type(*t);
                }
                self.w.push_str(" = ");
                self.format_expr(*value);
                if !self.w.at_line_start() {
                    self.finish_line_with_comments(
                        stmt.span.end,
                        self.trivia.line_of(stmt.span.end),
                    );
                }
            }
            StmtKind::AugAssign { target, op, value } => {
                self.format_expr(*target);
                self.w.push_char(' ');
                self.w.push_str(aug_assign_op_str(*op));
                self.w.push_char(' ');
                self.format_expr(*value);
                if !self.w.at_line_start() {
                    self.finish_line_with_comments(
                        stmt.span.end,
                        self.trivia.line_of(stmt.span.end),
                    );
                }
            }
            StmtKind::Expr(expr) => {
                self.format_expr(*expr);
                if !self.w.at_line_start() {
                    self.finish_line_with_comments(
                        stmt.span.end,
                        self.trivia.line_of(stmt.span.end),
                    );
                }
            }
            StmtKind::Return(opt_expr) => {
                self.w.push_str("return");
                if let Some(e) = opt_expr {
                    self.w.push_char(' ');
                    self.format_expr(*e);
                }
                if !self.w.at_line_start() {
                    self.finish_line_with_comments(
                        stmt.span.end,
                        self.trivia.line_of(stmt.span.end),
                    );
                }
            }
            StmtKind::Raise(expr) => {
                self.w.push_str("raise ");
                self.format_expr_disallowing_top_cast(*expr);
                if !self.w.at_line_start() {
                    self.finish_line_with_comments(
                        stmt.span.end,
                        self.trivia.line_of(stmt.span.end),
                    );
                }
            }
            StmtKind::Break(opt_expr) => {
                self.w.push_str("break");
                if let Some(e) = opt_expr {
                    self.w.push_char(' ');
                    self.format_expr(*e);
                }
                if !self.w.at_line_start() {
                    self.finish_line_with_comments(
                        stmt.span.end,
                        self.trivia.line_of(stmt.span.end),
                    );
                }
            }
            StmtKind::Continue => {
                self.w.push_str("continue");
                self.finish_line_with_comments(stmt.span.end, self.trivia.line_of(stmt.span.end));
            }
            StmtKind::Pass => {
                self.w.push_str("pass");
                self.finish_line_with_comments(stmt.span.end, self.trivia.line_of(stmt.span.end));
            }
            StmtKind::If {
                cond,
                then_block,
                elifs,
                else_block,
            } => {
                self.w.push_str("if ");
                self.format_expr(*cond);
                let next_start = elifs
                    .first()
                    .map(|(c, _)| self.arena.expr(*c).span.start)
                    .or_else(|| else_block.as_ref().map(|b| b.span.start));
                self.format_chained_block(then_block, stmt_indent, next_start);

                for (i, (elif_cond, elif_block)) in elifs.iter().enumerate() {
                    let c_start = self.arena.expr(*elif_cond).span.start;
                    self.emit_comments_before(c_start);
                    self.w.push_str("elif ");
                    self.format_expr(*elif_cond);
                    let next = elifs
                        .get(i + 1)
                        .map(|(c, _)| self.arena.expr(*c).span.start)
                        .or_else(|| else_block.as_ref().map(|b| b.span.start));
                    self.format_chained_block(elif_block, stmt_indent, next);
                }

                if let Some(eb) = else_block {
                    self.emit_comments_before(eb.span.start);
                    self.w.push_str("else");
                    self.format_block(eb, stmt_indent);
                }
            }
            StmtKind::While { cond, body } => {
                self.w.push_str("while ");
                self.format_expr(*cond);
                self.format_block(body, stmt_indent);
            }
            StmtKind::For {
                pattern,
                iter,
                body,
            } => {
                self.w.push_str("for ");
                self.format_pattern(*pattern);
                self.w.push_str(" in ");
                self.format_expr(*iter);
                self.format_block(body, stmt_indent);
            }
            StmtKind::Match { scrutinee, arms } => {
                self.format_match_body(
                    *scrutinee,
                    arms,
                    stmt.span.start,
                    stmt.span.end,
                    stmt_indent,
                );
            }
            StmtKind::Try {
                body,
                excepts,
                finally,
            } => {
                let next_start = excepts
                    .first()
                    .map(|e| e.span.start)
                    .or_else(|| finally.as_ref().map(|b| b.span.start));
                self.w.push_str("try");
                self.format_chained_block(body, stmt_indent, next_start);

                for (i, ex) in excepts.iter().enumerate() {
                    self.emit_comments_before(ex.span.start);
                    self.format_except_header(ex);
                    let next = excepts
                        .get(i + 1)
                        .map(|e| e.span.start)
                        .or_else(|| finally.as_ref().map(|b| b.span.start));
                    self.format_chained_block(&ex.body, stmt_indent, next);
                }

                if let Some(fin) = finally {
                    self.emit_comments_before(fin.span.start);
                    self.w.push_str("finally");
                    self.format_block(fin, stmt_indent);
                }
            }
            StmtKind::With { items, body } => {
                self.w.push_str("with ");
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        self.w.push_str(", ");
                    }
                    self.format_with_item(item);
                }
                self.format_block(body, stmt_indent);
            }
            StmtKind::Spawn { body } => {
                self.w.push_str("spawn");
                self.format_block(body, stmt_indent);
            }
            StmtKind::Unsafe { body } => {
                self.w.push_str("unsafe");
                self.format_block(body, stmt_indent);
            }
            StmtKind::InlineRust { code } => {
                self.format_inline_rust(*code);
                self.finish_line_with_comments(stmt.span.end, self.trivia.line_of(stmt.span.end));
            }
            StmtKind::Item(item_id) => {
                self.format_item(*item_id);
            }
            StmtKind::Error => {
                self.w.push_str("# <syntax error>");
                self.w.newline();
            }
        }
    }

    fn format_except_header(&mut self, ex: &ExceptClause) {
        self.w.push_str("except");
        if let Some(ty) = ex.ty {
            self.w.push_char(' ');
            self.format_type(ty);
            if let Some(binding) = ex.binding {
                self.w.push_str(" as ");
                self.push_sym(binding);
            }
        }
    }

    fn format_with_item(&mut self, item: &WithItem) {
        self.format_expr_disallowing_top_cast(item.expr);
        if let Some(binding) = item.binding {
            self.w.push_str(" as ");
            self.push_sym(binding);
        }
    }

    fn format_match_body(
        &mut self,
        scrutinee: ExprId,
        arms: &[bag_ast::MatchArm],
        match_start: u32,
        match_end: u32,
        header_indent: usize,
    ) {
        self.w.push_str("match ");
        self.format_expr(scrutinee);

        let scrut_end = self.arena.expr(scrutinee).span.end.max(match_start);
        let open_tok = self.find_token_after(scrut_end, TokenKind::BlockOpen);
        let open_line = open_tok.map(|t| self.trivia.line_of(t.span.start));

        if arms.is_empty() {
            self.format_empty_decl_body(match_end, header_indent, open_line);
            return;
        }

        self.emit_header_open_and_inline_comment(open_line);
        self.w.indent();
        for arm in arms {
            let arm_indent = self.trivia.line_indent(self.source, arm.span.start);
            self.emit_comments_before(arm.span.start);
            self.format_pattern(arm.pattern);
            if let Some(guard) = arm.guard {
                self.w.push_str(" if ");
                self.format_expr(guard);
            }
            self.format_block(&arm.body, arm_indent);
        }
        self.emit_comments_at_block_end(match_end, header_indent);
        self.w.cancel_pending_blank_line();
        self.w.dedent();

        if self.target_style == BlockStyle::Braces {
            self.w.ensure_newline();
            self.w.push_char('}');
            self.finish_closing_brace_line(match_end);
        }
    }

    // =========================================================================
    // Types
    // =========================================================================

    fn format_type(&mut self, ty_id: TypeId) {
        let ty = self.arena.ty(ty_id).clone();
        match &ty.kind {
            TypeKind::Named { path, args } => {
                self.format_dot_path(path);
                if !args.is_empty() {
                    self.w.push_char('[');
                    self.format_type_list_inline(args);
                    self.w.push_char(']');
                }
            }
            TypeKind::Optional(inner) => {
                let needs_parens = matches!(self.arena.ty(*inner).kind, TypeKind::Fn { .. });
                if needs_parens {
                    self.w.push_char('(');
                    self.format_type(*inner);
                    self.w.push_char(')');
                } else {
                    self.format_type(*inner);
                }
                self.w.push_char('?');
            }
            TypeKind::List(elem) => {
                self.w.push_char('[');
                self.format_type(*elem);
                self.w.push_char(']');
            }
            TypeKind::Dict { key, value } => {
                self.w.push_char('{');
                self.format_type(*key);
                self.w.push_str(": ");
                self.format_type(*value);
                self.w.push_char('}');
            }
            TypeKind::Tuple(elems) => {
                self.w.push_char('(');
                self.format_type_list_inline(elems);
                if elems.len() == 1 {
                    self.w.push_char(',');
                }
                self.w.push_char(')');
            }
            TypeKind::Fn {
                params,
                ret,
                raises,
            } => {
                self.w.push_char('(');
                self.format_type_list_inline(params);
                self.w.push_str(") -> ");
                if let Some(r) = ret {
                    self.format_type(*r);
                } else {
                    self.w.push_str("()");
                }
                if let Some(err) = raises {
                    self.w.push_str(" raises ");
                    self.format_type(*err);
                }
            }
            TypeKind::Box(inner) => {
                self.w.push_str("box[");
                self.format_type(*inner);
                self.w.push_char(']');
            }
            TypeKind::Shared(inner) => {
                self.w.push_str("shared[");
                self.format_type(*inner);
                self.w.push_char(']');
            }
            TypeKind::Unit => self.w.push_str("()"),
            TypeKind::SelfType => self.w.push_str("Self"),
            TypeKind::Infer => self.w.push_char('_'),
            TypeKind::Error => self.w.push_char('_'),
        }
    }

    fn format_type_list_inline(&mut self, types: &[TypeId]) {
        for (i, &t) in types.iter().enumerate() {
            if i > 0 {
                self.w.push_str(", ");
            }
            self.format_type(t);
        }
    }

    // =========================================================================
    // Patterns
    // =========================================================================

    fn format_pattern(&mut self, pat_id: PatternId) {
        let pat = self.arena.pattern(pat_id).clone();
        match &pat.kind {
            PatternKind::Wildcard => self.w.push_char('_'),
            PatternKind::Ident(sym) => self.push_sym(*sym),
            PatternKind::Literal(lit) => self.format_literal(*lit),
            PatternKind::Tuple(pats) => {
                self.w.push_char('(');
                for (i, &p) in pats.iter().enumerate() {
                    if i > 0 {
                        self.w.push_str(", ");
                    }
                    self.format_pattern(p);
                }
                if pats.len() == 1 {
                    self.w.push_char(',');
                }
                self.w.push_char(')');
            }
            PatternKind::Variant {
                path,
                fields,
                has_rest,
            } => {
                self.format_dot_path(path);
                if !fields.is_empty() || *has_rest {
                    self.w.push_char('(');
                    for (i, fp) in fields.iter().enumerate() {
                        if i > 0 {
                            self.w.push_str(", ");
                        }
                        self.format_field_pattern(fp);
                    }
                    if *has_rest {
                        if !fields.is_empty() {
                            self.w.push_str(", ");
                        }
                        self.w.push_str("..");
                    }
                    self.w.push_char(')');
                } else if path.len() == 1 {
                    // Preserve single-segment Variant vs Ident distinction.
                    self.w.push_str("()");
                }
            }
            PatternKind::Or(alts) => {
                for (i, &alt) in alts.iter().enumerate() {
                    if i > 0 {
                        self.w.push_str(" | ");
                    }
                    let needs_parens = matches!(self.arena.pattern(alt).kind, PatternKind::Or(_));
                    if needs_parens {
                        self.w.push_char('(');
                        self.format_pattern(alt);
                        self.w.push_char(')');
                    } else {
                        self.format_pattern(alt);
                    }
                }
            }
            PatternKind::Range {
                start,
                end,
                inclusive,
            } => {
                if let Some(s) = start {
                    self.format_expr(*s);
                }
                self.w.push_str(if *inclusive { "..=" } else { ".." });
                if let Some(e) = end {
                    self.format_expr(*e);
                }
            }
            PatternKind::Error => self.w.push_char('_'),
        }
    }

    fn format_field_pattern(&mut self, fp: &FieldPattern) {
        if let Some(name) = fp.name {
            self.push_sym(name);
            self.w.push_str(": ");
        }
        self.format_pattern(fp.pattern);
    }

    // =========================================================================
    // Expressions
    // =========================================================================

    fn format_expr(&mut self, expr_id: ExprId) {
        self.format_expr_prec(expr_id, 0);
    }

    fn format_expr_disallowing_top_cast(&mut self, expr_id: ExprId) {
        if self.contains_unwrapped_cast(expr_id) {
            self.w.push_char('(');
            self.format_expr_prec(expr_id, 0);
            self.w.push_char(')');
        } else {
            self.format_expr_prec(expr_id, 0);
        }
    }

    fn contains_unwrapped_cast(&self, expr_id: ExprId) -> bool {
        match &self.arena.expr(expr_id).kind {
            ExprKind::Cast { .. } => true,
            ExprKind::Unary { operand, .. } => self.contains_unwrapped_cast(*operand),
            ExprKind::Binary { lhs, rhs, .. } => {
                self.contains_unwrapped_cast(*lhs) || self.contains_unwrapped_cast(*rhs)
            }
            ExprKind::Range { start, end, .. } => {
                start.is_some_and(|s| self.contains_unwrapped_cast(s))
                    || end.is_some_and(|e| self.contains_unwrapped_cast(e))
            }
            ExprKind::IfExpr {
                cond,
                then_expr,
                else_expr,
            } => {
                self.contains_unwrapped_cast(*cond)
                    || self.contains_unwrapped_cast(*then_expr)
                    || self.contains_unwrapped_cast(*else_expr)
            }
            _ => false,
        }
    }

    fn format_expr_prec(&mut self, expr_id: ExprId, min_prec: u8) {
        let expr = self.arena.expr(expr_id).clone();
        let prec = expr_precedence(&expr.kind);
        let needs_parens = prec < min_prec;
        if needs_parens {
            self.w.push_char('(');
        }

        match &expr.kind {
            ExprKind::Literal(lit) => self.format_literal(*lit),
            ExprKind::Ident(sym) => self.push_sym(*sym),
            ExprKind::SelfExpr => self.w.push_str("self"),
            ExprKind::Path(path) => self.format_colon_path(path),
            ExprKind::FString(segments) => self.format_fstring(segments),
            ExprKind::Unary { op, operand } => {
                let child_min = match op {
                    UnaryOp::Not => 6,
                    UnaryOp::Neg | UnaryOp::Pos | UnaryOp::BitNot => 25,
                };
                match op {
                    UnaryOp::Not => self.w.push_str("not "),
                    UnaryOp::Neg => self.w.push_char('-'),
                    UnaryOp::Pos => self.w.push_char('+'),
                    UnaryOp::BitNot => self.w.push_char('~'),
                }
                let op_prec = expr_precedence(&self.arena.expr(*operand).kind);
                let wrap_same_sign = matches!(
                    (op, &self.arena.expr(*operand).kind),
                    (
                        UnaryOp::Neg,
                        ExprKind::Unary {
                            op: UnaryOp::Neg,
                            ..
                        }
                    ) | (
                        UnaryOp::Pos,
                        ExprKind::Unary {
                            op: UnaryOp::Pos,
                            ..
                        }
                    )
                );
                if wrap_same_sign || op_prec < child_min {
                    self.w.push_char('(');
                    self.format_expr_prec(*operand, 0);
                    self.w.push_char(')');
                } else {
                    self.format_expr_prec(*operand, child_min);
                }
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let (l_min, r_min) = binary_child_min_prec(*op);
                self.format_expr_prec(*lhs, l_min);
                self.w.push_char(' ');
                self.w.push_str(binary_op_str(*op));
                self.w.push_char(' ');
                self.format_expr_prec(*rhs, r_min);
            }
            ExprKind::Call {
                callee,
                type_args,
                args,
            } => {
                if !type_args.is_empty() {
                    if let ExprKind::Field { object, field } = &self.arena.expr(*callee).kind {
                        if self.is_type_name_expr(*object) {
                            let object = *object;
                            let field = *field;
                            self.format_expr_prec(object, 30);
                            self.w.push_char('[');
                            self.format_type_list_inline(type_args);
                            self.w.push_char(']');
                            self.w.push_char('.');
                            self.push_sym(field);
                            let callee_end = self.arena.expr(*callee).span.end;
                            let lparen = self.find_token_after(callee_end, TokenKind::LParen);
                            let args_start = lparen.map_or(callee_end, |t| t.span.start);
                            self.format_call_args(args, args_start, expr.span.end);
                            if needs_parens {
                                self.w.push_char(')');
                            }
                            return;
                        }
                    }
                }
                self.format_expr_prec(*callee, 30);
                if !type_args.is_empty() {
                    self.w.push_char('[');
                    self.format_type_list_inline(type_args);
                    self.w.push_char(']');
                }
                let callee_end = self.arena.expr(*callee).span.end;
                let lparen = self.find_token_after(callee_end, TokenKind::LParen);
                let args_start = lparen.map_or(callee_end, |t| t.span.start);
                self.format_call_args(args, args_start, expr.span.end);
            }
            ExprKind::Field { object, field } => {
                self.format_expr_prec(*object, 30);
                self.w.push_char('.');
                self.push_sym(*field);
            }
            ExprKind::Index { object, index } => {
                self.format_expr_prec(*object, 30);
                self.w.push_char('[');
                self.format_expr(*index);
                self.w.push_char(']');
            }
            ExprKind::Slice {
                object,
                start,
                end,
                step,
            } => {
                self.format_expr_prec(*object, 30);
                self.w.push_char('[');
                if let Some(s) = start {
                    self.format_expr(*s);
                }
                self.w.push_char(':');
                if let Some(e) = end {
                    self.format_expr(*e);
                }
                if let Some(st) = step {
                    if end.is_none() {
                        self.w.push_char(' ');
                    }
                    self.w.push_char(':');
                    self.format_expr(*st);
                }
                self.w.push_char(']');
            }
            ExprKind::Range {
                start,
                end,
                inclusive,
            } => {
                if let Some(s) = start {
                    self.format_expr_prec(*s, 11);
                }
                self.w.push_str(if *inclusive { "..=" } else { ".." });
                if let Some(e) = end {
                    self.format_expr_prec(*e, 11);
                }
            }
            ExprKind::Tuple(elems) => {
                self.format_delimited_exprs(
                    '(',
                    ')',
                    elems,
                    expr.span.start,
                    expr.span.end,
                    elems.len() == 1,
                );
            }
            ExprKind::List(elems) => {
                self.format_delimited_exprs('[', ']', elems, expr.span.start, expr.span.end, false);
            }
            ExprKind::Dict(entries) => {
                self.format_dict_entries(entries, expr.span.start, expr.span.end);
            }
            ExprKind::ListComp { element, clauses } => {
                self.w.push_char('[');
                self.format_expr(*element);
                self.format_comp_clauses(clauses);
                self.w.push_char(']');
            }
            ExprKind::DictComp {
                key,
                value,
                clauses,
            } => {
                self.w.push_char('{');
                self.format_expr(*key);
                self.w.push_str(": ");
                self.format_expr(*value);
                self.format_comp_clauses(clauses);
                self.w.push_char('}');
            }
            ExprKind::Lambda {
                params,
                ret_ty,
                body,
            } => {
                self.w.push_char('|');
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        self.w.push_str(", ");
                    }
                    self.format_param(p);
                }
                self.w.push_char('|');
                if let Some(rt) = ret_ty {
                    self.w.push_str(" -> ");
                    self.format_type(*rt);
                }
                if let ExprKind::Block(block) = &self.arena.expr(*body).kind {
                    let stmts = block.stmts.clone();
                    let tail = block.tail;
                    if stmts.is_empty() && tail.is_none() {
                        self.w.push_str(" {}");
                    } else {
                        self.w.push_str(" { ");
                        let mut first = true;
                        for sid in stmts {
                            if !first {
                                self.w.push_str("; ");
                            }
                            first = false;
                            self.format_inline_stmt(sid);
                        }
                        if let Some(t) = tail {
                            if !first {
                                self.w.push_str("; ");
                            }
                            self.format_expr(t);
                        }
                        self.w.push_str(" }");
                    }
                } else if ret_ty.is_some() {
                    self.w.push_str(": ");
                    self.format_expr(*body);
                } else {
                    self.w.push_char(' ');
                    self.format_expr(*body);
                }
            }
            ExprKind::IfExpr {
                cond,
                then_expr,
                else_expr,
            } => {
                self.format_expr_prec(*then_expr, 2);
                self.w.push_str(" if ");
                self.format_expr_prec(*cond, 2);
                self.w.push_str(" else ");
                self.format_expr_prec(*else_expr, 1);
            }
            ExprKind::MatchExpr { scrutinee, arms } => {
                let indent = self.trivia.line_indent(self.source, expr.span.start);
                self.format_match_body(*scrutinee, arms, expr.span.start, expr.span.end, indent);
            }
            ExprKind::Block(block) => {
                let indent = self.trivia.line_indent(self.source, expr.span.start);
                self.format_block(block, indent);
            }
            ExprKind::TryPropagate(inner) => {
                self.format_expr_prec(*inner, 30);
                self.w.push_char('?');
            }
            ExprKind::Await { expr: inner } => {
                self.w.push_str("await ");
                self.format_expr_prec(*inner, 29);
            }
            ExprKind::Cast { expr: inner, ty } => {
                self.format_expr_prec(*inner, 28);
                self.w.push_str(" as ");
                self.format_type(*ty);
            }
            ExprKind::Spawn(body) => {
                let indent = self.trivia.line_indent(self.source, expr.span.start);
                self.w.push_str("spawn");
                self.format_block(body, indent);
            }
            ExprKind::Unsafe(body) => {
                let indent = self.trivia.line_indent(self.source, expr.span.start);
                self.w.push_str("unsafe");
                self.format_block(body, indent);
            }
            ExprKind::InlineRust(code) => {
                self.format_inline_rust(*code);
            }
            ExprKind::Error => self.w.push_str("<error>"),
        }

        if needs_parens {
            self.w.push_char(')');
        }
    }

    fn format_call_args(&mut self, args: &[CallArg], open_start: u32, close_end: u32) {
        let has_comments = self.cursor.has_any_in_range(open_start, close_end);
        self.w.push_char('(');
        if has_comments && !args.is_empty() {
            let open_line = self.trivia.line_of(open_start);
            if let Some(c) = self.cursor.peek() {
                if c.is_inline && c.line == open_line {
                    let c = self.cursor.advance().unwrap();
                    self.w.write_inline_comment(&c.text);
                } else {
                    self.w.newline();
                }
            } else {
                self.w.newline();
            }
            self.w.indent();
            for arg in args {
                self.emit_comments_before(arg.span.start);
                self.format_call_arg(arg);
                self.w.push_char(',');
                self.finish_line_with_comments(arg.span.end, self.trivia.line_of(arg.span.end));
            }
            self.emit_comments_before(close_end);
            self.w.dedent();
        } else {
            for (i, arg) in args.iter().enumerate() {
                if i > 0 {
                    self.w.push_str(", ");
                }
                self.format_call_arg(arg);
            }
        }
        self.w.push_char(')');
    }

    fn format_call_arg(&mut self, arg: &CallArg) {
        if let Some(name) = arg.name {
            self.push_sym(name);
            self.w.push_char('=');
        }
        self.format_expr(arg.value);
    }

    fn format_delimited_exprs(
        &mut self,
        open: char,
        close: char,
        elems: &[ExprId],
        span_start: u32,
        span_end: u32,
        single_trailing_comma: bool,
    ) {
        let has_comments = self.cursor.has_any_in_range(span_start, span_end);
        self.w.push_char(open);
        if has_comments && !elems.is_empty() {
            let open_line = self.trivia.line_of(span_start);
            if let Some(c) = self.cursor.peek() {
                if c.is_inline && c.line == open_line {
                    let c = self.cursor.advance().unwrap();
                    self.w.write_inline_comment(&c.text);
                } else {
                    self.w.newline();
                }
            } else {
                self.w.newline();
            }
            self.w.indent();
            for &elem in elems {
                let e_span = self.arena.expr(elem).span;
                self.emit_comments_before(e_span.start);
                self.format_expr(elem);
                self.w.push_char(',');
                self.finish_line_with_comments(e_span.end, self.trivia.line_of(e_span.end));
            }
            self.emit_comments_before(span_end);
            self.w.dedent();
        } else {
            for (i, &elem) in elems.iter().enumerate() {
                if i > 0 {
                    self.w.push_str(", ");
                }
                self.format_expr(elem);
            }
            if single_trailing_comma {
                self.w.push_char(',');
            }
        }
        self.w.push_char(close);
    }

    fn format_dict_entries(
        &mut self,
        entries: &[(ExprId, ExprId)],
        span_start: u32,
        span_end: u32,
    ) {
        let has_comments = self.cursor.has_any_in_range(span_start, span_end);
        self.w.push_char('{');
        if has_comments && !entries.is_empty() {
            let open_line = self.trivia.line_of(span_start);
            if let Some(c) = self.cursor.peek() {
                if c.is_inline && c.line == open_line {
                    let c = self.cursor.advance().unwrap();
                    self.w.write_inline_comment(&c.text);
                } else {
                    self.w.newline();
                }
            } else {
                self.w.newline();
            }
            self.w.indent();
            for &(k, v) in entries {
                let k_span = self.arena.expr(k).span;
                let v_span = self.arena.expr(v).span;
                self.emit_comments_before(k_span.start);
                self.format_expr(k);
                self.w.push_str(": ");
                self.format_expr(v);
                self.w.push_char(',');
                self.finish_line_with_comments(v_span.end, self.trivia.line_of(v_span.end));
            }
            self.emit_comments_before(span_end);
            self.w.dedent();
        } else {
            for (i, &(k, v)) in entries.iter().enumerate() {
                if i > 0 {
                    self.w.push_str(", ");
                }
                self.format_expr(k);
                self.w.push_str(": ");
                self.format_expr(v);
            }
        }
        self.w.push_char('}');
    }

    fn format_comp_clauses(&mut self, clauses: &[CompClause]) {
        for c in clauses {
            self.w.push_str(" for ");
            self.format_pattern(c.pattern);
            self.w.push_str(" in ");
            self.format_expr_prec(c.iter, 2);
            if let Some(cond) = c.cond {
                self.w.push_str(" if ");
                self.format_expr_prec(cond, 2);
            }
        }
    }

    fn format_literal(&mut self, lit: Literal) {
        match lit {
            Literal::Int(sym) | Literal::Float(sym) => self.push_sym(sym),
            Literal::Bool(true) => self.w.push_str("true"),
            Literal::Bool(false) => self.w.push_str("false"),
            Literal::None => self.w.push_str("None"),
            Literal::Char(ch) => {
                let mut out = String::from("c'");
                push_escaped_char(ch, '\'', &mut out);
                out.push('\'');
                self.w.push_str(&out);
            }
            Literal::Str(sym) => {
                let s = self.sym(sym);
                let mut out = String::with_capacity(s.len() + 2);
                out.push('"');
                for ch in s.chars() {
                    push_escaped_char(ch, '"', &mut out);
                }
                out.push('"');
                self.w.push_str(&out);
            }
        }
    }

    fn format_fstring(&mut self, segments: &[FStringSegment]) {
        self.w.push_str("f\"");
        for &seg in segments {
            match seg {
                FStringSegment::Literal(sym) => {
                    let s = self.sym(sym);
                    let mut out = String::with_capacity(s.len());
                    for ch in s.chars() {
                        match ch {
                            '{' => out.push_str("{{"),
                            '}' => out.push_str("}}"),
                            _ => push_escaped_char(ch, '"', &mut out),
                        }
                    }
                    self.w.push_str(&out);
                }
                FStringSegment::Expr { expr, format_spec } => {
                    self.w.push_char('{');
                    // Avoid `{{` being lexed as an escaped literal `{` when expr starts with `{`.
                    if matches!(
                        self.arena.expr(expr).kind,
                        ExprKind::Dict(_) | ExprKind::DictComp { .. }
                    ) {
                        self.w.push_char(' ');
                    }
                    self.format_expr(expr);
                    if let Some(spec) = format_spec {
                        self.w.push_char(':');
                        self.push_sym(spec);
                    }
                    self.w.push_char('}');
                }
            }
        }
        self.w.push_char('"');
    }
}

fn push_escaped_char(ch: char, quote: char, out: &mut String) {
    match ch {
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        '\0' => out.push_str("\\0"),
        '\\' => out.push_str("\\\\"),
        c if c == quote => {
            out.push('\\');
            out.push(quote);
        }
        c if c.is_control() => {
            use std::fmt::Write;
            let code = c as u32;
            if code <= 0xFF {
                let _ = write!(out, "\\x{code:02x}");
            } else {
                let _ = write!(out, "\\u{{{code:x}}}");
            }
        }
        c => out.push(c),
    }
}

fn expr_precedence(kind: &ExprKind) -> u8 {
    match kind {
        ExprKind::IfExpr { .. } | ExprKind::Lambda { .. } => 1,
        ExprKind::Binary { op, .. } => match op {
            BinaryOp::Or => 2,
            BinaryOp::And => 4,
            BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge
            | BinaryOp::Is
            | BinaryOp::IsNot
            | BinaryOp::In
            | BinaryOp::NotIn => 8,
            BinaryOp::BitOr => 12,
            BinaryOp::BitXor => 14,
            BinaryOp::BitAnd => 16,
            BinaryOp::Shl | BinaryOp::Shr => 18,
            BinaryOp::Add | BinaryOp::Sub => 20,
            BinaryOp::Mul | BinaryOp::Div | BinaryOp::FloorDiv | BinaryOp::Mod => 22,
            BinaryOp::Pow => 26,
        },
        ExprKind::Unary { op, .. } => match op {
            UnaryOp::Not => 6,
            UnaryOp::Neg | UnaryOp::Pos | UnaryOp::BitNot => 25,
        },
        ExprKind::Range { .. } => 10,
        ExprKind::Cast { .. } => 28,
        ExprKind::Await { .. } => 29,
        ExprKind::Call { .. }
        | ExprKind::Field { .. }
        | ExprKind::Index { .. }
        | ExprKind::Slice { .. }
        | ExprKind::TryPropagate(_) => 30,
        ExprKind::Literal(_)
        | ExprKind::Ident(_)
        | ExprKind::SelfExpr
        | ExprKind::Path(_)
        | ExprKind::FString(_)
        | ExprKind::Tuple(_)
        | ExprKind::List(_)
        | ExprKind::Dict(_)
        | ExprKind::ListComp { .. }
        | ExprKind::DictComp { .. }
        | ExprKind::MatchExpr { .. }
        | ExprKind::Block(_)
        | ExprKind::Spawn(_)
        | ExprKind::Unsafe(_)
        | ExprKind::InlineRust(_)
        | ExprKind::Error => 32,
    }
}

fn binary_child_min_prec(op: BinaryOp) -> (u8, u8) {
    match op {
        BinaryOp::Or => (2, 3),
        BinaryOp::And => (4, 5),
        BinaryOp::Eq
        | BinaryOp::Ne
        | BinaryOp::Lt
        | BinaryOp::Le
        | BinaryOp::Gt
        | BinaryOp::Ge
        | BinaryOp::Is
        | BinaryOp::IsNot
        | BinaryOp::In
        | BinaryOp::NotIn => (8, 9),
        BinaryOp::BitOr => (12, 13),
        BinaryOp::BitXor => (14, 15),
        BinaryOp::BitAnd => (16, 17),
        BinaryOp::Shl | BinaryOp::Shr => (18, 19),
        BinaryOp::Add | BinaryOp::Sub => (20, 21),
        BinaryOp::Mul | BinaryOp::Div | BinaryOp::FloorDiv | BinaryOp::Mod => (22, 23),
        // Right-associative `**`: tighter on LHS than unary (26 < 27), allows unary on RHS (25).
        BinaryOp::Pow => (27, 25),
    }
}

fn binary_op_str(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Mul => "*",
        BinaryOp::Div => "/",
        BinaryOp::FloorDiv => "//",
        BinaryOp::Mod => "%",
        BinaryOp::Pow => "**",
        BinaryOp::Eq => "==",
        BinaryOp::Ne => "!=",
        BinaryOp::Lt => "<",
        BinaryOp::Le => "<=",
        BinaryOp::Gt => ">",
        BinaryOp::Ge => ">=",
        BinaryOp::And => "and",
        BinaryOp::Or => "or",
        BinaryOp::BitAnd => "&",
        BinaryOp::BitOr => "|",
        BinaryOp::BitXor => "^",
        BinaryOp::Shl => "<<",
        BinaryOp::Shr => ">>",
        BinaryOp::Is => "is",
        BinaryOp::IsNot => "is not",
        BinaryOp::In => "in",
        BinaryOp::NotIn => "not in",
    }
}

fn aug_assign_op_str(op: AugAssignOp) -> &'static str {
    match op {
        AugAssignOp::Add => "+=",
        AugAssignOp::Sub => "-=",
        AugAssignOp::Mul => "*=",
        AugAssignOp::Div => "/=",
        AugAssignOp::FloorDiv => "//=",
        AugAssignOp::Mod => "%=",
        AugAssignOp::Pow => "**=",
        AugAssignOp::BitAnd => "&=",
        AugAssignOp::BitOr => "|=",
        AugAssignOp::BitXor => "^=",
        AugAssignOp::Shl => "<<=",
        AugAssignOp::Shr => ">>=",
    }
}
