use super::*;

impl<'a> TypeChecker<'a> {
    // Statement & Block Type Checking

    pub(super) fn check_fn_body(&mut self, block: &Block, expected_tail: &Ty) -> (Ty, bool) {
        let mut saw_return = false;
        for &stmt_id in &block.stmts {
            if self.check_stmt(stmt_id) {
                saw_return = true;
            }
        }
        let tail_ty = if let Some(tail) = block.tail {
            self.check_expr(tail, Some(expected_tail))
        } else {
            Ty::Unit
        };
        (tail_ty, saw_return)
    }

    pub(super) fn check_block(&mut self, block: &Block, expected_tail: Option<&Ty>) -> (Ty, bool) {
        let mut saw_return = false;
        for &stmt_id in &block.stmts {
            if self.check_stmt(stmt_id) {
                saw_return = true;
            }
        }
        let tail_ty = if let Some(tail) = block.tail {
            self.check_expr(tail, expected_tail)
        } else {
            Ty::Unit
        };
        (tail_ty, saw_return)
    }

    /// Returns `true` if the statement (or any sub-block within it) contains a `return` statement.
    pub(super) fn check_stmt(&mut self, stmt_id: StmtId) -> bool {
        let stmt = self.arena.stmt(stmt_id);
        let span = stmt.span;

        match &stmt.kind {
            StmtKind::Let { pattern, ty, value } => {
                let annotated = ty.map(|tid| self.resolve_current_ast_type(tid));
                let val_ty = self.check_expr(*value, annotated.as_ref());
                let bind_ty = if let Some(ann) = annotated {
                    self.check_assignable(&val_ty, &ann, span);
                    ann
                } else {
                    val_ty
                };
                self.check_pattern(*pattern, &bind_ty);
                false
            }
            StmtKind::Assign { target, ty, value } => {
                let annotated = ty.map(|tid| self.resolve_current_ast_type(tid));
                if let Some(new_local_def) = self.resolved.introduces_local(stmt_id) {
                    let val_ty = self.check_expr(*value, annotated.as_ref());
                    let local_ty = if let Some(ann) = annotated {
                        self.check_assignable(&val_ty, &ann, span);
                        ann
                    } else {
                        val_ty
                    };
                    self.def_raw_types.insert(new_local_def, local_ty.clone());
                    self.expr_raw_types.insert(*target, local_ty);
                } else {
                    let target_ty = self.check_expr(*target, None);
                    let expected = annotated.as_ref().unwrap_or(&target_ty);
                    let val_ty = self.check_expr(*value, Some(expected));
                    self.check_assignable(&val_ty, expected, span);
                    if let Some(ann) = annotated {
                        self.unify_or_error(&target_ty, &ann, span);
                    }
                }
                false
            }
            StmtKind::AugAssign { target, op, value } => {
                let target_ty = self.check_expr(*target, None);
                let val_ty = self.check_expr(*value, Some(&target_ty));
                let bin_op = match op {
                    AugAssignOp::Add => BinaryOp::Add,
                    AugAssignOp::Sub => BinaryOp::Sub,
                    AugAssignOp::Mul => BinaryOp::Mul,
                    AugAssignOp::Div => BinaryOp::Div,
                    AugAssignOp::FloorDiv => BinaryOp::FloorDiv,
                    AugAssignOp::Mod => BinaryOp::Mod,
                    AugAssignOp::Pow => BinaryOp::Pow,
                    AugAssignOp::BitAnd => BinaryOp::BitAnd,
                    AugAssignOp::BitOr => BinaryOp::BitOr,
                    AugAssignOp::BitXor => BinaryOp::BitXor,
                    AugAssignOp::Shl => BinaryOp::Shl,
                    AugAssignOp::Shr => BinaryOp::Shr,
                };
                let _ = self.check_binary_op(bin_op, &target_ty, &val_ty, span);
                false
            }
            StmtKind::Expr(e) => {
                self.check_expr(*e, None);
                false
            }
            StmtKind::Return(opt_expr) => {
                let expected = self.current_ret_ty.clone().unwrap_or(Ty::Unit);
                match *opt_expr {
                    Some(e) => {
                        let actual = self.check_expr(e, Some(&expected));
                        self.check_assignable(&actual, &expected, span);
                    }
                    None => {
                        self.unify_or_error(&Ty::Unit, &expected, span);
                    }
                }
                true
            }
            StmtKind::Raise(e) => {
                let err_val_ty = self.check_expr(*e, self.current_err_ty.clone().as_ref());
                if let Some(expected_err) = self.current_err_ty.clone() {
                    self.check_assignable(&err_val_ty, &expected_err, span);
                } else if !self.is_caught_by_try(&err_val_ty) {
                    let fn_name = self
                        .current_fn
                        .and_then(|id| self.fns.get(&id))
                        .map(|f| f.name.as_str())
                        .unwrap_or("<fn>");
                    self.diags.emit(
                        Diagnostic::error(
                            codes::E0304,
                            format!(
                                "`raise` used inside `{fn_name}`, which has no `raises` clause"
                            ),
                        )
                        .with_primary_label(span, "cannot raise error here")
                        .with_help(format!(
                            "add `raises {}` to `{fn_name}` or wrap in `try`/`except`",
                            self.unifier.resolve_deep(&err_val_ty).display_name()
                        )),
                    );
                }
                true
            }
            StmtKind::Break(opt_e) => {
                if let Some(e) = *opt_e {
                    self.check_expr(e, None);
                }
                false
            }
            StmtKind::Continue | StmtKind::Pass | StmtKind::InlineRust { .. } | StmtKind::Error => {
                false
            }
            StmtKind::If {
                cond,
                then_block,
                elifs,
                else_block,
            } => {
                let cty = self.check_expr(*cond, Some(&Ty::Bool));
                self.unify_or_error(&cty, &Ty::Bool, self.arena.expr(*cond).span);
                let mut ret = self.check_block(then_block, None).1;
                for (ec, eb) in elifs {
                    let ecty = self.check_expr(*ec, Some(&Ty::Bool));
                    self.unify_or_error(&ecty, &Ty::Bool, self.arena.expr(*ec).span);
                    ret |= self.check_block(eb, None).1;
                }
                if let Some(eb) = else_block {
                    ret |= self.check_block(eb, None).1;
                }
                ret
            }
            StmtKind::While { cond, body } => {
                let cty = self.check_expr(*cond, Some(&Ty::Bool));
                self.unify_or_error(&cty, &Ty::Bool, self.arena.expr(*cond).span);
                self.check_block(body, None).1
            }
            StmtKind::For {
                pattern,
                iter,
                body,
            } => {
                let iter_ty = self.check_expr(*iter, None);
                let elem_ty =
                    self.extract_iter_element_ty(&iter_ty, *pattern, self.arena.expr(*iter).span);
                self.check_pattern(*pattern, &elem_ty);
                self.check_block(body, None).1
            }
            StmtKind::Match { scrutinee, arms } => {
                let scrut_ty = self.check_expr(*scrutinee, None);
                let mut ret = false;
                for arm in arms {
                    self.check_pattern(arm.pattern, &scrut_ty);
                    if let Some(g) = arm.guard {
                        let gty = self.check_expr(g, Some(&Ty::Bool));
                        self.unify_or_error(&gty, &Ty::Bool, self.arena.expr(g).span);
                    }
                    ret |= self.check_block(&arm.body, None).1;
                }
                self.check_match_exhaustiveness(&scrut_ty, arms, span, false);
                ret
            }
            StmtKind::Try {
                body,
                excepts,
                finally,
            } => {
                let mut catch_all = false;
                let mut caught_tys = Vec::new();
                for clause in excepts {
                    if let Some(tid) = clause.ty {
                        caught_tys.push(self.resolve_current_ast_type(tid));
                    } else {
                        catch_all = true;
                    }
                }
                self.try_stack.push(TryContext {
                    catch_all,
                    caught_tys: caught_tys.clone(),
                });
                let mut ret = self.check_block(body, None).1;
                self.try_stack.pop();

                for clause in excepts {
                    ret |= self.check_except_clause(clause);
                }
                if let Some(fb) = finally {
                    ret |= self.check_block(fb, None).1;
                }
                ret
            }
            StmtKind::With { items, body } => {
                for item in items {
                    let res_ty = self.check_expr(item.expr, None);
                    if let Some(sym) = item.binding {
                        if let Some(bdef) = self.find_decl_def(
                            item.span,
                            DefKind::Local,
                            self.current_fn,
                            Some(sym),
                        ) {
                            self.def_raw_types.insert(bdef, res_ty);
                        }
                    }
                }
                self.check_block(body, None).1
            }
            StmtKind::Spawn { body } => {
                let saved_async = self.current_is_async;
                self.current_is_async = false;
                let r = self.check_block(body, None).1;
                self.current_is_async = saved_async;
                r
            }
            StmtKind::Unsafe { body } => self.check_block(body, None).1,
            StmtKind::Item(item_id) => {
                if let ItemKind::Fn(nested_decl) = &self.arena.item(*item_id).kind {
                    if let Some(&nested_def) = self.resolved.item_defs.get(item_id) {
                        if !self.fns.contains_key(&nested_def) {
                            self.register_fn(
                                nested_def,
                                nested_decl,
                                FnSource::NestedItem(*item_id),
                                None,
                                Vec::new(),
                                None,
                            );
                        }
                        // Typecheck nested function immediately.
                        let saved_fn = self.current_fn;
                        let saved_async = self.current_is_async;
                        let saved_ret = self.current_ret_ty.clone();
                        let saved_err = self.current_err_ty.clone();
                        let saved_self = self.current_self_ty.clone();
                        let saved_scc = self.current_scc.clone();
                        let saved_def = std::mem::take(&mut self.current_deferred);
                        self.infer_scc(&[nested_def]);
                        self.current_fn = saved_fn;
                        self.current_is_async = saved_async;
                        self.current_ret_ty = saved_ret;
                        self.current_err_ty = saved_err;
                        self.current_self_ty = saved_self;
                        self.current_scc = saved_scc;
                        self.current_deferred = saved_def;
                    }
                }
                false
            }
        }
    }

    pub(super) fn check_except_clause(&mut self, clause: &ExceptClause) -> bool {
        let clause_ty = clause
            .ty
            .map(|tid| self.resolve_current_ast_type(tid))
            .unwrap_or_else(|| Ty::Opaque("Error".to_owned()));
        if let Some(sym) = clause.binding {
            if let Some(bdef) =
                self.find_decl_def(clause.span, DefKind::Local, self.current_fn, Some(sym))
            {
                self.def_raw_types.insert(bdef, clause_ty);
            }
        }
        self.check_block(&clause.body, None).1
    }
}
