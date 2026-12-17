//! Pratt expression parser for Baguette v0.

use bag_ast::{
    BinaryOp, Block, CallArg, CompClause, Expr, ExprId, ExprKind, FStringSegment, Literal,
    MatchArm, Param, UnaryOp,
};
use bag_diag::codes;
use bag_span::Span;
use bag_token::TokenKind;

use crate::parser::Parser;

impl Parser<'_, '_, '_> {
    /// Parses a full expression, including Python-style ternary `then_expr if cond else else_expr`.
    pub(crate) fn parse_expr(&mut self) -> ExprId {
        let expr = self.parse_expr_bp(0);
        if self.at(TokenKind::KwIf) {
            self.advance();
            let cond = self.parse_expr_bp(0);
            self.expect(TokenKind::KwElse);
            let else_expr = self.parse_expr();
            let span = self
                .arena
                .expr(expr)
                .span
                .merge(self.arena.expr(else_expr).span);
            return self.arena.alloc_expr(Expr {
                kind: ExprKind::IfExpr {
                    cond,
                    then_expr: expr,
                    else_expr,
                },
                span,
            });
        }
        expr
    }

    /// Pratt loop with minimum binding power `min_bp`.
    pub(crate) fn parse_expr_bp(&mut self, min_bp: u8) -> ExprId {
        let mut lhs = self.parse_prefix();

        loop {
            // `as TypeExpr` cast (lbp = 28)
            if self.allow_as_cast && self.at(TokenKind::KwAs) {
                let lbp = 28;
                if lbp < min_bp {
                    break;
                }
                self.advance();
                let ty = self.parse_type();
                let span = self.arena.expr(lhs).span.merge(self.arena.ty(ty).span);
                lhs = self.arena.alloc_expr(Expr {
                    kind: ExprKind::Cast { expr: lhs, ty },
                    span,
                });
                continue;
            }

            // Range `..` / `..=` (lbp = 10, rbp = 11)
            if matches!(self.peek_kind(), TokenKind::DotDot | TokenKind::DotDotEq) {
                let lbp = 10;
                if lbp < min_bp {
                    break;
                }
                let op_tok = self.advance();
                let inclusive = op_tok.kind == TokenKind::DotDotEq;
                let (end, end_span) = if self.can_start_expr() {
                    let rhs = self.parse_expr_bp(11);
                    let sp = self.arena.expr(rhs).span;
                    (Some(rhs), sp)
                } else {
                    (None, op_tok.span)
                };
                let span = self.arena.expr(lhs).span.merge(end_span);
                lhs = self.arena.alloc_expr(Expr {
                    kind: ExprKind::Range {
                        start: Some(lhs),
                        end,
                        inclusive,
                    },
                    span,
                });
                continue;
            }

            // Standard binary operators (including two-token `is not` and `not in`)
            let Some((op, lbp, rbp, consume_two)) = self.peek_infix_op() else {
                break;
            };
            if lbp < min_bp {
                break;
            }
            self.advance();
            if consume_two {
                self.advance();
            }
            let rhs = self.parse_expr_bp(rbp);
            let span = self.arena.expr(lhs).span.merge(self.arena.expr(rhs).span);
            lhs = self.arena.alloc_expr(Expr {
                kind: ExprKind::Binary { op, lhs, rhs },
                span,
            });
        }

        lhs
    }

    fn peek_infix_op(&self) -> Option<(BinaryOp, u8, u8, bool)> {
        let res = match self.peek_kind() {
            TokenKind::KwOr => (BinaryOp::Or, 2, 3, false),
            TokenKind::KwAnd => (BinaryOp::And, 4, 5, false),
            TokenKind::EqEq => (BinaryOp::Eq, 8, 9, false),
            TokenKind::BangEq => (BinaryOp::Ne, 8, 9, false),
            TokenKind::Lt => (BinaryOp::Lt, 8, 9, false),
            TokenKind::LtEq => (BinaryOp::Le, 8, 9, false),
            TokenKind::Gt => (BinaryOp::Gt, 8, 9, false),
            TokenKind::GtEq => (BinaryOp::Ge, 8, 9, false),
            TokenKind::KwIs => {
                if self.peek_nth_kind(1) == TokenKind::KwNot {
                    (BinaryOp::IsNot, 8, 9, true)
                } else {
                    (BinaryOp::Is, 8, 9, false)
                }
            }
            TokenKind::KwIn => (BinaryOp::In, 8, 9, false),
            TokenKind::KwNot if self.peek_nth_kind(1) == TokenKind::KwIn => {
                (BinaryOp::NotIn, 8, 9, true)
            }
            TokenKind::Pipe => (BinaryOp::BitOr, 12, 13, false),
            TokenKind::Caret => (BinaryOp::BitXor, 14, 15, false),
            TokenKind::Amp => (BinaryOp::BitAnd, 16, 17, false),
            TokenKind::Shl => (BinaryOp::Shl, 18, 19, false),
            TokenKind::Shr => (BinaryOp::Shr, 18, 19, false),
            TokenKind::Plus => (BinaryOp::Add, 20, 21, false),
            TokenKind::Minus => (BinaryOp::Sub, 20, 21, false),
            TokenKind::Star => (BinaryOp::Mul, 22, 23, false),
            TokenKind::Slash => (BinaryOp::Div, 22, 23, false),
            TokenKind::SlashSlash => (BinaryOp::FloorDiv, 22, 23, false),
            TokenKind::Percent => (BinaryOp::Mod, 22, 23, false),
            // Right-associative `**`: binds tighter than unary on LHS (26 > 25),
            // and allows unary on RHS (rbp = 25).
            TokenKind::StarStar => (BinaryOp::Pow, 26, 25, false),
            _ => return None,
        };
        Some(res)
    }

    fn parse_prefix(&mut self) -> ExprId {
        match self.peek_kind() {
            TokenKind::KwAwait => {
                let op_tok = self.advance();
                let operand = self.parse_expr_bp(29);
                let span = op_tok.span.merge(self.arena.expr(operand).span);
                self.arena.alloc_expr(Expr {
                    kind: ExprKind::Await { expr: operand },
                    span,
                })
            }
            TokenKind::KwNot => {
                let op_tok = self.advance();
                let operand = self.parse_expr_bp(6);
                let span = op_tok.span.merge(self.arena.expr(operand).span);
                self.arena.alloc_expr(Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::Not,
                        operand,
                    },
                    span,
                })
            }
            TokenKind::Minus => {
                let op_tok = self.advance();
                let operand = self.parse_expr_bp(25);
                let span = op_tok.span.merge(self.arena.expr(operand).span);
                self.arena.alloc_expr(Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::Neg,
                        operand,
                    },
                    span,
                })
            }
            TokenKind::Plus => {
                let op_tok = self.advance();
                let operand = self.parse_expr_bp(25);
                let span = op_tok.span.merge(self.arena.expr(operand).span);
                self.arena.alloc_expr(Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::Pos,
                        operand,
                    },
                    span,
                })
            }
            TokenKind::Tilde => {
                let op_tok = self.advance();
                let operand = self.parse_expr_bp(25);
                let span = op_tok.span.merge(self.arena.expr(operand).span);
                self.arena.alloc_expr(Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::BitNot,
                        operand,
                    },
                    span,
                })
            }
            TokenKind::DotDot | TokenKind::DotDotEq => {
                let op_tok = self.advance();
                let inclusive = op_tok.kind == TokenKind::DotDotEq;
                let (end, end_span) = if self.can_start_expr() {
                    let rhs = self.parse_expr_bp(11);
                    let sp = self.arena.expr(rhs).span;
                    (Some(rhs), sp)
                } else {
                    (None, op_tok.span)
                };
                self.arena.alloc_expr(Expr {
                    kind: ExprKind::Range {
                        start: None,
                        end,
                        inclusive,
                    },
                    span: op_tok.span.merge(end_span),
                })
            }
            _ => {
                let primary = self.parse_primary();
                self.parse_postfix(primary)
            }
        }
    }

    fn parse_postfix(&mut self, mut expr: ExprId) -> ExprId {
        loop {
            match self.peek_kind() {
                // Direct call: `callee(args...)`
                TokenKind::LParen => {
                    let (args, end) = self.parse_call_args();
                    let span = self.arena.expr(expr).span.merge(end);
                    expr = self.arena.alloc_expr(Expr {
                        kind: ExprKind::Call {
                            callee: expr,
                            type_args: Vec::new(),
                            args,
                        },
                        span,
                    });
                }
                // Field access: `obj.field` (also accepts `std.async` module paths)
                TokenKind::Dot => {
                    self.advance();
                    if let Some((field, sp)) = self.expect_ident_or_path_kw() {
                        let span = self.arena.expr(expr).span.merge(sp);
                        expr = self.arena.alloc_expr(Expr {
                            kind: ExprKind::Field {
                                object: expr,
                                field,
                            },
                            span,
                        });
                    } else {
                        break;
                    }
                }
                // Try propagation: `expr?`
                TokenKind::Question => {
                    let q = self.advance();
                    let span = self.arena.expr(expr).span.merge(q.span);
                    expr = self.arena.alloc_expr(Expr {
                        kind: ExprKind::TryPropagate(expr),
                        span,
                    });
                }
                // Generic call `callee[T, U](args...)` OR generic static method `Type[T].method(args...)`
                // OR index/slice `obj[idx]` / `obj[a:b:c]`
                TokenKind::LBracket => {
                    if self.is_generic_call_ahead() {
                        self.advance(); // consume `[`
                        let type_args = self.parse_type_list(TokenKind::RBracket);
                        self.expect(TokenKind::RBracket);
                        let (args, end) = self.parse_call_args();
                        let span = self.arena.expr(expr).span.merge(end);
                        expr = self.arena.alloc_expr(Expr {
                            kind: ExprKind::Call {
                                callee: expr,
                                type_args,
                                args,
                            },
                            span,
                        });
                    } else if self.is_type_name_expr(expr) && self.is_generic_static_method_ahead()
                    {
                        self.advance(); // consume `[`
                        let type_args = self.parse_type_list(TokenKind::RBracket);
                        self.expect(TokenKind::RBracket);
                        self.expect(TokenKind::Dot);
                        if let Some((method, msp)) = self.expect_ident() {
                            let field_span = self.arena.expr(expr).span.merge(msp);
                            let callee = self.arena.alloc_expr(Expr {
                                kind: ExprKind::Field {
                                    object: expr,
                                    field: method,
                                },
                                span: field_span,
                            });
                            let (args, end) = self.parse_call_args();
                            let span = self.arena.expr(expr).span.merge(end);
                            expr = self.arena.alloc_expr(Expr {
                                kind: ExprKind::Call {
                                    callee,
                                    type_args,
                                    args,
                                },
                                span,
                            });
                        }
                    } else {
                        expr = self.parse_index_or_slice(expr);
                    }
                }
                _ => break,
            }
        }
        expr
    }

    /// Returns `true` if `expr` ends with a PascalCase identifier (`Set`, `std.collections.Set`),
    /// distinguishing `Set[int].new()` from value indexing `arr[i].len()`.
    fn is_type_name_expr(&self, expr: ExprId) -> bool {
        let sym = match &self.arena.expr(expr).kind {
            ExprKind::Ident(s) => Some(*s),
            ExprKind::Field { field, .. } => Some(*field),
            ExprKind::Path(segs) => segs.last().copied(),
            _ => None,
        };
        sym.is_some_and(|s| {
            self.arena
                .resolve(s)
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_uppercase())
        })
    }

    /// Lookahead for `Type[T, U].method(args)` generic static constructor syntax.
    fn is_generic_static_method_ahead(&self) -> bool {
        if !self.at(TokenKind::LBracket) || self.peek_nth_kind(1) == TokenKind::RBracket {
            return false;
        }
        let mut depth_bracket = 0usize;
        let mut depth_paren = 0usize;
        let mut depth_brace = 0usize;
        let mut i = 0usize;
        loop {
            match self.peek_nth_kind(i) {
                TokenKind::Eof => return false,
                TokenKind::LBracket => depth_bracket += 1,
                TokenKind::RBracket => {
                    depth_bracket -= 1;
                    if depth_bracket == 0 {
                        return self.peek_nth_kind(i + 1) == TokenKind::Dot
                            && self.peek_nth_kind(i + 2) == TokenKind::Ident
                            && self.peek_nth_kind(i + 3) == TokenKind::LParen;
                    }
                }
                TokenKind::LParen => depth_paren += 1,
                TokenKind::RParen => depth_paren = depth_paren.saturating_sub(1),
                TokenKind::LBrace => depth_brace += 1,
                TokenKind::RBrace => depth_brace = depth_brace.saturating_sub(1),
                TokenKind::IntLit
                | TokenKind::FloatLit
                | TokenKind::StringLit
                | TokenKind::RawStringLit
                | TokenKind::CharLit
                | TokenKind::KwTrue
                | TokenKind::KwFalse
                | TokenKind::KwNone
                | TokenKind::Plus
                | TokenKind::Minus
                | TokenKind::Star
                | TokenKind::Slash
                | TokenKind::Eq
                | TokenKind::EqEq
                | TokenKind::BangEq
                | TokenKind::Colon
                    if depth_bracket == 1 && depth_paren == 0 && depth_brace == 0 =>
                {
                    return false;
                }
                _ => {}
            }
            i += 1;
        }
    }

    /// Lookahead to distinguish `foo[T, U](args)` from `arr[i]` or `arr[0](args)`.
    fn is_generic_call_ahead(&self) -> bool {
        if !self.at(TokenKind::LBracket) {
            return false;
        }
        // Empty `[]` is never a generic type arg list.
        if self.peek_nth_kind(1) == TokenKind::RBracket {
            return false;
        }
        let mut depth_bracket = 0usize;
        let mut depth_paren = 0usize;
        let mut depth_brace = 0usize;
        let mut i = 0usize;
        loop {
            let kind = self.peek_nth_kind(i);
            match kind {
                TokenKind::Eof => return false,
                TokenKind::LBracket => depth_bracket += 1,
                TokenKind::RBracket => {
                    depth_bracket -= 1;
                    if depth_bracket == 0 {
                        return self.peek_nth_kind(i + 1) == TokenKind::LParen;
                    }
                }
                TokenKind::LParen => depth_paren += 1,
                TokenKind::RParen => depth_paren = depth_paren.saturating_sub(1),
                TokenKind::LBrace => depth_brace += 1,
                TokenKind::RBrace => depth_brace = depth_brace.saturating_sub(1),
                // Literals or expression-only operators at top level inside `[...]` indicate indexing.
                TokenKind::IntLit
                | TokenKind::FloatLit
                | TokenKind::StringLit
                | TokenKind::RawStringLit
                | TokenKind::CharLit
                | TokenKind::KwTrue
                | TokenKind::KwFalse
                | TokenKind::KwNone
                | TokenKind::Plus
                | TokenKind::Minus
                | TokenKind::Star
                | TokenKind::Slash
                | TokenKind::Eq
                | TokenKind::EqEq
                | TokenKind::BangEq
                    if depth_bracket == 1 && depth_paren == 0 && depth_brace == 0 =>
                {
                    return false;
                }
                // Slice `:` at top level inside `[...]` (outside `{K: V}`) is definitely a slice.
                TokenKind::Colon if depth_bracket == 1 && depth_paren == 0 && depth_brace == 0 => {
                    return false;
                }
                _ => {}
            }
            i += 1;
        }
    }

    fn parse_call_args(&mut self) -> (Vec<CallArg>, Span) {
        self.expect(TokenKind::LParen);
        let mut args = Vec::new();
        while !self.at(TokenKind::RParen) && !self.at_eof() {
            let pos_before = self.pos;
            let arg_start = self.current_span();
            let (name, value) =
                if self.at(TokenKind::Ident) && self.peek_nth_kind(1) == TokenKind::Eq {
                    let id = self.advance();
                    let sym = self.intern_span(id.span);
                    self.advance(); // consume `=`
                    (Some(sym), self.parse_expr())
                } else {
                    (None, self.parse_expr())
                };
            let arg_end = self.arena.expr(value).span;
            args.push(CallArg {
                name,
                value,
                span: arg_start.merge(arg_end),
            });
            if self.eat(TokenKind::Comma).is_none() {
                break;
            }
            if self.pos == pos_before {
                break;
            }
        }
        let end = self
            .expect(TokenKind::RParen)
            .map_or_else(|| self.prev_span(), |t| t.span);
        (args, end)
    }

    fn parse_index_or_slice(&mut self, object: ExprId) -> ExprId {
        self.advance(); // consume `[`
        let obj_span = self.arena.expr(object).span;

        // Leading `:` -> slice with `start = None`
        if self.eat(TokenKind::Colon).is_some() {
            let end_expr = if !self.at(TokenKind::Colon) && !self.at(TokenKind::RBracket) {
                Some(self.parse_expr())
            } else {
                None
            };
            let step = if self.eat(TokenKind::Colon).is_some() && !self.at(TokenKind::RBracket) {
                Some(self.parse_expr())
            } else {
                None
            };
            let rbracket = self
                .expect(TokenKind::RBracket)
                .map_or_else(|| self.prev_span(), |t| t.span);
            return self.arena.alloc_expr(Expr {
                kind: ExprKind::Slice {
                    object,
                    start: None,
                    end: end_expr,
                    step,
                },
                span: obj_span.merge(rbracket),
            });
        }

        let first = self.parse_expr();
        if self.eat(TokenKind::Colon).is_some() {
            let end_expr = if !self.at(TokenKind::Colon) && !self.at(TokenKind::RBracket) {
                Some(self.parse_expr())
            } else {
                None
            };
            let step = if self.eat(TokenKind::Colon).is_some() && !self.at(TokenKind::RBracket) {
                Some(self.parse_expr())
            } else {
                None
            };
            let rbracket = self
                .expect(TokenKind::RBracket)
                .map_or_else(|| self.prev_span(), |t| t.span);
            return self.arena.alloc_expr(Expr {
                kind: ExprKind::Slice {
                    object,
                    start: Some(first),
                    end: end_expr,
                    step,
                },
                span: obj_span.merge(rbracket),
            });
        }

        let rbracket = self
            .expect(TokenKind::RBracket)
            .map_or_else(|| self.prev_span(), |t| t.span);
        self.arena.alloc_expr(Expr {
            kind: ExprKind::Index {
                object,
                index: first,
            },
            span: obj_span.merge(rbracket),
        })
    }

    fn parse_primary(&mut self) -> ExprId {
        let start = self.current_span();
        match self.peek_kind() {
            TokenKind::IntLit
            | TokenKind::FloatLit
            | TokenKind::StringLit
            | TokenKind::RawStringLit
            | TokenKind::CharLit
            | TokenKind::KwTrue
            | TokenKind::KwFalse
            | TokenKind::KwNone => {
                let (lit, sp) = self.parse_literal_value();
                self.arena.alloc_expr(Expr {
                    kind: ExprKind::Literal(lit),
                    span: sp,
                })
            }
            TokenKind::FStringStart => self.parse_fstring(),
            TokenKind::KwSelf => {
                let tok = self.advance();
                self.arena.alloc_expr(Expr {
                    kind: ExprKind::SelfExpr,
                    span: tok.span,
                })
            }
            TokenKind::Ident => {
                // `fn(x) => expr` or `fn(x: int) -> int => expr` closure syntax
                if self.is_fn_lambda_ahead() {
                    return self.parse_fn_lambda();
                }
                let first = self.advance();
                let first_sym = self.intern_span(first.span);
                if self.at(TokenKind::ColonColon) {
                    let mut path = vec![first_sym];
                    let mut end = first.span;
                    while self.eat(TokenKind::ColonColon).is_some() {
                        if let Some((seg, sp)) = self.expect_ident() {
                            path.push(seg);
                            end = sp;
                        } else {
                            break;
                        }
                    }
                    self.arena.alloc_expr(Expr {
                        kind: ExprKind::Path(path),
                        span: start.merge(end),
                    })
                } else {
                    self.arena.alloc_expr(Expr {
                        kind: ExprKind::Ident(first_sym),
                        span: first.span,
                    })
                }
            }
            TokenKind::Pipe => self.parse_pipe_lambda(),
            TokenKind::LParen => self.parse_paren_or_tuple(),
            TokenKind::LBracket => self.parse_list_or_comp(),
            TokenKind::LBrace => self.parse_dict_or_comp(),
            TokenKind::KwSpawn => {
                self.advance();
                let body = self.parse_block();
                let span = start.merge(body.span);
                self.arena.alloc_expr(Expr {
                    kind: ExprKind::Spawn(body),
                    span,
                })
            }
            TokenKind::KwUnsafe => {
                self.advance();
                let body = self.parse_block();
                let span = start.merge(body.span);
                self.arena.alloc_expr(Expr {
                    kind: ExprKind::Unsafe(body),
                    span,
                })
            }
            TokenKind::KwRust => {
                if self.peek_nth_kind(1) == TokenKind::Dot {
                    let tok = self.advance();
                    let sym = self.arena.intern("rust");
                    self.arena.alloc_expr(Expr {
                        kind: ExprKind::Ident(sym),
                        span: tok.span,
                    })
                } else {
                    let (code, span) = self.parse_inline_rust_code();
                    self.arena.alloc_expr(Expr {
                        kind: ExprKind::InlineRust(code),
                        span,
                    })
                }
            }
            TokenKind::KwMatch => self.parse_match_expr(),
            _ => {
                let tok = self.peek();
                self.error(
                    codes::E0102,
                    tok.span,
                    format!("expected expression, found `{}`", tok.kind),
                );
                self.arena.alloc_expr(Expr {
                    kind: ExprKind::Error,
                    span: tok.span,
                })
            }
        }
    }

    pub(crate) fn parse_literal_value(&mut self) -> (Literal, Span) {
        let tok = self.advance();
        let lit = match tok.kind {
            TokenKind::IntLit => Literal::Int(self.intern_span(tok.span)),
            TokenKind::FloatLit => Literal::Float(self.intern_span(tok.span)),
            TokenKind::StringLit => {
                let decoded = decode_string_lit(self.slice(tok.span));
                Literal::Str(self.arena.intern(&decoded))
            }
            TokenKind::RawStringLit => {
                let decoded = decode_raw_string_lit(self.slice(tok.span), false);
                Literal::Str(self.arena.intern(&decoded))
            }
            TokenKind::CharLit => {
                let raw = self.slice(tok.span);
                Literal::Char(decode_char_lit(raw))
            }
            TokenKind::KwTrue => Literal::Bool(true),
            TokenKind::KwFalse => Literal::Bool(false),
            TokenKind::KwNone => Literal::None,
            _ => Literal::None,
        };
        (lit, tok.span)
    }

    fn parse_fstring(&mut self) -> ExprId {
        let start_tok = self.advance(); // FStringStart
        let start = start_tok.span;
        let is_raw = self.slice(start).contains('r');
        let mut segments = Vec::new();
        while !self.at(TokenKind::FStringEnd) && !self.at_eof() {
            match self.peek_kind() {
                TokenKind::FStringText => {
                    let tok = self.advance();
                    let decoded = decode_fstring_text(self.slice(tok.span), is_raw);
                    segments.push(FStringSegment::Literal(self.arena.intern(&decoded)));
                }
                TokenKind::FStringExprStart => {
                    self.advance();
                    let expr = self.parse_expr();
                    let format_spec = if self.at(TokenKind::FStringFormatSpec) {
                        let tok = self.advance();
                        let raw = self.slice(tok.span);
                        let spec = raw.strip_prefix(':').unwrap_or(raw);
                        Some(self.arena.intern(spec))
                    } else {
                        None
                    };
                    self.expect(TokenKind::FStringExprEnd);
                    segments.push(FStringSegment::Expr { expr, format_spec });
                }
                _ => {
                    let tok = self.advance();
                    self.error(
                        codes::E0100,
                        tok.span,
                        format!("unexpected token `{}` inside f-string", tok.kind),
                    );
                }
            }
        }
        let end = self
            .expect(TokenKind::FStringEnd)
            .map_or_else(|| self.prev_span(), |t| t.span);
        self.arena.alloc_expr(Expr {
            kind: ExprKind::FString(segments),
            span: start.merge(end),
        })
    }

    fn parse_paren_or_tuple(&mut self) -> ExprId {
        let start = self.advance().span; // `(`
        let prev_allow_as = self.allow_as_cast;
        self.allow_as_cast = true;
        let mut elems = Vec::new();
        let mut had_comma = false;
        while !self.at(TokenKind::RParen) && !self.at_eof() {
            let pos_before = self.pos;
            elems.push(self.parse_expr());
            if self.eat(TokenKind::Comma).is_some() {
                had_comma = true;
            } else {
                break;
            }
            if self.pos == pos_before {
                break;
            }
        }
        self.allow_as_cast = prev_allow_as;
        let end = self
            .expect(TokenKind::RParen)
            .map_or_else(|| self.prev_span(), |t| t.span);
        if elems.len() == 1 && !had_comma {
            return elems[0];
        }
        self.arena.alloc_expr(Expr {
            kind: ExprKind::Tuple(elems),
            span: start.merge(end),
        })
    }

    fn parse_list_or_comp(&mut self) -> ExprId {
        let start = self.advance().span; // `[`
        if let Some(rbracket) = self.eat(TokenKind::RBracket) {
            return self.arena.alloc_expr(Expr {
                kind: ExprKind::List(Vec::new()),
                span: start.merge(rbracket.span),
            });
        }

        let first = self.parse_expr();
        if self.at(TokenKind::KwFor) {
            let clauses = self.parse_comp_clauses();
            let end = self
                .expect(TokenKind::RBracket)
                .map_or_else(|| self.prev_span(), |t| t.span);
            return self.arena.alloc_expr(Expr {
                kind: ExprKind::ListComp {
                    element: first,
                    clauses,
                },
                span: start.merge(end),
            });
        }

        let mut elems = vec![first];
        while self.eat(TokenKind::Comma).is_some() {
            if self.at(TokenKind::RBracket) || self.at_eof() {
                break;
            }
            let pos_before = self.pos;
            elems.push(self.parse_expr());
            if self.pos == pos_before {
                break;
            }
        }
        let end = self
            .expect(TokenKind::RBracket)
            .map_or_else(|| self.prev_span(), |t| t.span);
        self.arena.alloc_expr(Expr {
            kind: ExprKind::List(elems),
            span: start.merge(end),
        })
    }

    fn parse_dict_or_comp(&mut self) -> ExprId {
        let start = self.advance().span; // `{`
        if let Some(rbrace) = self.eat(TokenKind::RBrace) {
            return self.arena.alloc_expr(Expr {
                kind: ExprKind::Dict(Vec::new()),
                span: start.merge(rbrace.span),
            });
        }

        let first_key = self.parse_expr();
        self.expect(TokenKind::Colon);
        let first_val = self.parse_expr();

        if self.at(TokenKind::KwFor) {
            let clauses = self.parse_comp_clauses();
            let end = self
                .expect(TokenKind::RBrace)
                .map_or_else(|| self.prev_span(), |t| t.span);
            return self.arena.alloc_expr(Expr {
                kind: ExprKind::DictComp {
                    key: first_key,
                    value: first_val,
                    clauses,
                },
                span: start.merge(end),
            });
        }

        let mut entries = vec![(first_key, first_val)];
        while self.eat(TokenKind::Comma).is_some() {
            if self.at(TokenKind::RBrace) || self.at_eof() {
                break;
            }
            let pos_before = self.pos;
            let k = self.parse_expr();
            self.expect(TokenKind::Colon);
            let v = self.parse_expr();
            entries.push((k, v));
            if self.pos == pos_before {
                break;
            }
        }
        let end = self
            .expect(TokenKind::RBrace)
            .map_or_else(|| self.prev_span(), |t| t.span);
        self.arena.alloc_expr(Expr {
            kind: ExprKind::Dict(entries),
            span: start.merge(end),
        })
    }

    fn parse_comp_clauses(&mut self) -> Vec<CompClause> {
        let mut clauses = Vec::new();
        while self.at(TokenKind::KwFor) {
            let c_start = self.advance().span;
            let pattern = self.parse_pattern();
            self.expect(TokenKind::KwIn);
            // Parse iter without consuming a following `if` as a ternary if-expr!
            let iter = self.parse_expr_bp(0);
            let cond = if self.eat(TokenKind::KwIf).is_some() {
                Some(self.parse_expr_bp(0))
            } else {
                None
            };
            let c_end = cond
                .map(|c| self.arena.expr(c).span)
                .unwrap_or_else(|| self.arena.expr(iter).span);
            clauses.push(CompClause {
                pattern,
                iter,
                cond,
                span: c_start.merge(c_end),
            });
        }
        clauses
    }

    fn parse_match_expr(&mut self) -> ExprId {
        let start = self.advance().span; // `match`
        let scrutinee = self.parse_expr();
        let (arms, end) = self.parse_match_arms();
        self.arena.alloc_expr(Expr {
            kind: ExprKind::MatchExpr { scrutinee, arms },
            span: start.merge(end),
        })
    }

    pub(crate) fn parse_match_arms(&mut self) -> (Vec<MatchArm>, Span) {
        let _ = self.eat(TokenKind::Colon);
        let mut arms = Vec::new();
        if self.eat(TokenKind::BlockOpen).is_none() {
            let tok = self.peek();
            self.error(
                codes::E0101,
                tok.span,
                format!("expected block for `match` arms, found `{}`", tok.kind),
            );
            return (arms, tok.span);
        }

        self.skip_stmt_seps();
        while !self.at(TokenKind::BlockClose) && !self.at_eof() {
            let pos_before = self.pos;
            let arm_start = self.current_span();
            let pattern = self.parse_pattern();
            let guard = if self.eat(TokenKind::KwIf).is_some() {
                Some(self.parse_expr())
            } else {
                None
            };
            // Optional `:` or `=>` before arm body
            let _ = self
                .eat(TokenKind::Colon)
                .or_else(|| self.eat(TokenKind::FatArrow));
            let body = self.parse_block();
            let arm_end = body.span;
            arms.push(MatchArm {
                pattern,
                guard,
                body,
                span: arm_start.merge(arm_end),
            });
            self.skip_stmt_seps();
            if self.pos == pos_before {
                self.advance();
            }
        }
        let end = self
            .expect(TokenKind::BlockClose)
            .map_or_else(|| self.prev_span(), |t| t.span);
        (arms, end)
    }

    fn can_start_expr(&self) -> bool {
        matches!(
            self.peek_kind(),
            TokenKind::IntLit
                | TokenKind::FloatLit
                | TokenKind::StringLit
                | TokenKind::RawStringLit
                | TokenKind::CharLit
                | TokenKind::FStringStart
                | TokenKind::KwTrue
                | TokenKind::KwFalse
                | TokenKind::KwNone
                | TokenKind::KwAwait
                | TokenKind::Ident
                | TokenKind::KwSelf
                | TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::LBrace
                | TokenKind::Minus
                | TokenKind::Plus
                | TokenKind::Tilde
                | TokenKind::KwNot
                | TokenKind::KwSpawn
                | TokenKind::KwUnsafe
                | TokenKind::KwRust
                | TokenKind::KwMatch
                | TokenKind::Pipe
        )
    }

    /// Parses a pipe-delimited closure:
    /// `|x| x + 1`, `|a, b| a + b`, `|| 42`, `|x: int| -> int: x + 1`, `|req| { ... }`.
    fn parse_pipe_lambda(&mut self) -> ExprId {
        let start = self.advance().span; // opening `|`
        let mut params = Vec::new();
        while !self.at(TokenKind::Pipe) && !self.at_eof() {
            let pos_before = self.pos;
            let Some((name, p_start)) = self.expect_ident() else {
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
            params.push(Param {
                name,
                ty,
                default: None,
                span: p_start.merge(p_end),
            });
            if self.eat(TokenKind::Comma).is_none() {
                break;
            }
            if self.pos == pos_before {
                break;
            }
        }
        self.expect(TokenKind::Pipe);

        let ret_ty = if self.eat(TokenKind::Arrow).is_some() {
            Some(self.parse_type())
        } else {
            None
        };
        let _ = self
            .eat(TokenKind::Colon)
            .or_else(|| self.eat(TokenKind::FatArrow));

        let body = self.parse_lambda_body();
        let end = self.arena.expr(body).span;
        self.arena.alloc_expr(Expr {
            kind: ExprKind::Lambda {
                params,
                ret_ty,
                body,
            },
            span: start.merge(end),
        })
    }

    /// Lookahead for `fn(params) [-> Ret] => body` or `fn(params) [-> Ret] { body }`.
    fn is_fn_lambda_ahead(&self) -> bool {
        let tok = self.peek();
        if tok.kind != TokenKind::Ident || self.slice(tok.span) != "fn" {
            return false;
        }
        if self.peek_nth_kind(1) != TokenKind::LParen {
            return false;
        }
        let mut depth = 0usize;
        let mut i = 1usize;
        loop {
            match self.peek_nth_kind(i) {
                TokenKind::Eof => return false,
                TokenKind::LParen => depth += 1,
                TokenKind::RParen => {
                    depth -= 1;
                    if depth == 0 {
                        let next = self.peek_nth_kind(i + 1);
                        return matches!(
                            next,
                            TokenKind::FatArrow
                                | TokenKind::Arrow
                                | TokenKind::LBrace
                                | TokenKind::BlockOpen
                        );
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    fn parse_fn_lambda(&mut self) -> ExprId {
        let start = self.advance().span; // `fn`
        self.expect(TokenKind::LParen);
        let mut params = Vec::new();
        while !self.at(TokenKind::RParen) && !self.at_eof() {
            let pos_before = self.pos;
            let Some((name, p_start)) = self.expect_ident() else {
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
            params.push(Param {
                name,
                ty,
                default: None,
                span: p_start.merge(p_end),
            });
            if self.eat(TokenKind::Comma).is_none() {
                break;
            }
            if self.pos == pos_before {
                break;
            }
        }
        self.expect(TokenKind::RParen);

        let ret_ty = if self.eat(TokenKind::Arrow).is_some() {
            Some(self.parse_type())
        } else {
            None
        };
        let _ = self
            .eat(TokenKind::FatArrow)
            .or_else(|| self.eat(TokenKind::Colon));

        let body = self.parse_lambda_body();
        let end = self.arena.expr(body).span;
        self.arena.alloc_expr(Expr {
            kind: ExprKind::Lambda {
                params,
                ret_ty,
                body,
            },
            span: start.merge(end),
        })
    }

    fn parse_lambda_body(&mut self) -> ExprId {
        if self.at(TokenKind::BlockOpen) {
            let block = self.parse_block();
            let span = block.span;
            return self.arena.alloc_expr(Expr {
                kind: ExprKind::Block(block),
                span,
            });
        }
        if self.at(TokenKind::LBrace) && !self.is_lbrace_dict_literal_ahead() {
            return self.parse_braced_lambda_block();
        }
        self.parse_expr()
    }

    /// Distinguishes `{ "k": v }` dict literal from `{ y = x + 1; y }` block closure body.
    fn is_lbrace_dict_literal_ahead(&self) -> bool {
        if !self.at(TokenKind::LBrace) {
            return false;
        }
        if self.peek_nth_kind(1) == TokenKind::RBrace {
            return false;
        }
        let mut depth = 0usize;
        let mut i = 1usize;
        loop {
            match self.peek_nth_kind(i) {
                TokenKind::Eof => return false,
                TokenKind::LBrace | TokenKind::LParen | TokenKind::LBracket => depth += 1,
                TokenKind::RBrace => {
                    if depth == 0 {
                        return false;
                    }
                    depth -= 1;
                }
                TokenKind::RParen | TokenKind::RBracket => {
                    depth = depth.saturating_sub(1);
                }
                TokenKind::Colon if depth == 0 => return true,
                TokenKind::Semicolon
                | TokenKind::Eq
                | TokenKind::KwLet
                | TokenKind::KwReturn
                | TokenKind::KwIf
                | TokenKind::KwWhile
                | TokenKind::KwFor
                | TokenKind::KwMatch
                | TokenKind::KwRaise
                | TokenKind::KwPass
                    if depth == 0 =>
                {
                    return false;
                }
                _ => {}
            }
            i += 1;
        }
    }

    fn parse_braced_lambda_block(&mut self) -> ExprId {
        let start = self.advance().span; // `{`
        let mut stmts = Vec::new();
        while matches!(self.peek_kind(), TokenKind::Newline | TokenKind::Semicolon) {
            self.advance();
        }
        while !self.at(TokenKind::RBrace) && !self.at_eof() {
            let pos_before = self.pos;
            let stmt = self.parse_stmt();
            stmts.push(stmt);
            while matches!(self.peek_kind(), TokenKind::Newline | TokenKind::Semicolon) {
                self.advance();
            }
            if self.pos == pos_before {
                self.advance();
            }
        }
        let end = self
            .expect(TokenKind::RBrace)
            .map_or_else(|| self.prev_span(), |t| t.span);

        // If the final statement is a bare expression, expose it as the block's tail value.
        let tail = if let Some(&last_stmt) = stmts.last() {
            if let bag_ast::StmtKind::Expr(e) = self.arena.stmt(last_stmt).kind {
                stmts.pop();
                Some(e)
            } else {
                None
            }
        } else {
            None
        };

        let span = start.merge(end);
        self.arena.alloc_expr(Expr {
            kind: ExprKind::Block(Block { stmts, tail, span }),
            span,
        })
    }
}

fn strip_matching_quote(raw: &str, quote: char) -> &str {
    raw.strip_prefix(quote)
        .map(|rest| rest.strip_suffix(quote).unwrap_or(rest))
        .unwrap_or(raw)
}

fn push_unescaped_seq(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, out: &mut String) {
    match chars.next() {
        Some('n') => out.push('\n'),
        Some('r') => out.push('\r'),
        Some('t') => out.push('\t'),
        Some('0') => out.push('\0'),
        Some('\\') => out.push('\\'),
        Some('\'') => out.push('\''),
        Some('"') => out.push('"'),
        Some('\n') => {}
        Some('\r') => {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
        }
        Some('x') => {
            let mut probe = chars.clone();
            if let (Some(h1), Some(h2)) = (probe.next(), probe.next()) {
                if let (Some(d1), Some(d2)) = (h1.to_digit(16), h2.to_digit(16)) {
                    chars.next();
                    chars.next();
                    out.push(char::from((d1 * 16 + d2) as u8));
                    return;
                }
            }
            out.push('\\');
            out.push('x');
        }
        Some('u') => {
            if chars.peek() == Some(&'{') {
                let mut probe = chars.clone();
                probe.next(); // '{'
                let mut val = 0u32;
                let mut count = 0usize;
                let mut closed = false;
                for c in probe.by_ref() {
                    if c == '}' {
                        closed = true;
                        break;
                    } else if c == '_' {
                        continue;
                    } else if let Some(d) = c.to_digit(16) {
                        val = val.saturating_mul(16).saturating_add(d);
                        count += 1;
                    } else {
                        count = 0;
                        break;
                    }
                }
                if closed && (1..=6).contains(&count) {
                    if let Some(ch) = char::from_u32(val) {
                        *chars = probe;
                        out.push(ch);
                        return;
                    }
                }
            }
            out.push('\\');
            out.push('u');
        }
        Some(c) => {
            out.push('\\');
            out.push(c);
        }
        None => out.push('\\'),
    }
}

fn unescape_bag_str(inner: &str) -> String {
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            push_unescaped_seq(&mut chars, &mut out);
        } else {
            out.push(ch);
        }
    }
    out
}

pub(crate) fn decode_string_lit(raw: &str) -> String {
    let inner = if raw.starts_with('"') {
        strip_matching_quote(raw, '"')
    } else if raw.starts_with('\'') {
        strip_matching_quote(raw, '\'')
    } else {
        raw
    };
    unescape_bag_str(inner)
}

pub(crate) fn decode_raw_string_lit(raw: &str, force_raw: bool) -> String {
    if let Some(after_r) = raw.strip_prefix('r') {
        let hashes = after_r.bytes().take_while(|&b| b == b'#').count();
        let rest = &after_r[hashes..];
        if hashes == 0 {
            if let Some(inner) = rest.strip_prefix("\"\"\"") {
                return inner.strip_suffix("\"\"\"").unwrap_or(inner).to_owned();
            }
            if let Some(inner) = rest.strip_prefix("'''") {
                return inner.strip_suffix("'''").unwrap_or(inner).to_owned();
            }
            if rest.starts_with('"') {
                return strip_matching_quote(rest, '"').to_owned();
            }
            if rest.starts_with('\'') {
                return strip_matching_quote(rest, '\'').to_owned();
            }
        } else if let Some(inner) = rest.strip_prefix('"') {
            let mut closing = String::with_capacity(1 + hashes);
            closing.push('"');
            for _ in 0..hashes {
                closing.push('#');
            }
            return inner.strip_suffix(&closing).unwrap_or(inner).to_owned();
        }
    }

    for delim in ["\"\"\"", "'''"] {
        if let Some(inner) = raw.strip_prefix(delim) {
            let content = inner.strip_suffix(delim).unwrap_or(inner);
            return if force_raw {
                content.to_owned()
            } else {
                unescape_bag_str(content)
            };
        }
    }

    if force_raw {
        if raw.starts_with('"') {
            strip_matching_quote(raw, '"').to_owned()
        } else if raw.starts_with('\'') {
            strip_matching_quote(raw, '\'').to_owned()
        } else {
            raw.to_owned()
        }
    } else {
        decode_string_lit(raw)
    }
}

fn decode_fstring_text(raw: &str, is_raw: bool) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                out.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                out.push('}');
            }
            '\\' if !is_raw => push_unescaped_seq(&mut chars, &mut out),
            _ => out.push(ch),
        }
    }
    out
}

fn decode_char_lit(raw: &str) -> char {
    let trimmed = raw
        .strip_prefix("c'")
        .or_else(|| raw.strip_prefix('\''))
        .unwrap_or(raw);
    let inner = trimmed.strip_suffix('\'').unwrap_or(trimmed);
    let mut out = String::new();
    let mut chars = inner.chars().peekable();
    match chars.next() {
        Some('\\') => {
            push_unescaped_seq(&mut chars, &mut out);
            out.chars().next().unwrap_or('\0')
        }
        Some(c) => c,
        None => '\0',
    }
}
