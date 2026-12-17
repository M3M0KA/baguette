use super::*;

impl<'a> TypeChecker<'a> {
    pub(super) fn check_expr(&mut self, expr_id: ExprId, expected: Option<&Ty>) -> Ty {
        let ty = self.check_expr_inner(expr_id, expected);
        self.expr_raw_types.insert(expr_id, ty.clone());
        ty
    }

    pub(super) fn check_expr_inner(&mut self, expr_id: ExprId, expected: Option<&Ty>) -> Ty {
        let expr = self.arena.expr(expr_id);
        let span = expr.span;

        match &expr.kind {
            ExprKind::Literal(lit) => self.check_literal(*lit, expr_id, expected, span),
            ExprKind::Ident(sym) => self.check_ident(expr_id, *sym, span),
            ExprKind::SelfExpr => self.current_self_ty.clone().unwrap_or(Ty::Error),
            ExprKind::Path(_) => self.check_path_expr(expr_id),
            ExprKind::FString(segments) => {
                for seg in segments {
                    if let FStringSegment::Expr { expr: e, .. } = seg {
                        let ety = self.check_expr(*e, None);
                        self.unifier
                            .add_constraint(&ety, Constraint::Trait("Display".to_owned()));
                    }
                }
                Ty::Str
            }
            ExprKind::Unary { op, operand } => self.check_unary(*op, *operand, expected, span),
            ExprKind::Binary { op, lhs, rhs } => self.check_binary(*op, *lhs, *rhs, span),
            ExprKind::Call {
                callee,
                type_args,
                args,
            } => self.check_call(expr_id, *callee, type_args, args, span),
            ExprKind::Field { object, field } => self.check_field(expr_id, *object, *field, span),
            ExprKind::Index { object, index } => self.check_index(*object, *index, span),
            ExprKind::Slice {
                object,
                start,
                end,
                step,
            } => {
                let obj_ty = self.check_expr(*object, None);
                for opt in [*start, *end, *step].into_iter().flatten() {
                    let iv = Ty::Var(self.unifier.fresh_int_lit());
                    let it = self.check_expr(opt, Some(&iv));
                    self.unify_or_error(&it, &iv, self.arena.expr(opt).span);
                }
                obj_ty
            }
            ExprKind::Range { start, end, .. } => {
                let elem_var = Ty::Var(self.unifier.fresh_int_lit());
                if let Some(s) = *start {
                    let st = self.check_expr(s, Some(&elem_var));
                    self.unify_or_error(&st, &elem_var, self.arena.expr(s).span);
                }
                if let Some(e) = *end {
                    let et = self.check_expr(e, Some(&elem_var));
                    self.unify_or_error(&et, &elem_var, self.arena.expr(e).span);
                }
                Ty::range(elem_var)
            }
            ExprKind::Tuple(elems) => {
                if elems.is_empty() {
                    return Ty::Unit;
                }
                let expected_elems = expected.and_then(|e| match self.unifier.resolve_shallow(e) {
                    Ty::Tuple(ts) if ts.len() == elems.len() => Some(ts),
                    _ => None,
                });
                let mut out = Vec::with_capacity(elems.len());
                for (i, &e) in elems.iter().enumerate() {
                    let exp_i = expected_elems.as_ref().and_then(|ts| ts.get(i));
                    out.push(self.check_expr(e, exp_i));
                }
                Ty::Tuple(out)
            }
            ExprKind::List(elems) => {
                let exp_elem = expected.and_then(|e| match self.unifier.resolve_shallow(e) {
                    Ty::List(inner) => Some(*inner),
                    _ => None,
                });
                let elem_ty = exp_elem.unwrap_or_else(|| self.unifier.fresh());
                for &e in elems {
                    let t = self.check_expr(e, Some(&elem_ty));
                    self.check_assignable(&t, &elem_ty, self.arena.expr(e).span);
                }
                Ty::list(elem_ty)
            }
            ExprKind::Dict(entries) => {
                let (exp_k, exp_v) = expected
                    .and_then(|e| match self.unifier.resolve_shallow(e) {
                        Ty::Dict { key, value } => Some((*key, *value)),
                        _ => None,
                    })
                    .unwrap_or_else(|| (self.unifier.fresh(), self.unifier.fresh()));
                for &(k, v) in entries {
                    let kt = self.check_expr(k, Some(&exp_k));
                    self.check_assignable(&kt, &exp_k, self.arena.expr(k).span);
                    let vt = self.check_expr(v, Some(&exp_v));
                    self.check_assignable(&vt, &exp_v, self.arena.expr(v).span);
                }
                Ty::dict(exp_k, exp_v)
            }
            ExprKind::ListComp { element, clauses } => {
                self.check_comp_clauses(clauses);
                let elem_ty = self.check_expr(*element, None);
                Ty::list(elem_ty)
            }
            ExprKind::DictComp {
                key,
                value,
                clauses,
            } => {
                self.check_comp_clauses(clauses);
                let kt = self.check_expr(*key, None);
                let vt = self.check_expr(*value, None);
                Ty::dict(kt, vt)
            }
            ExprKind::Lambda {
                params,
                ret_ty,
                body,
            } => self.check_lambda(params, *ret_ty, *body, expected),
            ExprKind::IfExpr {
                cond,
                then_expr,
                else_expr,
            } => {
                let cty = self.check_expr(*cond, Some(&Ty::Bool));
                self.unify_or_error(&cty, &Ty::Bool, self.arena.expr(*cond).span);
                let t_ty = self.check_expr(*then_expr, expected);
                let e_ty = self.check_expr(*else_expr, expected.or(Some(&t_ty)));
                self.unify_branches(&t_ty, &e_ty, span)
            }
            ExprKind::MatchExpr { scrutinee, arms } => {
                let scrut_ty = self.check_expr(*scrutinee, None);
                let mut result_ty: Option<Ty> = expected.cloned();
                for arm in arms {
                    self.check_pattern(arm.pattern, &scrut_ty);
                    if let Some(g) = arm.guard {
                        let gty = self.check_expr(g, Some(&Ty::Bool));
                        self.unify_or_error(&gty, &Ty::Bool, self.arena.expr(g).span);
                    }
                    let arm_ty = self.check_block(&arm.body, result_ty.as_ref()).0;
                    result_ty = Some(match result_ty {
                        Some(prev) => self.unify_branches(&prev, &arm_ty, arm.span),
                        None => arm_ty,
                    });
                }
                self.check_match_exhaustiveness(&scrut_ty, arms, span, true);
                result_ty.unwrap_or(Ty::Unit)
            }
            ExprKind::Block(b) | ExprKind::Unsafe(b) => self.check_block(b, expected).0,
            ExprKind::Spawn(b) => {
                let saved_async = self.current_is_async;
                self.current_is_async = false;
                self.check_block(b, None);
                self.current_is_async = saved_async;
                Ty::Opaque("JoinHandle".to_owned())
            }
            ExprKind::TryPropagate(inner) => self.check_try_propagate(*inner, span),
            ExprKind::Await { expr: inner } => self.check_await(expr_id, *inner, span),
            ExprKind::Cast { expr: inner, ty } => {
                let _from = self.check_expr(*inner, None);
                self.resolve_current_ast_type(*ty)
            }
            ExprKind::InlineRust(_) => expected.cloned().unwrap_or_else(|| self.unifier.fresh()),
            ExprKind::Error => Ty::Error,
        }
    }

