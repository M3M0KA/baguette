//! Type expression parsing for Baguette v0.

use bag_ast::{TypeExpr, TypeId, TypeKind};
use bag_diag::codes;
use bag_token::TokenKind;

use crate::parser::Parser;

impl Parser<'_, '_, '_> {
    /// Parses a comma-separated list of types (allowing optional trailing comma).
    pub(crate) fn parse_type_list(&mut self, closing: TokenKind) -> Vec<TypeId> {
        let mut types = Vec::new();
        while !self.at(closing) && !self.at_eof() {
            let start_pos = self.pos;
            types.push(self.parse_type());
            if self.eat(TokenKind::Comma).is_none() {
                break;
            }
            if self.pos == start_pos {
                break;
            }
        }
        types
    }

    pub(crate) fn parse_stored_field_type(&mut self) -> TypeId {
        let prev = self.in_stored_field_type;
        self.in_stored_field_type = true;
        let ty = self.parse_type();
        self.in_stored_field_type = prev;
        ty
    }

    /// `TypeExpr = TypeAtom [ "?" ] ;`
    pub(crate) fn parse_type(&mut self) -> TypeId {
        let mut ty = self.parse_type_atom();
        while let Some(q) = self.eat(TokenKind::Question) {
            let span = self.arena.ty(ty).span.merge(q.span);
            ty = self.arena.alloc_type(TypeExpr {
                kind: TypeKind::Optional(ty),
                span,
            });
        }
        ty
    }

    fn parse_type_atom(&mut self) -> TypeId {
        let start = self.current_span();
        match self.peek_kind() {
            // `Self`
            TokenKind::KwSelfType => {
                let tok = self.advance();
                self.arena.alloc_type(TypeExpr {
                    kind: TypeKind::SelfType,
                    span: tok.span,
                })
            }
            // `[T]` list type
            TokenKind::LBracket => {
                self.advance();
                let elem = self.parse_type();
                let end = self
                    .expect(TokenKind::RBracket)
                    .map_or_else(|| self.prev_span(), |t| t.span);
                self.arena.alloc_type(TypeExpr {
                    kind: TypeKind::List(elem),
                    span: start.merge(end),
                })
            }
            // `{K: V}` dict type
            TokenKind::LBrace => {
                self.advance();
                let key = self.parse_type();
                self.expect(TokenKind::Colon);
                let value = self.parse_type();
                let end = self
                    .expect(TokenKind::RBrace)
                    .map_or_else(|| self.prev_span(), |t| t.span);
                self.arena.alloc_type(TypeExpr {
                    kind: TypeKind::Dict { key, value },
                    span: start.merge(end),
                })
            }
            // `()`, `(T)`, `(A, B)`, or function type `(A, B) -> R [raises E]`
            TokenKind::LParen => {
                self.advance();
                let mut elems = Vec::new();
                let mut had_comma = false;
                while !self.at(TokenKind::RParen) && !self.at_eof() {
                    let pos_before = self.pos;
                    elems.push(self.parse_type());
                    if self.eat(TokenKind::Comma).is_some() {
                        had_comma = true;
                    } else {
                        break;
                    }
                    if self.pos == pos_before {
                        break;
                    }
                }
                let rparen = self
                    .expect(TokenKind::RParen)
                    .map_or_else(|| self.prev_span(), |t| t.span);

                // Function type: `(A, B) -> R [raises E]`
                if self.eat(TokenKind::Arrow).is_some() {
                    let ret = self.parse_type();
                    let raises = if self.eat(TokenKind::KwRaises).is_some() {
                        Some(self.parse_type())
                    } else {
                        None
                    };
                    let end = raises
                        .map(|r| self.arena.ty(r).span)
                        .unwrap_or_else(|| self.arena.ty(ret).span);
                    return self.arena.alloc_type(TypeExpr {
                        kind: TypeKind::Fn {
                            params: elems,
                            ret: Some(ret),
                            raises,
                        },
                        span: start.merge(end),
                    });
                }

                let span = start.merge(rparen);
                let kind = if elems.is_empty() {
                    TypeKind::Unit
                } else if elems.len() == 1 && !had_comma {
                    return elems[0];
                } else {
                    TypeKind::Tuple(elems)
                };
                self.arena.alloc_type(TypeExpr { kind, span })
            }
            // `_`, contextual `box[T]`, `shared[T]`, or `ModulePath [ "[" TypeList "]" ]`
            TokenKind::Ident => {
                let first_tok = self.advance();
                let first_text = self.slice(first_tok.span);

                // `_` inference placeholder
                if first_text == "_" && !self.at(TokenKind::Dot) && !self.at(TokenKind::ColonColon)
                {
                    return self.arena.alloc_type(TypeExpr {
                        kind: TypeKind::Infer,
                        span: first_tok.span,
                    });
                }

                // Contextual `box[T]`
                if first_text == "box" && self.at(TokenKind::LBracket) {
                    self.advance();
                    let inner = self.parse_type();
                    let end = self
                        .expect(TokenKind::RBracket)
                        .map_or_else(|| self.prev_span(), |t| t.span);
                    return self.arena.alloc_type(TypeExpr {
                        kind: TypeKind::Box(inner),
                        span: start.merge(end),
                    });
                }

                // Contextual `shared[T]`
                if first_text == "shared" && self.at(TokenKind::LBracket) {
                    self.advance();
                    let inner = self.parse_type();
                    let end = self
                        .expect(TokenKind::RBracket)
                        .map_or_else(|| self.prev_span(), |t| t.span);
                    return self.arena.alloc_type(TypeExpr {
                        kind: TypeKind::Shared(inner),
                        span: start.merge(end),
                    });
                }

                let mut path = vec![self.arena.intern(first_text)];
                let mut end = first_tok.span;
                while self.eat(TokenKind::Dot).is_some()
                    || self.eat(TokenKind::ColonColon).is_some()
                {
                    if let Some((seg, sp)) = self.expect_ident_or_path_kw() {
                        path.push(seg);
                        end = sp;
                    } else {
                        break;
                    }
                }

                let args = if self.eat(TokenKind::LBracket).is_some() {
                    let list = self.parse_type_list(TokenKind::RBracket);
                    end = self
                        .expect(TokenKind::RBracket)
                        .map_or_else(|| self.prev_span(), |t| t.span);
                    list
                } else {
                    Vec::new()
                };

                self.arena.alloc_type(TypeExpr {
                    kind: TypeKind::Named { path, args },
                    span: start.merge(end),
                })
            }
            TokenKind::Amp => {
                let amp = self.advance();
                if self.peek_kind() == TokenKind::Ident && self.slice(self.peek().span) == "mut" {
                    self.advance();
                }
                let inner = self.parse_type();
                let span = amp.span.merge(self.arena.ty(inner).span);
                if self.in_stored_field_type {
                    self.error(
                        codes::E0307,
                        span,
                        "stored borrowed reference in struct or enum field is not supported in Baguette v1",
                    );
                } else {
                    self.error(
                        codes::E0103,
                        amp.span,
                        "explicit `&T` reference types are not part of Baguette syntax; borrows are inferred automatically",
                    );
                }
                self.arena.alloc_type(TypeExpr {
                    kind: TypeKind::Error,
                    span,
                })
            }
            _ => {
                let tok = self.peek();
                self.error(
                    codes::E0103,
                    tok.span,
                    format!("expected type, found `{}`", tok.kind),
                );
                self.arena.alloc_type(TypeExpr {
                    kind: TypeKind::Error,
                    span: tok.span,
                })
            }
        }
    }
}
