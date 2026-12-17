//! List and dict comprehension lowering.

use super::*;

impl<'a, 'b> FnLowerer<'a, 'b> {
    pub(super) fn lower_list_comp(
        &mut self,
        expr_id: ExprId,
        element: ExprId,
        clauses: &[CompClause],
        span: Span,
    ) -> BirExpr {
        let list_ty = self.expr_type(expr_id).unwrap_or_else(|| {
            let ety = self.expr_type(element).unwrap_or(BirType::Unit);
            BirType::list(ety)
        });
        let comp_local = self.alloc_temp("list_comp", list_ty.clone(), span);
        let init_stmt = BirStmt::new(
            BirStmtKind::Let {
                local: comp_local,
                value: BirExpr::new(BirExprKind::List(Vec::new()), list_ty.clone(), span),
            },
            span,
        );

        let loop_stmt = self.build_comp_loops(clauses, 0, &mut |fl| {
            let elem_expr = fl.lower_expr(element);
            let push_call = BirExpr::new(
                BirExprKind::Call {
                    callee: BirCallee::Method {
                        receiver: Box::new(BirExpr::new(
                            BirExprKind::Local(comp_local),
                            list_ty.clone(),
                            span,
                        )),
                        name: "push".to_owned(),
                    },
                    type_args: Vec::new(),
                    args: vec![elem_expr],
                },
                BirType::Unit,
                span,
            );
            vec![BirStmt::new(BirStmtKind::Expr(push_call), span)]
        });

        let mut stmts = vec![init_stmt];
        stmts.extend(loop_stmt);
        let tail = BirExpr::new(BirExprKind::Local(comp_local), list_ty.clone(), span);
        BirExpr::new(
            BirExprKind::Block {
                stmts,
                tail: Some(Box::new(tail)),
            },
            list_ty,
            span,
        )
    }

    pub(super) fn lower_dict_comp(
        &mut self,
        expr_id: ExprId,
        key: ExprId,
        value: ExprId,
        clauses: &[CompClause],
        span: Span,
    ) -> BirExpr {
        let dict_ty = self.expr_type(expr_id).unwrap_or_else(|| {
            let kty = self.expr_type(key).unwrap_or(BirType::Unit);
            let vty = self.expr_type(value).unwrap_or(BirType::Unit);
            BirType::dict(kty, vty)
        });
        let comp_local = self.alloc_temp("dict_comp", dict_ty.clone(), span);
        let init_stmt = BirStmt::new(
            BirStmtKind::Let {
                local: comp_local,
                value: BirExpr::new(BirExprKind::Dict(Vec::new()), dict_ty.clone(), span),
            },
            span,
        );

        let loop_stmt = self.build_comp_loops(clauses, 0, &mut |fl| {
            let k_expr = fl.lower_expr(key);
            let v_expr = fl.lower_expr(value);
            let insert_call = BirExpr::new(
                BirExprKind::Call {
                    callee: BirCallee::Method {
                        receiver: Box::new(BirExpr::new(
                            BirExprKind::Local(comp_local),
                            dict_ty.clone(),
                            span,
                        )),
                        name: "insert".to_owned(),
                    },
                    type_args: Vec::new(),
                    args: vec![k_expr, v_expr],
                },
                BirType::Unit,
                span,
            );
            vec![BirStmt::new(BirStmtKind::Expr(insert_call), span)]
        });

        let mut stmts = vec![init_stmt];
        stmts.extend(loop_stmt);
        let tail = BirExpr::new(BirExprKind::Local(comp_local), dict_ty.clone(), span);
        BirExpr::new(
            BirExprKind::Block {
                stmts,
                tail: Some(Box::new(tail)),
            },
            dict_ty,
            span,
        )
    }

    pub(super) fn build_comp_loops<F>(
        &mut self,
        clauses: &[CompClause],
        idx: usize,
        leaf: &mut F,
    ) -> Vec<BirStmt>
    where
        F: FnMut(&mut Self) -> Vec<BirStmt>,
    {
        if idx >= clauses.len() {
            return leaf(self);
        }
        let clause = clauses[idx];
        let iter_expr = self.lower_expr(clause.iter);
        let elem_ty = self.infer_iter_elem_type(clause.pattern, &iter_expr);
        let (binding, mut body_stmts) = self.bind_for_pattern(clause.pattern, elem_ty, clause.span);
        let inner = self.build_comp_loops(clauses, idx + 1, leaf);
        if let Some(cond_id) = clause.cond {
            let cond = self.lower_expr(cond_id);
            body_stmts.push(BirStmt::new(
                BirStmtKind::If {
                    cond,
                    then_body: inner,
                    else_body: Vec::new(),
                },
                clause.span,
            ));
        } else {
            body_stmts.extend(inner);
        }
        vec![BirStmt::new(
            BirStmtKind::For {
                binding,
                iter: iter_expr,
                by_ref: BorrowMode::Owned,
                body: body_stmts,
            },
            clause.span,
        )]
    }
}