    pub(super) fn check_literal(
        &mut self,
        lit: Literal,
        expr_id: ExprId,
        expected: Option<&Ty>,
        span: Span,
    ) -> Ty {
        match lit {
            Literal::Int(sym) => {
                let raw = self.arena.resolve(sym).to_owned();
                match parse_int_literal(&raw) {
                    Ok((mag, Some(suffix_ty))) => {
                        if !int_fits_type(mag, false, &suffix_ty) {
                            self.diags.emit(
                                Diagnostic::error(
                                    codes::E0004,
                                    format!(
                                        "integer literal `{raw}` overflows type `{}`",
                                        suffix_ty.display_name()
                                    ),
                                )
                                .with_primary_label(
                                    span,
                                    format!("out of range for `{}`", suffix_ty.display_name()),
                                ),
                            );
                        }
                        suffix_ty
                    }
                    Ok((mag, None)) => {
                        let var = self.unifier.fresh_int_lit();
                        let idx = self.unifier.pending_int_lits.len();
                        self.unifier.pending_int_lits.push(PendingIntLit {
                            var,
                            raw,
                            magnitude: mag,
                            negated: false,
                            span,
                        });
                        self.int_lit_expr_index.insert(expr_id, idx);
                        let ty = Ty::Var(var);
                        if let Some(exp) = expected {
                            let r = self.peel_option_and_smart_ptr(exp);
                            if r.is_integer() {
                                let _ = self.unifier.unify(&ty, &r);
                            }
                        }
                        ty
                    }
                    Err(msg) => {
                        self.diags.emit(
                            Diagnostic::error(codes::E0004, msg)
                                .with_primary_label(span, "invalid integer literal"),
                        );
                        Ty::Error
                    }
                }
            }
            Literal::Float(sym) => {
                let raw = self.arena.resolve(sym);
                if let Some(suffix_ty) = parse_float_suffix(raw) {
                    return suffix_ty;
                }
                let var = self.unifier.fresh_float_lit();
                let ty = Ty::Var(var);
                if let Some(exp) = expected {
                    let r = self.peel_option_and_smart_ptr(exp);
                    if r.is_float() {
                        let _ = self.unifier.unify(&ty, &r);
                    }
                }
                ty
            }
            Literal::Str(_) => Ty::Str,
            Literal::Char(_) => Ty::Char,
            Literal::Bool(_) => Ty::Bool,
            Literal::None => {
                if let Some(exp) = expected {
                    if let Ty::Option(inner) = self.unifier.resolve_shallow(exp) {
                        return Ty::option(*inner);
                    }
                }
                Ty::option(self.unifier.fresh())
            }
        }
    }

