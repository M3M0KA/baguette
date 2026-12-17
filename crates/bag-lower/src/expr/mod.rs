//! Function body, statement, expression, pattern, and place lowering from AST to BIR.

mod calls;
mod comp;
mod helpers;
mod ops;
mod pattern;
mod stmt;

use std::collections::{BTreeSet, HashMap};

use bag_ast::{
    AugAssignOp, BinaryOp, Block, CallArg, CompClause, ExceptClause, ExprId, ExprKind,
    FStringSegment, FieldPattern, FnDecl, Literal, MatchArm, Param, PatternId, PatternKind, StmtId,
    StmtKind, Symbol, TypeId, UnaryOp,
};
use bag_bir::{
    BirBinOp, BirCallee, BirExpr, BirExprKind, BirFn, BirFormatPart, BirLit, BirLocal, BirMatchArm,
    BirParam, BirPattern, BirPlace, BirStmt, BirStmtKind, BirType, BirUnaryOp, BorrowMode, FnId,
    LocalId, SmartPtrKind,
};
use bag_resolve::{DefId, DefKind, ImportTarget};
use bag_span::Span;
use bag_std_registry::{canonical_op_rust_path, StdOpKind, StdRegistry};

use crate::{smart_ptr_of, Lowerer};

pub(crate) use self::helpers::coerce_to_expected;
use self::helpers::*;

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
            decl.raises_ty
                .map(|t| lowerer.lower_type(t, self_ty.as_ref()))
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
            let (self_def, recv_ty) =
                if let Some((sd, sty)) = sig.as_ref().and_then(|s| s.self_param.clone()) {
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

            ExprKind::Ident(sym) => self.lower_ident_expr(expr_id, *sym, span),

            ExprKind::SelfExpr => {
                let lid = self.self_local.unwrap_or(LocalId(0));
                let ty = self
                    .expr_type(expr_id)
                    .or_else(|| self.self_ty.clone())
                    .or_else(|| self.locals.get(lid.index()).map(|l| l.ty.clone()))
                    .unwrap_or(BirType::Unit);
                BirExpr::new(BirExprKind::Local(lid), ty, span)
            }

            ExprKind::Path(segments) => self.lower_path_expr(expr_id, segments, span),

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

            ExprKind::Unary { op, operand } => self.lower_unary_expr(expr_id, *op, *operand, span),

            ExprKind::Binary { op, lhs, rhs } => {
                self.lower_binary_expr(expr_id, *op, *lhs, *rhs, span)
            }

            ExprKind::Call {
                callee,
                type_args,
                args,
            } => self.lower_call(expr_id, *callee, type_args, args, span),

            ExprKind::Field { object, field } => {
                self.lower_field_expr(expr_id, *object, *field, span)
            }

            ExprKind::Index { object, index } => {
                self.lower_index_expr(expr_id, *object, *index, span)
            }

            ExprKind::Slice {
                object,
                start,
                end,
                step,
            } => self.lower_slice_expr(expr_id, *object, *start, *end, *step, span),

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
                let ty = self.expr_type(expr_id).unwrap_or_else(|| {
                    BirType::Tuple(lowered.iter().map(|e| e.ty.clone()).collect())
                });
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
                self.lower_match_expr(expr_id, *scrutinee, arms, span)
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
                let ty = self
                    .expr_type(expr_id)
                    .unwrap_or_else(|| match &lowered_inner.ty {
                        BirType::Result { ok, .. } => ok.as_ref().clone(),
                        other => other.clone(),
                    });
                BirExpr::new(BirExprKind::TryPropagate(Box::new(lowered_inner)), ty, span)
            }

            ExprKind::Await { expr } => self.lower_await_expr(expr_id, *expr, span),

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
            } => self.lower_lambda_expr(expr_id, params, *ret_ty, *body, span),

            ExprKind::Error => BirExpr::new(BirExprKind::Lit(BirLit::Unit), BirType::Unit, span),
        }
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
