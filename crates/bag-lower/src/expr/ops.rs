//! Operator, access, and control-flow expression lowering helpers.

use super::*;

impl<'a, 'b> FnLowerer<'a, 'b> {
    pub(super) fn lower_ident_expr(&mut self, expr_id: ExprId, sym: Symbol, span: Span) -> BirExpr {
        let name = self.lowerer.arena.resolve(sym).to_owned();
        if let Some(&def_id) = self.lowerer.resolved.expr_resolutions.get(&expr_id) {
            let def_kind = self.lowerer.resolved.def(def_id).kind;
            match def_kind {
                DefKind::Local | DefKind::Param | DefKind::SelfParam => {
                    let lid = self.resolve_local(expr_id, sym, span);
                    let ty = self
                        .expr_type(expr_id)
                        .unwrap_or_else(|| self.locals[lid.index()].ty.clone());
                    return BirExpr::new(BirExprKind::Local(lid), ty, span);
                }
                DefKind::Variant => {
                    if let Some((eid, ename, vname)) =
                        self.lowerer.def_to_variant.get(&def_id).cloned()
                    {
                        let ty = self.expr_type(expr_id).unwrap_or_else(|| BirType::Enum {
                            id: eid,
                            name: ename.clone(),
                            type_args: Vec::new(),
                        });
                        let type_args = match &ty {
                            BirType::Enum { type_args, .. } => type_args.clone(),
                            _ => Vec::new(),
                        };
                        return BirExpr::new(
                            BirExprKind::EnumInit {
                                enum_id: eid,
                                enum_name: ename,
                                variant: vname,
                                type_args,
                                fields: Vec::new(),
                            },
                            ty,
                            span,
                        );
                    }
                }
                DefKind::Const => {
                    if let Some(mut cexpr) = self.lowerer.const_values.get(&def_id).cloned() {
                        cexpr.span = span;
                        return cexpr;
                    }
                }
                DefKind::Builtin if name == "None" => {
                    let ty = self
                        .expr_type(expr_id)
                        .unwrap_or_else(|| BirType::option(BirType::Unit));
                    return BirExpr::new(BirExprKind::Lit(BirLit::None), ty, span);
                }
                DefKind::Import => {
                    if let Some(ext_path) = self.resolve_external_value_path(expr_id) {
                        let ty = self.expr_type(expr_id).unwrap_or(BirType::Unit);
                        return BirExpr::new(BirExprKind::ExternalPath(ext_path), ty, span);
                    }
                }
                _ => {}
            }
        }

        // Fallback lookup by name (constants, locals, None).
        if name == "None" {
            let ty = self
                .expr_type(expr_id)
                .unwrap_or_else(|| BirType::option(BirType::Unit));
            return BirExpr::new(BirExprKind::Lit(BirLit::None), ty, span);
        }
        if let Some(&lid) = self.name_to_local.get(&name) {
            let ty = self
                .expr_type(expr_id)
                .unwrap_or_else(|| self.locals[lid.index()].ty.clone());
            return BirExpr::new(BirExprKind::Local(lid), ty, span);
        }
        if let Some(mut cexpr) = self.lowerer.const_values_by_name.get(&name).cloned() {
            cexpr.span = span;
            return cexpr;
        }
        let ty = self.expr_type(expr_id).unwrap_or(BirType::Unit);
        let lid = self.resolve_local(expr_id, sym, span);
        BirExpr::new(BirExprKind::Local(lid), ty, span)
    }

