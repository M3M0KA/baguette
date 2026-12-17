//! Function body, statement, expression, pattern, and place lowering from AST to BIR.

use std::collections::{BTreeSet, HashMap};

use bag_ast::{
    AugAssignOp, BinaryOp, Block, CallArg, CompClause, ExceptClause, ExprId, ExprKind,
    FStringSegment, FieldPattern, FnDecl, Literal, MatchArm, PatternId, PatternKind, StmtId,
    StmtKind, TypeId, UnaryOp,
};
use bag_bir::{
    BirBinOp, BirCallee, BirExpr, BirExprKind, BirFn, BirFormatPart, BirLit, BirLocal,
    BirMatchArm, BirParam, BirPattern, BirPlace, BirStmt, BirStmtKind, BirType, BirUnaryOp,
    BorrowMode, FnId, LocalId, SmartPtrKind,
};
use bag_resolve::{DefId, DefKind, ImportTarget};
use bag_span::Span;
use bag_std_registry::{canonical_op_rust_path, StdOpKind, StdRegistry};

use crate::{smart_ptr_of, Lowerer};

/// Context for lowering a single [`FnDecl`] body into a [`BirFn`].
pub(crate) struct FnLowerer<'a, 'b> {
    pub lowerer: &'a mut Lowerer<'b>,
    pub locals: Vec<BirLocal>,
    pub def_to_local: HashMap<DefId, LocalId>,
    pub name_to_local: HashMap<String, LocalId>,
    pub self_local: Option<LocalId>,
    pub self_ty: Option<BirType>,
    pub ret_ty: BirType,
    pub err_ty: Option<BirType>,
    pub temp_counter: u32,
}

pub(crate) struct EnumInitParams {
    pub enum_id: bag_bir::EnumId,
    pub enum_name: String,
    pub variant: String,
    pub type_args: Vec<BirType>,
    pub args: Vec<CallArg>,
    pub ret_ty: Option<BirType>,
    pub span: Span,
}

impl<'a, 'b> FnLowerer<'a, 'b> {
    pub fn lower_fn(
        lowerer: &'a mut Lowerer<'b>,
        fn_id: FnId,
        fn_def: Option<DefId>,
        decl: &FnDecl,
        self_ty: Option<BirType>,
    ) -> BirFn {
        let sig = fn_def.and_then(|d| lowerer.typed.fn_sigs.get(&d).cloned());

        let name = lowerer.arena.resolve(decl.name).to_owned();
        let is_pub = sig.as_ref().map(|s| s.is_pub).unwrap_or(decl.vis.is_pub());
        let is_async = sig.as_ref().map(|s| s.is_async).unwrap_or(decl.is_async);

        let generics = if let Some(s) = &sig {
            if !s.generics.is_empty() {
                s.generics
                    .iter()
                    .map(|g| lowerer.remap_generic_param(g))
                    .collect()
            } else {
                lowerer.lower_generics(&decl.generics, self_ty.as_ref())
            }
        } else {
            lowerer.lower_generics(&decl.generics, self_ty.as_ref())
        };

        let ret_ty = if let Some(s) = &sig {
            lowerer.remap_type(&s.ret_ty)
        } else if let Some(rt) = decl.ret_ty {
            lowerer.lower_type(rt, self_ty.as_ref())
        } else {
            BirType::Unit
        };

        let err_ty = if let Some(s) = &sig {
            s.err_ty.as_ref().map(|t| lowerer.remap_type(t))
        } else {
            decl.raises_ty.map(|t| lowerer.lower_type(t, self_ty.as_ref()))
        };

        let mut fl = FnLowerer {
            lowerer,
            locals: Vec::new(),
            def_to_local: HashMap::new(),
            name_to_local: HashMap::new(),
            self_local: None,
            self_ty: self_ty.clone(),
            ret_ty: ret_ty.clone(),
            err_ty: err_ty.clone(),
            temp_counter: 0,
        };

        let mut params = Vec::new();

        // 1. Optional `self` parameter.
        if let Some(sp) = decl.self_param {
            let (self_def, recv_ty) = if let Some((sd, sty)) = sig.as_ref().and_then(|s| s.self_param.clone()) {
                (Some(sd), fl.lowerer.remap_type(&sty))
            } else {
                let sd = fl.lowerer.resolved.decl_defs.get(&sp.span).copied();
                let sty = self_ty.clone().unwrap_or(BirType::Unit);
                (sd, sty)
            };
            let local_id = fl.alloc_local("self".to_owned(), recv_ty.clone(), sp.span);
            fl.self_local = Some(local_id);
            fl.self_ty = Some(recv_ty.clone());
            if let Some(sd) = self_def {
                fl.def_to_local.insert(sd, local_id);
            }
            fl.name_to_local.insert("self".to_owned(), local_id);
            params.push(BirParam {
                local: local_id,
                name: "self".to_owned(),
                ty: recv_ty,
                borrow: BorrowMode::Owned,
                is_self: true,
                span: sp.span,
            });
        } else if let Some((sd, sty)) = sig.as_ref().and_then(|s| s.self_param.clone()) {
            let recv_ty = fl.lowerer.remap_type(&sty);
            let local_id = fl.alloc_local("self".to_owned(), recv_ty.clone(), decl.span);
            fl.self_local = Some(local_id);
            fl.self_ty = Some(recv_ty.clone());
            fl.def_to_local.insert(sd, local_id);
            fl.name_to_local.insert("self".to_owned(), local_id);
            params.push(BirParam {
                local: local_id,
                name: "self".to_owned(),
                ty: recv_ty,
                borrow: BorrowMode::Owned,
                is_self: true,
                span: decl.span,
            });
        }

        // 2. Regular parameters.
        for (idx, param) in decl.params.iter().enumerate() {
            let pname = fl.lowerer.arena.resolve(param.name).to_owned();
            let sig_param = sig.as_ref().and_then(|s| s.params.get(idx));
            let param_def = sig_param
                .map(|(d, _, _)| *d)
                .or_else(|| fl.lowerer.resolved.decl_defs.get(&param.span).copied())
                .or_else(|| {
                    fn_def.and_then(|parent| {
                        fl.lowerer
                            .resolved
                            .defs
                            .iter()
                            .find(|d| {
                                d.kind == DefKind::Param
                                    && d.parent == Some(parent)
                                    && d.name == pname
                            })
                            .map(|d| d.id)
                    })
                });
            let pty = if let Some((_, _, ty)) = sig_param {
                fl.lowerer.remap_type(ty)
            } else if let Some(ty) = param_def.and_then(|d| fl.lowerer.typed.def_types.get(&d)) {
                fl.lowerer.remap_type(ty)
            } else if let Some(ty_id) = param.ty {
                fl.lowerer.lower_type(ty_id, fl.self_ty.as_ref())
            } else {
                BirType::Unit
            };

            let local_id = fl.alloc_local(pname.clone(), pty.clone(), param.span);
            if let Some(pd) = param_def {
                fl.def_to_local.insert(pd, local_id);
            }
            fl.name_to_local.insert(pname.clone(), local_id);
            params.push(BirParam {
                local: local_id,
                name: pname,
                ty: pty,
                borrow: BorrowMode::Owned,
                is_self: false,
                span: param.span,
            });
        }

        // 3. Lower body statements & optional tail expression.
        let body = if let Some(block) = &decl.body {
            let mut stmts = fl.lower_block_stmts(block);
            if let Some(tail_id) = block.tail {
                let tail_expr = fl.lower_expr(tail_id);
                let tail_span = tail_expr.span;
                if fl.ret_ty != BirType::Unit || fl.err_ty.is_some() {
                    let coerced = coerce_to_expected(tail_expr, &fl.ret_ty);
                    stmts.push(BirStmt::new(BirStmtKind::Return(Some(coerced)), tail_span));
                } else {
                    stmts.push(BirStmt::new(BirStmtKind::Expr(tail_expr), tail_span));
                }
            }
            stmts
        } else {
            Vec::new()
        };

        BirFn {
            id: fn_id,
            name,
            is_pub,
            is_async,
            generics,
            params,
            ret_ty,
            err_ty,
            locals: fl.locals,
            body,
            span: decl.span,
        }
    }

    pub fn alloc_local(&mut self, name: String, ty: BirType, span: Span) -> LocalId {
        let id = LocalId(self.locals.len() as u32);
        let ptr = smart_ptr_of(&ty);
        self.locals.push(BirLocal {
            id,
            name,
            ty,
            is_mut: false,
            ptr,
            span,
        });
        id
    }

    pub fn alloc_temp(&mut self, prefix: &str, ty: BirType, span: Span) -> LocalId {
        let idx = self.temp_counter;
        self.temp_counter += 1;
        self.alloc_local(format!("__{prefix}_{idx}"), ty, span)
    }

    fn lower_block_stmts(&mut self, block: &Block) -> Vec<BirStmt> {
        let mut out = Vec::with_capacity(block.stmts.len());
        for &stmt_id in &block.stmts {
            self.lower_stmt(stmt_id, &mut out);
        }
        out
    }

    fn lower_stmt(&mut self, stmt_id: StmtId, out: &mut Vec<BirStmt>) {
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
                        .or_else(|| {
                            ty.map(|t| self.lowerer.lower_type(t, self.self_ty.as_ref()))
                        })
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
                out.push(BirStmt::new(BirStmtKind::InlineRust { code: code_str }, span));
            }

