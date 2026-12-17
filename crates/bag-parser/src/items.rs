//! Top-level and nested item parsing for Baguette v0.

use bag_ast::{
    ConstDecl, EnumDecl, FieldDecl, FnDecl, GenericParam, ImplDecl, ImportDecl, ImportItem,
    ImportKind, Item, ItemId, ItemKind, Module, Param, ProtocolDecl, SelfParam, StructDecl,
    Symbol, TypeAliasDecl, VariantDecl, VariantField, VariantFields, Visibility,
};
use bag_diag::codes;
use bag_span::Span;
use bag_token::TokenKind;

use crate::parser::Parser;

impl Parser<'_, '_, '_> {
    /// Parses a full `.bag` module.
    pub(crate) fn parse_module(&mut self) -> Module {
        self.skip_newlines();
        let mut items = Vec::new();
        while !self.at_eof() {
            let pos_before = self.pos;
            items.push(self.parse_item());
            self.skip_stmt_seps();
            if self.pos == pos_before {
                self.advance();
            }
        }
        Module {
            file: self.file,
            items,
            span: Span::new(self.file, 0, self.source.len() as u32),
        }
    }

    /// Parses a single top-level or nested item.
    pub(crate) fn parse_item(&mut self) -> ItemId {
        let start = self.current_span();
        let vis = if self.eat(TokenKind::KwPub).is_some() {
            Visibility::Public
        } else {
            Visibility::Private
        };

        match self.peek_kind() {
            TokenKind::KwDef => {
                let decl = self.parse_fn_decl(vis, false, start);
                let span = decl.span;
                self.arena.alloc_item(Item {
                    kind: ItemKind::Fn(decl),
                    span,
                })
            }
            TokenKind::KwAsync => {
                let decl = self.parse_fn_decl(vis, true, start);
                let span = decl.span;
                self.arena.alloc_item(Item {
                    kind: ItemKind::Fn(decl),
                    span,
                })
            }
            TokenKind::KwStruct => {
                let decl = self.parse_struct_decl(vis, start);
                let span = decl.span;
                self.arena.alloc_item(Item {
                    kind: ItemKind::Struct(decl),
                    span,
                })
            }
            TokenKind::KwEnum => {
                let decl = self.parse_enum_decl(vis, start);
                let span = decl.span;
                self.arena.alloc_item(Item {
                    kind: ItemKind::Enum(decl),
                    span,
                })
            }
            TokenKind::KwProtocol => {
                let decl = self.parse_protocol_decl(vis, start);
                let span = decl.span;
                self.arena.alloc_item(Item {
                    kind: ItemKind::Protocol(decl),
                    span,
                })
            }
            TokenKind::KwType => {
                let decl = self.parse_type_alias(vis, start);
                let span = decl.span;
                self.arena.alloc_item(Item {
                    kind: ItemKind::TypeAlias(decl),
                    span,
                })
            }
            TokenKind::KwConst => {
                let decl = self.parse_const_decl(vis, start);
                let span = decl.span;
                self.arena.alloc_item(Item {
                    kind: ItemKind::Const(decl),
                    span,
                })
            }
            TokenKind::KwImpl if !vis.is_pub() => {
                let decl = self.parse_impl_decl(start);
                let span = decl.span;
                self.arena.alloc_item(Item {
                    kind: ItemKind::Impl(decl),
                    span,
                })
            }
            TokenKind::KwImport | TokenKind::KwFrom if !vis.is_pub() => {
                let decl = self.parse_import_decl();
                let span = decl.span;
                self.arena.alloc_item(Item {
                    kind: ItemKind::Import(decl),
                    span,
                })
            }
            TokenKind::KwRust if !vis.is_pub() => {
                let (code, span) = self.parse_inline_rust_code();
                self.arena.alloc_item(Item {
                    kind: ItemKind::InlineRust { code },
                    span,
                })
            }
            _ => {
                let tok = self.peek();
                self.error(
                    codes::E0100,
                    tok.span,
                    format!("expected item declaration, found `{}`", tok.kind),
                );
                self.sync_to_item();
                self.arena.alloc_item(Item {
                    kind: ItemKind::Error,
                    span: start.merge(self.prev_span()),
                })
            }
        }
    }

    pub(crate) fn parse_inline_rust_code(&mut self) -> (Symbol, Span) {
        let start = self.advance().span; // `rust`
        let _ = self.eat(TokenKind::Colon);
        if matches!(
            self.peek_kind(),
            TokenKind::RawStringLit | TokenKind::StringLit
        ) {
            let tok = self.advance();
            let decoded = crate::exprs::decode_raw_string_lit(self.slice(tok.span), true);
            let sym = self.arena.intern(&decoded);
            (sym, start.merge(tok.span))
        } else {
            let tok = self.peek();
            self.error(
                codes::E0100,
                tok.span,
                format!("expected raw string literal after `rust`, found `{}`", tok.kind),
            );
            (self.arena.intern(""), start.merge(tok.span))
        }
    }

    fn parse_generic_params(&mut self) -> Vec<GenericParam> {
        let mut params = Vec::new();
        if self.eat(TokenKind::LBracket).is_none() {
            return params;
        }
        while !self.at(TokenKind::RBracket) && !self.at_eof() {
            let pos_before = self.pos;
            let Some((name, g_start)) = self.expect_ident() else {
                break;
            };
            let mut g_end = g_start;
            let mut bounds = Vec::new();
            if self.eat(TokenKind::Colon).is_some() {
                loop {
                    let b = self.parse_type();
                    g_end = self.arena.ty(b).span;
                    bounds.push(b);
                    if self.eat(TokenKind::Plus).is_none() {
                        break;
                    }
                }
            }
            params.push(GenericParam {
                name,
                bounds,
                span: g_start.merge(g_end),
            });
            if self.eat(TokenKind::Comma).is_none() {
                break;
            }
            if self.pos == pos_before {
                break;
            }
        }
        self.expect(TokenKind::RBracket);
        params
    }

    fn parse_fn_decl(&mut self, vis: Visibility, is_async: bool, start: Span) -> FnDecl {
        if is_async {
            self.expect(TokenKind::KwAsync);
        }
        self.expect(TokenKind::KwDef);
        let name = self
            .expect_ident()
            .map_or_else(|| self.arena.intern("<error>"), |(s, _)| s);
        let generics = self.parse_generic_params();

        self.expect(TokenKind::LParen);
        let mut self_param = None;
        let mut params = Vec::new();

        if let Some(self_tok) = self.eat(TokenKind::KwSelf) {
            self_param = Some(SelfParam {
                span: self_tok.span,
            });
            let _ = self.eat(TokenKind::Comma);
        }

        while !self.at(TokenKind::RParen) && !self.at_eof() {
            let pos_before = self.pos;
            let Some((p_name, p_start)) = self.expect_ident() else {
                break;
            };
            let mut p_end = p_start;
            let ty = if self.eat(TokenKind::Colon).is_some() {
                let t = self.parse_type();
                p_end = self.arena.ty(t).span;
                Some(t)
            } else {
                None
            };
            let default = if self.eat(TokenKind::Eq).is_some() {
                let e = self.parse_expr();
                p_end = self.arena.expr(e).span;
                Some(e)
            } else {
                None
            };
            params.push(Param {
                name: p_name,
                ty,
                default,
                span: p_start.merge(p_end),
            });
            if self.eat(TokenKind::Comma).is_none() {
                break;
            }
            if self.pos == pos_before {
                break;
            }
        }
        let mut end = self
            .expect(TokenKind::RParen)
            .map_or_else(|| self.prev_span(), |t| t.span);

        let ret_ty = if self.eat(TokenKind::Arrow).is_some() {
            let t = self.parse_type();
            end = self.arena.ty(t).span;
            Some(t)
        } else {
            None
        };

        let raises_ty = if self.eat(TokenKind::KwRaises).is_some() {
            let t = self.parse_type();
            end = self.arena.ty(t).span;
            Some(t)
        } else {
            None
        };

        // Protocol method signatures end at `Newline` / `Semicolon` / `BlockClose` / `Eof`.
        let body = if self.at_stmt_end() {
            None
        } else {
            let b = self.parse_block();
            end = b.span;
            Some(b)
        };

        FnDecl {
            vis,
            is_async,
            name,
            generics,
            self_param,
            params,
            ret_ty,
            raises_ty,
            body,
            span: start.merge(end),
        }
    }

    fn parse_struct_decl(&mut self, vis: Visibility, start: Span) -> StructDecl {
        self.expect(TokenKind::KwStruct);
        let name = self
            .expect_ident()
            .map_or_else(|| self.arena.intern("<error>"), |(s, _)| s);
        let generics = self.parse_generic_params();
        let protocols = if self.eat(TokenKind::LParen).is_some() {
            let list = self.parse_type_list(TokenKind::RParen);
            self.expect(TokenKind::RParen);
            list
        } else {
            Vec::new()
        };

        let _ = self.eat(TokenKind::Colon);
        let mut fields = Vec::new();
        let mut methods = Vec::new();

        if self.eat(TokenKind::BlockOpen).is_none() {
            let tok = self.peek();
            self.error(
                codes::E0101,
                tok.span,
                format!("expected block for struct body, found `{}`", tok.kind),
            );
            return StructDecl {
                vis,
                name,
                generics,
                protocols,
                fields,
                methods,
                span: start.merge(tok.span),
            };
        }

        self.skip_stmt_seps();
        while !self.at(TokenKind::BlockClose) && !self.at_eof() {
            let pos_before = self.pos;
            let m_start = self.current_span();
            if self.eat(TokenKind::KwPass).is_some() {
                self.skip_stmt_seps();
                continue;
            }
            let m_vis = if self.eat(TokenKind::KwPub).is_some() {
                Visibility::Public
            } else {
                Visibility::Private
            };
            if self.at(TokenKind::KwDef) {
                methods.push(self.parse_fn_decl(m_vis, false, m_start));
            } else if self.at(TokenKind::KwAsync) {
                methods.push(self.parse_fn_decl(m_vis, true, m_start));
            } else if self.at(TokenKind::Ident) {
                let Some((f_name, f_sp)) = self.expect_ident() else {
                    let tok = self.peek();
                    self.error(
                        codes::E0100,
                        tok.span,
                        format!("expected struct field name, found `{}`", tok.kind),
                    );
                    self.sync_to_stmt_end();
                    continue;
                };
                let mut f_end = f_sp;
                let ty = if self.eat(TokenKind::Colon).is_some() {
                    let t = self.parse_stored_field_type();
                    f_end = self.arena.ty(t).span;
                    Some(t)
                } else {
                    None
                };
                let default = if self.eat(TokenKind::Eq).is_some() {
                    let e = self.parse_expr();
                    f_end = self.arena.expr(e).span;
                    Some(e)
                } else {
                    None
                };
                fields.push(FieldDecl {
                    vis: m_vis,
                    name: f_name,
                    ty,
                    default,
                    span: m_start.merge(f_end),
                });
            } else {
                let tok = self.peek();
                self.error(
                    codes::E0100,
                    tok.span,
                    format!("expected struct field or method, found `{}`", tok.kind),
                );
                self.sync_to_stmt_end();
            }
            self.skip_stmt_seps();
            if self.pos == pos_before {
                self.advance();
            }
        }
        let end = self
            .expect(TokenKind::BlockClose)
            .map_or_else(|| self.prev_span(), |t| t.span);

        StructDecl {
            vis,
            name,
            generics,
            protocols,
            fields,
            methods,
            span: start.merge(end),
        }
    }

    fn parse_enum_decl(&mut self, vis: Visibility, start: Span) -> EnumDecl {
        self.expect(TokenKind::KwEnum);
        let name = self
            .expect_ident()
            .map_or_else(|| self.arena.intern("<error>"), |(s, _)| s);
        let generics = self.parse_generic_params();

        let _ = self.eat(TokenKind::Colon);
        let mut variants = Vec::new();
        let mut methods = Vec::new();

        if self.eat(TokenKind::BlockOpen).is_none() {
            let tok = self.peek();
            self.error(
                codes::E0101,
                tok.span,
                format!("expected block for enum body, found `{}`", tok.kind),
            );
            return EnumDecl {
                vis,
                name,
                generics,
                variants,
                methods,
                span: start.merge(tok.span),
            };
        }

        self.skip_stmt_seps();
        while !self.at(TokenKind::BlockClose) && !self.at_eof() {
            let pos_before = self.pos;
            let m_start = self.current_span();
            if self.eat(TokenKind::KwPass).is_some() {
                self.skip_stmt_seps();
                continue;
            }
            let m_vis = if self.eat(TokenKind::KwPub).is_some() {
                Visibility::Public
            } else {
                Visibility::Private
            };
            if self.at(TokenKind::KwDef) {
                methods.push(self.parse_fn_decl(m_vis, false, m_start));
            } else if self.at(TokenKind::KwAsync) {
                methods.push(self.parse_fn_decl(m_vis, true, m_start));
            } else if self.at(TokenKind::Ident) {
                let Some((v_name, v_sp)) = self.expect_ident() else {
                    let tok = self.peek();
                    self.error(
                        codes::E0101,
                        tok.span,
                        format!("expected enum variant name, found `{}`", tok.kind),
                    );
                    self.sync_to_stmt_end();
                    continue;
                };
                let mut v_end = v_sp;
                let fields = if self.eat(TokenKind::LParen).is_some() {
                    let mut vfields = Vec::new();
                    while !self.at(TokenKind::RParen) && !self.at_eof() {
                        let vf_pos = self.pos;
                        let vf_start = self.current_span();
                        let (vf_name, ty) = if self.at(TokenKind::Ident)
                            && self.peek_nth_kind(1) == TokenKind::Colon
                        {
                            let id = self.advance();
                            let sym = self.intern_span(id.span);
                            self.advance(); // `:`
                            (Some(sym), self.parse_stored_field_type())
                        } else {
                            (None, self.parse_stored_field_type())
                        };
                        let vf_end = self.arena.ty(ty).span;
                        vfields.push(VariantField {
                            name: vf_name,
                            ty,
                            span: vf_start.merge(vf_end),
                        });
                        if self.eat(TokenKind::Comma).is_none() {
                            break;
                        }
                        if self.pos == vf_pos {
                            break;
                        }
                    }
                    v_end = self
                        .expect(TokenKind::RParen)
                        .map_or_else(|| self.prev_span(), |t| t.span);
                    VariantFields::Tuple(vfields)
                } else if self.eat(TokenKind::BlockOpen).is_some() {
                    let mut sfields = Vec::new();
                    self.skip_stmt_seps();
                    while !self.at(TokenKind::BlockClose) && !self.at_eof() {
                        let sf_pos = self.pos;
                        let sf_start = self.current_span();
                        if let Some((sf_name, sf_sp)) = self.expect_ident() {
                            let mut sf_end = sf_sp;
                            let ty = if self.eat(TokenKind::Colon).is_some() {
                                let t = self.parse_stored_field_type();
                                sf_end = self.arena.ty(t).span;
                                Some(t)
                            } else {
                                None
                            };
                            let default = if self.eat(TokenKind::Eq).is_some() {
                                let e = self.parse_expr();
                                sf_end = self.arena.expr(e).span;
                                Some(e)
                            } else {
                                None
                            };
                            sfields.push(FieldDecl {
                                vis: Visibility::Private,
                                name: sf_name,
                                ty,
                                default,
                                span: sf_start.merge(sf_end),
                            });
                        } else {
                            self.sync_to_stmt_end();
                        }
                        self.skip_stmt_seps();
                        if self.pos == sf_pos {
                            self.advance();
                        }
                    }
                    v_end = self
                        .expect(TokenKind::BlockClose)
                        .map_or_else(|| self.prev_span(), |t| t.span);
                    VariantFields::Struct(sfields)
                } else {
                    VariantFields::Unit
                };
                variants.push(VariantDecl {
                    name: v_name,
                    fields,
                    span: v_sp.merge(v_end),
                });
            } else {
                let tok = self.peek();
                self.error(
                    codes::E0100,
                    tok.span,
                    format!("expected enum variant or method, found `{}`", tok.kind),
                );
                self.sync_to_stmt_end();
            }
            self.skip_stmt_seps();
            if self.pos == pos_before {
                self.advance();
            }
        }
        let end = self
            .expect(TokenKind::BlockClose)
            .map_or_else(|| self.prev_span(), |t| t.span);

        EnumDecl {
            vis,
            name,
            generics,
            variants,
            methods,
            span: start.merge(end),
        }
    }

    fn parse_protocol_decl(&mut self, vis: Visibility, start: Span) -> ProtocolDecl {
        self.expect(TokenKind::KwProtocol);
        let name = self
            .expect_ident()
            .map_or_else(|| self.arena.intern("<error>"), |(s, _)| s);
        let generics = self.parse_generic_params();
        let super_protocols = if self.eat(TokenKind::LParen).is_some() {
            let list = self.parse_type_list(TokenKind::RParen);
            self.expect(TokenKind::RParen);
            list
        } else {
            Vec::new()
        };

        let _ = self.eat(TokenKind::Colon);
        let mut methods = Vec::new();
        if self.eat(TokenKind::BlockOpen).is_none() {
            let tok = self.peek();
            self.error(
                codes::E0101,
                tok.span,
                format!("expected block for protocol body, found `{}`", tok.kind),
            );
            return ProtocolDecl {
                vis,
                name,
                generics,
                super_protocols,
                methods,
                span: start.merge(tok.span),
            };
        }

        self.skip_stmt_seps();
        while !self.at(TokenKind::BlockClose) && !self.at_eof() {
            let pos_before = self.pos;
            let m_start = self.current_span();
            if self.eat(TokenKind::KwPass).is_some() {
                self.skip_stmt_seps();
                continue;
            }
            let m_vis = if self.eat(TokenKind::KwPub).is_some() {
                Visibility::Public
            } else {
                Visibility::Private
            };
            if self.at(TokenKind::KwDef) {
                methods.push(self.parse_fn_decl(m_vis, false, m_start));
            } else if self.at(TokenKind::KwAsync) {
                methods.push(self.parse_fn_decl(m_vis, true, m_start));
            } else {
                let tok = self.peek();
                self.error(
                    codes::E0100,
                    tok.span,
                    format!("expected protocol method, found `{}`", tok.kind),
                );
                self.sync_to_stmt_end();
            }
            self.skip_stmt_seps();
            if self.pos == pos_before {
                self.advance();
            }
        }
        let end = self
            .expect(TokenKind::BlockClose)
            .map_or_else(|| self.prev_span(), |t| t.span);

        ProtocolDecl {
            vis,
            name,
            generics,
            super_protocols,
            methods,
            span: start.merge(end),
        }
    }

    fn parse_impl_decl(&mut self, start: Span) -> ImplDecl {
        self.expect(TokenKind::KwImpl);
        let generics = self.parse_generic_params();
        let first_ty = self.parse_type();
        let (protocol, target) = if self.eat(TokenKind::KwFor).is_some() {
            (Some(first_ty), self.parse_type())
        } else {
            (None, first_ty)
        };

        let _ = self.eat(TokenKind::Colon);
        let mut methods = Vec::new();
        if self.eat(TokenKind::BlockOpen).is_none() {
            let tok = self.peek();
            self.error(
                codes::E0101,
                tok.span,
                format!("expected block for impl body, found `{}`", tok.kind),
            );
            return ImplDecl {
                generics,
                protocol,
                target,
                methods,
                span: start.merge(tok.span),
            };
        }

        self.skip_stmt_seps();
        while !self.at(TokenKind::BlockClose) && !self.at_eof() {
            let pos_before = self.pos;
            let m_start = self.current_span();
            if self.eat(TokenKind::KwPass).is_some() {
                self.skip_stmt_seps();
                continue;
            }
            let m_vis = if self.eat(TokenKind::KwPub).is_some() {
                Visibility::Public
            } else {
                Visibility::Private
            };
            if self.at(TokenKind::KwDef) {
                methods.push(self.parse_fn_decl(m_vis, false, m_start));
            } else if self.at(TokenKind::KwAsync) {
                methods.push(self.parse_fn_decl(m_vis, true, m_start));
            } else {
                let tok = self.peek();
                self.error(
                    codes::E0100,
                    tok.span,
                    format!("expected method in impl block, found `{}`", tok.kind),
                );
                self.sync_to_stmt_end();
            }
            self.skip_stmt_seps();
            if self.pos == pos_before {
                self.advance();
            }
        }
        let end = self
            .expect(TokenKind::BlockClose)
            .map_or_else(|| self.prev_span(), |t| t.span);

        ImplDecl {
            generics,
            protocol,
            target,
            methods,
            span: start.merge(end),
        }
    }

    fn parse_type_alias(&mut self, vis: Visibility, start: Span) -> TypeAliasDecl {
        self.expect(TokenKind::KwType);
        let name = self
            .expect_ident()
            .map_or_else(|| self.arena.intern("<error>"), |(s, _)| s);
        let generics = self.parse_generic_params();
        self.expect(TokenKind::Eq);
        let ty = self.parse_type();
        let end = self.arena.ty(ty).span;
        TypeAliasDecl {
            vis,
            name,
            generics,
            ty,
            span: start.merge(end),
        }
    }

    fn parse_const_decl(&mut self, vis: Visibility, start: Span) -> ConstDecl {
        self.expect(TokenKind::KwConst);
        let name = self
            .expect_ident()
            .map_or_else(|| self.arena.intern("<error>"), |(s, _)| s);
        let ty = if self.eat(TokenKind::Colon).is_some() {
            Some(self.parse_type())
        } else {
            None
        };
        self.expect(TokenKind::Eq);
        let value = self.parse_expr();
        let end = self.arena.expr(value).span;
        ConstDecl {
            vis,
            name,
            ty,
            value,
            span: start.merge(end),
        }
    }

    fn parse_module_path(&mut self) -> (Vec<Symbol>, Span) {
        let start = self.current_span();
        let mut path = Vec::new();
        let mut end = start;
        let first = self.expect_ident_or_path_kw();
        if let Some((seg, sp)) = first {
            path.push(seg);
            end = sp;
            while self.eat(TokenKind::Dot).is_some() {
                if let Some((next, nsp)) = self.expect_ident_or_path_kw() {
                    path.push(next);
                    end = nsp;
                } else {
                    break;
                }
            }
        }
        (path, start.merge(end))
    }

    fn parse_import_decl(&mut self) -> ImportDecl {
        let start = self.current_span();
        if self.eat(TokenKind::KwImport).is_some() {
            let (path, mut end) = self.parse_module_path();
            let alias = if self.eat(TokenKind::KwAs).is_some() {
                if let Some((sym, sp)) = self.expect_ident() {
                    end = sp;
                    Some(sym)
                } else {
                    None
                }
            } else {
                None
            };
            ImportDecl {
                kind: ImportKind::Module { path, alias },
                span: start.merge(end),
            }
        } else {
            self.expect(TokenKind::KwFrom);
            let (path, _) = self.parse_module_path();
            self.expect(TokenKind::KwImport);
            if let Some(star) = self.eat(TokenKind::Star) {
                return ImportDecl {
                    kind: ImportKind::From {
                        path,
                        items: Vec::new(),
                        wildcard: true,
                    },
                    span: start.merge(star.span),
                };
            }
            let mut items = Vec::new();
            let mut end = self.prev_span();
            loop {
                let pos_before = self.pos;
                let Some((name, i_start)) = self.expect_ident() else {
                    break;
                };
                let mut i_end = i_start;
                let alias = if self.eat(TokenKind::KwAs).is_some() {
                    if let Some((a, sp)) = self.expect_ident() {
                        i_end = sp;
                        Some(a)
                    } else {
                        None
                    }
                } else {
                    None
                };
                end = i_end;
                items.push(ImportItem {
                    name,
                    alias,
                    span: i_start.merge(i_end),
                });
                if self.eat(TokenKind::Comma).is_none() {
                    break;
                }
                if self.at_stmt_end() || self.pos == pos_before {
                    break;
                }
            }
            ImportDecl {
                kind: ImportKind::From {
                    path,
                    items,
                    wildcard: false,
                },
                span: start.merge(end),
            }
        }
    }
}