    pub(super) fn lower_path_expr(
        &mut self,
        expr_id: ExprId,
        segments: &[Symbol],
        span: Span,
    ) -> BirExpr {
        if let Some(&def_id) = self.lowerer.resolved.expr_resolutions.get(&expr_id) {
            let def_kind = self.lowerer.resolved.def(def_id).kind;
            if def_kind == DefKind::Variant {
                if let Some((eid, ename, vname)) = self.lowerer.def_to_variant.get(&def_id).cloned()
                {
                    let ty = self.expr_type(expr_id).unwrap_or_else(|| BirType::Enum {
                        id: eid,
                        name: ename.clone(),
                        type_args: Vec::new(),
                    });
                    let type_args = match &ty {
                        BirType::Enum { type_args, .. } => type_args.clone(),
                        _ => Vec::new(),
                    };
                    return BirExpr::new(
                        BirExprKind::EnumInit {
                            enum_id: eid,
                            enum_name: ename,
                            variant: vname,
                            type_args,
                            fields: Vec::new(),
                        },
                        ty,
                        span,
                    );
                }
            } else if def_kind == DefKind::Const {
                if let Some(mut cexpr) = self.lowerer.const_values.get(&def_id).cloned() {
                    cexpr.span = span;
                    return cexpr;
                }
            } else if matches!(
                def_kind,
                DefKind::Local | DefKind::Param | DefKind::SelfParam
            ) {
                if let Some(&lid) = self.def_to_local.get(&def_id) {
                    let ty = self
                        .expr_type(expr_id)
                        .unwrap_or_else(|| self.locals[lid.index()].ty.clone());
                    return BirExpr::new(BirExprKind::Local(lid), ty, span);
                }
            }
        }

        // Fallback: `EnumName::Variant`
        let names: Vec<String> = segments
            .iter()
            .map(|&s| self.lowerer.arena.resolve(s).to_owned())
            .collect();
        if names.len() == 2 {
            if let Some(&eid) = self.lowerer.name_to_enum.get(&names[0]) {
                let ty = self.expr_type(expr_id).unwrap_or_else(|| BirType::Enum {
                    id: eid,
                    name: names[0].clone(),
                    type_args: Vec::new(),
                });
                let type_args = match &ty {
                    BirType::Enum { type_args, .. } => type_args.clone(),
                    _ => Vec::new(),
                };
                return BirExpr::new(
                    BirExprKind::EnumInit {
                        enum_id: eid,
                        enum_name: names[0].clone(),
                        variant: names[1].clone(),
                        type_args,
                        fields: Vec::new(),
                    },
                    ty,
                    span,
                );
            }
        }
        let ty = self.expr_type(expr_id).unwrap_or(BirType::Unit);
        BirExpr::new(
            BirExprKind::InlineRust {
                code: names.join("::"),
            },
            ty,
            span,
        )
    }

    pub(super) fn lower_unary_expr(
        &mut self,
        expr_id: ExprId,
        op: UnaryOp,
        operand: ExprId,
        span: Span,
    ) -> BirExpr {
        let inner = self.lower_expr(operand);
        let ty = self.expr_type(expr_id).unwrap_or_else(|| inner.ty.clone());
        match op {
            UnaryOp::Pos => inner,
            UnaryOp::Neg => {
                let inner_ty = peel_ref_or_smart_ptr(&inner.ty);
                if let Some(spec) = StdRegistry::global().find_unary_op(StdOpKind::Neg, inner_ty) {
                    return BirExpr::new(
                        BirExprKind::Call {
                            callee: BirCallee::External(canonical_op_rust_path(spec.rust_fn)),
                            type_args: Vec::new(),
                            args: vec![inner],
                        },
                        ty,
                        span,
                    );
                }
                BirExpr::new(
                    BirExprKind::Unary {
                        op: BirUnaryOp::Neg,
                        operand: Box::new(inner),
                    },
                    ty,
                    span,
                )
            }
            UnaryOp::Not => BirExpr::new(
                BirExprKind::Unary {
                    op: BirUnaryOp::Not,
                    operand: Box::new(inner),
                },
                BirType::Bool,
                span,
            ),
            UnaryOp::BitNot => BirExpr::new(
                BirExprKind::Unary {
                    op: BirUnaryOp::BitNot,
                    operand: Box::new(inner),
                },
                ty,
                span,
            ),
        }
    }

    pub(super) fn lower_binary_expr(
        &mut self,
        expr_id: ExprId,
        op: BinaryOp,
        lhs: ExprId,
        rhs: ExprId,
        span: Span,
    ) -> BirExpr {
        let l = self.lower_expr(lhs);
        let r = self.lower_expr(rhs);
        match op {
            BinaryOp::In => BirExpr::new(
                BirExprKind::Call {
                    callee: BirCallee::Method {
                        receiver: Box::new(r),
                        name: "contains".to_owned(),
                    },
                    type_args: Vec::new(),
                    args: vec![l],
                },
                BirType::Bool,
                span,
            ),
            BinaryOp::NotIn => {
                let contains = BirExpr::new(
                    BirExprKind::Call {
                        callee: BirCallee::Method {
                            receiver: Box::new(r),
                            name: "contains".to_owned(),
                        },
                        type_args: Vec::new(),
                        args: vec![l],
                    },
                    BirType::Bool,
                    span,
                );
                BirExpr::new(
                    BirExprKind::Unary {
                        op: BirUnaryOp::Not,
                        operand: Box::new(contains),
                    },
                    BirType::Bool,
                    span,
                )
            }
            _ => {
                let std_op = match op {
                    BinaryOp::Add => Some(StdOpKind::Add),
                    BinaryOp::Sub => Some(StdOpKind::Sub),
                    BinaryOp::Mul => Some(StdOpKind::Mul),
                    BinaryOp::Div => Some(StdOpKind::Div),
                    _ => None,
                };
                if let Some(sop) = std_op {
                    let l_ty = peel_ref_or_smart_ptr(&l.ty);
                    let r_ty = peel_ref_or_smart_ptr(&r.ty);
                    if let Some(spec) = StdRegistry::global().find_binary_op(sop, l_ty, r_ty) {
                        let ty = self
                            .expr_type(expr_id)
                            .unwrap_or_else(|| spec.ret_ty.clone());
                        return BirExpr::new(
                            BirExprKind::Call {
                                callee: BirCallee::External(canonical_op_rust_path(spec.rust_fn)),
                                type_args: Vec::new(),
                                args: vec![l, r],
                            },
                            ty,
                            span,
                        );
                    }
                }
                let bir_op = lower_bin_op(op);
                let ty = self.expr_type(expr_id).unwrap_or_else(|| {
                    if is_comparison_op(bir_op) {
                        BirType::Bool
                    } else {
                        l.ty.clone()
                    }
                });
                BirExpr::new(
                    BirExprKind::Binary {
                        op: bir_op,
                        lhs: Box::new(l),
                        rhs: Box::new(r),
                    },
                    ty,
                    span,
                )
            }
        }
    }