            StmtKind::Item(item_id) => {
                self.lowerer.lower_nested_item(item_id);
            }
        }
    }

    fn lower_block_with_tail_expr(&mut self, block: &Block) -> Vec<BirStmt> {
        let mut stmts = self.lower_block_stmts(block);
        if let Some(tail_id) = block.tail {
            let expr = self.lower_expr(tail_id);
            let sp = expr.span;
            stmts.push(BirStmt::new(BirStmtKind::Expr(expr), sp));
        }
        stmts
    }

    fn lower_try_stmt(
        &mut self,
        body: &Block,
        excepts: &[ExceptClause],
        finally: Option<&Block>,
        span: Span,
        out: &mut Vec<BirStmt>,
    ) {
        let err_ty = excepts
            .iter()
            .find_map(|ex| ex.ty.map(|t| self.lowerer.lower_type(t, self.self_ty.as_ref())))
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
        let ok_wrapped = BirExpr::new(BirExprKind::Ok(Box::new(ok_expr)), res_ty.clone(), body.span);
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
                    BirStmtKind::Raise(BirExpr::new(
                        BirExprKind::Local(err_local),
                        err_ty,
                        span,
                    )),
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

    fn lower_match_arm(
        &mut self,
        arm: &MatchArm,
        scrut_ty: &BirType,
        assign_result_to: Option<(LocalId, BirType)>,
    ) -> BirMatchArm {
        let pattern = self.lower_pattern(arm.pattern, scrut_ty);
        let guard = arm.guard.map(|g| self.lower_expr(g));
        let mut body = self.lower_block_stmts(&arm.body);
        if let Some(tail_id) = arm.body.tail {
            let tail_expr = self.lower_expr(tail_id);
            let tail_span = tail_expr.span;
            if let Some((res_local, opt_ty)) = assign_result_to {
                let inner_ty = match &opt_ty {
                    BirType::Option(inner) => inner.as_ref().clone(),
                    other => other.clone(),
                };
                let coerced = coerce_to_expected(tail_expr, &inner_ty);
                body.push(BirStmt::new(
                    BirStmtKind::Assign {
                        target: BirPlace::Local(res_local),
                        value: BirExpr::new(BirExprKind::Some(Box::new(coerced)), opt_ty, tail_span),
                    },
                    tail_span,
                ));
            } else {
                body.push(BirStmt::new(BirStmtKind::Expr(tail_expr), tail_span));
            }
        }
        BirMatchArm {
            pattern,
            guard,
            body,
            span: arm.span,
        }
    }

    fn lower_pattern(&mut self, pat_id: PatternId, expected_ty: &BirType) -> BirPattern {
        let pat = self.lowerer.arena.pattern(pat_id).clone();
        let pat_ty = self
            .lowerer
            .typed
            .pattern_types
            .get(&pat_id)
            .map(|t| self.lowerer.remap_type(t))
            .unwrap_or_else(|| expected_ty.clone());

        match pat.kind {
            PatternKind::Wildcard | PatternKind::Error => BirPattern::Wildcard,

            PatternKind::Ident(sym) => {
                let name = self.lowerer.arena.resolve(sym).to_owned();
                if let Some(&def_id) = self.lowerer.resolved.pattern_resolutions.get(&pat_id) {
                    let def = self.lowerer.resolved.def(def_id).clone();
                    if def.kind == DefKind::Variant {
                        if let Some((_, enum_name, var_name)) =
                            self.lowerer.def_to_variant.get(&def_id)
                        {
                            return BirPattern::Variant {
                                enum_name: enum_name.clone(),
                                variant: var_name.clone(),
                                fields: Vec::new(),
                            };
                        }
                    }
                    if def.kind == DefKind::Builtin && def.name == "None" {
                        return BirPattern::Literal(BirLit::None);
                    }
                    let local_ty = self
                        .lowerer
                        .typed
                        .def_types
                        .get(&def_id)
                        .map(|t| self.lowerer.remap_type(t))
                        .unwrap_or(pat_ty);
                    let lid = self.alloc_local(name.clone(), local_ty, pat.span);
                    self.def_to_local.insert(def_id, lid);
                    self.name_to_local.insert(name, lid);
                    return BirPattern::Bind {
                        local: lid,
                        mode: BorrowMode::Owned,
                    };
                }
                if name == "None" {
                    return BirPattern::Literal(BirLit::None);
                }
                // Check if name matches a unit variant of expected_ty enum.
                if let BirType::Enum { id, name: ename, .. } = expected_ty {
                    if let Some(e) = self.lowerer.bir.get_enum(*id) {
                        if e.variants.iter().any(|v| v.name == name) {
                            return BirPattern::Variant {
                                enum_name: ename.clone(),
                                variant: name,
                                fields: Vec::new(),
                            };
                        }
                    }
                }
                let lid = self.alloc_local(name.clone(), pat_ty, pat.span);
                self.name_to_local.insert(name, lid);
                BirPattern::Bind {
                    local: lid,
                    mode: BorrowMode::Owned,
                }
            }

            PatternKind::Literal(lit) => {
                BirPattern::Literal(lower_literal(self.lowerer.arena, lit, &pat_ty))
            }

            PatternKind::Tuple(sub_pats) => {
                let elem_tys: Vec<BirType> = match &pat_ty {
                    BirType::Tuple(ts) => ts.clone(),
                    _ => vec![BirType::Unit; sub_pats.len()],
                };
                let lowered = sub_pats
                    .iter()
                    .enumerate()
                    .map(|(i, &pid)| {
                        let ety = elem_tys.get(i).cloned().unwrap_or(BirType::Unit);
                        self.lower_pattern(pid, &ety)
                    })
                    .collect();
                BirPattern::Tuple(lowered)
            }

            PatternKind::Variant {
                path,
                fields,
                has_rest: _,
            } => self.lower_variant_or_struct_pattern(pat_id, &path, &fields, &pat_ty),

            PatternKind::Or(alts) => {
                let lowered = alts
                    .iter()
                    .map(|&pid| self.lower_pattern(pid, &pat_ty))
                    .collect();
                BirPattern::Or(lowered)
            }

            PatternKind::Range { .. } => BirPattern::Wildcard,
        }
    }

    fn lower_variant_or_struct_pattern(
        &mut self,
        pat_id: PatternId,
        path: &[bag_ast::Symbol],
        fields: &[FieldPattern],
        pat_ty: &BirType,
    ) -> BirPattern {
        let names: Vec<String> = path
            .iter()
            .map(|&s| self.lowerer.arena.resolve(s).to_owned())
            .collect();

        // Check resolved definition first.
        if let Some(&def_id) = self.lowerer.resolved.pattern_resolutions.get(&pat_id) {
            let kind = self.lowerer.resolved.def(def_id).kind;
            if kind == DefKind::Struct {
                if let Some(&sid) = self.lowerer.def_to_struct.get(&def_id) {
                    let (sname, sfields): (String, Vec<(String, BirType)>) = self
                        .lowerer
                        .bir
                        .get_struct(sid)
                        .map(|s| {
                            (
                                s.name.clone(),
                                s.fields.iter().map(|f| (f.name.clone(), f.ty.clone())).collect(),
                            )
                        })
                        .unwrap_or_else(|| (names.join("::"), Vec::new()));
                    let bir_fields = fields
                        .iter()
                        .enumerate()
                        .map(|(idx, fp)| {
                            let fname = fp
                                .name
                                .map(|s| self.lowerer.arena.resolve(s).to_owned())
                                .or_else(|| sfields.get(idx).map(|(n, _)| n.clone()))
                                .unwrap_or_else(|| idx.to_string());
                            let fty = sfields
                                .iter()
                                .find(|(n, _)| n == &fname)
                                .map(|(_, t)| t.clone())
                                .unwrap_or(BirType::Unit);
                            let sub = self.lower_pattern(fp.pattern, &fty);
                            (fname, sub)
                        })
                        .collect();
                    return BirPattern::Struct {
                        struct_name: sname,
                        fields: bir_fields,
                    };
                }
            } else if kind == DefKind::Variant {
                if let Some((eid, ename, vname)) = self.lowerer.def_to_variant.get(&def_id).cloned()
                {
                    let vfields: Vec<(String, BirType)> = self
                        .lowerer
                        .bir
                        .get_enum(eid)
                        .and_then(|e| e.variants.iter().find(|v| v.name == vname))
                        .map(|v| v.fields.iter().map(|f| (f.name.clone(), f.ty.clone())).collect())
                        .unwrap_or_default();
                    let bir_fields = self.lower_variant_field_patterns(fields, &vfields);
                    return BirPattern::Variant {
                        enum_name: ename,
                        variant: vname,
                        fields: bir_fields,
                    };
                }
            }
        }

        // Builtin Option/Result patterns: Some(x), None, Ok(x), Err(e).
        if let Some(last) = names.last().map(String::as_str) {
            match last {
                "Some" => {
                    let inner_ty = match pat_ty {
                        BirType::Option(inner) => inner.as_ref().clone(),
                        _ => BirType::Unit,
                    };
                    let bir_fields = fields
                        .iter()
                        .map(|fp| (None, self.lower_pattern(fp.pattern, &inner_ty)))
                        .collect();
                    return BirPattern::Variant {
                        enum_name: "Option".to_owned(),
                        variant: "Some".to_owned(),
                        fields: bir_fields,
                    };
                }
                "None" => {
                    return BirPattern::Literal(BirLit::None);
                }
                "Ok" => {
                    let ok_ty = match pat_ty {
                        BirType::Result { ok, .. } => ok.as_ref().clone(),
                        _ => BirType::Unit,
                    };
                    let bir_fields = fields
                        .iter()
                        .map(|fp| (None, self.lower_pattern(fp.pattern, &ok_ty)))
                        .collect();
                    return BirPattern::Variant {
                        enum_name: "Result".to_owned(),
                        variant: "Ok".to_owned(),
                        fields: bir_fields,
                    };
                }
                "Err" => {
                    let err_ty = match pat_ty {
                        BirType::Result { err, .. } => err.as_ref().clone(),
                        _ => BirType::Unit,
                    };
                    let bir_fields = fields
                        .iter()
                        .map(|fp| (None, self.lower_pattern(fp.pattern, &err_ty)))
                        .collect();
                    return BirPattern::Variant {
                        enum_name: "Result".to_owned(),
                        variant: "Err".to_owned(),
                        fields: bir_fields,
                    };
                }
                _ => {}
            }
        }

        // Fallback using `path` segments and `pat_ty`.
        let (enum_name, variant) = if names.len() >= 2 {
            (names[..names.len() - 1].join("::"), names.last().cloned().unwrap_or_default())
        } else if let BirType::Enum { name, .. } = pat_ty {
            (name.clone(), names.first().cloned().unwrap_or_default())
        } else if let BirType::Struct { id, name, .. } = pat_ty {
            let sfields: Vec<(String, BirType)> = self
                .lowerer
                .bir
                .get_struct(*id)
                .map(|s| s.fields.iter().map(|f| (f.name.clone(), f.ty.clone())).collect())
                .unwrap_or_default();
            let bir_fields = fields
                .iter()
                .enumerate()
                .map(|(idx, fp)| {
                    let fname = fp
                        .name
                        .map(|s| self.lowerer.arena.resolve(s).to_owned())
                        .or_else(|| sfields.get(idx).map(|(n, _)| n.clone()))
                        .unwrap_or_else(|| idx.to_string());
                    let fty = sfields
                        .iter()
                        .find(|(n, _)| n == &fname)
                        .map(|(_, t)| t.clone())
                        .unwrap_or(BirType::Unit);
                    (fname, self.lower_pattern(fp.pattern, &fty))
                })
                .collect();
            return BirPattern::Struct {
                struct_name: name.clone(),
                fields: bir_fields,
            };
        } else {
            (String::new(), names.first().cloned().unwrap_or_default())
        };

        let vfields: Vec<(String, BirType)> = self
            .lowerer
            .name_to_enum
            .get(&enum_name)
            .copied()
            .and_then(|eid| self.lowerer.bir.get_enum(eid))
            .and_then(|e| e.variants.iter().find(|v| v.name == variant))
            .map(|v| v.fields.iter().map(|f| (f.name.clone(), f.ty.clone())).collect())
            .unwrap_or_default();

        let bir_fields = self.lower_variant_field_patterns(fields, &vfields);
        BirPattern::Variant {
            enum_name,
            variant,
            fields: bir_fields,
        }
    }

    fn lower_variant_field_patterns(
        &mut self,
        fields: &[FieldPattern],
        vfields: &[(String, BirType)],
    ) -> Vec<(Option<String>, BirPattern)> {
        fields
            .iter()
            .enumerate()
            .map(|(idx, fp)| {
                let name = fp
                    .name
                    .map(|s| self.lowerer.arena.resolve(s).to_owned())
                    .or_else(|| {
                        vfields
                            .get(idx)
                            .filter(|(vn, _)| is_named_variant_field(vn))
                            .map(|(vn, _)| vn.clone())
                    });
                let fty = if let Some(ref n) = name {
                    vfields
                        .iter()
                        .find(|(vn, _)| vn == n)
                        .map(|(_, t)| t.clone())
                } else {
                    vfields.get(idx).map(|(_, t)| t.clone())
                }
                .unwrap_or(BirType::Unit);
                let sub = self.lower_pattern(fp.pattern, &fty);
                (name, sub)
            })
            .collect()
    }

    fn resolve_pattern_type(
        &self,
        pat_id: PatternId,
        ann: Option<TypeId>,
        fallback: &BirType,
    ) -> BirType {
        if let Some(ty) = self.lowerer.typed.pattern_types.get(&pat_id) {
            return self.lowerer.remap_type(ty);
        }
        if let Some(&def_id) = self.lowerer.resolved.pattern_resolutions.get(&pat_id) {
            if let Some(ty) = self.lowerer.typed.def_types.get(&def_id) {
                return self.lowerer.remap_type(ty);
            }
        }
        if let Some(ty_id) = ann {
            return self.lowerer.lower_type(ty_id, self.self_ty.as_ref());
        }
        fallback.clone()
    }

    fn bind_pattern_let(
        &mut self,
        pat_id: PatternId,
        value: BirExpr,
        span: Span,
        out: &mut Vec<BirStmt>,
    ) {
        let pat = self.lowerer.arena.pattern(pat_id).clone();
        match pat.kind {
            PatternKind::Ident(sym) => {
                let name = self.lowerer.arena.resolve(sym).to_owned();
                let def_id = self.lowerer.resolved.pattern_resolutions.get(&pat_id).copied();
                let ty = self.resolve_pattern_type(pat_id, None, &value.ty);
                let value = coerce_to_expected(value, &ty);
                let lid = self.alloc_local(name.clone(), ty, pat.span);
                if let Some(d) = def_id {
                    self.def_to_local.insert(d, lid);
                }
                self.name_to_local.insert(name, lid);
                out.push(BirStmt::new(
                    BirStmtKind::Let {
                        local: lid,
                        value,
                    },
                    span,
                ));
            }
            PatternKind::Wildcard | PatternKind::Error => {
                let lid = self.alloc_temp("discard", value.ty.clone(), span);
                out.push(BirStmt::new(
                    BirStmtKind::Let {
                        local: lid,
                        value,
                    },
                    span,
                ));
            }
            PatternKind::Tuple(sub_pats) => {
                let val_ty = value.ty.clone();
                let tmp = self.alloc_temp("tuple", val_ty.clone(), span);
                out.push(BirStmt::new(
                    BirStmtKind::Let {
                        local: tmp,
                        value,
                    },
                    span,
                ));
                let elem_tys: Vec<BirType> = match &val_ty {
                    BirType::Tuple(ts) => ts.clone(),
                    _ => vec![BirType::Unit; sub_pats.len()],
                };
                for (idx, sub_id) in sub_pats.into_iter().enumerate() {
                    let ety = elem_tys.get(idx).cloned().unwrap_or(BirType::Unit);
                    let proj = BirExpr::new(
                        BirExprKind::Field {
                            base: Box::new(BirExpr::new(
                                BirExprKind::Local(tmp),
                                val_ty.clone(),
                                span,
                            )),
                            field: idx.to_string(),
                        },
                        ety,
                        span,
                    );
                    self.bind_pattern_let(sub_id, proj, span, out);
                }
            }
            PatternKind::Variant { fields, .. } => {
                let val_ty = value.ty.clone();
                let tmp = self.alloc_temp("destruct", val_ty.clone(), span);
                out.push(BirStmt::new(
                    BirStmtKind::Let {
                        local: tmp,
                        value,
                    },
                    span,
                ));
                let sfields: Vec<(String, BirType)> = match &val_ty {
                    BirType::Struct { id, .. } => self
                        .lowerer
                        .bir
                        .get_struct(*id)
                        .map(|s| s.fields.iter().map(|f| (f.name.clone(), f.ty.clone())).collect())
                        .unwrap_or_default(),
                    _ => Vec::new(),
                };
                for (idx, fp) in fields.into_iter().enumerate() {
                    let fname = fp
                        .name
                        .map(|s| self.lowerer.arena.resolve(s).to_owned())
                        .or_else(|| sfields.get(idx).map(|(n, _)| n.clone()))
                        .unwrap_or_else(|| idx.to_string());
                    let fty = sfields
                        .iter()
                        .find(|(n, _)| n == &fname)
                        .map(|(_, t)| t.clone())
                        .unwrap_or(BirType::Unit);
                    let proj = BirExpr::new(
                        BirExprKind::Field {
                            base: Box::new(BirExpr::new(
                                BirExprKind::Local(tmp),
                                val_ty.clone(),
                                fp.span,
                            )),
                            field: fname,
                        },
                        fty,
                        fp.span,
                    );
                    self.bind_pattern_let(fp.pattern, proj, fp.span, out);
                }
            }
            _ => {
                let lid = self.alloc_temp("pat", value.ty.clone(), span);
                out.push(BirStmt::new(
                    BirStmtKind::Let {
                        local: lid,
                        value,
                    },
                    span,
                ));
            }
        }
    }

    fn infer_iter_elem_type(&self, pat_id: PatternId, iter_expr: &BirExpr) -> BirType {
        if let Some(ty) = self.lowerer.typed.pattern_types.get(&pat_id) {
            return self.lowerer.remap_type(ty);
        }
        if let Some(&def_id) = self.lowerer.resolved.pattern_resolutions.get(&pat_id) {
            if let Some(ty) = self.lowerer.typed.def_types.get(&def_id) {
                return self.lowerer.remap_type(ty);
            }
        }
        match &iter_expr.ty {
            BirType::List(inner) => inner.as_ref().clone(),
            BirType::Dict { key, value } => {
                BirType::Tuple(vec![key.as_ref().clone(), value.as_ref().clone()])
            }
            BirType::Str => BirType::Char,
            BirType::Named { name, type_args } => {
                if let Some(spec) = StdRegistry::global().find_type(name) {
                    if let Some(elem_bir) = &spec.iter_elem {
                        return substitute_std_type_params(elem_bir, &spec.type_params, type_args);
                    }
                }
                BirType::Unit
            }
            _ => match &iter_expr.kind {
                BirExprKind::Range { start, end, .. } => start
                    .as_ref()
                    .or(end.as_ref())
                    .map(|e| e.ty.clone())
                    .unwrap_or(BirType::I32),
                BirExprKind::Call {
                    callee: BirCallee::Builtin(name),
                    args,
                    ..
                } if name == "range" => args
                    .first()
                    .map(|a| a.ty.clone())
                    .unwrap_or(BirType::I32),
                _ => BirType::I32,
            },
        }
    }

    fn bind_for_pattern(
        &mut self,
        pat_id: PatternId,
        elem_ty: BirType,
        span: Span,
    ) -> (LocalId, Vec<BirStmt>) {
        let pat = self.lowerer.arena.pattern(pat_id).clone();
        match pat.kind {
            PatternKind::Ident(sym) => {
                let name = self.lowerer.arena.resolve(sym).to_owned();
                let def_id = self.lowerer.resolved.pattern_resolutions.get(&pat_id).copied();
                let lid = self.alloc_local(name.clone(), elem_ty, pat.span);
                if let Some(d) = def_id {
                    self.def_to_local.insert(d, lid);
                }
                self.name_to_local.insert(name, lid);
                (lid, Vec::new())
            }
            PatternKind::Wildcard | PatternKind::Error => {
                let lid = self.alloc_temp("iter", elem_ty, pat.span);
                (lid, Vec::new())
            }
            _ => {
                let tmp = self.alloc_temp("iter_item", elem_ty.clone(), span);
                let mut prefix = Vec::new();
                let tmp_expr = BirExpr::new(BirExprKind::Local(tmp), elem_ty, span);
                self.bind_pattern_let(pat_id, tmp_expr, span, &mut prefix);
                (tmp, prefix)
            }
        }
    }

    fn lower_place(&mut self, expr_id: ExprId) -> BirPlace {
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

    fn resolve_local(&mut self, expr_id: ExprId, sym: bag_ast::Symbol, span: Span) -> LocalId {
        if let Some(&def_id) = self.lowerer.resolved.expr_resolutions.get(&expr_id) {
            if let Some(&lid) = self.def_to_local.get(&def_id) {
                return lid;
            }
        }
        let name = self.lowerer.arena.resolve(sym);
        if let Some(&lid) = self.name_to_local.get(name) {
            return lid;
        }
        let ty = self.expr_type(expr_id).unwrap_or(BirType::Unit);
        let lid = self.alloc_local(name.to_owned(), ty, span);
        self.name_to_local.insert(name.to_owned(), lid);
        lid
    }

    fn expr_type(&self, expr_id: ExprId) -> Option<BirType> {
        self.lowerer
            .typed
            .expr_types
            .get(&expr_id)
            .map(|t| self.lowerer.remap_type(t))
    }

    pub fn lower_expr(&mut self, expr_id: ExprId) -> BirExpr {
        let expr = self.lowerer.arena.expr(expr_id).clone();
        let span = expr.span;
        let already_try = matches!(expr.kind, ExprKind::TryPropagate(_));

        let mut lowered = self.lower_expr_inner(expr_id, &expr.kind, span);

        // Wrap fallible calls marked in `TypedModule.auto_try_exprs` with `TryPropagate` (`?`).
        if !already_try && self.lowerer.typed.auto_try_exprs.contains(&expr_id) {
            let ok_ty = match &lowered.ty {
                BirType::Result { ok, .. } => ok.as_ref().clone(),
                other => other.clone(),
            };
            lowered = BirExpr::new(BirExprKind::TryPropagate(Box::new(lowered)), ok_ty, span);
        }

        lowered
    }

    fn lower_expr_inner(&mut self, expr_id: ExprId, kind: &ExprKind, span: Span) -> BirExpr {
        match kind {
            ExprKind::Literal(lit) => {
                let default_ty = match lit {
                    Literal::Int(_) => BirType::int(),
                    Literal::Float(_) => BirType::F64,
                    Literal::Str(_) => BirType::Str,
                    Literal::Char(_) => BirType::Char,
                    Literal::Bool(_) => BirType::Bool,
                    Literal::None => BirType::option(BirType::Unit),
                };
                let ty = self.expr_type(expr_id).unwrap_or(default_ty);
                let bir_lit = lower_literal(self.lowerer.arena, *lit, &ty);
                BirExpr::new(BirExprKind::Lit(bir_lit), ty, span)
            }

            ExprKind::Ident(sym) => {
                let name = self.lowerer.arena.resolve(*sym).to_owned();
                if let Some(&def_id) = self.lowerer.resolved.expr_resolutions.get(&expr_id) {
                    let def_kind = self.lowerer.resolved.def(def_id).kind;
                    match def_kind {
                        DefKind::Local | DefKind::Param | DefKind::SelfParam => {
                            let lid = self.resolve_local(expr_id, *sym, span);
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
                            if let Some(mut cexpr) = self.lowerer.const_values.get(&def_id).cloned()
                            {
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
                let lid = self.resolve_local(expr_id, *sym, span);
                BirExpr::new(BirExprKind::Local(lid), ty, span)
            }

            ExprKind::SelfExpr => {
                let lid = self.self_local.unwrap_or(LocalId(0));
                let ty = self
                    .expr_type(expr_id)
                    .or_else(|| self.self_ty.clone())
                    .or_else(|| self.locals.get(lid.index()).map(|l| l.ty.clone()))
                    .unwrap_or(BirType::Unit);
                BirExpr::new(BirExprKind::Local(lid), ty, span)
            }

            ExprKind::Path(segments) => {
                if let Some(&def_id) = self.lowerer.resolved.expr_resolutions.get(&expr_id) {
                    let def_kind = self.lowerer.resolved.def(def_id).kind;
                    if def_kind == DefKind::Variant {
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
                BirExpr::new(BirExprKind::InlineRust { code: names.join("::") }, ty, span)
            }

            ExprKind::FString(segments) => {
                let parts = segments
                    .iter()
                    .map(|seg| match *seg {
                        FStringSegment::Literal(sym) => {
                            BirFormatPart::Literal(self.lowerer.arena.resolve(sym).to_owned())
                        }
                        FStringSegment::Expr { expr, format_spec } => BirFormatPart::Expr {
                            expr: self.lower_expr(expr),
                            spec: format_spec.map(|s| self.lowerer.arena.resolve(s).to_owned()),
                        },
                    })
                    .collect();
                BirExpr::new(BirExprKind::Format { parts }, BirType::Str, span)
            }

            ExprKind::Unary { op, operand } => {
                let inner = self.lower_expr(*operand);
                let ty = self.expr_type(expr_id).unwrap_or_else(|| inner.ty.clone());
                match op {
                    UnaryOp::Pos => inner,
                    UnaryOp::Neg => {
                        let inner_ty = peel_ref_or_smart_ptr(&inner.ty);
                        if let Some(spec) =
                            StdRegistry::global().find_unary_op(StdOpKind::Neg, inner_ty)
                        {
                            return BirExpr::new(
                                BirExprKind::Call {
                                    callee: BirCallee::External(canonical_op_rust_path(
                                        spec.rust_fn,
                                    )),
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

            ExprKind::Binary { op, lhs, rhs } => {
                let l = self.lower_expr(*lhs);
                let r = self.lower_expr(*rhs);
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
                            if let Some(spec) =
                                StdRegistry::global().find_binary_op(sop, l_ty, r_ty)
                            {
                                let ty = self
                                    .expr_type(expr_id)
                                    .unwrap_or_else(|| spec.ret_ty.clone());
                                return BirExpr::new(
                                    BirExprKind::Call {
                                        callee: BirCallee::External(canonical_op_rust_path(
                                            spec.rust_fn,
                                        )),
                                        type_args: Vec::new(),
                                        args: vec![l, r],
                                    },
                                    ty,
                                    span,
                                );
                            }
                        }
                        let bir_op = lower_bin_op(*op);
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

            ExprKind::Call {
                callee,
                type_args,
                args,
            } => self.lower_call(expr_id, *callee, type_args, args, span),

            ExprKind::Field { object, field } => {
                let field_name = self.lowerer.arena.resolve(*field).to_owned();

                // Check if `Enum.UnitVariant` was resolved as a unit variant.
                if let Some(&def_id) = self.lowerer.resolved.expr_resolutions.get(&expr_id) {
                    if self.lowerer.resolved.def(def_id).kind == DefKind::Variant {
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
                }

                if let Some(ext_path) = self.resolve_external_value_path(expr_id) {
                    let ty = self.expr_type(expr_id).unwrap_or(BirType::Unit);
                    return BirExpr::new(BirExprKind::ExternalPath(ext_path), ty, span);
                }

                if let Some(import_segs) = self.collect_import_field_chain(expr_id) {
                    let ty = self.expr_type(expr_id).unwrap_or(BirType::Unit);
                    return BirExpr::new(
                        BirExprKind::ExternalPath(import_segs.join("::")),
                        ty,
                        span,
                    );
                }

                // Also check if `object` resolved to `DefKind::Enum` (`MathError.DivZero`).
                if let Some(&obj_def) = self.lowerer.resolved.expr_resolutions.get(object) {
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

                let base = self.lower_expr(*object);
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

            ExprKind::Index { object, index } => {
                let base = self.lower_expr(*object);
                let idx = self.lower_expr(*index);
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

            ExprKind::Slice {
                object,
                start,
                end,
                step,
            } => {
                let base = self.lower_expr(*object);
                let ty = self.expr_type(expr_id).unwrap_or_else(|| base.ty.clone());
                let s = start.map(|e| Box::new(self.lower_expr(e)));
                let e = end.map(|e| Box::new(self.lower_expr(e)));
                if let Some(st) = step {
                    let st_expr = self.lower_expr(*st);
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

            ExprKind::Range {
                start,
                end,
                inclusive,
            } => {
                let s = start.map(|e| Box::new(self.lower_expr(e)));
                let e = end.map(|e| Box::new(self.lower_expr(e)));
                let ty = self
                    .expr_type(expr_id)
                    .unwrap_or_else(|| BirType::Opaque("Range".to_owned()));
                BirExpr::new(
                    BirExprKind::Range {
                        start: s,
                        end: e,
                        inclusive: *inclusive,
                    },
                    ty,
                    span,
                )
            }

            ExprKind::Tuple(elems) => {
                if elems.is_empty() {
                    return BirExpr::new(BirExprKind::Lit(BirLit::Unit), BirType::Unit, span);
                }
                let lowered: Vec<BirExpr> = elems.iter().map(|&e| self.lower_expr(e)).collect();
                let ty = self
                    .expr_type(expr_id)
                    .unwrap_or_else(|| BirType::Tuple(lowered.iter().map(|e| e.ty.clone()).collect()));
                BirExpr::new(BirExprKind::Tuple(lowered), ty, span)
            }

            ExprKind::List(elems) => {
                let lowered: Vec<BirExpr> = elems.iter().map(|&e| self.lower_expr(e)).collect();
                let ty = self.expr_type(expr_id).unwrap_or_else(|| {
                    let elem_ty = lowered
                        .first()
                        .map(|e| e.ty.clone())
                        .unwrap_or(BirType::Unit);
                    BirType::list(elem_ty)
                });
                BirExpr::new(BirExprKind::List(lowered), ty, span)
            }

            ExprKind::Dict(entries) => {
                let lowered: Vec<(BirExpr, BirExpr)> = entries
                    .iter()
                    .map(|&(k, v)| (self.lower_expr(k), self.lower_expr(v)))
                    .collect();
                let ty = self.expr_type(expr_id).unwrap_or_else(|| {
                    let (kty, vty) = lowered
                        .first()
                        .map(|(k, v)| (k.ty.clone(), v.ty.clone()))
                        .unwrap_or((BirType::Unit, BirType::Unit));
                    BirType::dict(kty, vty)
                });
                BirExpr::new(BirExprKind::Dict(lowered), ty, span)
            }

            ExprKind::ListComp { element, clauses } => {
                self.lower_list_comp(expr_id, *element, clauses, span)
            }

            ExprKind::DictComp {
                key,
                value,
                clauses,
            } => self.lower_dict_comp(expr_id, *key, *value, clauses, span),

            ExprKind::IfExpr {
                cond,
                then_expr,
                else_expr,
            } => {
                let c = self.lower_expr(*cond);
                let t = self.lower_expr(*then_expr);
                let e = self.lower_expr(*else_expr);
                let ty = self.expr_type(expr_id).unwrap_or_else(|| t.ty.clone());
                let t = coerce_to_expected(t, &ty);
                let e = coerce_to_expected(e, &ty);
                BirExpr::new(
                    BirExprKind::IfExpr {
                        cond: Box::new(c),
                        then_expr: Box::new(t),
                        else_expr: Box::new(e),
                    },
                    ty,
                    span,
                )
            }

            ExprKind::MatchExpr { scrutinee, arms } => {
                let scrut = self.lower_expr(*scrutinee);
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
                            value: BirExpr::new(
                                BirExprKind::Lit(BirLit::None),
                                opt_ty.clone(),
                                span,
                            ),
                        },
                        span,
                    );
                    let bir_arms = arms
                        .iter()
                        .map(|arm| {
                            self.lower_match_arm(arm, &scrut_ty, Some((res_local, opt_ty.clone())))
                        })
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

            ExprKind::Block(block) => {
                let stmts = self.lower_block_stmts(block);
                let tail = block.tail.map(|t| Box::new(self.lower_expr(t)));
                let ty = self
                    .expr_type(expr_id)
                    .or_else(|| tail.as_ref().map(|t| t.ty.clone()))
                    .unwrap_or(BirType::Unit);
                BirExpr::new(BirExprKind::Block { stmts, tail }, ty, span)
            }

            ExprKind::TryPropagate(inner) => {
                let lowered_inner = self.lower_expr(*inner);
                let ty = self.expr_type(expr_id).unwrap_or_else(|| match &lowered_inner.ty {
                    BirType::Result { ok, .. } => ok.as_ref().clone(),
                    other => other.clone(),
                });
                BirExpr::new(BirExprKind::TryPropagate(Box::new(lowered_inner)), ty, span)
            }

            ExprKind::Await { expr } => {
                let inner = self.lower_expr(*expr);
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
                                return substitute_std_type_params(
                                    out_bir,
                                    &spec.type_params,
                                    type_args,
                                );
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

            ExprKind::Cast { expr, ty } => {
                let inner = self.lower_expr(*expr);
                let target_ty = self
                    .expr_type(expr_id)
                    .unwrap_or_else(|| self.lowerer.lower_type(*ty, self.self_ty.as_ref()));
                BirExpr::new(
                    BirExprKind::Cast {
                        expr: Box::new(inner),
                        target_ty: target_ty.clone(),
                    },
                    target_ty,
                    span,
                )
            }

            ExprKind::Spawn(block) => {
                let outer_limit = self.locals.len() as u32;
                let body = self.lower_block_with_tail_expr(block);
                let captured = collect_captured_locals(&body, None, outer_limit);
                let ty = self
                    .expr_type(expr_id)
                    .unwrap_or_else(|| BirType::Opaque("JoinHandle".to_owned()));
                BirExpr::new(BirExprKind::Spawn { body, captured }, ty, span)
            }

            ExprKind::Unsafe(block) => {
                let body = self.lower_block_stmts(block);
                let tail = block.tail.map(|t| Box::new(self.lower_expr(t)));
                let ty = self
                    .expr_type(expr_id)
                    .or_else(|| tail.as_ref().map(|t| t.ty.clone()))
                    .unwrap_or(BirType::Unit);
                BirExpr::new(BirExprKind::UnsafeBlock { body, tail }, ty, span)
            }

            ExprKind::InlineRust(sym) => {
                let code = self.lowerer.arena.resolve(*sym).to_owned();
                let ty = self.expr_type(expr_id).unwrap_or(BirType::Unit);
                BirExpr::new(BirExprKind::InlineRust { code }, ty, span)
            }

            ExprKind::Lambda {
                params,
                ret_ty,
                body,
            } => {
                let expr_fn_ty = self.expr_type(expr_id);
                let (inferred_param_tys, inferred_ret) = match &expr_fn_ty {
                    Some(BirType::FnPtr { params: ps, ret }) => {
                        (ps.clone(), Some((**ret).clone()))
                    }
                    _ => (Vec::new(), None),
                };
                let lambda_ret = inferred_ret
                    .or_else(|| ret_ty.map(|t| self.lowerer.lower_type(t, self.self_ty.as_ref())))
                    .or_else(|| self.expr_type(*body))
                    .unwrap_or(BirType::Unit);

                let mut saved_names: Vec<(String, Option<LocalId>)> = Vec::new();
                let mut saved_defs: Vec<(DefId, Option<LocalId>)> = Vec::new();
                let mut bir_params: Vec<(LocalId, String, BirType)> =
                    Vec::with_capacity(params.len());

                for (i, p) in params.iter().enumerate() {
                    let pname = self.lowerer.arena.resolve(p.name).to_owned();
                    let pdef = self.lowerer.resolved.decl_defs.get(&p.span).copied();
                    let pty = pdef
                        .and_then(|d| self.lowerer.typed.def_types.get(&d))
                        .map(|t| self.lowerer.remap_type(t))
                        .or_else(|| inferred_param_tys.get(i).cloned())
                        .or_else(|| p.ty.map(|t| self.lowerer.lower_type(t, self.self_ty.as_ref())))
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

                let body_expr = self.lower_expr(*body);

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

            ExprKind::Error => BirExpr::new(BirExprKind::Lit(BirLit::Unit), BirType::Unit, span),
        }
    }

    fn lower_call(
        &mut self,
        expr_id: ExprId,
        callee_id: ExprId,
        ast_type_args: &[TypeId],
        args: &[CallArg],
        span: Span,
    ) -> BirExpr {
        let type_args = self.resolve_call_type_args(expr_id, ast_type_args);
        let callee_expr = self.lowerer.arena.expr(callee_id).clone();
        let ret_ty = self.expr_type(expr_id);

        // 1. Check `method_resolutions` first (handles both instance methods & static methods).
        if let Some(&method_def) = self.lowerer.typed.method_resolutions.get(&expr_id) {
            if let ExprKind::Field { object, field } = callee_expr.kind {
                let method_name = self.lowerer.arena.resolve(field).to_owned();
                let method_fn_id = self.lowerer.def_to_fn.get(&method_def).copied();
                let method_sig = self.lowerer.typed.fn_sigs.get(&method_def).cloned();

                // Static associated method (no `self` param and object is a type name)?
                let is_static = method_sig.as_ref().is_some_and(|s| s.self_param.is_none())
                    || method_fn_id
                        .is_some_and(|fid| self.lowerer.static_method_names.contains_key(&fid));

                let lowered_args = self.lower_call_args_for_fn(method_fn_id, method_sig.as_ref(), args);
                let call_ret = ret_ty
                    .or_else(|| method_sig.as_ref().map(|s| self.lowerer.remap_type(&s.ret_ty)))
                    .unwrap_or(BirType::Unit);

                if is_static {
                    if let Some(fid) = method_fn_id {
                        let qname = self
                            .lowerer
                            .static_method_names
                            .get(&fid)
                            .cloned()
                            .unwrap_or(method_name);
                        return BirExpr::new(
                            BirExprKind::Call {
                                callee: BirCallee::Fn(fid, qname),
                                type_args,
                                args: lowered_args,
                            },
                            call_ret,
                            span,
                        );
                    }
                }

                let receiver = self.lower_expr(object);
                return BirExpr::new(
                    BirExprKind::Call {
                        callee: BirCallee::Method {
                            receiver: Box::new(receiver),
                            name: method_name,
                        },
                        type_args,
                        args: lowered_args,
                    },
                    call_ret,
                    span,
                );
            }
        }

        // 1.5. Auto-derived JSON static constructor `Type.from_json(s)` on user structs & enums.
        if let ExprKind::Field { object, field } = callee_expr.kind {
            if self.lowerer.arena.resolve(field) == "from_json" {
                if let Some(&obj_def) = self.lowerer.resolved.expr_resolutions.get(&object) {
                    let odef = self.lowerer.resolved.def(obj_def);
                    if matches!(odef.kind, DefKind::Struct | DefKind::Enum) {
                        let lowered_args = args.iter().map(|a| self.lower_expr(a.value)).collect();
                        return BirExpr::new(
                            BirExprKind::Call {
                                callee: BirCallee::External(format!("{}::from_json", odef.name)),
                                type_args,
                                args: lowered_args,
                            },
                            ret_ty.unwrap_or(BirType::Unit),
                            span,
                        );
                    }
                }
            }
        }

        // 1.75. Table-driven `StdRegistry` and `import rust.<crate>` external calls
        // (`std.math.min`, `m.min`, `min`, `Path.new`, `IoError.new`, `rust.serde_json.from_str`, ...).
        if let Some(ext_callee) = self.resolve_external_call_path(callee_id) {
            let reg = StdRegistry::global();
            let std_params = reg
                .find_fn_by_rust_path(&ext_callee)
                .map(|f| f.params.as_slice())
                .or_else(|| {
                    reg.find_static_method_by_rust_path(&ext_callee)
                        .map(|m| m.params.as_slice())
                });
            let lowered_args: Vec<BirExpr> = args
                .iter()
                .enumerate()
                .map(|(i, a)| {
                    let mut expr = self.lower_expr(a.value);
                    if std_params
                        .and_then(|ps| ps.get(i))
                        .is_some_and(|p| p.is_static_closure)
                    {
                        if let BirExprKind::Closure {
                            ref mut is_move, ..
                        } = expr.kind
                        {
                            *is_move = true;
                        }
                    }
                    expr
                })
                .collect();
            return BirExpr::new(
                BirExprKind::Call {
                    callee: BirCallee::External(ext_callee),
                    type_args,
                    args: lowered_args,
                },
                ret_ty.unwrap_or(BirType::Unit),
                span,
            );
        }

        // 2. Dotted import call (`std.math.min(...)`).
        if let Some(import_segs) = self.collect_import_field_chain(callee_id) {
            let lowered_args = args.iter().map(|a| self.lower_expr(a.value)).collect();
            return BirExpr::new(
                BirExprKind::Call {
                    callee: BirCallee::External(import_segs.join("::")),
                    type_args,
                    args: lowered_args,
                },
                ret_ty.unwrap_or(BirType::Unit),
                span,
            );
        }

        // 3. Check resolved `callee_id` definition (struct ctor, enum variant ctor, fn, builtin, import).
        if let Some(&callee_def) = self.lowerer.resolved.expr_resolutions.get(&callee_id) {
            let def = self.lowerer.resolved.def(callee_def).clone();
            match def.kind {
                DefKind::Struct => {
                    if let Some(&sid) = self.lowerer.def_to_struct.get(&callee_def) {
                        return self.lower_struct_init(sid, type_args, args, ret_ty, span);
                    }
                }
                DefKind::Variant => {
                    if let Some((eid, ename, vname)) =
                        self.lowerer.def_to_variant.get(&callee_def).cloned()
                    {
                        return self.lower_enum_init(EnumInitParams {
                            enum_id: eid,
                            enum_name: ename,
                            variant: vname,
                            type_args,
                            args: args.to_vec(),
                            ret_ty,
                            span,
                        });
                    }
                }
                DefKind::Builtin => {
                    return self.lower_builtin_call(&def.name, type_args, args, ret_ty, span);
                }
                DefKind::Fn | DefKind::Method => {
                    if let Some(&fid) = self.lowerer.def_to_fn.get(&callee_def) {
                        let sig = self.lowerer.typed.fn_sigs.get(&callee_def).cloned();
                        let lowered_args = self.lower_call_args_for_fn(Some(fid), sig.as_ref(), args);
                        let call_ret = ret_ty
                            .or_else(|| sig.as_ref().map(|s| self.lowerer.remap_type(&s.ret_ty)))
                            .unwrap_or(BirType::Unit);
                        let call_name = self
                            .lowerer
                            .static_method_names
                            .get(&fid)
                            .cloned()
                            .unwrap_or(def.name);
                        return BirExpr::new(
                            BirExprKind::Call {
                                callee: BirCallee::Fn(fid, call_name),
                                type_args,
                                args: lowered_args,
                            },
                            call_ret,
                            span,
                        );
                    }
                }
                DefKind::Import => {
                    let lowered_args = args.iter().map(|a| self.lower_expr(a.value)).collect();
                    return BirExpr::new(
                        BirExprKind::Call {
                            callee: BirCallee::External(def.name),
                            type_args,
                            args: lowered_args,
                        },
                        ret_ty.unwrap_or(BirType::Unit),
                        span,
                    );
                }
                _ => {}
            }
        }

        // 4. Field call (`receiver.method(...)`, `Enum.Variant(...)`, `module.func(...)`).
        if let ExprKind::Field { object, field } = callee_expr.kind {
            let field_name = self.lowerer.arena.resolve(field).to_owned();

            // Enum variant constructor `Shape.Circle(r)`?
            if let Some(&obj_def) = self.lowerer.resolved.expr_resolutions.get(&object) {
                let odef = self.lowerer.resolved.def(obj_def).clone();
                if odef.kind == DefKind::Enum {
                    if let Some(&eid) = self.lowerer.def_to_enum.get(&obj_def) {
                        return self.lower_enum_init(EnumInitParams {
                            enum_id: eid,
                            enum_name: odef.name,
                            variant: field_name,
                            type_args,
                            args: args.to_vec(),
                            ret_ty,
                            span,
                        });
                    }
                } else if odef.kind == DefKind::Import {
                    let lowered_args = args.iter().map(|a| self.lower_expr(a.value)).collect();
                    return BirExpr::new(
                        BirExprKind::Call {
                            callee: BirCallee::External(format!("{}::{field_name}", odef.name)),
                            type_args,
                            args: lowered_args,
                        },
                        ret_ty.unwrap_or(BirType::Unit),
                        span,
                    );
                }
            }

            let receiver = self.lower_expr(object);
            let std_method_params = match &receiver.ty {
                BirType::Named { name, .. } => StdRegistry::global()
                    .find_method(name, &field_name)
                    .map(|m| m.params.as_slice()),
                BirType::Str => StdRegistry::global()
                    .find_method("str", &field_name)
                    .map(|m| m.params.as_slice()),
                BirType::List(_) => StdRegistry::global()
                    .find_method("List", &field_name)
                    .map(|m| m.params.as_slice()),
                BirType::Dict { .. } => StdRegistry::global()
                    .find_method("Dict", &field_name)
                    .map(|m| m.params.as_slice()),
                BirType::Option(_) => StdRegistry::global()
                    .find_method("Option", &field_name)
                    .map(|m| m.params.as_slice()),
                _ => None,
            };
            let lowered_args: Vec<BirExpr> = args
                .iter()
                .enumerate()
                .map(|(i, a)| {
                    let mut expr = self.lower_expr(a.value);
                    if std_method_params
                        .and_then(|ps| ps.get(i))
                        .is_some_and(|p| p.is_static_closure)
                    {
                        if let BirExprKind::Closure {
                            ref mut is_move, ..
                        } = expr.kind
                        {
                            *is_move = true;
                        }
                    }
                    expr
                })
                .collect();
            return BirExpr::new(
                BirExprKind::Call {
                    callee: BirCallee::Method {
                        receiver: Box::new(receiver),
                        name: field_name,
                    },
                    type_args,
                    args: lowered_args,
                },
                ret_ty.unwrap_or(BirType::Unit),
                span,
            );
        }

        // 4. Fallback name resolution on bare `Ident` or `Path` callee.
        if let ExprKind::Ident(sym) = callee_expr.kind {
            let name = self.lowerer.arena.resolve(sym).to_owned();
            if let Some(&sid) = self.lowerer.name_to_struct.get(&name) {
                return self.lower_struct_init(sid, type_args, args, ret_ty, span);
            }
            if let Some(&fid) = self.lowerer.name_to_fn.get(&name) {
                let lowered_args = self.lower_call_args_for_fn(Some(fid), None, args);
                return BirExpr::new(
                    BirExprKind::Call {
                        callee: BirCallee::Fn(fid, name),
                        type_args,
                        args: lowered_args,
                    },
                    ret_ty.unwrap_or(BirType::Unit),
                    span,
                );
            }
            if is_known_builtin(&name) {
                return self.lower_builtin_call(&name, type_args, args, ret_ty, span);
            }
        } else if let ExprKind::Path(ref segs) = callee_expr.kind {
            let names: Vec<String> = segs
                .iter()
                .map(|&s| self.lowerer.arena.resolve(s).to_owned())
                .collect();
            if names.len() == 2 {
                if let Some(&eid) = self.lowerer.name_to_enum.get(&names[0]) {
                    return self.lower_enum_init(EnumInitParams {
                        enum_id: eid,
                        enum_name: names[0].clone(),
                        variant: names[1].clone(),
                        type_args,
                        args: args.to_vec(),
                        ret_ty,
                        span,
                    });
                }
                let lowered_args = args.iter().map(|a| self.lower_expr(a.value)).collect();
                return BirExpr::new(
                    BirExprKind::Call {
                        callee: BirCallee::External(names.join("::")),
                        type_args,
                        args: lowered_args,
                    },
                    ret_ty.unwrap_or(BirType::Unit),
                    span,
                );
            }
        }

        // 5. Indirect call through a value expression.
        let target = self.lower_expr(callee_id);
        let lowered_args = args.iter().map(|a| self.lower_expr(a.value)).collect();
        let call_ret = ret_ty.unwrap_or_else(|| match &target.ty {
            BirType::FnPtr { ret, .. } => ret.as_ref().clone(),
            _ => BirType::Unit,
        });
        BirExpr::new(
            BirExprKind::Call {
                callee: BirCallee::Value(Box::new(target)),
                type_args,
                args: lowered_args,
            },
            call_ret,
            span,
        )
    }

    fn lower_builtin_call(
        &mut self,
        name: &str,
        type_args: Vec<BirType>,
        args: &[CallArg],
        ret_ty: Option<BirType>,
        span: Span,
    ) -> BirExpr {
        let lowered_args: Vec<BirExpr> = args.iter().map(|a| self.lower_expr(a.value)).collect();
        match name {
            "Some" if lowered_args.len() == 1 => {
                let inner = lowered_args.into_iter().next().expect("expected single argument");
                let ty = ret_ty.unwrap_or_else(|| BirType::option(inner.ty.clone()));
                BirExpr::new(BirExprKind::Some(Box::new(inner)), ty, span)
            }
            "Ok" if lowered_args.len() == 1 => {
                let inner = lowered_args.into_iter().next().expect("expected single argument");
                let ty = ret_ty.unwrap_or_else(|| {
                    BirType::result(
                        inner.ty.clone(),
                        self.err_ty.clone().unwrap_or(BirType::Unit),
                    )
                });
                BirExpr::new(BirExprKind::Ok(Box::new(inner)), ty, span)
            }
            "Err" if lowered_args.len() == 1 => {
                let inner = lowered_args.into_iter().next().expect("expected single argument");
                let ty = ret_ty.unwrap_or_else(|| BirType::result(self.ret_ty.clone(), inner.ty.clone()));
                BirExpr::new(BirExprKind::Err(Box::new(inner)), ty, span)
            }
            "box" if lowered_args.len() == 1 => {
                let inner = lowered_args.into_iter().next().expect("expected single argument");
                let ty = ret_ty
                    .unwrap_or_else(|| BirType::smart_ptr(SmartPtrKind::Box, inner.ty.clone()));
                BirExpr::new(
                    BirExprKind::WrapPtr {
                        kind: SmartPtrKind::Box,
                        expr: Box::new(inner),
                        implicit: false,
                    },
                    ty,
                    span,
                )
            }
            "shared" if lowered_args.len() == 1 => {
                let inner = lowered_args.into_iter().next().expect("expected single argument");
                let ty = ret_ty
                    .unwrap_or_else(|| BirType::smart_ptr(SmartPtrKind::Rc, inner.ty.clone()));
                BirExpr::new(
                    BirExprKind::WrapPtr {
                        kind: SmartPtrKind::Rc,
                        expr: Box::new(inner),
                        implicit: false,
                    },
                    ty,
                    span,
                )
            }
            _ => {
                let default_ret = match name {
                    "print" | "println" => BirType::Unit,
                    "len" => BirType::I32,
                    "str" => BirType::Str,
                    "int" => BirType::I32,
                    "float" => BirType::F64,
                    "bool" => BirType::Bool,
                    "range" => BirType::Opaque("Range".to_owned()),
                    _ => BirType::Unit,
                };
                BirExpr::new(
                    BirExprKind::Call {
                        callee: BirCallee::Builtin(name.to_owned()),
                        type_args,
                        args: lowered_args,
                    },
                    ret_ty.unwrap_or(default_ret),
                    span,
                )
            }
        }
    }

    fn lower_struct_init(
        &mut self,
        struct_id: bag_bir::StructId,
        type_args: Vec<BirType>,
        args: &[CallArg],
        ret_ty: Option<BirType>,
        span: Span,
    ) -> BirExpr {
        let (sname, field_meta): (String, Vec<(String, BirType)>) = self
            .lowerer
            .bir
            .get_struct(struct_id)
            .map(|s| {
                (
                    s.name.clone(),
                    s.fields.iter().map(|f| (f.name.clone(), f.ty.clone())).collect(),
                )
            })
            .unwrap_or_default();

        let mut assigned: HashMap<String, BirExpr> = HashMap::new();
        let mut positional_idx = 0usize;

        for arg in args {
            let val = self.lower_expr(arg.value);
            if let Some(name_sym) = arg.name {
                let fname = self.lowerer.arena.resolve(name_sym).to_owned();
                assigned.insert(fname, val);
            } else if let Some((fname, _)) = field_meta.get(positional_idx) {
                assigned.insert(fname.clone(), val);
                positional_idx += 1;
            }
        }

        let mut fields = Vec::with_capacity(field_meta.len());
        for (fname, fty) in &field_meta {
            let expr = if let Some(v) = assigned.remove(fname) {
                coerce_to_expected(v, fty)
            } else if let Some(&def_expr_id) = self
                .lowerer
                .struct_field_defaults
                .get(&(struct_id, fname.clone()))
            {
                let v = self.lower_expr(def_expr_id);
                coerce_to_expected(v, fty)
            } else {
                BirExpr::new(BirExprKind::Lit(BirLit::Unit), fty.clone(), span)
            };
            fields.push((fname.clone(), expr));
        }

        let ty = ret_ty.unwrap_or_else(|| BirType::Struct {
            id: struct_id,
            name: sname.clone(),
            type_args: type_args.clone(),
        });
        BirExpr::new(
            BirExprKind::StructInit {
                struct_id,
                name: sname,
                type_args,
                fields,
            },
            ty,
            span,
        )
    }

    fn lower_enum_init(
        &mut self,
        params: EnumInitParams,
    ) -> BirExpr {
        let EnumInitParams {
            enum_id,
            enum_name,
            variant,
            type_args,
            args,
            ret_ty,
            span,
        } = params;
        let vfields: Vec<(String, BirType)> = self
            .lowerer
            .bir
            .get_enum(enum_id)
            .and_then(|e| e.variants.iter().find(|v| v.name == variant))
            .map(|v| v.fields.iter().map(|f| (f.name.clone(), f.ty.clone())).collect())
            .unwrap_or_default();

        let fields = args
            .iter()
            .enumerate()
            .map(|(idx, arg)| {
                let fname = arg
                    .name
                    .map(|s| self.lowerer.arena.resolve(s).to_owned())
                    .or_else(|| {
                        vfields
                            .get(idx)
                            .filter(|(vn, _)| is_named_variant_field(vn))
                            .map(|(vn, _)| vn.clone())
                    });
                let expected = if let Some(ref n) = fname {
                    vfields.iter().find(|(vn, _)| vn == n).map(|(_, t)| t)
                } else {
                    vfields.get(idx).map(|(_, t)| t)
                };
                let v = self.lower_expr(arg.value);
                let v = match expected {
                    Some(t) => coerce_to_expected(v, t),
                    None => v,
                };
                (fname, v)
            })
            .collect();

        let ty = ret_ty.unwrap_or_else(|| BirType::Enum {
            id: enum_id,
            name: enum_name.clone(),
            type_args: type_args.clone(),
        });
        BirExpr::new(
            BirExprKind::EnumInit {
                enum_id,
                enum_name,
                variant,
                type_args,
                fields,
            },
            ty,
            span,
        )
    }

    fn collect_expr_def_chain(&self, expr_id: ExprId) -> Option<(DefId, Vec<String>)> {
        match &self.lowerer.arena.expr(expr_id).kind {
            ExprKind::Ident(_) => {
                let &def_id = self.lowerer.resolved.expr_resolutions.get(&expr_id)?;
                Some((def_id, Vec::new()))
            }
            ExprKind::Field { object, field } => {
                let (root, mut segs) = self.collect_expr_def_chain(*object)?;
                segs.push(self.lowerer.arena.resolve(*field).to_owned());
                Some((root, segs))
            }
            _ => None,
        }
    }

    fn resolve_external_value_path(&self, expr_id: ExprId) -> Option<String> {
        let (root_def, segs) = self.collect_expr_def_chain(expr_id)?;
        let reg = StdRegistry::global();
        let target = self.lowerer.resolved.import_targets.get(&root_def)?;
        match target {
            ImportTarget::StdRoot if segs.len() == 2 => reg
                .find_const(&segs[0], &segs[1])
                .map(|c| c.rust_path.clone()),
            ImportTarget::StdModule { module } if segs.len() == 1 => {
                reg.find_const(module, &segs[0]).map(|c| c.rust_path.clone())
            }
            ImportTarget::StdItem { module, item } if segs.is_empty() => {
                reg.find_const(module, item).map(|c| c.rust_path.clone())
            }
            ImportTarget::RustRoot if !segs.is_empty() => Some(format!("::{}", segs.join("::"))),
            ImportTarget::RustCrate {
                crate_name,
                subpath,
            } => {
                let mut parts = vec![crate_name.clone()];
                parts.extend(subpath.iter().cloned());
                parts.extend(segs);
                Some(format!("::{}", parts.join("::")))
            }
            ImportTarget::RustItem {
                crate_name,
                subpath,
                item,
            } => {
                let mut parts = vec![crate_name.clone()];
                parts.extend(subpath.iter().cloned());
                parts.push(item.clone());
                parts.extend(segs);
                Some(format!("::{}", parts.join("::")))
            }
            _ => None,
        }
    }

    fn resolve_external_call_path(&self, callee_id: ExprId) -> Option<String> {
        let (root_def, segs) = self.collect_expr_def_chain(callee_id)?;
        let reg = StdRegistry::global();
        let def = self.lowerer.resolved.def(root_def);

        // Builtin error/std type static method (`IoError.new("msg")`, `JsonError.new(...)`).
        if def.kind == DefKind::Builtin && segs.len() == 1 {
            if let Some(t) = reg.find_type(&def.name) {
                if let Some(m) = reg.find_static_method(&t.name, &segs[0]) {
                    if m.rust_name.contains("::") {
                        return Some(m.rust_name.clone());
                    }
                    return Some(format!("{}::{}", t.rust_path, m.rust_name));
                }
            }
        }

        let target = self.lowerer.resolved.import_targets.get(&root_def)?;
        match target {
            ImportTarget::StdRoot => {
                if segs.len() == 2 {
                    if let Some(f) = reg.find_fn(&segs[0], &segs[1]) {
                        return Some(f.rust_path.clone());
                    }
                } else if segs.len() == 3 {
                    if let Some(t) = reg.find_type_in_module(&segs[0], &segs[1]) {
                        if let Some(m) = reg.find_static_method(&t.name, &segs[2]) {
                            return Some(if m.rust_name.contains("::") {
                                m.rust_name.clone()
                            } else {
                                format!("{}::{}", t.rust_path, m.rust_name)
                            });
                        }
                    }
                }
                None
            }
            ImportTarget::StdModule { module } => {
                if segs.len() == 1 {
                    if let Some(f) = reg.find_fn(module, &segs[0]) {
                        return Some(f.rust_path.clone());
                    }
                } else if segs.len() == 2 {
                    if let Some(t) = reg.find_type_in_module(module, &segs[0]) {
                        if let Some(m) = reg.find_static_method(&t.name, &segs[1]) {
                            return Some(if m.rust_name.contains("::") {
                                m.rust_name.clone()
                            } else {
                                format!("{}::{}", t.rust_path, m.rust_name)
                            });
                        }
                    }
                }
                None
            }
            ImportTarget::StdItem { module, item } => {
                if segs.is_empty() {
                    if let Some(f) = reg.find_fn(module, item) {
                        return Some(f.rust_path.clone());
                    }
                } else if segs.len() == 1 {
                    if let Some(t) = reg.find_type_in_module(module, item) {
                        if let Some(m) = reg.find_static_method(&t.name, &segs[0]) {
                            return Some(if m.rust_name.contains("::") {
                                m.rust_name.clone()
                            } else {
                                format!("{}::{}", t.rust_path, m.rust_name)
                            });
                        }
                    }
                }
                None
            }
            ImportTarget::RustRoot if !segs.is_empty() => Some(format!("::{}", segs.join("::"))),
            ImportTarget::RustCrate {
                crate_name,
                subpath,
            } => {
                let mut parts = vec![crate_name.clone()];
                parts.extend(subpath.iter().cloned());
                parts.extend(segs);
                Some(format!("::{}", parts.join("::")))
            }
            ImportTarget::RustItem {
                crate_name,
                subpath,
                item,
            } => {
                let mut parts = vec![crate_name.clone()];
                parts.extend(subpath.iter().cloned());
                parts.push(item.clone());
                parts.extend(segs);
                Some(format!("::{}", parts.join("::")))
            }
            _ => None,
        }
    }

    fn collect_import_field_chain(&self, expr_id: ExprId) -> Option<Vec<String>> {
        match &self.lowerer.arena.expr(expr_id).kind {
            ExprKind::Ident(sym) => {
                let &def_id = self.lowerer.resolved.expr_resolutions.get(&expr_id)?;
                let def = self.lowerer.resolved.def(def_id);
                if def.kind == DefKind::Import {
                    Some(vec![self.lowerer.arena.resolve(*sym).to_owned()])
                } else {
                    None
                }
            }
            ExprKind::Field { object, field } => {
                let mut prefix = self.collect_import_field_chain(*object)?;
                prefix.push(self.lowerer.arena.resolve(*field).to_owned());
                Some(prefix)
            }
            _ => None,
        }
    }

    fn lower_call_args_for_fn(
        &mut self,
        fn_id: Option<FnId>,
        sig: Option<&bag_types::FnSig>,
        args: &[CallArg],
    ) -> Vec<BirExpr> {
        let param_info = fn_id.and_then(|fid| self.lowerer.fn_param_info.get(&fid).cloned());
        let has_named = args.iter().any(|a| a.name.is_some());

        let expected_tys: Vec<BirType> = sig
            .map(|s| {
                s.params
                    .iter()
                    .map(|(_, _, t)| self.lowerer.remap_type(t))
                    .collect()
            })
            .unwrap_or_default();

        if !has_named {
            let mut out: Vec<BirExpr> = args
                .iter()
                .enumerate()
                .map(|(i, arg)| {
                    let v = self.lower_expr(arg.value);
                    match expected_tys.get(i) {
                        Some(t) => coerce_to_expected(v, t),
                        None => v,
                    }
                })
                .collect();

            // Fill trailing default parameter expressions if omitted by caller.
            if let Some(pinfo) = param_info {
                for (idx, (_, default_expr)) in pinfo.iter().enumerate().skip(out.len()) {
                    if let Some(def_id) = default_expr {
                        let v = self.lower_expr(*def_id);
                        let v = match expected_tys.get(idx) {
                            Some(t) => coerce_to_expected(v, t),
                            None => v,
                        };
                        out.push(v);
                    }
                }
            }
            return out;
        }

        // Reorder positional + named arguments according to parameter list.
        if let Some(pinfo) = param_info {
            let mut by_name: HashMap<String, BirExpr> = HashMap::new();
            let mut pos = 0usize;
            for arg in args {
                let v = self.lower_expr(arg.value);
                if let Some(sym) = arg.name {
                    by_name.insert(self.lowerer.arena.resolve(sym).to_owned(), v);
                } else if let Some((pname, _)) = pinfo.get(pos) {
                    by_name.insert(pname.clone(), v);
                    pos += 1;
                }
            }
            let mut ordered = Vec::with_capacity(pinfo.len());
            for (idx, (pname, default_expr)) in pinfo.iter().enumerate() {
                let expr = if let Some(v) = by_name.remove(pname) {
                    v
                } else if let Some(def_id) = default_expr {
                    self.lower_expr(*def_id)
                } else {
                    continue;
                };
                let expr = match expected_tys.get(idx) {
                    Some(t) => coerce_to_expected(expr, t),
                    None => expr,
                };
                ordered.push(expr);
            }
            return ordered;
        }

        args.iter().map(|a| self.lower_expr(a.value)).collect()
    }

    fn resolve_call_type_args(&self, expr_id: ExprId, ast_type_args: &[TypeId]) -> Vec<BirType> {
        if let Some(targs) = self.lowerer.typed.call_type_args.get(&expr_id) {
            return targs
                .iter()
                .map(|t| self.lowerer.remap_type(t))
                .collect();
        }
        ast_type_args
            .iter()
            .map(|&t| self.lowerer.lower_type(t, self.self_ty.as_ref()))
            .collect()
    }

    fn lower_list_comp(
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

    fn lower_dict_comp(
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

    fn build_comp_loops<F>(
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

    fn lookup_field_type(&self, base_ty: &BirType, field_name: &str) -> Option<BirType> {
        let inner = match base_ty {
            BirType::Ref { inner, .. } | BirType::SmartPtr { inner, .. } => inner.as_ref(),
            other => other,
        };
        match inner {
            BirType::Struct { id, .. } => self
                .lowerer
                .bir
                .get_struct(*id)
                .and_then(|s| s.fields.iter().find(|f| f.name == field_name))
                .map(|f| f.ty.clone()),
            BirType::Tuple(elems) => field_name
                .parse::<usize>()
                .ok()
                .and_then(|i| elems.get(i).cloned()),
            _ => None,
        }
    }
}

fn is_named_variant_field(name: &str) -> bool {
    !name.is_empty() && !name.chars().all(|c| c.is_ascii_digit())
}

/// Coerces an expression to an expected target type when Baguette permits implicit lifting
/// (`T -> T?` via `Some`, or `T -> box[T]` / `shared[T]` via explicit `WrapPtr`).
pub(crate) fn coerce_to_expected(mut expr: BirExpr, expected: &BirType) -> BirExpr {
    let span = expr.span;
    match expected {
        BirType::Option(inner) => {
            if matches!(expr.kind, BirExprKind::Lit(BirLit::None)) {
                expr.ty = expected.clone();
                return expr;
            }
            if !matches!(expr.ty, BirType::Option(_)) {
                let lifted_inner = coerce_to_expected(expr, inner);
                return BirExpr::new(
                    BirExprKind::Some(Box::new(lifted_inner)),
                    expected.clone(),
                    span,
                );
            }
            expr
        }
        BirType::SmartPtr { kind, inner } if *kind != SmartPtrKind::None => {
            if !matches!(expr.ty, BirType::SmartPtr { .. })
                && !matches!(expr.kind, BirExprKind::WrapPtr { .. })
            {
                let coerced_inner = coerce_to_expected(expr, inner);
                return BirExpr::new(
                    BirExprKind::WrapPtr {
                        kind: *kind,
                        expr: Box::new(coerced_inner),
                        implicit: false,
                    },
                    expected.clone(),
                    span,
                );
            }
            expr
        }
        _ => expr,
    }
}

pub(crate) fn lower_literal(arena: &bag_ast::AstArena, lit: Literal, ty: &BirType) -> BirLit {
    match lit {
        Literal::Int(sym) => parse_int_lit(arena.resolve(sym), ty),
        Literal::Float(sym) => parse_float_lit(arena.resolve(sym)),
        Literal::Str(sym) => BirLit::Str(arena.resolve(sym).to_owned()),
        Literal::Char(c) => BirLit::Char(c),
        Literal::Bool(b) => BirLit::Bool(b),
        Literal::None => BirLit::None,
    }
}

fn parse_int_lit(raw: &str, ty: &BirType) -> BirLit {
    let suffixes = [
        "isize", "usize", "i128", "u128", "i64", "u64", "i32", "u32", "i16", "u16", "i8", "u8",
    ];
    let mut text = raw.trim();
    let mut explicit_unsigned = false;
    for sfx in suffixes {
        if let Some(stripped) = text.strip_suffix(sfx) {
            if !stripped.is_empty() {
                text = stripped;
                explicit_unsigned = sfx.starts_with('u');
                break;
            }
        }
    }
    let clean: String = text.chars().filter(|&c| c != '_').collect();
    let (negative, digits_str) = if let Some(rest) = clean.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = clean.strip_prefix('+') {
        (false, rest)
    } else {
        (false, clean.as_str())
    };
    let (radix, body) = if let Some(rest) = digits_str
        .strip_prefix("0x")
        .or_else(|| digits_str.strip_prefix("0X"))
    {
        (16, rest)
    } else if let Some(rest) = digits_str
        .strip_prefix("0b")
        .or_else(|| digits_str.strip_prefix("0B"))
    {
        (2, rest)
    } else if let Some(rest) = digits_str
        .strip_prefix("0o")
        .or_else(|| digits_str.strip_prefix("0O"))
    {
        (8, rest)
    } else {
        (10, digits_str)
    };

    let is_unsigned = explicit_unsigned
        || matches!(
            ty,
            BirType::U8 | BirType::U16 | BirType::U32 | BirType::U64 | BirType::Usize
        );

    if is_unsigned && !negative {
        let v = u128::from_str_radix(body, radix).unwrap_or(0);
        BirLit::Uint(v)
    } else {
        let mag = i128::from_str_radix(body, radix).unwrap_or(0);
        BirLit::Int(if negative { -mag } else { mag })
    }
}

fn parse_float_lit(raw: &str) -> BirLit {
    let mut text = raw.trim();
    for sfx in ["f64", "f32"] {
        if let Some(stripped) = text.strip_suffix(sfx) {
            if !stripped.is_empty() {
                text = stripped;
                break;
            }
        }
    }
    let clean: String = text.chars().filter(|&c| c != '_').collect();
    BirLit::Float(clean.parse::<f64>().unwrap_or(0.0))
}

fn peel_ref_or_smart_ptr(mut ty: &BirType) -> &BirType {
    loop {
        match ty {
            BirType::Ref { inner, .. } | BirType::SmartPtr { inner, .. } => ty = inner,
            _ => return ty,
        }
    }
}

fn lower_bin_op(op: BinaryOp) -> BirBinOp {
    match op {
        BinaryOp::Add => BirBinOp::Add,
        BinaryOp::Sub => BirBinOp::Sub,
        BinaryOp::Mul => BirBinOp::Mul,
        BinaryOp::Div => BirBinOp::Div,
        BinaryOp::FloorDiv => BirBinOp::FloorDiv,
        BinaryOp::Mod => BirBinOp::Mod,
        BinaryOp::Pow => BirBinOp::Pow,
        BinaryOp::Eq | BinaryOp::Is => BirBinOp::Eq,
        BinaryOp::Ne | BinaryOp::IsNot => BirBinOp::Ne,
        BinaryOp::Lt => BirBinOp::Lt,
        BinaryOp::Le => BirBinOp::Le,
        BinaryOp::Gt => BirBinOp::Gt,
        BinaryOp::Ge => BirBinOp::Ge,
        BinaryOp::And => BirBinOp::And,
        BinaryOp::Or => BirBinOp::Or,
        BinaryOp::BitAnd => BirBinOp::BitAnd,
        BinaryOp::BitOr => BirBinOp::BitOr,
        BinaryOp::BitXor => BirBinOp::BitXor,
        BinaryOp::Shl => BirBinOp::Shl,
        BinaryOp::Shr => BirBinOp::Shr,
        BinaryOp::In | BinaryOp::NotIn => BirBinOp::Eq,
    }
}

fn lower_aug_op(op: AugAssignOp) -> BirBinOp {
    match op {
        AugAssignOp::Add => BirBinOp::Add,
        AugAssignOp::Sub => BirBinOp::Sub,
        AugAssignOp::Mul => BirBinOp::Mul,
        AugAssignOp::Div => BirBinOp::Div,
        AugAssignOp::FloorDiv => BirBinOp::FloorDiv,
        AugAssignOp::Mod => BirBinOp::Mod,
        AugAssignOp::Pow => BirBinOp::Pow,
        AugAssignOp::BitAnd => BirBinOp::BitAnd,
        AugAssignOp::BitOr => BirBinOp::BitOr,
        AugAssignOp::BitXor => BirBinOp::BitXor,
        AugAssignOp::Shl => BirBinOp::Shl,
        AugAssignOp::Shr => BirBinOp::Shr,
    }
}

fn is_comparison_op(op: BirBinOp) -> bool {
    matches!(
        op,
        BirBinOp::Eq
            | BirBinOp::Ne
            | BirBinOp::Lt
            | BirBinOp::Le
            | BirBinOp::Gt
            | BirBinOp::Ge
            | BirBinOp::And
            | BirBinOp::Or
    )
}

fn is_known_builtin(name: &str) -> bool {
    matches!(
        name,
        "print"
            | "println"
            | "len"
            | "range"
            | "str"
            | "int"
            | "float"
            | "bool"
            | "abs"
            | "min"
            | "max"
            | "Some"
            | "Ok"
            | "Err"
            | "box"
            | "shared"
    )
}

/// Collects all `LocalId`s with `id.0 < outer_limit` referenced inside `stmts` (and optional `tail`).
pub(crate) fn collect_captured_locals(
    stmts: &[BirStmt],
    tail: Option<&BirExpr>,
    outer_limit: u32,
) -> Vec<LocalId> {
    let mut set = BTreeSet::new();
    for s in stmts {
        collect_stmt_locals(s, outer_limit, &mut set);
    }
    if let Some(t) = tail {
        collect_expr_locals(t, outer_limit, &mut set);
    }
    set.into_iter().collect()
}

fn collect_stmt_locals(stmt: &BirStmt, limit: u32, out: &mut BTreeSet<LocalId>) {
    match &stmt.kind {
        BirStmtKind::Let { value, .. } => collect_expr_locals(value, limit, out),
        BirStmtKind::Assign { target, value } | BirStmtKind::AugAssign { target, value, .. } => {
            collect_place_locals(target, limit, out);
            collect_expr_locals(value, limit, out);
        }
        BirStmtKind::Expr(e) | BirStmtKind::Raise(e) => collect_expr_locals(e, limit, out),
        BirStmtKind::Return(Some(e)) => collect_expr_locals(e, limit, out),
        BirStmtKind::Return(None)
        | BirStmtKind::Break
        | BirStmtKind::Continue
        | BirStmtKind::InlineRust { .. } => {}
        BirStmtKind::If {
            cond,
            then_body,
            else_body,
        } => {
            collect_expr_locals(cond, limit, out);
            for s in then_body {
                collect_stmt_locals(s, limit, out);
            }
            for s in else_body {
                collect_stmt_locals(s, limit, out);
            }
        }
        BirStmtKind::While { cond, body } => {
            collect_expr_locals(cond, limit, out);
            for s in body {
                collect_stmt_locals(s, limit, out);
            }
        }
        BirStmtKind::For { iter, body, .. } => {
            collect_expr_locals(iter, limit, out);
            for s in body {
                collect_stmt_locals(s, limit, out);
            }
        }
        BirStmtKind::Match { scrutinee, arms } => {
            collect_expr_locals(scrutinee, limit, out);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    collect_expr_locals(g, limit, out);
                }
                for s in &arm.body {
                    collect_stmt_locals(s, limit, out);
                }
            }
        }
        BirStmtKind::WithScope { resource, body, .. } => {
            collect_expr_locals(resource, limit, out);
            for s in body {
                collect_stmt_locals(s, limit, out);
            }
        }
        BirStmtKind::Spawn { body, captured } => {
            for &c in captured {
                if c.0 < limit {
                    out.insert(c);
                }
            }
            for s in body {
                collect_stmt_locals(s, limit, out);
            }
        }
        BirStmtKind::UnsafeBlock { body } => {
            for s in body {
                collect_stmt_locals(s, limit, out);
            }
        }
    }
}

fn collect_place_locals(place: &BirPlace, limit: u32, out: &mut BTreeSet<LocalId>) {
    match place {
        BirPlace::Local(id) => {
            if id.0 < limit {
                out.insert(*id);
            }
        }
        BirPlace::Field { base, .. } | BirPlace::Deref(base) => {
            collect_place_locals(base, limit, out);
        }
        BirPlace::Index { base, index } => {
            collect_place_locals(base, limit, out);
            collect_expr_locals(index, limit, out);
        }
    }
}

fn substitute_std_type_params(
    ty: &BirType,
    param_names: &[String],
    type_args: &[BirType],
) -> BirType {
    match ty {
        BirType::TypeParam { name, .. } => param_names
            .iter()
            .position(|p| p == name)
            .and_then(|idx| type_args.get(idx))
            .cloned()
            .unwrap_or_else(|| ty.clone()),
        BirType::Option(inner) => {
            BirType::option(substitute_std_type_params(inner, param_names, type_args))
        }
        BirType::Future(inner) => {
            BirType::future(substitute_std_type_params(inner, param_names, type_args))
        }
        BirType::List(inner) => {
            BirType::list(substitute_std_type_params(inner, param_names, type_args))
        }
        BirType::Result { ok, err } => BirType::result(
            substitute_std_type_params(ok, param_names, type_args),
            substitute_std_type_params(err, param_names, type_args),
        ),
        BirType::Dict { key, value } => BirType::dict(
            substitute_std_type_params(key, param_names, type_args),
            substitute_std_type_params(value, param_names, type_args),
        ),
        BirType::Tuple(elems) => BirType::Tuple(
            elems
                .iter()
                .map(|e| substitute_std_type_params(e, param_names, type_args))
                .collect(),
        ),
        BirType::Named { name, type_args: a } => BirType::Named {
            name: name.clone(),
            type_args: a
                .iter()
                .map(|x| substitute_std_type_params(x, param_names, type_args))
                .collect(),
        },
        _ => ty.clone(),
    }
}

fn collect_expr_locals(expr: &BirExpr, limit: u32, out: &mut BTreeSet<LocalId>) {
    match &expr.kind {
        BirExprKind::Lit(_)
        | BirExprKind::InlineRust { .. }
        | BirExprKind::ExternalPath(_) => {}
        BirExprKind::Local(id) => {
            if id.0 < limit {
                out.insert(*id);
            }
        }
        BirExprKind::Move(e)
        | BirExprKind::Copy(e)
        | BirExprKind::Borrow(e)
        | BirExprKind::MutBorrow(e)
        | BirExprKind::Clone { expr: e, .. }
        | BirExprKind::WrapPtr { expr: e, .. }
        | BirExprKind::UnwrapPtr { expr: e, .. }
        | BirExprKind::Unary { operand: e, .. }
        | BirExprKind::Cast { expr: e, .. }
        | BirExprKind::Field { base: e, .. }
        | BirExprKind::Some(e)
        | BirExprKind::Ok(e)
        | BirExprKind::Err(e)
        | BirExprKind::TryPropagate(e)
        | BirExprKind::Await { inner: e }
        | BirExprKind::Raise(e) => collect_expr_locals(e, limit, out),
        BirExprKind::Binary { lhs, rhs, .. }
        | BirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            collect_expr_locals(lhs, limit, out);
            collect_expr_locals(rhs, limit, out);
        }
        BirExprKind::Call { callee, args, .. } => {
            match callee {
                BirCallee::Method { receiver, .. } | BirCallee::Value(receiver) => {
                    collect_expr_locals(receiver, limit, out);
                }
                _ => {}
            }
            for a in args {
                collect_expr_locals(a, limit, out);
            }
        }
        BirExprKind::StructInit { fields, .. } => {
            for (_, e) in fields {
                collect_expr_locals(e, limit, out);
            }
        }
        BirExprKind::EnumInit { fields, .. } => {
            for (_, e) in fields {
                collect_expr_locals(e, limit, out);
            }
        }
        BirExprKind::Tuple(elems) | BirExprKind::List(elems) => {
            for e in elems {
                collect_expr_locals(e, limit, out);
            }
        }
        BirExprKind::Dict(entries) => {
            for (k, v) in entries {
                collect_expr_locals(k, limit, out);
                collect_expr_locals(v, limit, out);
            }
        }
        BirExprKind::Format { parts } => {
            for p in parts {
                if let BirFormatPart::Expr { expr: e, .. } = p {
                    collect_expr_locals(e, limit, out);
                }
            }
        }
        BirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                collect_expr_locals(s, limit, out);
            }
            if let Some(e) = end {
                collect_expr_locals(e, limit, out);
            }
        }
        BirExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            collect_expr_locals(cond, limit, out);
            collect_expr_locals(then_expr, limit, out);
            collect_expr_locals(else_expr, limit, out);
        }
        BirExprKind::Block { stmts, tail } | BirExprKind::UnsafeBlock { body: stmts, tail } => {
            for s in stmts {
                collect_stmt_locals(s, limit, out);
            }
            if let Some(t) = tail {
                collect_expr_locals(t, limit, out);
            }
        }
        BirExprKind::Closure { body, .. } => collect_expr_locals(body, limit, out),
        BirExprKind::Spawn { body, captured } => {
            for &c in captured {
                if c.0 < limit {
                    out.insert(c);
                }
            }
            for s in body {
                collect_stmt_locals(s, limit, out);
            }
        }
    }
}
