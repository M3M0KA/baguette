//! Block and statement parsing for Baguette v0.

use bag_ast::{AugAssignOp, Block, ExceptClause, Stmt, StmtId, StmtKind, WithItem};
use bag_diag::codes;
use bag_token::TokenKind;

use crate::parser::Parser;

impl Parser<'_, '_, '_> {
    /// Parses a style-agnostic block:
    /// `Block = BLOCK_OPEN { Stmt { NEWLINE | ";" } } BLOCK_CLOSE | SimpleStmt ;`
    pub(crate) fn parse_block(&mut self) -> Block {
        let _ = self.eat(TokenKind::Colon);
        if let Some(open) = self.eat(TokenKind::BlockOpen) {
            let mut stmts = Vec::new();
            self.skip_stmt_seps();
            while !self.at(TokenKind::BlockClose) && !self.at_eof() {
                let pos_before = self.pos;
                stmts.push(self.parse_stmt());
                self.skip_stmt_seps();
                if self.pos == pos_before {
                    self.advance();
                }
            }
            let close = self
                .expect(TokenKind::BlockClose)
                .map_or_else(|| self.prev_span(), |t| t.span);
            Block {
                stmts,
                tail: None,
                span: open.span.merge(close),
            }
        } else if !self.at_stmt_end() {
            // Single-line inline suite (e.g. `if x: return 1`)
            let stmt = self.parse_simple_stmt();
            let span = self.arena.stmt(stmt).span;
            Block {
                stmts: vec![stmt],
                tail: None,
                span,
            }
        } else {
            let tok = self.peek();
            self.error(
                codes::E0101,
                tok.span,
                format!("expected block, found `{}`", tok.kind),
            );
            Block {
                stmts: Vec::new(),
                tail: None,
                span: tok.span,
            }
        }
    }

    /// Parses a single statement (compound or simple).
    pub(crate) fn parse_stmt(&mut self) -> StmtId {
        match self.peek_kind() {
            TokenKind::KwIf => self.parse_if_stmt(),
            TokenKind::KwWhile => self.parse_while_stmt(),
            TokenKind::KwFor => self.parse_for_stmt(),
            TokenKind::KwMatch => self.parse_match_stmt(),
            TokenKind::KwTry => self.parse_try_stmt(),
            TokenKind::KwWith => self.parse_with_stmt(),
            TokenKind::KwSpawn => self.parse_spawn_stmt(),
            TokenKind::KwUnsafe => self.parse_unsafe_stmt(),
            TokenKind::KwPub
            | TokenKind::KwAsync
            | TokenKind::KwDef
            | TokenKind::KwStruct
            | TokenKind::KwEnum
            | TokenKind::KwProtocol
            | TokenKind::KwImpl
            | TokenKind::KwType
            | TokenKind::KwConst
            | TokenKind::KwImport
            | TokenKind::KwFrom => {
                let item = self.parse_item();
                let span = self.arena.item(item).span;
                self.arena.alloc_stmt(Stmt {
                    kind: StmtKind::Item(item),
                    span,
                })
            }
            _ => {
                let stmt = self.parse_simple_stmt();
                // Consume trailing statement separator if present; a trailing `BlockClose` (e.g.
                // `let h = spawn: ...`) already terminates the statement.
                if !self.at_stmt_end() && self.prev_kind() != Some(TokenKind::BlockClose) {
                    let tok = self.peek();
                    self.error(
                        codes::E0100,
                        tok.span,
                        format!("unexpected token `{}` after statement", tok.kind),
                    );
                    self.sync_to_stmt_end();
                }
                stmt
            }
        }
    }

    pub(crate) fn parse_simple_stmt(&mut self) -> StmtId {
        let start = self.current_span();
        match self.peek_kind() {
            TokenKind::KwLet => {
                self.advance();
                let pattern = self.parse_pattern();
                let ty = if self.eat(TokenKind::Colon).is_some() {
                    Some(self.parse_type())
                } else {
                    None
                };
                self.expect(TokenKind::Eq);
                let value = self.parse_expr();
                let end = self.arena.expr(value).span;
                self.arena.alloc_stmt(Stmt {
                    kind: StmtKind::Let { pattern, ty, value },
                    span: start.merge(end),
                })
            }
            TokenKind::KwReturn => {
                let tok = self.advance();
                let (val, end) = if self.at_stmt_end() {
                    (None, tok.span)
                } else {
                    let e = self.parse_expr();
                    let sp = self.arena.expr(e).span;
                    (Some(e), sp)
                };
                self.arena.alloc_stmt(Stmt {
                    kind: StmtKind::Return(val),
                    span: start.merge(end),
                })
            }
            TokenKind::KwRaise => {
                self.advance();
                let prev_allow_as = self.allow_as_cast;
                self.allow_as_cast = false;
                let expr = self.parse_expr();
                self.allow_as_cast = prev_allow_as;
                let end = self.arena.expr(expr).span;
                self.arena.alloc_stmt(Stmt {
                    kind: StmtKind::Raise(expr),
                    span: start.merge(end),
                })
            }
            TokenKind::KwBreak => {
                let tok = self.advance();
                let (val, end) = if self.at_stmt_end() {
                    (None, tok.span)
                } else {
                    let e = self.parse_expr();
                    let sp = self.arena.expr(e).span;
                    (Some(e), sp)
                };
                self.arena.alloc_stmt(Stmt {
                    kind: StmtKind::Break(val),
                    span: start.merge(end),
                })
            }
            TokenKind::KwContinue => {
                let tok = self.advance();
                self.arena.alloc_stmt(Stmt {
                    kind: StmtKind::Continue,
                    span: tok.span,
                })
            }
            TokenKind::KwPass => {
                let tok = self.advance();
                self.arena.alloc_stmt(Stmt {
                    kind: StmtKind::Pass,
                    span: tok.span,
                })
            }
            TokenKind::KwRust => {
                let (code, span) = self.parse_inline_rust_code();
                self.arena.alloc_stmt(Stmt {
                    kind: StmtKind::InlineRust { code },
                    span,
                })
            }
            _ => {
                let lhs = self.parse_expr();
                // Typed assignment: `x: T = expr`
                if self.eat(TokenKind::Colon).is_some() {
                    let ty = self.parse_type();
                    self.expect(TokenKind::Eq);
                    let value = self.parse_expr();
                    let span = self.arena.expr(lhs).span.merge(self.arena.expr(value).span);
                    return self.arena.alloc_stmt(Stmt {
                        kind: StmtKind::Assign {
                            target: lhs,
                            ty: Some(ty),
                            value,
                        },
                        span,
                    });
                }
                // Simple assignment: `target = expr`
                if self.eat(TokenKind::Eq).is_some() {
                    let value = self.parse_expr();
                    let span = self.arena.expr(lhs).span.merge(self.arena.expr(value).span);
                    return self.arena.alloc_stmt(Stmt {
                        kind: StmtKind::Assign {
                            target: lhs,
                            ty: None,
                            value,
                        },
                        span,
                    });
                }
                // Augmented assignment: `target += expr`
                if let Some(op) = self.peek_aug_assign_op() {
                    self.advance();
                    let value = self.parse_expr();
                    let span = self.arena.expr(lhs).span.merge(self.arena.expr(value).span);
                    return self.arena.alloc_stmt(Stmt {
                        kind: StmtKind::AugAssign {
                            target: lhs,
                            op,
                            value,
                        },
                        span,
                    });
                }
                let span = self.arena.expr(lhs).span;
                self.arena.alloc_stmt(Stmt {
                    kind: StmtKind::Expr(lhs),
                    span,
                })
            }
        }
    }

    fn peek_aug_assign_op(&self) -> Option<AugAssignOp> {
        Some(match self.peek_kind() {
            TokenKind::PlusEq => AugAssignOp::Add,
            TokenKind::MinusEq => AugAssignOp::Sub,
            TokenKind::StarEq => AugAssignOp::Mul,
            TokenKind::SlashEq => AugAssignOp::Div,
            TokenKind::SlashSlashEq => AugAssignOp::FloorDiv,
            TokenKind::PercentEq => AugAssignOp::Mod,
            TokenKind::StarStarEq => AugAssignOp::Pow,
            TokenKind::AmpEq => AugAssignOp::BitAnd,
            TokenKind::PipeEq => AugAssignOp::BitOr,
            TokenKind::CaretEq => AugAssignOp::BitXor,
            TokenKind::ShlEq => AugAssignOp::Shl,
            TokenKind::ShrEq => AugAssignOp::Shr,
            _ => return None,
        })
    }

    fn parse_if_stmt(&mut self) -> StmtId {
        let start = self.advance().span; // `if`
        let cond = self.parse_expr();
        let then_block = self.parse_block();
        let mut end = then_block.span;

        let mut elifs = Vec::new();
        loop {
            self.skip_newlines();
            if self.eat(TokenKind::KwElif).is_some() {
                let c = self.parse_expr();
                let b = self.parse_block();
                end = b.span;
                elifs.push((c, b));
            } else {
                break;
            }
        }

        let else_block = if self.eat(TokenKind::KwElse).is_some() {
            let b = self.parse_block();
            end = b.span;
            Some(b)
        } else {
            None
        };

        self.arena.alloc_stmt(Stmt {
            kind: StmtKind::If {
                cond,
                then_block,
                elifs,
                else_block,
            },
            span: start.merge(end),
        })
    }

    fn parse_while_stmt(&mut self) -> StmtId {
        let start = self.advance().span; // `while`
        let cond = self.parse_expr();
        let body = self.parse_block();
        let span = start.merge(body.span);
        self.arena.alloc_stmt(Stmt {
            kind: StmtKind::While { cond, body },
            span,
        })
    }

    fn parse_for_stmt(&mut self) -> StmtId {
        let start = self.advance().span; // `for`
        let pattern = self.parse_pattern();
        self.expect(TokenKind::KwIn);
        let iter = self.parse_expr();
        let body = self.parse_block();
        let span = start.merge(body.span);
        self.arena.alloc_stmt(Stmt {
            kind: StmtKind::For {
                pattern,
                iter,
                body,
            },
            span,
        })
    }

    fn parse_match_stmt(&mut self) -> StmtId {
        let start = self.advance().span; // `match`
        let scrutinee = self.parse_expr();
        let (arms, end) = self.parse_match_arms();
        self.arena.alloc_stmt(Stmt {
            kind: StmtKind::Match { scrutinee, arms },
            span: start.merge(end),
        })
    }

    fn parse_try_stmt(&mut self) -> StmtId {
        let start = self.advance().span; // `try`
        let body = self.parse_block();
        let mut end = body.span;

        let mut excepts = Vec::new();
        loop {
            self.skip_newlines();
            if let Some(ex_tok) = self.eat(TokenKind::KwExcept) {
                let (ty, binding) = if self.at(TokenKind::BlockOpen)
                    || self.at(TokenKind::Colon)
                    || self.at_stmt_end()
                {
                    (None, None)
                } else {
                    let t = self.parse_type();
                    let b = if self.eat(TokenKind::KwAs).is_some() {
                        self.expect_ident().map(|(s, _)| s)
                    } else {
                        None
                    };
                    (Some(t), b)
                };
                let ex_body = self.parse_block();
                end = ex_body.span;
                excepts.push(ExceptClause {
                    ty,
                    binding,
                    body: ex_body,
                    span: ex_tok.span.merge(end),
                });
            } else {
                break;
            }
        }

        self.skip_newlines();
        let finally = if self.eat(TokenKind::KwFinally).is_some() {
            let b = self.parse_block();
            end = b.span;
            Some(b)
        } else {
            None
        };

        self.arena.alloc_stmt(Stmt {
            kind: StmtKind::Try {
                body,
                excepts,
                finally,
            },
            span: start.merge(end),
        })
    }

    fn parse_with_stmt(&mut self) -> StmtId {
        let start = self.advance().span; // `with`
        let mut items = Vec::new();
        loop {
            let pos_before = self.pos;
            let item_start = self.current_span();
            let prev_allow_as = self.allow_as_cast;
            self.allow_as_cast = false;
            let expr = self.parse_expr();
            self.allow_as_cast = prev_allow_as;
            let mut item_end = self.arena.expr(expr).span;
            let binding = if self.eat(TokenKind::KwAs).is_some() {
                if let Some((sym, sp)) = self.expect_ident() {
                    item_end = sp;
                    Some(sym)
                } else {
                    None
                }
            } else {
                None
            };
            items.push(WithItem {
                expr,
                binding,
                span: item_start.merge(item_end),
            });
            if self.eat(TokenKind::Comma).is_none() {
                break;
            }
            if self.pos == pos_before {
                break;
            }
        }
        let body = self.parse_block();
        let span = start.merge(body.span);
        self.arena.alloc_stmt(Stmt {
            kind: StmtKind::With { items, body },
            span,
        })
    }

    fn parse_spawn_stmt(&mut self) -> StmtId {
        let start = self.advance().span; // `spawn`
        let body = self.parse_block();
        let span = start.merge(body.span);
        self.arena.alloc_stmt(Stmt {
            kind: StmtKind::Spawn { body },
            span,
        })
    }

    fn parse_unsafe_stmt(&mut self) -> StmtId {
        let start = self.advance().span; // `unsafe`
        let body = self.parse_block();
        let span = start.merge(body.span);
        self.arena.alloc_stmt(Stmt {
            kind: StmtKind::Unsafe { body },
            span,
        })
    }
}