    pub(super) fn check_ident(&mut self, expr_id: ExprId, sym: Symbol, _span: Span) -> Ty {
        let Some(&def_id) = self.resolved.expr_resolutions.get(&expr_id) else {
            return Ty::Error;
        };
        self.type_of_value_def(def_id, Some(sym))
    }

    pub(super) fn check_path_expr(&mut self, expr_id: ExprId) -> Ty {
        let Some(&def_id) = self.resolved.expr_resolutions.get(&expr_id) else {
            return Ty::Error;
        };
        self.type_of_value_def(def_id, None)
    }

    pub(super) fn type_of_value_def(&mut self, def_id: DefId, _sym: Option<Symbol>) -> Ty {
        let info = self.resolved.def(def_id);
        match info.kind {
            DefKind::Local | DefKind::Param | DefKind::SelfParam | DefKind::Const => self
                .def_raw_types
                .get(&def_id)
                .cloned()
                .unwrap_or_else(|| self.unifier.fresh()),
            DefKind::Variant => self.instantiate_enum_for_variant(def_id).0,
            DefKind::Fn | DefKind::Method => {
                if let Some(f) = self.fns.get(&def_id).cloned() {
                    Ty::FnPtr {
                        params: f.params.iter().map(|p| p.ty.clone()).collect(),
                        ret: Box::new(f.ret_ty),
                        err: f.err_ty.map(Box::new),
                    }
                } else {
                    self.unifier.fresh()
                }
            }
            DefKind::Builtin => {
                if info.name == "None" {
                    Ty::option(self.unifier.fresh())
                } else {
                    self.unifier.fresh()
                }
            }
            DefKind::Import => {
                if let Some(ImportTarget::StdItem { module, item }) =
                    self.resolved.import_targets.get(&def_id)
                {
                    if let Some(cspec) = StdRegistry::global().find_const(module, item) {
                        let empty = HashMap::new();
                        return self.bir_type_to_ty(&cspec.ty, &empty);
                    }
                }
                self.unifier.fresh()
            }
            DefKind::Struct | DefKind::Enum => self.unifier.fresh(),
            _ => Ty::Error,
        }
    }

