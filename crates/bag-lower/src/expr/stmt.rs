//! Statement and place lowering.

use super::*;

impl<'a, 'b> FnLowerer<'a, 'b> {
    pub(super) fn lower_block_stmts(&mut self, block: &Block) -> Vec<BirStmt> {
        let mut out = Vec::with_capacity(block.stmts.len());
        for &stmt_id in &block.stmts {
            self.lower_stmt(stmt_id, &mut out);
        }
        out
    }

    pub(super) fn lower_stmt(&mut self, stmt_id: StmtId, out: &mut Vec<BirStmt>) {
        let stmt = self.lowerer.arena.stmt(stmt_id).clone();
        let span = stmt.span;
        match stmt.kind {
            StmtKind::Let { pattern, ty, value } => {
                let val_expr = self.lower_expr(value);
                let expected_ty = self.resolve_pattern_type(pattern, ty, &val_expr.ty);
                let val_expr = coerce_to_expected(val_expr, &expected_ty);
                self.bind_pattern_let(pattern, val_expr, span, out);
            }

            StmtKind::Assign { target, ty, value } => {
                let val_expr = self.lower_expr(value);
                if let Some(intro_def) = self.lowerer.resolved.introduces_local(stmt_id) {
                    let local_ty = self
                        .lowerer
                        .typed
                        .def_types
                        .get(&intro_def)
                        .map(|t| self.lowerer.remap_type(t))
                        .or_else(|| ty.map(|t| self.lowerer.lower_type(t, self.self_ty.as_ref())))
                        .or_else(|| {
                            self.lowerer
                                .typed
                                .expr_types
                                .get(&target)
                                .map(|t| self.lowerer.remap_type(t))
                        })
                        .unwrap_or_else(|| val_expr.ty.clone());
                    let val_expr = coerce_to_expected(val_expr, &local_ty);
                    let name = self.lowerer.resolved.def(intro_def).name.clone();
                    let local_id = self.alloc_local(name.clone(), local_ty, span);
                    self.def_to_local.insert(intro_def, local_id);
                    self.name_to_local.insert(name, local_id);
                    out.push(BirStmt::new(
                        BirStmtKind::Let {
                            local: local_id,
                            value: val_expr,
                        },
                        span,
                    ));
                } else {
                    // Check defensive fallback: if target is an `Ident` with an unmapped local DefId
                    // (e.g. from a minimal fixture) vs an existing place reassignment.
                    let target_expr = self.lowerer.arena.expr(target).clone();
                    if let ExprKind::Ident(sym) = target_expr.kind {
                        let name = self.lowerer.arena.resolve(sym).to_owned();
                        let res_def = self.lowerer.resolved.expr_resolutions.get(&target).copied();
                        let existing = res_def
                            .and_then(|d| self.def_to_local.get(&d).copied())
                            .or_else(|| self.name_to_local.get(&name).copied());
                        if let Some(local_id) = existing {
                            let target_ty = self.locals[local_id.index()].ty.clone();
                            let val_expr = coerce_to_expected(val_expr, &target_ty);
                            out.push(BirStmt::new(
                                BirStmtKind::Assign {
                                    target: BirPlace::Local(local_id),
                                    value: val_expr,
                                },
                                span,
                            ));
                        } else {
                            let local_ty = res_def
                                .and_then(|d| self.lowerer.typed.def_types.get(&d))
                                .map(|t| self.lowerer.remap_type(t))
                                .or_else(|| {
                                    ty.map(|t| self.lowerer.lower_type(t, self.self_ty.as_ref()))
                                })
                                .unwrap_or_else(|| val_expr.ty.clone());
                            let val_expr = coerce_to_expected(val_expr, &local_ty);
                            let local_id = self.alloc_local(name.clone(), local_ty, span);
                            if let Some(d) = res_def {
                                self.def_to_local.insert(d, local_id);
                            }
                            self.name_to_local.insert(name, local_id);
                            out.push(BirStmt::new(
                                BirStmtKind::Let {
                                    local: local_id,
                                    value: val_expr,
                                },
                                span,
                            ));
                        }
                    } else {
                        let place = self.lower_place(target);
                        let target_ty = self
                            .lowerer
                            .typed
                            .expr_types
                            .get(&target)
                            .map(|t| self.lowerer.remap_type(t));
                        let val_expr = match target_ty {
                            Some(t) => coerce_to_expected(val_expr, &t),
                            None => val_expr,
                        };
                        out.push(BirStmt::new(
                            BirStmtKind::Assign {
                                target: place,
                                value: val_expr,
                            },
                            span,
                        ));
                    }
                }
            }

            StmtKind::AugAssign { target, op, value } => {
                let place = self.lower_place(target);
                let val_expr = self.lower_expr(value);
                let bir_op = lower_aug_op(op);
                out.push(BirStmt::new(
                    BirStmtKind::AugAssign {
                        target: place,
                        op: bir_op,
                        value: val_expr,
                    },
                    span,
                ));
            }

            StmtKind::Expr(expr_id) => {
                let expr = self.lower_expr(expr_id);
                out.push(BirStmt::new(BirStmtKind::Expr(expr), span));
            }

            StmtKind::Return(opt_expr) => {
                let expr = opt_expr.map(|e| {
                    let mut lowered = self.lower_expr(e);
                    if let BirExprKind::Closure {
                        ref mut is_move, ..
                    } = lowered.kind
                    {
                        *is_move = true;
                    }
                    coerce_to_expected(lowered, &self.ret_ty)
                });
                out.push(BirStmt::new(BirStmtKind::Return(expr), span));
            }

            StmtKind::Raise(expr_id) => {
                let expr = self.lower_expr(expr_id);
                out.push(BirStmt::new(BirStmtKind::Raise(expr), span));
            }

            StmtKind::Break(_) => {
                out.push(BirStmt::new(BirStmtKind::Break, span));
            }

            StmtKind::Continue => {
                out.push(BirStmt::new(BirStmtKind::Continue, span));
            }

            StmtKind::Pass | StmtKind::Error => {}

            StmtKind::If {
                cond,
                then_block,
                elifs,
                else_block,
            } => {
                let mut current_else = else_block
                    .as_ref()
                    .map(|b| self.lower_block_with_tail_expr(b))
                    .unwrap_or_default();

                for (elif_cond_id, elif_block) in elifs.into_iter().rev() {
                    let ec = self.lower_expr(elif_cond_id);
                    let ec_span = ec.span;
                    let et = self.lower_block_with_tail_expr(&elif_block);
                    current_else = vec![BirStmt::new(
                        BirStmtKind::If {
                            cond: ec,
                            then_body: et,
                            else_body: current_else,
                        },
                        ec_span,
                    )];
                }

                let cond_expr = self.lower_expr(cond);
                let then_body = self.lower_block_with_tail_expr(&then_block);
                out.push(BirStmt::new(
                    BirStmtKind::If {
                        cond: cond_expr,
                        then_body,
                        else_body: current_else,
                    },
                    span,
                ));
            }

            StmtKind::While { cond, body } => {
                let cond_expr = self.lower_expr(cond);
                let body_stmts = self.lower_block_with_tail_expr(&body);
                out.push(BirStmt::new(
                    BirStmtKind::While {
                        cond: cond_expr,
                        body: body_stmts,
                    },
                    span,
                ));
            }

            StmtKind::For {
                pattern,
                iter,
                body,
            } => {
                let iter_expr = self.lower_expr(iter);
                let elem_ty = self.infer_iter_elem_type(pattern, &iter_expr);
                let (binding, mut prefix_stmts) = self.bind_for_pattern(pattern, elem_ty, span);
                let mut body_stmts = self.lower_block_with_tail_expr(&body);
                prefix_stmts.append(&mut body_stmts);
                out.push(BirStmt::new(
                    BirStmtKind::For {
                        binding,
                        iter: iter_expr,
                        by_ref: BorrowMode::Owned,
                        body: prefix_stmts,
                    },
                    span,
                ));
            }

            StmtKind::Match { scrutinee, arms } => {
                let scrut = self.lower_expr(scrutinee);
                let scrut_ty = scrut.ty.clone();
                let bir_arms = arms
                    .iter()
                    .map(|arm| self.lower_match_arm(arm, &scrut_ty, None))
                    .collect();
                out.push(BirStmt::new(
                    BirStmtKind::Match {
                        scrutinee: scrut,
                        arms: bir_arms,
                    },
                    span,
                ));
            }

            StmtKind::Try {
                body,
                excepts,
                finally,
            } => {
                self.lower_try_stmt(&body, &excepts, finally.as_ref(), span, out);
            }

            StmtKind::With { items, body } => {
                let mut lowered_items = Vec::with_capacity(items.len());
                for item in items {
                    let resource = self.lower_expr(item.expr);
                    let binding = item.binding.map(|sym| {
                        let bname = self.lowerer.arena.resolve(sym).to_owned();
                        let def_id = self.lowerer.resolved.decl_defs.get(&item.span).copied();
                        let bty = def_id
                            .and_then(|d| self.lowerer.typed.def_types.get(&d))
                            .map(|t| self.lowerer.remap_type(t))
                            .unwrap_or_else(|| resource.ty.clone());
                        let lid = self.alloc_local(bname.clone(), bty, item.span);
                        if let Some(d) = def_id {
                            self.def_to_local.insert(d, lid);
                        }
                        self.name_to_local.insert(bname, lid);
                        lid
                    });
                    lowered_items.push((binding, resource, item.span));
                }
                let mut inner_body = self.lower_block_with_tail_expr(&body);
                for (binding, resource, item_span) in lowered_items.into_iter().rev() {
                    inner_body = vec![BirStmt::new(
                        BirStmtKind::WithScope {
                            binding,
                            resource,
                            body: inner_body,
                        },
                        item_span,
                    )];
                }
                out.extend(inner_body);
            }

            StmtKind::Spawn { body } => {
                let outer_limit = self.locals.len() as u32;
                let body_stmts = self.lower_block_with_tail_expr(&body);
                let captured = collect_captured_locals(&body_stmts, None, outer_limit);
                out.push(BirStmt::new(
                    BirStmtKind::Spawn {
                        body: body_stmts,
                        captured,
                    },
                    span,
                ));
            }

            StmtKind::Unsafe { body } => {
                let body_stmts = self.lower_block_with_tail_expr(&body);
                out.push(BirStmt::new(
                    BirStmtKind::UnsafeBlock { body: body_stmts },
                    span,
                ));
            }

            StmtKind::InlineRust { code } => {
                let code_str = self.lowerer.arena.resolve(code).to_owned();
                out.push(BirStmt::new(
                    BirStmtKind::InlineRust { code: code_str },
                    span,
                ));
            }

            StmtKind::Item(item_id) => {
                self.lowerer.lower_nested_item(item_id);
            }
        }
    }