    pub(super) fn lower_field_expr(
        &mut self,
        expr_id: ExprId,
        object: ExprId,
        field: Symbol,
        span: Span,
    ) -> BirExpr {
        let field_name = self.lowerer.arena.resolve(field).to_owned();

        // Check if `Enum.UnitVariant` was resolved as a unit variant.
        if let Some(&def_id) = self.lowerer.resolved.expr_resolutions.get(&expr_id) {
            if self.lowerer.resolved.def(def_id).kind == DefKind::Variant {
                if let Some((eid, ename, vname)) = self.lowerer.def_to_variant.get(&def_id).cloned()
                {
                    let ty = self.expr_type(expr_id).unwrap_or_else(|| BirType::Enum {
                        id: eid,
                        name: ename.clone(),
                        type_args: Vec::new(),
                    });
                    let type_args = match &ty {
                        BirType::Enum { type_args, .. } => type_args.clone(),
                        _ => Vec::new(),
                    };
                    return BirExpr::new(
                        BirExprKind::EnumInit {
                            enum_id: eid,
                            enum_name: ename,
                            variant: vname,
                            type_args,
                            fields: Vec::new(),
                        },
                        ty,
                        span,
                    );
                }
            }
        }

        if let Some(ext_path) = self.resolve_external_value_path(expr_id) {
            let ty = self.expr_type(expr_id).unwrap_or(BirType::Unit);
            return BirExpr::new(BirExprKind::ExternalPath(ext_path), ty, span);
        }

        if let Some(import_segs) = self.collect_import_field_chain(expr_id) {
            let ty = self.expr_type(expr_id).unwrap_or(BirType::Unit);
            return BirExpr::new(BirExprKind::ExternalPath(import_segs.join("::")), ty, span);
        }

        // Also check if `object` resolved to `DefKind::Enum` (`MathError.DivZero`).
        if let Some(&obj_def) = self.lowerer.resolved.expr_resolutions.get(&object) {
            if self.lowerer.resolved.def(obj_def).kind == DefKind::Enum {
                if let Some(&eid) = self.lowerer.def_to_enum.get(&obj_def) {
                    let ename = self.lowerer.resolved.def(obj_def).name.clone();
                    let ty = self.expr_type(expr_id).unwrap_or_else(|| BirType::Enum {
                        id: eid,
                        name: ename.clone(),
                        type_args: Vec::new(),
                    });
                    let type_args = match &ty {
                        BirType::Enum { type_args, .. } => type_args.clone(),
                        _ => Vec::new(),
                    };
                    return BirExpr::new(
                        BirExprKind::EnumInit {
                            enum_id: eid,
                            enum_name: ename,
                            variant: field_name,
                            type_args,
                            fields: Vec::new(),
                        },
                        ty,
                        span,
                    );
                }
            }
        }

        let base = self.lower_expr(object);
        let ty = self
            .expr_type(expr_id)
            .or_else(|| self.lookup_field_type(&base.ty, &field_name))
            .unwrap_or(BirType::Unit);
        BirExpr::new(
            BirExprKind::Field {
                base: Box::new(base),
                field: field_name,
            },
            ty,
            span,
        )
    }