    pub(super) fn check_unary(
        &mut self,
        op: UnaryOp,
        operand: ExprId,
        expected: Option<&Ty>,
        span: Span,
    ) -> Ty {
        match op {
            UnaryOp::Neg => {
                let op_ty = self.check_expr(operand, expected);
                // If negating a bare integer literal (e.g. `-128`), record negation so range
                // checking allows `i8::MIN` (`-128`) and rejects unsigned negation.
                if let Some(&idx) = self.int_lit_expr_index.get(&operand) {
                    self.unifier.pending_int_lits[idx].negated = true;
                }
                let resolved = self.auto_deref(&op_ty);
                match resolved {
                    Ty::Var(_) | Ty::Error | Ty::Never => {
                        self.unifier
                            .add_constraint(&op_ty, Constraint::Trait("Neg".to_owned()));
                        op_ty
                    }
                    Ty::TypeParam { .. } => op_ty,
                    ref t if t.is_signed_int() || t.is_float() => op_ty,
                    Ty::Named { name, args } => {
                        if let Some(tspec) = StdRegistry::global().find_type(&name) {
                            if let Some(spec) = tspec
                                .ops
                                .iter()
                                .find(|s| s.op == StdOpKind::Neg && !s.reverse)
                            {
                                let mut tp_map = HashMap::new();
                                for (tp, arg) in tspec.type_params.iter().zip(args.iter()) {
                                    tp_map.insert(tp.clone(), arg.clone());
                                }
                                return self.bir_type_to_ty(&spec.ret_ty, &tp_map);
                            }
                        }
                        self.diags.emit(
                            Diagnostic::error(
                                codes::E0300,
                                format!("cannot apply unary `-` to type `{name}`"),
                            )
                            .with_primary_label(span, "expected signed integer or float"),
                        );
                        Ty::Error
                    }
                    other => {
                        self.diags.emit(
                            Diagnostic::error(
                                codes::E0300,
                                format!(
                                    "cannot apply unary `-` to type `{}`",
                                    other.display_name()
                                ),
                            )
                            .with_primary_label(span, "expected signed integer or float"),
                        );
                        Ty::Error
                    }
                }
            }
            UnaryOp::Pos => {
                let op_ty = self.check_expr(operand, expected);
                let resolved = self.unifier.resolve_shallow(&op_ty);
                if !matches!(
                    resolved,
                    Ty::Var(_) | Ty::TypeParam { .. } | Ty::Error | Ty::Never
                ) && !resolved.is_numeric()
                {
                    self.diags.emit(
                        Diagnostic::error(
                            codes::E0300,
                            format!(
                                "cannot apply unary `+` to type `{}`",
                                resolved.display_name()
                            ),
                        )
                        .with_primary_label(span, "expected numeric type"),
                    );
                    return Ty::Error;
                }
                op_ty
            }
            UnaryOp::Not => {
                let op_ty = self.check_expr(operand, Some(&Ty::Bool));
                self.unify_or_error(&op_ty, &Ty::Bool, span);
                Ty::Bool
            }
            UnaryOp::BitNot => {
                let op_ty = self.check_expr(operand, expected);
                let resolved = self.unifier.resolve_shallow(&op_ty);
                if !matches!(
                    resolved,
                    Ty::Var(_) | Ty::TypeParam { .. } | Ty::Error | Ty::Never
                ) && !resolved.is_integer()
                {
                    self.diags.emit(
                        Diagnostic::error(
                            codes::E0300,
                            format!("cannot apply `~` to type `{}`", resolved.display_name()),
                        )
                        .with_primary_label(span, "expected integer type"),
                    );
                    return Ty::Error;
                }
                op_ty
            }
        }
    }

    pub(super) fn check_binary(
        &mut self,
        op: BinaryOp,
        lhs: ExprId,
        rhs: ExprId,
        span: Span,
    ) -> Ty {
        let lhs_ty = self.check_expr(lhs, None);
        let lhs_resolved = self.auto_deref(&lhs_ty);
        let rhs_hint = match op {
            BinaryOp::And | BinaryOp::Or => Some(Ty::Bool),
            BinaryOp::In | BinaryOp::NotIn => None,
            _ if matches!(lhs_resolved, Ty::Named { .. }) => None,
            _ => Some(lhs_ty.clone()),
        };
        let rhs_ty = self.check_expr(rhs, rhs_hint.as_ref());
        self.check_binary_op(op, &lhs_ty, &rhs_ty, span)
    }

    pub(super) fn ty_matches_concrete_bir(&self, ty: &Ty, expected: &Ty) -> bool {
        match (
            self.unifier.resolve_shallow(ty),
            self.unifier.resolve_shallow(expected),
        ) {
            (Ty::Named { name: n1, args: a1 }, Ty::Named { name: n2, args: a2 }) => {
                n1 == n2 && a1.len() == a2.len()
            }
            (Ty::List(e1), Ty::List(e2)) => self.ty_matches_concrete_bir(&e1, &e2),
            (Ty::Option(e1), Ty::Option(e2)) => self.ty_matches_concrete_bir(&e1, &e2),
            (Ty::Tuple(es1), Ty::Tuple(es2)) => {
                es1.len() == es2.len()
                    && es1
                        .iter()
                        .zip(es2.iter())
                        .all(|(x, y)| self.ty_matches_concrete_bir(x, y))
            }
            (a, b) if !matches!(a, Ty::Var(_)) && !matches!(b, Ty::Var(_)) => a == b,
            _ => false,
        }
    }