    pub(super) fn lower_block_with_tail_expr(&mut self, block: &Block) -> Vec<BirStmt> {
        let mut stmts = self.lower_block_stmts(block);
        if let Some(tail_id) = block.tail {
            let expr = self.lower_expr(tail_id);
            let sp = expr.span;
            stmts.push(BirStmt::new(BirStmtKind::Expr(expr), sp));
        }
        stmts
    }

    pub(super) fn lower_try_stmt(
        &mut self,
        body: &Block,
        excepts: &[ExceptClause],
        finally: Option<&Block>,
        span: Span,
        out: &mut Vec<BirStmt>,
    ) {
        let err_ty = excepts
            .iter()
            .find_map(|ex| {
                ex.ty
                    .map(|t| self.lowerer.lower_type(t, self.self_ty.as_ref()))
            })
            .or_else(|| self.err_ty.clone())
            .unwrap_or_else(|| BirType::Opaque("Error".to_owned()));

        let mut try_stmts = self.lower_block_stmts(body);
        let ok_expr = if let Some(tail_id) = body.tail {
            self.lower_expr(tail_id)
        } else {
            BirExpr::new(BirExprKind::Lit(BirLit::Unit), BirType::Unit, body.span)
        };
        let ok_ty = ok_expr.ty.clone();
        let res_ty = BirType::result(ok_ty, err_ty.clone());

        // Rewrite bare `Raise(e)` at the top level of the try block into `Return`? Keep `Raise`
        // inside the Result-producing block so `bag-codegen-rust` turns `try` blocks into a
        // Result-returning closure/block where `?` and `Err(e)` are caught by the `match`.
        let ok_wrapped = BirExpr::new(
            BirExprKind::Ok(Box::new(ok_expr)),
            res_ty.clone(),
            body.span,
        );
        let try_block = BirExpr::new(
            BirExprKind::Block {
                stmts: std::mem::take(&mut try_stmts),
                tail: Some(Box::new(ok_wrapped)),
            },
            res_ty,
            body.span,
        );

        let mut arms = Vec::new();
        arms.push(BirMatchArm {
            pattern: BirPattern::Variant {
                enum_name: "Result".to_owned(),
                variant: "Ok".to_owned(),
                fields: vec![(None, BirPattern::Wildcard)],
            },
            guard: None,
            body: Vec::new(),
            span: body.span,
        });

        if excepts.is_empty() {
            let err_local = self.alloc_temp("try_err", err_ty.clone(), span);
            arms.push(BirMatchArm {
                pattern: BirPattern::Variant {
                    enum_name: "Result".to_owned(),
                    variant: "Err".to_owned(),
                    fields: vec![(
                        None,
                        BirPattern::Bind {
                            local: err_local,
                            mode: BorrowMode::Owned,
                        },
                    )],
                },
                guard: None,
                body: vec![BirStmt::new(
                    BirStmtKind::Raise(BirExpr::new(BirExprKind::Local(err_local), err_ty, span)),
                    span,
                )],
                span,
            });
        } else {
            for ex in excepts {
                let clause_ty = ex
                    .ty
                    .map(|t| self.lowerer.lower_type(t, self.self_ty.as_ref()))
                    .unwrap_or_else(|| err_ty.clone());

                let inner_pat = if let Some(binding_sym) = ex.binding {
                    let bname = self.lowerer.arena.resolve(binding_sym).to_owned();
                    let def_id = self.lowerer.resolved.decl_defs.get(&ex.span).copied();
                    let bty = def_id
                        .and_then(|d| self.lowerer.typed.def_types.get(&d))
                        .map(|t| self.lowerer.remap_type(t))
                        .unwrap_or(clause_ty);
                    let lid = self.alloc_local(bname.clone(), bty, ex.span);
                    if let Some(d) = def_id {
                        self.def_to_local.insert(d, lid);
                    }
                    self.name_to_local.insert(bname, lid);
                    BirPattern::Bind {
                        local: lid,
                        mode: BorrowMode::Owned,
                    }
                } else {
                    BirPattern::Wildcard
                };

                let ex_body = self.lower_block_with_tail_expr(&ex.body);
                arms.push(BirMatchArm {
                    pattern: BirPattern::Variant {
                        enum_name: "Result".to_owned(),
                        variant: "Err".to_owned(),
                        fields: vec![(None, inner_pat)],
                    },
                    guard: None,
                    body: ex_body,
                    span: ex.span,
                });
            }
        }

        out.push(BirStmt::new(
            BirStmtKind::Match {
                scrutinee: try_block,
                arms,
            },
            span,
        ));

        if let Some(fin) = finally {
            let fin_stmts = self.lower_block_with_tail_expr(fin);
            out.extend(fin_stmts);
        }
    }

    pub(super) fn lower_place(&mut self, expr_id: ExprId) -> BirPlace {
        let expr = self.lowerer.arena.expr(expr_id).clone();
        match expr.kind {
            ExprKind::Ident(sym) => {
                let lid = self.resolve_local(expr_id, sym, expr.span);
                BirPlace::Local(lid)
            }
            ExprKind::SelfExpr => {
                let lid = self.self_local.unwrap_or(LocalId(0));
                BirPlace::Local(lid)
            }
            ExprKind::Field { object, field } => BirPlace::Field {
                base: Box::new(self.lower_place(object)),
                field: self.lowerer.arena.resolve(field).to_owned(),
            },
            ExprKind::Index { object, index } => BirPlace::Index {
                base: Box::new(self.lower_place(object)),
                index: Box::new(self.lower_expr(index)),
            },
            _ => {
                let lowered = self.lower_expr(expr_id);
                let tmp = self.alloc_temp("place", lowered.ty, expr.span);
                BirPlace::Local(tmp)
            }
        }
    }
}
