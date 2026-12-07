//! Pattern parsing for `match`, `for`, and `let` bindings.

use bag_ast::{Expr, ExprKind, FieldPattern, Literal, Pattern, PatternId, PatternKind};
use bag_diag::codes;
use bag_token::TokenKind;

use crate::parser::Parser;

impl Parser<'_, '_, '_> {
    /// `Pattern = OrPattern ;`
    pub(crate) fn parse_pattern(&mut self) -> PatternId {
        let first = self.parse_pattern_atom();
        if !self.at(TokenKind::Pipe) {
            return first;
        }
        let start = self.arena.pattern(first).span;
        let mut alts = vec![first];
        while self.eat(TokenKind::Pipe).is_some() {
            alts.push(self.parse_pattern_atom());
        }
        let end = self.arena.pattern(*alts.last().unwrap()).span;
        self.arena.alloc_pattern(Pattern {
            kind: PatternKind::Or(alts),
            span: start.merge(end),
        })
    }

    fn parse_pattern_atom(&mut self) -> PatternId {
        let start = self.current_span();
        match self.peek_kind() {
            // Tuple or grouped pattern
            TokenKind::LParen => {
                self.advance();
                let mut pats = Vec::new();
                let mut had_comma = false;
                while !self.at(TokenKind::RParen) && !self.at_eof() {
                    let pos_before = self.pos;
                    pats.push(self.parse_pattern());
                    if self.eat(TokenKind::Comma).is_some() {
                        had_comma = true;
                    } else {
                        break;
                    }
                    if self.pos == pos_before {
                        break;
                    }
                }
                let end = self
                    .expect(TokenKind::RParen)
                    .map_or_else(|| self.prev_span(), |t| t.span);
                if pats.len() == 1 && !had_comma {
                    return pats[0];
                }
                self.arena.alloc_pattern(Pattern {
                    kind: PatternKind::Tuple(pats),
                    span: start.merge(end),
                })
            }
            // Literal (or range starting with a literal)
            TokenKind::IntLit
            | TokenKind::FloatLit
            | TokenKind::StringLit
            | TokenKind::RawStringLit
            | TokenKind::CharLit
            | TokenKind::KwTrue
            | TokenKind::KwFalse
            | TokenKind::KwNone => {
                let (lit, sp) = self.parse_literal_value();
                if self.at(TokenKind::DotDot) || self.at(TokenKind::DotDotEq) {
                    let start_expr = self.arena.alloc_expr(Expr {
                        kind: ExprKind::Literal(lit),
                        span: sp,
                    });
                    return self.parse_range_pattern_tail(Some(start_expr), sp);
                }
                self.arena.alloc_pattern(Pattern {
                    kind: PatternKind::Literal(lit),
                    span: sp,
                })
            }
            // Negative numeric literal (or range starting with negative literal)
            TokenKind::Minus
                if matches!(
                    self.peek_nth_kind(1),
                    TokenKind::IntLit | TokenKind::FloatLit
                ) =>
            {
                let minus_tok = self.advance();
                let (lit, lit_sp) = self.parse_literal_value();
                let merged = minus_tok.span.merge(lit_sp);
                let neg_text = self.slice(merged);
                let neg_sym = self.arena.intern(neg_text);
                let neg_lit = match lit {
                    Literal::Int(_) => Literal::Int(neg_sym),
                    Literal::Float(_) => Literal::Float(neg_sym),
                    other => other,
                };
                if self.at(TokenKind::DotDot) || self.at(TokenKind::DotDotEq) {
                    let start_expr = self.arena.alloc_expr(Expr {
                        kind: ExprKind::Literal(neg_lit),
                        span: merged,
                    });
                    return self.parse_range_pattern_tail(Some(start_expr), merged);
                }
                self.arena.alloc_pattern(Pattern {
                    kind: PatternKind::Literal(neg_lit),
                    span: merged,
                })
            }
            // Open-start range pattern `..10` or `..=10`
            TokenKind::DotDot | TokenKind::DotDotEq => self.parse_range_pattern_tail(None, start),
            // Wildcard `_`, identifier, path, or variant pattern `Circle(r)` / `Point(x: px, ..)`
            TokenKind::Ident => {
                let first_tok = self.advance();
                let first_text = self.slice(first_tok.span);
                if first_text == "_"
                    && !self.at(TokenKind::Dot)
                    && !self.at(TokenKind::ColonColon)
                    && !self.at(TokenKind::LParen)
                {
                    return self.arena.alloc_pattern(Pattern {
                        kind: PatternKind::Wildcard,
                        span: first_tok.span,
                    });
                }

                let first_sym = self.arena.intern(first_text);
                let mut path = vec![first_sym];
                let mut end = first_tok.span;
                while self.eat(TokenKind::Dot).is_some()
                    || self.eat(TokenKind::ColonColon).is_some()
                {
                    if let Some((seg, sp)) = self.expect_ident() {
                        path.push(seg);
                        end = sp;
                    } else {
                        break;
                    }
                }

                // Variant / struct pattern with parenthesized fields
                if self.eat(TokenKind::LParen).is_some() {
                    let mut fields = Vec::new();
                    let mut has_rest = false;
                    while !self.at(TokenKind::RParen) && !self.at_eof() {
                        let pos_before = self.pos;
                        if self.eat(TokenKind::DotDot).is_some() {
                            has_rest = true;
                            let _ = self.eat(TokenKind::Comma);
                            break;
                        }
                        let f_start = self.current_span();
                        let (name, pattern) = if self.at(TokenKind::Ident)
                            && self.peek_nth_kind(1) == TokenKind::Colon
                        {
                            let id_tok = self.advance();
                            let sym = self.intern_span(id_tok.span);
                            self.advance(); // consume `:`
                            let pat = self.parse_pattern();
                            (Some(sym), pat)
                        } else {
                            (None, self.parse_pattern())
                        };
                        let f_end = self.arena.pattern(pattern).span;
                        fields.push(FieldPattern {
                            name,
                            pattern,
                            span: f_start.merge(f_end),
                        });
                        if self.eat(TokenKind::Comma).is_none() {
                            break;
                        }
                        if self.pos == pos_before {
                            break;
                        }
                    }
                    end = self
                        .expect(TokenKind::RParen)
                        .map_or_else(|| self.prev_span(), |t| t.span);
                    return self.arena.alloc_pattern(Pattern {
                        kind: PatternKind::Variant {
                            path,
                            fields,
                            has_rest,
                        },
                        span: start.merge(end),
                    });
                }

                // Range pattern starting with an identifier/path: `LOW..HIGH`
                if self.at(TokenKind::DotDot) || self.at(TokenKind::DotDotEq) {
                    let start_expr = if path.len() == 1 {
                        self.arena.alloc_expr(Expr {
                            kind: ExprKind::Ident(path[0]),
                            span: start.merge(end),
                        })
                    } else {
                        self.arena.alloc_expr(Expr {
                            kind: ExprKind::Path(path),
                            span: start.merge(end),
                        })
                    };
                    return self.parse_range_pattern_tail(Some(start_expr), start.merge(end));
                }

                if path.len() == 1 {
                    self.arena.alloc_pattern(Pattern {
                        kind: PatternKind::Ident(path[0]),
                        span: first_tok.span,
                    })
                } else {
                    self.arena.alloc_pattern(Pattern {
                        kind: PatternKind::Variant {
                            path,
                            fields: Vec::new(),
                            has_rest: false,
                        },
                        span: start.merge(end),
                    })
                }
            }
            _ => {
                let tok = self.peek();
                self.error(
                    codes::E0104,
                    tok.span,
                    format!("expected pattern, found `{}`", tok.kind),
                );
                self.arena.alloc_pattern(Pattern {
                    kind: PatternKind::Error,
                    span: tok.span,
                })
            }
        }
    }

    fn parse_range_pattern_tail(
        &mut self,
        start_expr: Option<bag_ast::ExprId>,
        start_span: bag_span::Span,
    ) -> PatternId {
        let op_tok = self.advance();
        let inclusive = op_tok.kind == TokenKind::DotDotEq;
        let (end_expr, end_span) = if matches!(
            self.peek_kind(),
            TokenKind::IntLit
                | TokenKind::FloatLit
                | TokenKind::CharLit
                | TokenKind::Minus
                | TokenKind::Ident
        ) {
            let e = self.parse_range_bound_expr();
            let sp = self.arena.expr(e).span;
            (Some(e), sp)
        } else {
            (None, op_tok.span)
        };
        self.arena.alloc_pattern(Pattern {
            kind: PatternKind::Range {
                start: start_expr,
                end: end_expr,
                inclusive,
            },
            span: start_span.merge(end_span),
        })
    }

    fn parse_range_bound_expr(&mut self) -> bag_ast::ExprId {
        let start = self.current_span();
        match self.peek_kind() {
            TokenKind::IntLit | TokenKind::FloatLit | TokenKind::CharLit => {
                let (lit, sp) = self.parse_literal_value();
                self.arena.alloc_expr(Expr {
                    kind: ExprKind::Literal(lit),
                    span: sp,
                })
            }
            TokenKind::Minus => {
                let minus = self.advance();
                let (lit, sp) = self.parse_literal_value();
                let merged = minus.span.merge(sp);
                let sym = self.arena.intern(self.slice(merged));
                let neg_lit = match lit {
                    Literal::Int(_) => Literal::Int(sym),
                    Literal::Float(_) => Literal::Float(sym),
                    other => other,
                };
                self.arena.alloc_expr(Expr {
                    kind: ExprKind::Literal(neg_lit),
                    span: merged,
                })
            }
            TokenKind::Ident => {
                let first = self.advance();
                let mut path = vec![self.intern_span(first.span)];
                let mut end = first.span;
                while self.eat(TokenKind::Dot).is_some()
                    || self.eat(TokenKind::ColonColon).is_some()
                {
                    if let Some((seg, sp)) = self.expect_ident() {
                        path.push(seg);
                        end = sp;
                    } else {
                        break;
                    }
                }
                let kind = if path.len() == 1 {
                    ExprKind::Ident(path[0])
                } else {
                    ExprKind::Path(path)
                };
                self.arena.alloc_expr(Expr {
                    kind,
                    span: start.merge(end),
                })
            }
            _ => {
                let tok = self.peek();
                self.error(codes::E0102, tok.span, "expected range bound expression");
                self.arena.alloc_expr(Expr {
                    kind: ExprKind::Error,
                    span: tok.span,
                })
            }
        }
    }
}