    /// Tries to match a `StdOpSpec` on `self_name` for `(op, reverse)` against `other_ty`.
    /// Returns `(had_candidates, Option<result_ty>)`.
    pub(super) fn try_match_std_op(
        &mut self,
        self_name: &str,
        self_args: &[Ty],
        op: StdOpKind,
        reverse: bool,
        other_ty: &Ty,
        span: Span,
    ) -> (bool, Option<Ty>) {
        let Some(tspec) = StdRegistry::global().find_type(self_name) else {
            return (false, None);
        };
        let candidates: Vec<&StdOpSpec> = tspec
            .ops
            .iter()
            .filter(|s| s.op == op && s.reverse == reverse && s.rhs_ty.is_some())
            .collect();
        if candidates.is_empty() {
            return (false, None);
        }
        let mut tp_map = HashMap::new();
        for (tp, arg) in tspec.type_params.iter().zip(self_args.iter()) {
            tp_map.insert(tp.clone(), arg.clone());
        }

        let other_resolved = self.auto_deref(other_ty);
        let mut cand_tys: Vec<(&StdOpSpec, Ty)> = Vec::with_capacity(candidates.len());
        for spec in &candidates {
            if let Some(rhs_bir) = &spec.rhs_ty {
                cand_tys.push((*spec, self.bir_type_to_ty(rhs_bir, &tp_map)));
            }
        }

        // Pass 1: exact concrete match.
        for &(spec, ref expected_other) in &cand_tys {
            if self.ty_matches_concrete_bir(&other_resolved, expected_other) {
                self.check_assignable(other_ty, expected_other, span);
                return (true, Some(self.bir_type_to_ty(&spec.ret_ty, &tp_map)));
            }
        }

        // Pass 2: integer/float literal variable match (prefer i32/f64 default if multiple).
        if let Ty::Var(v) = other_resolved {
            match self.unifier.var_kind(v) {
                VarKind::IntLit => {
                    let chosen = cand_tys
                        .iter()
                        .find(|(_, t)| matches!(t, Ty::I32))
                        .or_else(|| cand_tys.iter().find(|(_, t)| t.is_integer()));
                    if let Some((spec, expected_other)) = chosen {
                        self.unify_or_error(other_ty, expected_other, span);
                        return (true, Some(self.bir_type_to_ty(&spec.ret_ty, &tp_map)));
                    }
                }
                VarKind::FloatLit => {
                    let chosen = cand_tys
                        .iter()
                        .find(|(_, t)| matches!(t, Ty::F64))
                        .or_else(|| cand_tys.iter().find(|(_, t)| t.is_float()));
                    if let Some((spec, expected_other)) = chosen {
                        self.unify_or_error(other_ty, expected_other, span);
                        return (true, Some(self.bir_type_to_ty(&spec.ret_ty, &tp_map)));
                    }
                }
                VarKind::General => {
                    if let Some((spec, expected_other)) = cand_tys.first() {
                        self.unify_or_error(other_ty, expected_other, span);
                        return (true, Some(self.bir_type_to_ty(&spec.ret_ty, &tp_map)));
                    }
                }
            }
        } else if matches!(other_resolved, Ty::Error | Ty::Never) {
            return (true, Some(Ty::Error));
        }

        (true, None)
    }