    pub(super) fn lower_index_expr(
        &mut self,
        expr_id: ExprId,
        object: ExprId,
        index: ExprId,
        span: Span,
    ) -> BirExpr {
        let base = self.lower_expr(object);
        let idx = self.lower_expr(index);
        let base_ty = peel_ref_or_smart_ptr(&base.ty);
        let idx_ty = peel_ref_or_smart_ptr(&idx.ty);
        if let Some(spec) = StdRegistry::global().find_index_op(base_ty, idx_ty) {
            let ty = self
                .expr_type(expr_id)
                .unwrap_or_else(|| spec.ret_ty.clone());
            return BirExpr::new(
                BirExprKind::Call {
                    callee: BirCallee::External(canonical_op_rust_path(spec.rust_fn)),
                    type_args: Vec::new(),
                    args: vec![base, idx],
                },
                ty,
                span,
            );
        }
        let ty = self.expr_type(expr_id).unwrap_or_else(|| match &base.ty {
            BirType::List(elem) => elem.as_ref().clone(),
            BirType::Dict { value, .. } => value.as_ref().clone(),
            BirType::Str => BirType::Char,
            _ => BirType::Unit,
        });
        BirExpr::new(
            BirExprKind::Index {
                base: Box::new(base),
                index: Box::new(idx),
            },
            ty,
            span,
        )
    }

    pub(super) fn lower_slice_expr(
        &mut self,
        expr_id: ExprId,
        object: ExprId,
        start: Option<ExprId>,
        end: Option<ExprId>,
        step: Option<ExprId>,
        span: Span,
    ) -> BirExpr {
        let base = self.lower_expr(object);
        let ty = self.expr_type(expr_id).unwrap_or_else(|| base.ty.clone());
        let s = start.map(|e| Box::new(self.lower_expr(e)));
        let e = end.map(|e| Box::new(self.lower_expr(e)));
        if let Some(st) = step {
            let st_expr = self.lower_expr(st);
            let range = BirExpr::new(
                BirExprKind::Range {
                    start: s,
                    end: e,
                    inclusive: false,
                },
                BirType::Opaque("Range".to_owned()),
                span,
            );
            BirExpr::new(
                BirExprKind::Call {
                    callee: BirCallee::Builtin("slice_step".to_owned()),
                    type_args: Vec::new(),
                    args: vec![base, range, st_expr],
                },
                ty,
                span,
            )
        } else {
            let range = BirExpr::new(
                BirExprKind::Range {
                    start: s,
                    end: e,
                    inclusive: false,
                },
                BirType::Opaque("Range".to_owned()),
                span,
            );
            BirExpr::new(
                BirExprKind::Index {
                    base: Box::new(base),
                    index: Box::new(range),
                },
                ty,
                span,
            )
        }
    }

    pub(super) fn lower_match_expr(
        &mut self,
        expr_id: ExprId,
        scrutinee: ExprId,
        arms: &[MatchArm],
        span: Span,
    ) -> BirExpr {
        let scrut = self.lower_expr(scrutinee);
        let scrut_ty = scrut.ty.clone();
        let result_ty = self.expr_type(expr_id).unwrap_or(BirType::Unit);

        if result_ty == BirType::Unit {
            let bir_arms = arms
                .iter()
                .map(|arm| self.lower_match_arm(arm, &scrut_ty, None))
                .collect();
            BirExpr::new(
                BirExprKind::Block {
                    stmts: vec![BirStmt::new(
                        BirStmtKind::Match {
                            scrutinee: scrut,
                            arms: bir_arms,
                        },
                        span,
                    )],
                    tail: None,
                },
                BirType::Unit,
                span,
            )
        } else {
            let opt_ty = BirType::option(result_ty.clone());
            let res_local = self.alloc_temp("match_res", opt_ty.clone(), span);
            let init = BirStmt::new(
                BirStmtKind::Let {
                    local: res_local,
                    value: BirExpr::new(BirExprKind::Lit(BirLit::None), opt_ty.clone(), span),
                },
                span,
            );
            let bir_arms = arms
                .iter()
                .map(|arm| self.lower_match_arm(arm, &scrut_ty, Some((res_local, opt_ty.clone()))))
                .collect();
            let match_stmt = BirStmt::new(
                BirStmtKind::Match {
                    scrutinee: scrut,
                    arms: bir_arms,
                },
                span,
            );
            let tail = BirExpr::new(
                BirExprKind::Call {
                    callee: BirCallee::Method {
                        receiver: Box::new(BirExpr::new(
                            BirExprKind::Local(res_local),
                            opt_ty,
                            span,
                        )),
                        name: "unwrap".to_owned(),
                    },
                    type_args: Vec::new(),
                    args: Vec::new(),
                },
                result_ty.clone(),
                span,
            );
            BirExpr::new(
                BirExprKind::Block {
                    stmts: vec![init, match_stmt],
                    tail: Some(Box::new(tail)),
                },
                result_ty,
                span,
            )
        }
    }