    pub(super) fn check_binary_op(&mut self, op: BinaryOp, lhs: &Ty, rhs: &Ty, span: Span) -> Ty {
        match op {
            BinaryOp::And | BinaryOp::Or => {
                self.unify_or_error(lhs, &Ty::Bool, span);
                self.unify_or_error(rhs, &Ty::Bool, span);
                Ty::Bool
            }
            BinaryOp::Eq | BinaryOp::Ne => {
                self.unify_equality(lhs, rhs, span);
                self.unifier
                    .add_constraint(lhs, Constraint::Trait("PartialEq".to_owned()));
                Ty::Bool
            }
            BinaryOp::Is | BinaryOp::IsNot => {
                self.unify_equality(lhs, rhs, span);
                Ty::Bool
            }
            BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                self.unify_or_error(lhs, rhs, span);
                let r = self.unifier.resolve_shallow(lhs);
                if !matches!(r, Ty::Var(_) | Ty::TypeParam { .. } | Ty::Error | Ty::Never)
                    && !concrete_satisfies_trait(&r, "PartialOrd", &self.struct_protocols)
                {
                    self.diags.emit(
                        Diagnostic::error(
                            codes::E0302,
                            format!(
                                "type `{}` cannot be ordered (`PartialOrd`)",
                                r.display_name()
                            ),
                        )
                        .with_primary_label(span, "comparison not supported for this type"),
                    );
                }
                self.unifier
                    .add_constraint(lhs, Constraint::Trait("PartialOrd".to_owned()));
                Ty::Bool
            }
            BinaryOp::In | BinaryOp::NotIn => {
                let container = self.unifier.resolve_shallow(rhs);
                match container {
                    Ty::List(elem) => self.unify_or_error(lhs, &elem, span),
                    Ty::Dict { key, .. } => self.unify_or_error(lhs, &key, span),
                    Ty::Str => self.unify_or_error(lhs, &Ty::Str, span),
                    Ty::Range(elem) => self.unify_or_error(lhs, &elem, span),
                    Ty::Named { name, args } => {
                        if let Some(spec) = StdRegistry::global().find_type(&name) {
                            if let Some(elem_bir) =
                                spec.contains_elem.as_ref().or(spec.iter_elem.as_ref())
                            {
                                let mut tp_map = HashMap::new();
                                for (tp, arg) in spec.type_params.iter().zip(args.iter()) {
                                    tp_map.insert(tp.clone(), arg.clone());
                                }
                                let elem_ty = self.bir_type_to_ty(elem_bir, &tp_map);
                                self.unify_or_error(lhs, &elem_ty, span);
                                return Ty::Bool;
                            }
                        }
                        self.diags.emit(
                            Diagnostic::error(
                                codes::E0300,
                                format!("cannot use `in` operator on type `{name}`"),
                            )
                            .with_primary_label(span, "not a searchable container"),
                        );
                    }
                    Ty::Var(_) | Ty::Error | Ty::Never => {}
                    other => {
                        self.diags.emit(
                            Diagnostic::error(
                                codes::E0300,
                                format!(
                                    "cannot use `in` operator on type `{}`",
                                    other.display_name()
                                ),
                            )
                            .with_primary_label(span, "not a searchable container"),
                        );
                    }
                }
                Ty::Bool
            }
            BinaryOp::Add
            | BinaryOp::Sub
            | BinaryOp::Mul
            | BinaryOp::Div
            | BinaryOp::FloorDiv
            | BinaryOp::Mod
            | BinaryOp::Pow
            | BinaryOp::BitAnd
            | BinaryOp::BitOr
            | BinaryOp::BitXor
            | BinaryOp::Shl
            | BinaryOp::Shr => {
                // Declarative `StdOpSpec` operator overloading on stdlib `Ty::Named` types
                // (supports both forward `Self op rhs` and reverse `lhs op Self`).
                let std_op = match op {
                    BinaryOp::Add => Some(StdOpKind::Add),
                    BinaryOp::Sub => Some(StdOpKind::Sub),
                    BinaryOp::Mul => Some(StdOpKind::Mul),
                    BinaryOp::Div => Some(StdOpKind::Div),
                    _ => None,
                };
                if let Some(sop) = std_op {
                    let rl = self.auto_deref(lhs);
                    let rr = self.auto_deref(rhs);
                    let mut had_std_candidates = false;
                    if let Ty::Named { ref name, ref args } = rl {
                        let (had, matched) =
                            self.try_match_std_op(name, args, sop, false, rhs, span);
                        if let Some(ret) = matched {
                            return ret;
                        }
                        had_std_candidates |= had;
                    }
                    if let Ty::Named { ref name, ref args } = rr {
                        let (had, matched) =
                            self.try_match_std_op(name, args, sop, true, lhs, span);
                        if let Some(ret) = matched {
                            return ret;
                        }
                        had_std_candidates |= had;
                    }
                    if had_std_candidates {
                        self.diags.emit(
                            Diagnostic::error(
                                codes::E0300,
                                format!(
                                    "cannot apply binary operator to `{}` and `{}`",
                                    rl.display_name(),
                                    rr.display_name()
                                ),
                            )
                            .with_primary_label(span, "incompatible operand types"),
                        );
                        return Ty::Error;
                    }
                }
                self.unify_or_error(lhs, rhs, span);
                let trait_name = match op {
                    BinaryOp::Add => "Add",
                    BinaryOp::Sub => "Sub",
                    BinaryOp::Mul => "Mul",
                    BinaryOp::Div | BinaryOp::FloorDiv => "Div",
                    BinaryOp::Mod => "Rem",
                    BinaryOp::Pow => "Mul",
                    BinaryOp::BitAnd => "BitAnd",
                    BinaryOp::BitOr => "BitOr",
                    BinaryOp::BitXor => "BitXor",
                    BinaryOp::Shl => "Shl",
                    BinaryOp::Shr => "Shr",
                    _ => unreachable!(),
                };
                let resolved = self.unifier.resolve_shallow(lhs);
                match resolved {
                    Ty::Var(_) => {
                        self.unifier
                            .add_constraint(lhs, Constraint::Trait(trait_name.to_owned()));
                    }
                    Ty::TypeParam { .. } | Ty::Error | Ty::Never => {}
                    ref concrete => {
                        if !concrete_satisfies_trait(concrete, trait_name, &self.struct_protocols) {
                            self.diags.emit(
                                Diagnostic::error(
                                    codes::E0300,
                                    format!(
                                        "operator requires `{trait_name}`, which is not supported by `{}`",
                                        concrete.display_name()
                                    ),
                                )
                                .with_primary_label(span, "invalid binary operation"),
                            );
                            return Ty::Error;
                        }
                    }
                }
                lhs.clone()
            }
        }
    }

    pub(super) fn unify_equality(&mut self, lhs: &Ty, rhs: &Ty, span: Span) {
        let rl = self.unifier.resolve_shallow(lhs);
        let rr = self.unifier.resolve_shallow(rhs);
        // Allow `x == None` / `None == x` even if `x` is `T?` and `None` is `Option(?v)`.
        match (&rl, &rr) {
            (Ty::Option(inner), other) | (other, Ty::Option(inner))
                if !matches!(other, Ty::Option(_) | Ty::Var(_))
                    && self.unifier.unify(inner, other).is_ok() =>
            {
                return;
            }
            _ => {}
        }
        self.unify_or_error(lhs, rhs, span);
    }

    // Calls, Constructors, Methods, and Fallible Auto-Try

    pub(super) fn auto_deref(&self, ty: &Ty) -> Ty {
        let mut cur = self.unifier.resolve_shallow(ty);
        while let Ty::SmartPtr { inner, .. } = cur {
            cur = self.unifier.resolve_shallow(&inner);
        }
        cur
    }

    pub(super) fn check_index(&mut self, object: ExprId, index: ExprId, span: Span) -> Ty {
        let obj_ty = self.check_expr(object, None);
        let idx_ty = self.check_expr(index, None);
        let r_obj = self.auto_deref(&obj_ty);

        match r_obj {
            Ty::List(elem) => {
                let iv = Ty::Var(self.unifier.fresh_int_lit());
                self.unify_or_error(&idx_ty, &iv, self.arena.expr(index).span);
                *elem
            }
            Ty::Dict { key, value } => {
                self.check_assignable(&idx_ty, &key, self.arena.expr(index).span);
                *value
            }
            Ty::Str => {
                let iv = Ty::Var(self.unifier.fresh_int_lit());
                self.unify_or_error(&idx_ty, &iv, self.arena.expr(index).span);
                Ty::Char
            }
            Ty::Named { name, args } => {
                let (had, matched) =
                    self.try_match_std_op(&name, &args, StdOpKind::Index, false, &idx_ty, span);
                if let Some(ret) = matched {
                    return ret;
                }
                let msg = if had {
                    format!(
                        "invalid index type `{}` for `{name}`",
                        self.unifier.resolve_deep(&idx_ty).display_name()
                    )
                } else {
                    format!("cannot index into type `{name}`")
                };
                self.diags.emit(
                    Diagnostic::error(codes::E0300, msg)
                        .with_primary_label(span, "invalid indexing operation"),
                );
                Ty::Error
            }
            Ty::Var(_) => {
                self.unifier
                    .add_constraint(&obj_ty, Constraint::Trait("Index".to_owned()));
                self.unifier.fresh()
            }
            Ty::Error => Ty::Error,
            other => {
                self.diags.emit(
                    Diagnostic::error(
                        codes::E0300,
                        format!("cannot index into type `{}`", other.display_name()),
                    )
                    .with_primary_label(span, "type is not indexable"),
                );
                Ty::Error
            }
        }
    }

    pub(super) fn check_comp_clauses(&mut self, clauses: &[CompClause]) {
        for c in clauses {
            let iter_ty = self.check_expr(c.iter, None);
            let elem_ty =
                self.extract_iter_element_ty(&iter_ty, c.pattern, self.arena.expr(c.iter).span);
            self.check_pattern(c.pattern, &elem_ty);
            if let Some(cond) = c.cond {
                let cty = self.check_expr(cond, Some(&Ty::Bool));
                self.unify_or_error(&cty, &Ty::Bool, self.arena.expr(cond).span);
            }
        }
    }

    pub(super) fn extract_iter_element_ty(
        &mut self,
        iter_ty: &Ty,
        pattern: PatternId,
        span: Span,
    ) -> Ty {
        match self.auto_deref(iter_ty) {
            Ty::List(elem) | Ty::Range(elem) => *elem,
            Ty::Dict { key, value } => {
                if matches!(self.arena.pattern(pattern).kind, PatternKind::Tuple(ref ps) if ps.len() == 2)
                {
                    Ty::Tuple(vec![*key, *value])
                } else {
                    *key
                }
            }
            Ty::Str => Ty::Char,
            Ty::Named { name, args } => {
                if let Some(spec) = StdRegistry::global().find_type(&name) {
                    if let Some(elem_bir) = &spec.iter_elem {
                        let mut tp_map = HashMap::new();
                        for (tp, arg) in spec.type_params.iter().zip(args.iter()) {
                            tp_map.insert(tp.clone(), arg.clone());
                        }
                        return self.bir_type_to_ty(elem_bir, &tp_map);
                    }
                }
                self.diags.emit(
                    Diagnostic::error(codes::E0300, format!("type `{name}` is not iterable"))
                        .with_primary_label(span, "expected an iterable"),
                );
                Ty::Error
            }
            Ty::Var(_) => {
                self.unifier
                    .add_constraint(iter_ty, Constraint::Trait("IntoIterator".to_owned()));
                self.unifier.fresh()
            }
            Ty::Error => Ty::Error,
            other => {
                self.diags.emit(
                    Diagnostic::error(
                        codes::E0300,
                        format!("type `{}` is not iterable", other.display_name()),
                    )
                    .with_primary_label(span, "expected an iterable"),
                );
                Ty::Error
            }
        }
    }

    pub(super) fn check_lambda(
        &mut self,
        params: &[Param],
        ret_ty: Option<TypeId>,
        body: ExprId,
        expected: Option<&Ty>,
    ) -> Ty {
        let exp_fn = expected.and_then(|e| match self.unifier.resolve_shallow(e) {
            Ty::FnPtr { params, ret, .. } => Some((params, *ret)),
            _ => None,
        });

        let mut p_tys = Vec::with_capacity(params.len());
        for (i, p) in params.iter().enumerate() {
            let pty = match p.ty {
                Some(tid) => self.resolve_current_ast_type(tid),
                None => exp_fn
                    .as_ref()
                    .and_then(|(ps, _)| ps.get(i).cloned())
                    .unwrap_or_else(|| self.unifier.fresh()),
            };
            if let Some(pdef) =
                self.find_decl_def(p.span, DefKind::Param, self.current_fn, Some(p.name))
            {
                self.def_raw_types.insert(pdef, pty.clone());
            }
            p_tys.push(pty);
        }

        let exp_ret = ret_ty
            .map(|tid| self.resolve_current_ast_type(tid))
            .or_else(|| exp_fn.map(|(_, r)| r));
        let lambda_ret = exp_ret.clone().unwrap_or_else(|| self.unifier.fresh());

        let prev_ret = self.current_ret_ty.replace(lambda_ret.clone());
        let prev_err = self.current_err_ty.take();
        let prev_async = self.current_is_async;
        self.current_is_async = false;

        let body_ty = self.check_expr(body, Some(&lambda_ret));

        self.current_ret_ty = prev_ret;
        self.current_err_ty = prev_err;
        self.current_is_async = prev_async;

        let is_return_block = matches!(
            &self.arena.expr(body).kind,
            ExprKind::Block(b) if b.tail.is_none()
        );
        let final_ret = if let Some(er) = exp_ret {
            if !is_return_block || body_ty != Ty::Unit {
                self.check_assignable(&body_ty, &er, self.arena.expr(body).span);
            }
            er
        } else if is_return_block && body_ty == Ty::Unit {
            let resolved_ret = self.unifier.resolve_shallow(&lambda_ret);
            if matches!(resolved_ret, Ty::Var(_)) {
                let _ = self.unifier.unify(&lambda_ret, &Ty::Unit);
                Ty::Unit
            } else {
                lambda_ret
            }
        } else {
            self.check_assignable(&body_ty, &lambda_ret, self.arena.expr(body).span);
            lambda_ret
        };

        Ty::FnPtr {
            params: p_tys,
            ret: Box::new(final_ret),
            err: None,
        }
    }

    // Table-Driven StdRegistry & Auto-JSON Helpers
}