    pub(super) fn lower_await_expr(
        &mut self,
        expr_id: ExprId,
        expr: ExprId,
        span: Span,
    ) -> BirExpr {
        let inner = self.lower_expr(expr);
        let ty = self.expr_type(expr_id).unwrap_or_else(|| match &inner.ty {
            BirType::Future(out) => match out.as_ref() {
                BirType::Result { ok, .. }
                    if self.lowerer.typed.auto_try_exprs.contains(&expr_id) =>
                {
                    ok.as_ref().clone()
                }
                other => other.clone(),
            },
            BirType::Named { name, type_args } => {
                if let Some(spec) = StdRegistry::global().find_type(name) {
                    if let Some(out_bir) = &spec.future_output {
                        return substitute_std_type_params(out_bir, &spec.type_params, type_args);
                    }
                }
                BirType::Unit
            }
            _ => BirType::Unit,
        });
        BirExpr::new(
            BirExprKind::Await {
                inner: Box::new(inner),
            },
            ty,
            span,
        )
    }

    pub(super) fn lower_lambda_expr(
        &mut self,
        expr_id: ExprId,
        params: &[Param],
        ret_ty: Option<TypeId>,
        body: ExprId,
        span: Span,
    ) -> BirExpr {
        let expr_fn_ty = self.expr_type(expr_id);
        let (inferred_param_tys, inferred_ret) = match &expr_fn_ty {
            Some(BirType::FnPtr { params: ps, ret }) => (ps.clone(), Some((**ret).clone())),
            _ => (Vec::new(), None),
        };
        let lambda_ret = inferred_ret
            .or_else(|| ret_ty.map(|t| self.lowerer.lower_type(t, self.self_ty.as_ref())))
            .or_else(|| self.expr_type(body))
            .unwrap_or(BirType::Unit);

        let mut saved_names: Vec<(String, Option<LocalId>)> = Vec::new();
        let mut saved_defs: Vec<(DefId, Option<LocalId>)> = Vec::new();
        let mut bir_params: Vec<(LocalId, String, BirType)> = Vec::with_capacity(params.len());

        for (i, p) in params.iter().enumerate() {
            let pname = self.lowerer.arena.resolve(p.name).to_owned();
            let pdef = self.lowerer.resolved.decl_defs.get(&p.span).copied();
            let pty = pdef
                .and_then(|d| self.lowerer.typed.def_types.get(&d))
                .map(|t| self.lowerer.remap_type(t))
                .or_else(|| inferred_param_tys.get(i).cloned())
                .or_else(|| {
                    p.ty.map(|t| self.lowerer.lower_type(t, self.self_ty.as_ref()))
                })
                .unwrap_or(BirType::Unit);

            let lid = self.alloc_local(pname.clone(), pty.clone(), p.span);
            let prev_name = self.name_to_local.insert(pname.clone(), lid);
            saved_names.push((pname.clone(), prev_name));
            if let Some(d) = pdef {
                let prev_def = self.def_to_local.insert(d, lid);
                saved_defs.push((d, prev_def));
            }
            bir_params.push((lid, pname, pty));
        }

        let saved_ret_ty = std::mem::replace(&mut self.ret_ty, lambda_ret.clone());
        let saved_err_ty = self.err_ty.take();

        let body_expr = self.lower_expr(body);

        self.ret_ty = saved_ret_ty;
        self.err_ty = saved_err_ty;

        for (name, prev) in saved_names.into_iter().rev() {
            if let Some(id) = prev {
                self.name_to_local.insert(name, id);
            } else {
                self.name_to_local.remove(&name);
            }
        }
        for (def, prev) in saved_defs.into_iter().rev() {
            if let Some(id) = prev {
                self.def_to_local.insert(def, id);
            } else {
                self.def_to_local.remove(&def);
            }
        }

        let param_tys: Vec<BirType> = bir_params.iter().map(|(_, _, t)| t.clone()).collect();
        let fn_ty = expr_fn_ty.unwrap_or(BirType::FnPtr {
            params: param_tys,
            ret: Box::new(lambda_ret.clone()),
        });
        let default_move = matches!(self.ret_ty, BirType::FnPtr { .. });
        BirExpr::new(
            BirExprKind::Closure {
                params: bir_params,
                ret_ty: lambda_ret,
                body: Box::new(body_expr),
                is_move: default_move,
            },
            fn_ty,
            span,
        )
    }
}
