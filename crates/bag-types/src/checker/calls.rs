use super::*;

/// The call-site context shared by user-defined and `StdRegistry` instance method resolution.
#[derive(Clone, Copy)]
pub(super) struct MethodCallSite<'a> {
    pub(super) call_expr: ExprId,
    pub(super) args: &'a [(Option<Symbol>, Ty, Span)],
    pub(super) result: &'a Ty,
    pub(super) span: Span,
}

impl<'a> TypeChecker<'a> {
    // Calls, Constructors, Methods, and Fallible Auto-Try

    pub(super) fn check_call(
        &mut self,
        call_expr: ExprId,
        callee_expr: ExprId,
        type_args: &[TypeId],
        args: &[CallArg],
        span: Span,
    ) -> Ty {
        let explicit_targs: Vec<Ty> = type_args
            .iter()
            .map(|&tid| self.resolve_current_ast_type(tid))
            .collect();

        // 0. Check static auto-JSON `Type.from_json(s)` on user structs & enums.
        if let ExprKind::Field { object, field } = self.arena.expr(callee_expr).kind {
            let field_name = self.arena.resolve(field);
            if field_name == "from_json" {
                if let Some(&obj_def) = self.resolved.expr_resolutions.get(&object) {
                    match self.resolved.def(obj_def).kind {
                        DefKind::Struct => {
                            return self
                                .check_auto_from_json_call(call_expr, obj_def, true, args, span);
                        }
                        DefKind::Enum => {
                            return self
                                .check_auto_from_json_call(call_expr, obj_def, false, args, span);
                        }
                        _ => {}
                    }
                }
            }
            // Check static methods on stdlib types (`Path.new(...)`, `Set.new()`, `IoError.new(...)`).
            if let Some(spec) = self.resolve_std_static_method_call(callee_expr) {
                return self.check_std_method_spec_call(
                    call_expr,
                    &spec.0,
                    spec.1,
                    &explicit_targs,
                    args,
                    span,
                );
            }
        }

        // Check `StdRegistry` free function calls (`std.math.min(...)`, `m.min(...)`, `min(...)`).
        if let Some(fn_spec) = self.resolve_std_fn_call(callee_expr) {
            return self.check_std_fn_spec_call(call_expr, fn_spec, &explicit_targs, args, span);
        }

        // Check for instance method call `receiver.method(args...)` when `callee_expr` is `Field`
        // and did NOT resolve statically to an enum variant or associated function/import.
        if let ExprKind::Field { object, field } = self.arena.expr(callee_expr).kind {
            if !self.resolved.expr_resolutions.contains_key(&callee_expr) {
                return self.check_method_call(
                    call_expr,
                    object,
                    field,
                    &explicit_targs,
                    args,
                    span,
                );
            }
        }

        // Direct resolved callee (function, struct constructor, enum variant, builtin, import).
        if let Some(&callee_def) = self.resolved.expr_resolutions.get(&callee_expr) {
            let kind = self.resolved.def(callee_def).kind;
            match kind {
                DefKind::Fn | DefKind::Method => {
                    return self.check_fn_call(call_expr, callee_def, &explicit_targs, args, span);
                }
                DefKind::Struct => {
                    return self.check_struct_init(
                        call_expr,
                        callee_def,
                        &explicit_targs,
                        args,
                        span,
                    );
                }
                DefKind::Variant => {
                    return self.check_variant_init(
                        call_expr,
                        callee_def,
                        &explicit_targs,
                        args,
                        span,
                    );
                }
                DefKind::Builtin => {
                    let name = self.resolved.def(callee_def).name.clone();
                    return self.check_builtin_call(&name, args, span);
                }
                DefKind::Import => {
                    for arg in args {
                        self.check_expr(arg.value, None);
                    }
                    return self.unifier.fresh();
                }
                _ => {}
            }
        }

        // Indirect call through a function pointer / lambda local.
        let callee_ty = self.check_expr(callee_expr, None);
        let resolved_callee = self.unifier.resolve_shallow(&callee_ty);
        match resolved_callee {
            Ty::FnPtr { params, ret, err } => {
                if params.len() != args.len() {
                    self.diags.emit(
                        Diagnostic::error(
                            codes::E0303,
                            format!(
                                "expected {} argument(s), found {}",
                                params.len(),
                                args.len()
                            ),
                        )
                        .with_primary_label(span, "wrong number of arguments"),
                    );
                }
                for (arg, pty) in args.iter().zip(params.iter()) {
                    let aty = self.check_expr(arg.value, Some(pty));
                    self.check_assignable(&aty, pty, arg.span);
                }
                for arg in args.iter().skip(params.len()) {
                    self.check_expr(arg.value, None);
                }
                if let Some(err_ty) = err {
                    self.handle_fallible_call(call_expr, "<closure>", &err_ty, span);
                }
                *ret
            }
            Ty::Error => {
                for arg in args {
                    self.check_expr(arg.value, None);
                }
                Ty::Error
            }
            other => {
                for arg in args {
                    self.check_expr(arg.value, None);
                }
                if !matches!(other, Ty::Var(_)) {
                    self.diags.emit(
                        Diagnostic::error(
                            codes::E0300,
                            format!("type `{}` is not callable", other.display_name()),
                        )
                        .with_primary_label(span, "cannot call value of this type"),
                    );
                }
                self.unifier.fresh()
            }
        }
    }

    pub(super) fn check_fn_call(
        &mut self,
        call_expr: ExprId,
        callee_def: DefId,
        explicit_targs: &[Ty],
        args: &[CallArg],
        span: Span,
    ) -> Ty {
        let Some(meta) = self.fns.get(&callee_def).cloned() else {
            for arg in args {
                self.check_expr(arg.value, None);
            }
            return Ty::Error;
        };

        let in_same_scc = self.current_scc.contains(&callee_def);

        // Build substitution for explicit generic parameters on the callee.
        let mut tp_subst: HashMap<TypeParamId, Ty> = HashMap::new();
        let mut inst_explicit_args: Vec<Ty> = Vec::new();
        for (i, gp) in meta.explicit_generics.iter().enumerate() {
            let t = explicit_targs
                .get(i)
                .cloned()
                .unwrap_or_else(|| self.unifier.fresh());
            tp_subst.insert(gp.id, t.clone());
            inst_explicit_args.push(t);
        }

        // Build fresh-variable substitution for polymorphic quantified vars (ONLY for cross-SCC
        // calls; intra-SCC recursive calls unify directly with the SCC's shared vars!).
        let mut var_subst: HashMap<TyVarId, Ty> = HashMap::new();
        let mut inst_var_args: Vec<Ty> = Vec::new();
        if !in_same_scc && meta.body_checked {
            for &qv in &meta.quantified_vars {
                let root = self.unifier.find_root(qv);
                let constraints = self.unifier.var_constraints(root);
                // Always instantiate with `VarKind::General` so conflicting call sites
                // (e.g. `f(1)` vs `f("str")` on a literal-constrained param) are both
                // recorded and reported as multi-span `E0301` during finalization.
                let fresh = self.unifier.fresh_var(VarKind::General);
                let fresh_ty = Ty::Var(fresh);
                for c in constraints {
                    self.unifier.add_constraint(&fresh_ty, c);
                }
                var_subst.insert(root, fresh_ty.clone());
                inst_var_args.push(fresh_ty);
            }
        }

        let instantiate = |checker: &TypeChecker<'_>, ty: &Ty| -> Ty {
            let t1 = if tp_subst.is_empty() {
                ty.clone()
            } else {
                checker.unifier.substitute_type_params(ty, &tp_subst)
            };
            if var_subst.is_empty() {
                t1
            } else {
                checker.unifier.substitute_vars(&t1, &var_subst)
            }
        };

        let inst_params: Vec<Ty> = meta
            .params
            .iter()
            .map(|p| instantiate(self, &p.ty))
            .collect();
        let inst_ret = instantiate(self, &meta.ret_ty);
        let inst_err = meta.err_ty.as_ref().map(|e| instantiate(self, e));

        // Match positional & named call arguments against parameters.
        self.check_call_args_against_params(&meta.name, &meta.params, &inst_params, args, span);

        // Instantiate and propagate any deferred constraints from the callee.
        if !in_same_scc && !meta.deferred.is_empty() {
            for dc in &meta.deferred {
                let inst_dc = match dc {
                    DeferredConstraint::FieldAccess {
                        base,
                        field,
                        field_name,
                        result,
                        span: dspan,
                    } => DeferredConstraint::FieldAccess {
                        base: instantiate(self, base),
                        field: *field,
                        field_name: field_name.clone(),
                        result: instantiate(self, result),
                        span: *dspan,
                    },
                    DeferredConstraint::MethodCall {
                        receiver,
                        method,
                        method_name,
                        args: margs,
                        result,
                        call_expr: mcall,
                        span: dspan,
                    } => DeferredConstraint::MethodCall {
                        receiver: instantiate(self, receiver),
                        method: *method,
                        method_name: method_name.clone(),
                        args: margs
                            .iter()
                            .map(|(n, t, sp)| (*n, instantiate(self, t), *sp))
                            .collect(),
                        result: instantiate(self, result),
                        call_expr: *mcall,
                        span: *dspan,
                    },
                };
                if !self.try_resolve_deferred(&inst_dc, false) {
                    self.current_deferred.push(inst_dc);
                }
            }
        }

        // Record explicit type args and call-site instantiation for finalization.
        if !inst_explicit_args.is_empty() {
            self.call_raw_type_args
                .insert(call_expr, inst_explicit_args.clone());
        }
        if !in_same_scc && meta.body_checked {
            if let Some(callee_mut) = self.fns.get_mut(&callee_def) {
                callee_mut.call_instantiations.push(CallInstantiation {
                    call_expr,
                    call_span: span,
                    var_args: inst_var_args,
                    explicit_args: inst_explicit_args,
                });
            }
        }

        // Calling an `async def` yields `Future[T]` (or `Future[Result[T, E]]` if fallible);
        // fallible propagation is checked at the `await` point rather than the call itself.
        if meta.is_async {
            let out = match inst_err {
                Some(err_ty) => Ty::result(inst_ret, err_ty),
                None => inst_ret,
            };
            return Ty::future(out);
        }

        // Handle fallible `raises E` propagation or error.
        if let Some(err_ty) = inst_err {
            self.handle_fallible_call(call_expr, &meta.name, &err_ty, span);
        }

        inst_ret
    }

    pub(super) fn check_call_args_against_params(
        &mut self,
        callee_name: &str,
        params: &[ParamMeta],
        inst_param_tys: &[Ty],
        args: &[CallArg],
        call_span: Span,
    ) {
        let mut supplied = vec![false; params.len()];
        let mut pos_idx = 0usize;

        for arg in args {
            if let Some(arg_name) = arg.name {
                if let Some(pidx) = params.iter().position(|p| p.name_sym == arg_name) {
                    supplied[pidx] = true;
                    let aty = self.check_expr(arg.value, Some(&inst_param_tys[pidx]));
                    self.check_assignable(&aty, &inst_param_tys[pidx], arg.span);
                } else {
                    let aname = self.arena.resolve(arg_name);
                    self.diags.emit(
                        Diagnostic::error(
                            codes::E0303,
                            format!("unknown named argument `{aname}` in call to `{callee_name}`"),
                        )
                        .with_primary_label(arg.span, format!("no parameter named `{aname}`")),
                    );
                    self.check_expr(arg.value, None);
                }
            } else if pos_idx < params.len() {
                supplied[pos_idx] = true;
                let aty = self.check_expr(arg.value, Some(&inst_param_tys[pos_idx]));
                self.check_assignable(&aty, &inst_param_tys[pos_idx], arg.span);
                pos_idx += 1;
            } else {
                self.diags.emit(
                    Diagnostic::error(
                        codes::E0303,
                        format!(
                            "too many arguments in call to `{callee_name}`: expected at most {}, found {}",
                            params.len(),
                            args.len()
                        ),
                    )
                    .with_primary_label(arg.span, "unexpected extra argument"),
                );
                self.check_expr(arg.value, None);
                pos_idx += 1;
            }
        }

        for (i, p) in params.iter().enumerate() {
            if !supplied[i] && !p.has_default {
                self.diags.emit(
                    Diagnostic::error(
                        codes::E0303,
                        format!(
                            "missing required argument `{}` in call to `{callee_name}`",
                            p.name
                        ),
                    )
                    .with_primary_label(call_span, format!("missing argument `{}`", p.name)),
                );
            }
        }
    }

    pub(super) fn handle_fallible_call(
        &mut self,
        call_expr: ExprId,
        callee_name: &str,
        callee_err: &Ty,
        span: Span,
    ) {
        if self.is_caught_by_try(callee_err) {
            // Inside `try:`, `bag-lower` wraps the body in a `Result`-returning block where
            // fallible calls propagate via `?` (`TryPropagate`) into the `except` match arms.
            self.auto_try_exprs.insert(call_expr);
            return;
        }
        if let Some(enclosing_err) = self.current_err_ty.clone() {
            if self.unifier.unify(callee_err, &enclosing_err).is_err() {
                let ce = self.unifier.resolve_deep(callee_err).display_name();
                let ee = self.unifier.resolve_deep(&enclosing_err).display_name();
                self.diags.emit(
                    Diagnostic::error(
                        codes::E0304,
                        format!(
                            "call to `{callee_name}` raises `{ce}`, which is incompatible with enclosing `raises {ee}`"
                        ),
                    )
                    .with_primary_label(span, format!("raises `{ce}`, expected `{ee}`")),
                );
            } else {
                self.auto_try_exprs.insert(call_expr);
            }
        } else {
            let ce = self.unifier.resolve_deep(callee_err).display_name();
            self.diags.emit(
                Diagnostic::error(
                    codes::E0304,
                    format!(
                        "unhandled error from fallible call to `{callee_name}` (raises `{ce}`)"
                    ),
                )
                .with_primary_label(span, format!("fallible call raises `{ce}`"))
                .with_help(format!(
                    "add `raises {ce}` to the enclosing function or wrap this call in `try`/`except`"
                )),
            );
        }
    }

    pub(super) fn is_caught_by_try(&mut self, err_ty: &Ty) -> bool {
        for ctx in self.try_stack.iter().rev() {
            if ctx.catch_all {
                return true;
            }
            for caught in &ctx.caught_tys {
                let a = self.unifier.resolve_shallow(err_ty);
                let b = self.unifier.resolve_shallow(caught);
                if a == b || matches!(a, Ty::Error) || matches!(b, Ty::Error) {
                    return true;
                }
            }
        }
        false
    }

    pub(super) fn check_await(&mut self, expr_id: ExprId, inner: ExprId, span: Span) -> Ty {
        if !self.current_is_async {
            self.diags.emit(
                Diagnostic::error(
                    codes::E0308,
                    "`await` is only allowed inside an `async def` function",
                )
                .with_primary_label(span, "`await` used outside `async def`"),
            );
        }
        let inner_ty = self.check_expr(inner, None);
        let resolved = self.auto_deref(&inner_ty);
        let output_ty = match resolved {
            Ty::Future(out) => *out,
            Ty::Named { name, args } => {
                if let Some(tspec) = StdRegistry::global().find_type(&name) {
                    if let Some(out_bir) = &tspec.future_output {
                        let mut tp_map = HashMap::new();
                        for (tp, arg) in tspec.type_params.iter().zip(args.iter()) {
                            tp_map.insert(tp.clone(), arg.clone());
                        }
                        self.bir_type_to_ty(out_bir, &tp_map)
                    } else {
                        self.diags.emit(
                            Diagnostic::error(
                                codes::E0300,
                                format!("cannot `await` non-future type `{name}`"),
                            )
                            .with_primary_label(span, "expected a `Future` or awaitable type"),
                        );
                        return Ty::Error;
                    }
                } else {
                    self.diags.emit(
                        Diagnostic::error(
                            codes::E0300,
                            format!("cannot `await` non-future type `{name}`"),
                        )
                        .with_primary_label(span, "expected a `Future` or awaitable type"),
                    );
                    return Ty::Error;
                }
            }
            Ty::Var(v) => match self.unifier.var_kind(v) {
                VarKind::IntLit | VarKind::FloatLit => {
                    let ty_name = if self.unifier.var_kind(v) == VarKind::IntLit {
                        "i32"
                    } else {
                        "f64"
                    };
                    self.diags.emit(
                        Diagnostic::error(
                            codes::E0300,
                            format!("cannot `await` non-future type `{ty_name}`"),
                        )
                        .with_primary_label(span, "expected a `Future` or awaitable type"),
                    );
                    return Ty::Error;
                }
                VarKind::General => {
                    let out = self.unifier.fresh();
                    self.unify_or_error(&inner_ty, &Ty::future(out.clone()), span);
                    out
                }
            },
            Ty::Error => return Ty::Error,
            other => {
                self.diags.emit(
                    Diagnostic::error(
                        codes::E0300,
                        format!("cannot `await` non-future type `{}`", other.display_name()),
                    )
                    .with_primary_label(span, "expected a `Future` or awaitable type"),
                );
                return Ty::Error;
            }
        };

        // If awaiting a fallible future (`Future[Result[T, E]]`), unwrap `Result` and enforce
        // `raises E` / `try` handling at the `await` point.
        match self.unifier.resolve_shallow(&output_ty) {
            Ty::Result { ok, err } => {
                self.handle_fallible_call(expr_id, "await", &err, span);
                *ok
            }
            _ => output_ty,
        }
    }

    pub(super) fn check_try_propagate(&mut self, inner: ExprId, span: Span) -> Ty {
        let inner_ty = self.check_expr(inner, None);
        if self.auto_try_exprs.contains(&inner) {
            // Already unwrapped by auto-try propagation.
            return inner_ty;
        }
        match self.unifier.resolve_shallow(&inner_ty) {
            Ty::Result { ok, err } => {
                self.handle_fallible_call(inner, "<expr>", &err, span);
                *ok
            }
            Ty::Option(inner_val) => {
                if let Some(ret) = self.current_ret_ty.clone() {
                    let opt = Ty::option(self.unifier.fresh());
                    if self.unifier.unify(&ret, &opt).is_err() {
                        self.diags.emit(
                            Diagnostic::error(
                                codes::E0300,
                                "`?` on an optional value requires the enclosing function to return an optional type",
                            )
                            .with_primary_label(span, "cannot propagate `None` here"),
                        );
                    }
                }
                *inner_val
            }
            Ty::Error => Ty::Error,
            other => {
                self.diags.emit(
                    Diagnostic::error(
                        codes::E0300,
                        format!(
                            "cannot apply `?` to non-optional, non-result type `{}`",
                            other.display_name()
                        ),
                    )
                    .with_primary_label(span, "expected `T?` or `Result<T, E>`"),
                );
                Ty::Error
            }
        }
    }

    pub(super) fn check_struct_init(
        &mut self,
        call_expr: ExprId,
        struct_def: DefId,
        explicit_targs: &[Ty],
        args: &[CallArg],
        span: Span,
    ) -> Ty {
        let Some(smeta) = self.structs.get(&struct_def).cloned() else {
            for arg in args {
                self.check_expr(arg.value, None);
            }
            return Ty::Error;
        };

        let mut tp_subst = HashMap::new();
        let mut type_args = Vec::with_capacity(smeta.generics.len());
        for (i, gp) in smeta.generics.iter().enumerate() {
            let t = explicit_targs
                .get(i)
                .cloned()
                .unwrap_or_else(|| self.unifier.fresh());
            tp_subst.insert(gp.id, t.clone());
            type_args.push(t);
        }

        let field_params: Vec<ParamMeta> = smeta
            .fields
            .iter()
            .map(|f| ParamMeta {
                def_id: f.def_id,
                name_sym: f.name_sym,
                name: f.name.clone(),
                ty: f.ty.clone(),
                has_default: f.has_default,
                span: f.span,
            })
            .collect();
        let inst_field_tys: Vec<Ty> = smeta
            .fields
            .iter()
            .map(|f| self.unifier.substitute_type_params(&f.ty, &tp_subst))
            .collect();

        self.check_call_args_against_params(
            &smeta.name,
            &field_params,
            &inst_field_tys,
            args,
            span,
        );

        if !type_args.is_empty() {
            self.call_raw_type_args.insert(call_expr, type_args.clone());
        }

        Ty::Struct {
            def_id: struct_def,
            id: smeta.id,
            name: smeta.name,
            args: type_args,
        }
    }

    pub(super) fn instantiate_enum_for_variant(
        &mut self,
        var_def: DefId,
    ) -> (Ty, VariantFieldList, Vec<Ty>) {
        let Some(&(enum_def, vidx)) = self.variants.get(&var_def) else {
            return (Ty::Error, Vec::new(), Vec::new());
        };
        let emeta = self.enums[&enum_def].clone();
        let mut tp_subst = HashMap::new();
        let mut type_args = Vec::with_capacity(emeta.generics.len());
        for gp in &emeta.generics {
            let t = self.unifier.fresh();
            tp_subst.insert(gp.id, t.clone());
            type_args.push(t);
        }
        let vfields = emeta.variants[vidx]
            .fields
            .iter()
            .map(|(sym, name, ty)| {
                (
                    *sym,
                    name.clone(),
                    self.unifier.substitute_type_params(ty, &tp_subst),
                )
            })
            .collect();
        let enum_ty = Ty::Enum {
            def_id: enum_def,
            id: emeta.id,
            name: emeta.name,
            args: type_args.clone(),
        };
        (enum_ty, vfields, type_args)
    }

    pub(super) fn check_variant_init(
        &mut self,
        call_expr: ExprId,
        var_def: DefId,
        explicit_targs: &[Ty],
        args: &[CallArg],
        span: Span,
    ) -> Ty {
        let Some(&(enum_def, vidx)) = self.variants.get(&var_def) else {
            for arg in args {
                self.check_expr(arg.value, None);
            }
            return Ty::Error;
        };
        let emeta = self.enums[&enum_def].clone();
        let vname = emeta.variants[vidx].name.clone();

        let mut tp_subst = HashMap::new();
        let mut type_args = Vec::with_capacity(emeta.generics.len());
        for (i, gp) in emeta.generics.iter().enumerate() {
            let t = explicit_targs
                .get(i)
                .cloned()
                .unwrap_or_else(|| self.unifier.fresh());
            tp_subst.insert(gp.id, t.clone());
            type_args.push(t);
        }

        let vfields = &emeta.variants[vidx].fields;
        let fake_params: Vec<ParamMeta> = vfields
            .iter()
            .map(|(sym, name, ty)| ParamMeta {
                def_id: DefId(u32::MAX),
                name_sym: sym.unwrap_or(Symbol(u32::MAX)),
                name: name.clone(),
                ty: ty.clone(),
                has_default: false,
                span,
            })
            .collect();
        let inst_tys: Vec<Ty> = vfields
            .iter()
            .map(|(_, _, ty)| self.unifier.substitute_type_params(ty, &tp_subst))
            .collect();

        self.check_call_args_against_params(&vname, &fake_params, &inst_tys, args, span);

        if !type_args.is_empty() {
            self.call_raw_type_args.insert(call_expr, type_args.clone());
        }

        Ty::Enum {
            def_id: enum_def,
            id: emeta.id,
            name: emeta.name,
            args: type_args,
        }
    }

    pub(super) fn check_builtin_call(&mut self, name: &str, args: &[CallArg], span: Span) -> Ty {
        let arg_tys: Vec<Ty> = args
            .iter()
            .map(|a| self.check_expr(a.value, None))
            .collect();

        match name {
            "print" | "println" | "eprint" | "eprintln" => {
                for ty in &arg_tys {
                    self.unifier
                        .add_constraint(ty, Constraint::Trait("Display".to_owned()));
                }
                Ty::Unit
            }
            "len" => {
                if arg_tys.len() != 1 {
                    self.emit_arity_error("len", 1, arg_tys.len(), span);
                } else {
                    let r = self.unifier.resolve_shallow(&arg_tys[0]);
                    if !matches!(
                        r,
                        Ty::List(_) | Ty::Dict { .. } | Ty::Str | Ty::Var(_) | Ty::Error
                    ) {
                        self.diags.emit(
                            Diagnostic::error(
                                codes::E0300,
                                format!("`len` cannot be called on type `{}`", r.display_name()),
                            )
                            .with_primary_label(span, "expected list, dict, or str"),
                        );
                    }
                }
                Ty::I32
            }
            "range" => {
                if arg_tys.is_empty() || arg_tys.len() > 3 {
                    self.diags.emit(
                        Diagnostic::error(
                            codes::E0303,
                            format!("`range` expects 1 to 3 arguments, found {}", arg_tys.len()),
                        )
                        .with_primary_label(span, "invalid argument count"),
                    );
                    return Ty::range(Ty::I32);
                }
                let elem = Ty::Var(self.unifier.fresh_int_lit());
                for (t, a) in arg_tys.iter().zip(args.iter()) {
                    self.unify_or_error(t, &elem, a.span);
                }
                Ty::range(elem)
            }
            "Some" => {
                if arg_tys.len() != 1 {
                    self.emit_arity_error("Some", 1, arg_tys.len(), span);
                    return Ty::option(Ty::Error);
                }
                Ty::option(arg_tys[0].clone())
            }
            "Ok" => {
                if arg_tys.len() != 1 {
                    self.emit_arity_error("Ok", 1, arg_tys.len(), span);
                    return Ty::result(Ty::Error, self.unifier.fresh());
                }
                Ty::result(arg_tys[0].clone(), self.unifier.fresh())
            }
            "Err" => {
                if arg_tys.len() != 1 {
                    self.emit_arity_error("Err", 1, arg_tys.len(), span);
                    return Ty::result(self.unifier.fresh(), Ty::Error);
                }
                Ty::result(self.unifier.fresh(), arg_tys[0].clone())
            }
            "str" => {
                if arg_tys.len() != 1 {
                    self.emit_arity_error("str", 1, arg_tys.len(), span);
                } else {
                    self.unifier
                        .add_constraint(&arg_tys[0], Constraint::Trait("Display".to_owned()));
                }
                Ty::Str
            }
            "int" | "i32" => {
                if arg_tys.len() != 1 {
                    self.emit_arity_error(name, 1, arg_tys.len(), span);
                }
                Ty::I32
            }
            "i8" => Ty::I8,
            "i16" => Ty::I16,
            "i64" => Ty::I64,
            "isize" => Ty::Isize,
            "u8" => Ty::U8,
            "u16" => Ty::U16,
            "u32" => Ty::U32,
            "u64" => Ty::U64,
            "usize" => Ty::Usize,
            "float" | "f64" => Ty::F64,
            "f32" => Ty::F32,
            "bool" => Ty::Bool,
            "char" => Ty::Char,
            "abs" => {
                if arg_tys.len() != 1 {
                    self.emit_arity_error("abs", 1, arg_tys.len(), span);
                    return Ty::Error;
                }
                arg_tys[0].clone()
            }
            "min" | "max" => {
                if arg_tys.len() != 2 {
                    self.emit_arity_error(name, 2, arg_tys.len(), span);
                    return Ty::Error;
                }
                self.unify_or_error(&arg_tys[0], &arg_tys[1], span);
                self.unifier
                    .add_constraint(&arg_tys[0], Constraint::Trait("PartialOrd".to_owned()));
                arg_tys[0].clone()
            }
            "sum" => {
                if arg_tys.len() != 1 {
                    self.emit_arity_error("sum", 1, arg_tys.len(), span);
                    return Ty::Error;
                }
                let elem = self.unifier.fresh();
                self.unify_or_error(&arg_tys[0], &Ty::list(elem.clone()), span);
                self.unifier
                    .add_constraint(&elem, Constraint::Trait("Add".to_owned()));
                elem
            }
            "assert" => {
                if arg_tys.is_empty() || arg_tys.len() > 2 {
                    self.diags.emit(
                        Diagnostic::error(
                            codes::E0303,
                            format!("`assert` expects 1 or 2 arguments, found {}", arg_tys.len()),
                        )
                        .with_primary_label(span, "invalid argument count"),
                    );
                } else {
                    self.unify_or_error(&arg_tys[0], &Ty::Bool, args[0].span);
                    if arg_tys.len() == 2 {
                        self.unify_or_error(&arg_tys[1], &Ty::Str, args[1].span);
                    }
                }
                Ty::Unit
            }
            "panic" | "todo" => Ty::Never,
            "dbg" => {
                if arg_tys.len() != 1 {
                    self.emit_arity_error("dbg", 1, arg_tys.len(), span);
                    return Ty::Error;
                }
                self.unifier
                    .add_constraint(&arg_tys[0], Constraint::Trait("Debug".to_owned()));
                arg_tys[0].clone()
            }
            "Box" => {
                let inner = arg_tys
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| self.unifier.fresh());
                Ty::smart_ptr(SmartPtrKind::Box, inner)
            }
            "Rc" => {
                let inner = arg_tys
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| self.unifier.fresh());
                Ty::smart_ptr(SmartPtrKind::Rc, inner)
            }
            "Arc" => {
                let inner = arg_tys
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| self.unifier.fresh());
                Ty::smart_ptr(SmartPtrKind::Arc, inner)
            }
            "list" => Ty::list(self.unifier.fresh()),
            "dict" => Ty::dict(self.unifier.fresh(), self.unifier.fresh()),
            _ => self.unifier.fresh(),
        }
    }

    pub(super) fn emit_arity_error(
        &mut self,
        name: &str,
        expected: usize,
        found: usize,
        span: Span,
    ) {
        self.diags.emit(
            Diagnostic::error(
                codes::E0303,
                format!("`{name}` expects {expected} argument(s), found {found}"),
            )
            .with_primary_label(span, "wrong number of arguments"),
        );
    }

    // Field Accesses, Indexing & Method Calls (including Deferred Resolution)

    pub(super) fn check_field(
        &mut self,
        expr_id: ExprId,
        object: ExprId,
        field: Symbol,
        span: Span,
    ) -> Ty {
        // Check `StdRegistry` module constants (`std.math.PI`, `m.PI`, etc.) first.
        if let Some(const_ty) = self.resolve_std_const_expr(expr_id) {
            return const_ty;
        }

        // Static enum variant or associated item (e.g. `MathError.DivZero`) already resolved by
        // `bag-resolve`.
        if let Some(&res_def) = self.resolved.expr_resolutions.get(&expr_id) {
            return self.type_of_value_def(res_def, Some(field));
        }

        let base_ty = self.check_expr(object, None);
        let field_name = self.arena.resolve(field).to_owned();
        let result = self.unifier.fresh();
        let dc = DeferredConstraint::FieldAccess {
            base: base_ty,
            field,
            field_name,
            result: result.clone(),
            span,
        };
        if !self.try_resolve_deferred(&dc, false) {
            self.current_deferred.push(dc);
        }
        result
    }

    pub(super) fn check_method_call(
        &mut self,
        call_expr: ExprId,
        receiver_expr: ExprId,
        method: Symbol,
        _explicit_targs: &[Ty],
        args: &[CallArg],
        span: Span,
    ) -> Ty {
        let recv_ty = self.check_expr(receiver_expr, None);
        let mut arg_entries = Vec::with_capacity(args.len());
        for arg in args {
            let aty = self.check_expr(arg.value, None);
            arg_entries.push((arg.name, aty, arg.span));
        }
        let method_name = self.arena.resolve(method).to_owned();
        let result = self.unifier.fresh();
        let dc = DeferredConstraint::MethodCall {
            receiver: recv_ty,
            method,
            method_name,
            args: arg_entries,
            result: result.clone(),
            call_expr,
            span,
        };
        if !self.try_resolve_deferred(&dc, false) {
            self.current_deferred.push(dc);
        }
        result
    }

    /// Attempts to resolve a deferred field access or method call.
    /// Returns `true` if resolved (or errored); returns `false` if the base/receiver is still an
    /// unresolved `Ty::Var` and `emit_if_unresolved` is `false`.
    pub(super) fn try_resolve_deferred(
        &mut self,
        dc: &DeferredConstraint,
        emit_if_unresolved: bool,
    ) -> bool {
        match dc {
            DeferredConstraint::FieldAccess {
                base,
                field,
                field_name,
                result,
                span,
            } => {
                let resolved_base = self.auto_deref(base);
                match resolved_base {
                    Ty::Var(_) => {
                        if emit_if_unresolved {
                            self.diags.emit(
                                Diagnostic::error(
                                    codes::E0301,
                                    format!("cannot resolve field `{field_name}` on unknown type"),
                                )
                                .with_primary_label(*span, "type must be known at this point"),
                            );
                            let _ = self.unifier.unify(result, &Ty::Error);
                            return true;
                        }
                        false
                    }
                    Ty::Struct { def_id, args, .. } => {
                        if let Some(smeta) = self.structs.get(&def_id).cloned() {
                            if let Some(fmeta) = smeta.fields.iter().find(|f| f.name_sym == *field)
                            {
                                let mut subst = HashMap::new();
                                for (gp, arg) in smeta.generics.iter().zip(args.iter()) {
                                    subst.insert(gp.id, arg.clone());
                                }
                                let fty = self.unifier.substitute_type_params(&fmeta.ty, &subst);
                                self.unify_or_error(result, &fty, *span);
                                return true;
                            }
                            self.diags.emit(
                                Diagnostic::error(
                                    codes::E0306,
                                    format!("no field `{field_name}` on struct `{}`", smeta.name),
                                )
                                .with_primary_label(*span, format!("unknown field `{field_name}`")),
                            );
                            let _ = self.unifier.unify(result, &Ty::Error);
                            return true;
                        }
                        true
                    }
                    Ty::Tuple(elems) => {
                        if let Ok(idx) = field_name.parse::<usize>() {
                            if let Some(et) = elems.get(idx) {
                                self.unify_or_error(result, et, *span);
                                return true;
                            }
                        }
                        self.diags.emit(
                            Diagnostic::error(
                                codes::E0306,
                                format!("no tuple field `{field_name}`"),
                            )
                            .with_primary_label(*span, "unknown tuple field"),
                        );
                        let _ = self.unifier.unify(result, &Ty::Error);
                        true
                    }
                    Ty::Named { name, args } => {
                        if let Some(fspec) = StdRegistry::global().find_field(&name, field_name) {
                            let mut tp_map = HashMap::new();
                            if let Some(tspec) = StdRegistry::global().find_type(&name) {
                                for (tp, arg) in tspec.type_params.iter().zip(args.iter()) {
                                    tp_map.insert(tp.clone(), arg.clone());
                                }
                            }
                            let fty = self.bir_type_to_ty(&fspec.ty, &tp_map);
                            self.unify_or_error(result, &fty, *span);
                            return true;
                        }
                        self.diags.emit(
                            Diagnostic::error(
                                codes::E0306,
                                format!("no field `{field_name}` on type `{name}`"),
                            )
                            .with_primary_label(*span, format!("unknown field `{field_name}`")),
                        );
                        let _ = self.unifier.unify(result, &Ty::Error);
                        true
                    }
                    Ty::Error => {
                        let _ = self.unifier.unify(result, &Ty::Error);
                        true
                    }
                    other => {
                        self.diags.emit(
                            Diagnostic::error(
                                codes::E0306,
                                format!(
                                    "no field `{field_name}` on type `{}`",
                                    other.display_name()
                                ),
                            )
                            .with_primary_label(*span, "unknown field"),
                        );
                        let _ = self.unifier.unify(result, &Ty::Error);
                        true
                    }
                }
            }
            DeferredConstraint::MethodCall {
                receiver,
                method,
                method_name,
                args,
                result,
                call_expr,
                span,
            } => {
                let resolved_recv = self.auto_deref(receiver);
                match resolved_recv {
                    Ty::Var(_) => {
                        if emit_if_unresolved {
                            self.diags.emit(
                                Diagnostic::error(
                                    codes::E0301,
                                    format!(
                                        "cannot resolve method `{method_name}` on unknown type"
                                    ),
                                )
                                .with_primary_label(*span, "type must be known at this point"),
                            );
                            let _ = self.unifier.unify(result, &Ty::Error);
                            return true;
                        }
                        false
                    }
                    Ty::Struct {
                        def_id,
                        args: type_args,
                        ..
                    }
                    | Ty::Enum {
                        def_id,
                        args: type_args,
                        ..
                    } => {
                        if let Some(&mdef) = self.methods_by_owner.get(&(def_id, *method)) {
                            self.resolve_user_method_call(
                                MethodCallSite {
                                    call_expr: *call_expr,
                                    args,
                                    result,
                                    span: *span,
                                },
                                mdef,
                                &type_args,
                            );
                            return true;
                        }
                        // Fall back to universal built-in methods (`.clone()`, `.to_string()`, `.to_json()`).
                        if self.resolve_builtin_method_call(
                            *call_expr,
                            &self.auto_deref(receiver),
                            method_name,
                            args,
                            result,
                            *span,
                        ) {
                            return true;
                        }
                        let owner_name = self.resolved.def(def_id).name.clone();
                        self.diags.emit(
                            Diagnostic::error(
                                codes::E0306,
                                format!("no method `{method_name}` on type `{owner_name}`"),
                            )
                            .with_primary_label(*span, format!("unknown method `{method_name}`")),
                        );
                        let _ = self.unifier.unify(result, &Ty::Error);
                        true
                    }
                    Ty::TypeParam { id, name } => {
                        if let Some(mdef) = self.find_protocol_method_for_type_param(id, *method) {
                            self.resolve_user_method_call(
                                MethodCallSite {
                                    call_expr: *call_expr,
                                    args,
                                    result,
                                    span: *span,
                                },
                                mdef,
                                &[],
                            );
                            return true;
                        }
                        if self.resolve_builtin_method_call(
                            *call_expr,
                            &Ty::TypeParam {
                                id,
                                name: name.clone(),
                            },
                            method_name,
                            args,
                            result,
                            *span,
                        ) {
                            return true;
                        }
                        self.diags.emit(
                            Diagnostic::error(
                                codes::E0306,
                                format!(
                                    "no method `{method_name}` found for type parameter `{name}`"
                                ),
                            )
                            .with_primary_label(*span, format!("unknown method `{method_name}`")),
                        );
                        let _ = self.unifier.unify(result, &Ty::Error);
                        true
                    }
                    Ty::Named {
                        name,
                        args: type_args,
                    } => {
                        if let Some(mspec) = StdRegistry::global().find_method(&name, method_name) {
                            self.resolve_std_instance_method_call(
                                MethodCallSite {
                                    call_expr: *call_expr,
                                    args,
                                    result,
                                    span: *span,
                                },
                                &name,
                                &type_args,
                                mspec,
                            );
                            return true;
                        }
                        if self.resolve_builtin_method_call(
                            *call_expr,
                            &Ty::Named {
                                name: name.clone(),
                                args: type_args,
                            },
                            method_name,
                            args,
                            result,
                            *span,
                        ) {
                            return true;
                        }
                        self.diags.emit(
                            Diagnostic::error(
                                codes::E0306,
                                format!("no method `{method_name}` on type `{name}`"),
                            )
                            .with_primary_label(*span, format!("unknown method `{method_name}`")),
                        );
                        let _ = self.unifier.unify(result, &Ty::Error);
                        true
                    }
                    Ty::Error => {
                        let _ = self.unifier.unify(result, &Ty::Error);
                        true
                    }
                    other => {
                        if self.resolve_builtin_method_call(
                            *call_expr,
                            &other,
                            method_name,
                            args,
                            result,
                            *span,
                        ) {
                            return true;
                        }
                        self.diags.emit(
                            Diagnostic::error(
                                codes::E0306,
                                format!(
                                    "no method `{method_name}` on type `{}`",
                                    other.display_name()
                                ),
                            )
                            .with_primary_label(*span, format!("unknown method `{method_name}`")),
                        );
                        let _ = self.unifier.unify(result, &Ty::Error);
                        true
                    }
                }
            }
        }
    }

    pub(super) fn resolve_user_method_call(
        &mut self,
        site: MethodCallSite<'_>,
        method_def: DefId,
        owner_type_args: &[Ty],
    ) {
        let MethodCallSite {
            call_expr,
            args,
            result,
            span,
        } = site;
        self.method_resolutions.insert(call_expr, method_def);
        let Some(meta) = self.fns.get(&method_def).cloned() else {
            return;
        };

        let mut tp_subst: HashMap<TypeParamId, Ty> = HashMap::new();
        for (gp, arg) in meta.owner_generics.iter().zip(owner_type_args.iter()) {
            tp_subst.insert(gp.id, arg.clone());
        }
        for gp in &meta.explicit_generics {
            tp_subst.insert(gp.id, self.unifier.fresh());
        }

        let in_same_scc = self.current_scc.contains(&method_def);
        let mut var_subst: HashMap<TyVarId, Ty> = HashMap::new();
        let mut inst_var_args = Vec::new();
        if !in_same_scc && meta.body_checked {
            for &qv in &meta.quantified_vars {
                let root = self.unifier.find_root(qv);
                let constraints = self.unifier.var_constraints(root);
                // Always instantiate with `VarKind::General` so conflicting call sites
                // (e.g. `f(1)` vs `f("str")` on a literal-constrained param) are both
                // recorded and reported as multi-span `E0301` during finalization.
                let fresh = self.unifier.fresh_var(VarKind::General);
                let fresh_ty = Ty::Var(fresh);
                for c in constraints {
                    self.unifier.add_constraint(&fresh_ty, c);
                }
                var_subst.insert(root, fresh_ty.clone());
                inst_var_args.push(fresh_ty);
            }
        }

        let inst_ty = |checker: &TypeChecker<'_>, t: &Ty| -> Ty {
            let t1 = if tp_subst.is_empty() {
                t.clone()
            } else {
                checker.unifier.substitute_type_params(t, &tp_subst)
            };
            if var_subst.is_empty() {
                t1
            } else {
                checker.unifier.substitute_vars(&t1, &var_subst)
            }
        };

        let inst_params: Vec<Ty> = meta.params.iter().map(|p| inst_ty(self, &p.ty)).collect();
        let inst_ret = inst_ty(self, &meta.ret_ty);
        let inst_err = meta.err_ty.as_ref().map(|e| inst_ty(self, e));

        // Match arguments against method params.
        let mut supplied = vec![false; meta.params.len()];
        let mut pos = 0usize;
        for (arg_name, aty, aspan) in args {
            if let Some(nsym) = arg_name {
                if let Some(pidx) = meta.params.iter().position(|p| p.name_sym == *nsym) {
                    supplied[pidx] = true;
                    self.check_assignable(aty, &inst_params[pidx], *aspan);
                } else {
                    let aname = self.arena.resolve(*nsym);
                    self.diags.emit(
                        Diagnostic::error(
                            codes::E0303,
                            format!(
                                "unknown named argument `{aname}` in call to `{}`",
                                meta.name
                            ),
                        )
                        .with_primary_label(*aspan, "unknown argument"),
                    );
                }
            } else if pos < meta.params.len() {
                supplied[pos] = true;
                self.check_assignable(aty, &inst_params[pos], *aspan);
                pos += 1;
            } else {
                self.diags.emit(
                    Diagnostic::error(
                        codes::E0303,
                        format!(
                            "too many arguments to method `{}`: expected at most {}, found {}",
                            meta.name,
                            meta.params.len(),
                            args.len()
                        ),
                    )
                    .with_primary_label(*aspan, "unexpected argument"),
                );
                pos += 1;
            }
        }
        for (i, p) in meta.params.iter().enumerate() {
            if !supplied[i] && !p.has_default {
                self.diags.emit(
                    Diagnostic::error(
                        codes::E0303,
                        format!("missing argument `{}` in call to `{}`", p.name, meta.name),
                    )
                    .with_primary_label(span, "missing argument"),
                );
            }
        }

        if !in_same_scc && meta.body_checked {
            if let Some(m) = self.fns.get_mut(&method_def) {
                m.call_instantiations.push(CallInstantiation {
                    call_expr,
                    call_span: span,
                    var_args: inst_var_args,
                    explicit_args: Vec::new(),
                });
            }
        }

        if meta.is_async {
            let out = match inst_err {
                Some(err_ty) => Ty::result(inst_ret, err_ty),
                None => inst_ret,
            };
            self.unify_or_error(result, &Ty::future(out), span);
            return;
        }

        if let Some(err_ty) = inst_err {
            self.handle_fallible_call(call_expr, &meta.name, &err_ty, span);
        }

        self.unify_or_error(result, &inst_ret, span);
    }

    pub(super) fn find_protocol_method_for_type_param(
        &self,
        tp_id: TypeParamId,
        method: Symbol,
    ) -> Option<DefId> {
        let bounds = self.type_param_bounds.get(&tp_id)?;
        for b in bounds {
            for proto in self.protocols.values() {
                if proto.name == b.trait_name {
                    if let Some(&mdef) = self.methods_by_owner.get(&(proto.def_id, method)) {
                        return Some(mdef);
                    }
                }
            }
        }
        None
    }

    pub(super) fn resolve_builtin_method_call(
        &mut self,
        call_expr: ExprId,
        recv: &Ty,
        method: &str,
        args: &[(Option<Symbol>, Ty, Span)],
        result: &Ty,
        span: Span,
    ) -> bool {
        // First check `StdRegistry` extension methods on builtin types (`str`, `List`, `Dict`, `Option`).
        let builtin_type_key: Option<(&str, Vec<Ty>)> = match recv {
            Ty::Str => Some(("str", vec![])),
            Ty::List(e) => Some(("List", vec![(**e).clone()])),
            Ty::Dict { key, value } => Some(("Dict", vec![(**key).clone(), (**value).clone()])),
            Ty::Option(inner) => Some(("Option", vec![(**inner).clone()])),
            _ => None,
        };
        if let Some((bname, bargs)) = builtin_type_key {
            if let Some(mspec) = StdRegistry::global().find_method(bname, method) {
                self.resolve_std_instance_method_call(
                    MethodCallSite {
                        call_expr,
                        args,
                        result,
                        span,
                    },
                    bname,
                    &bargs,
                    mspec,
                );
                return true;
            }
        }

        match (recv, method) {
            (_, "clone") if args.is_empty() => {
                self.unify_or_error(result, recv, span);
                true
            }
            (_, "to_string") if args.is_empty() => {
                self.unify_or_error(result, &Ty::Str, span);
                true
            }
            (_, "to_json") if args.is_empty() && self.is_json_compatible_ty(recv) => {
                self.unify_or_error(result, &Ty::Str, span);
                true
            }
            (Ty::List(elem), "push" | "append") if args.len() == 1 => {
                self.check_assignable(&args[0].1, elem, args[0].2);
                self.unify_or_error(result, &Ty::Unit, span);
                true
            }
            (Ty::List(elem), "pop") if args.is_empty() => {
                self.unify_or_error(result, &Ty::option((**elem).clone()), span);
                true
            }
            (Ty::List(_), "len") | (Ty::Dict { .. }, "len") | (Ty::Str, "len")
                if args.is_empty() =>
            {
                self.unify_or_error(result, &Ty::I32, span);
                true
            }
            (Ty::List(_), "is_empty") | (Ty::Dict { .. }, "is_empty") | (Ty::Str, "is_empty")
                if args.is_empty() =>
            {
                self.unify_or_error(result, &Ty::Bool, span);
                true
            }
            (Ty::List(_), "clear") | (Ty::Dict { .. }, "clear") if args.is_empty() => {
                self.unify_or_error(result, &Ty::Unit, span);
                true
            }
            (Ty::List(elem), "contains") if args.len() == 1 => {
                self.unify_or_error(&args[0].1, elem, args[0].2);
                self.unify_or_error(result, &Ty::Bool, span);
                true
            }
            (Ty::Dict { key, value }, "insert") if args.len() == 2 => {
                self.check_assignable(&args[0].1, key, args[0].2);
                self.check_assignable(&args[1].1, value, args[1].2);
                self.unify_or_error(result, &Ty::option((**value).clone()), span);
                true
            }
            (Ty::Dict { key, value }, "get" | "remove") if args.len() == 1 => {
                self.check_assignable(&args[0].1, key, args[0].2);
                self.unify_or_error(result, &Ty::option((**value).clone()), span);
                true
            }
            (Ty::Dict { key, .. }, "contains_key") if args.len() == 1 => {
                self.check_assignable(&args[0].1, key, args[0].2);
                self.unify_or_error(result, &Ty::Bool, span);
                true
            }
            (Ty::Dict { key, .. }, "keys") if args.is_empty() => {
                self.unify_or_error(result, &Ty::list((**key).clone()), span);
                true
            }
            (Ty::Dict { value, .. }, "values") if args.is_empty() => {
                self.unify_or_error(result, &Ty::list((**value).clone()), span);
                true
            }
            (Ty::Str, "contains" | "starts_with" | "ends_with") if args.len() == 1 => {
                self.unify_or_error(&args[0].1, &Ty::Str, args[0].2);
                self.unify_or_error(result, &Ty::Bool, span);
                true
            }
            (Ty::Str, "trim" | "to_uppercase" | "to_lowercase") if args.is_empty() => {
                self.unify_or_error(result, &Ty::Str, span);
                true
            }
            (Ty::Str, "split") if args.len() == 1 => {
                self.unify_or_error(&args[0].1, &Ty::Str, args[0].2);
                self.unify_or_error(result, &Ty::list(Ty::Str), span);
                true
            }
            (Ty::Str, "replace") if args.len() == 2 => {
                self.unify_or_error(&args[0].1, &Ty::Str, args[0].2);
                self.unify_or_error(&args[1].1, &Ty::Str, args[1].2);
                self.unify_or_error(result, &Ty::Str, span);
                true
            }
            (Ty::Option(_), "is_some" | "is_none") if args.is_empty() => {
                self.unify_or_error(result, &Ty::Bool, span);
                true
            }
            (Ty::Option(inner), "unwrap") if args.is_empty() => {
                self.unify_or_error(result, inner, span);
                true
            }
            (Ty::Option(inner), "unwrap_or") if args.len() == 1 => {
                self.check_assignable(&args[0].1, inner, args[0].2);
                self.unify_or_error(result, inner, span);
                true
            }
            (Ty::Result { .. }, "is_ok" | "is_err") if args.is_empty() => {
                self.unify_or_error(result, &Ty::Bool, span);
                true
            }
            (Ty::Result { ok, .. }, "unwrap") if args.is_empty() => {
                self.unify_or_error(result, ok, span);
                true
            }
            (Ty::Result { ok, .. }, "unwrap_or") if args.len() == 1 => {
                self.check_assignable(&args[0].1, ok, args[0].2);
                self.unify_or_error(result, ok, span);
                true
            }
            (Ty::Opaque(name), "join") if args.is_empty() && name == "JoinHandle" => {
                self.unify_or_error(result, &Ty::Unit, span);
                true
            }
            _ => false,
        }
    }

    // Table-Driven StdRegistry & Auto-JSON Helpers

    pub(super) fn bir_type_to_ty(&mut self, bir: &BirType, tp_map: &HashMap<String, Ty>) -> Ty {
        match bir {
            BirType::Unit => Ty::Unit,
            BirType::Never => Ty::Never,
            BirType::Bool => Ty::Bool,
            BirType::I8 => Ty::I8,
            BirType::I16 => Ty::I16,
            BirType::I32 => Ty::I32,
            BirType::I64 => Ty::I64,
            BirType::Isize => Ty::Isize,
            BirType::U8 => Ty::U8,
            BirType::U16 => Ty::U16,
            BirType::U32 => Ty::U32,
            BirType::U64 => Ty::U64,
            BirType::Usize => Ty::Usize,
            BirType::F32 => Ty::F32,
            BirType::F64 => Ty::F64,
            BirType::Char => Ty::Char,
            BirType::Str => Ty::Str,
            BirType::Option(inner) => Ty::option(self.bir_type_to_ty(inner, tp_map)),
            BirType::Result { ok, err } => Ty::result(
                self.bir_type_to_ty(ok, tp_map),
                self.bir_type_to_ty(err, tp_map),
            ),
            BirType::Tuple(elems) => Ty::Tuple(
                elems
                    .iter()
                    .map(|e| self.bir_type_to_ty(e, tp_map))
                    .collect(),
            ),
            BirType::List(elem) => Ty::list(self.bir_type_to_ty(elem, tp_map)),
            BirType::Dict { key, value } => Ty::dict(
                self.bir_type_to_ty(key, tp_map),
                self.bir_type_to_ty(value, tp_map),
            ),
            BirType::TypeParam { name, .. } => tp_map
                .get(name)
                .cloned()
                .unwrap_or_else(|| self.unifier.fresh()),
            BirType::FnPtr { params, ret } => Ty::FnPtr {
                params: params
                    .iter()
                    .map(|p| self.bir_type_to_ty(p, tp_map))
                    .collect(),
                ret: Box::new(self.bir_type_to_ty(ret, tp_map)),
                err: None,
            },
            BirType::SmartPtr { kind, inner } => {
                Ty::smart_ptr(*kind, self.bir_type_to_ty(inner, tp_map))
            }
            BirType::Future(inner) => Ty::future(self.bir_type_to_ty(inner, tp_map)),
            BirType::Ref { inner, .. } => self.bir_type_to_ty(inner, tp_map),
            BirType::Named { name, type_args } => Ty::Named {
                name: name.clone(),
                args: type_args
                    .iter()
                    .map(|a| self.bir_type_to_ty(a, tp_map))
                    .collect(),
            },
            BirType::Struct {
                name, type_args, ..
            }
            | BirType::Enum {
                name, type_args, ..
            } => Ty::Named {
                name: name.clone(),
                args: type_args
                    .iter()
                    .map(|a| self.bir_type_to_ty(a, tp_map))
                    .collect(),
            },
            BirType::Opaque(name) => Ty::Opaque(name.clone()),
        }
    }

    pub(super) fn collect_expr_chain(&self, expr_id: ExprId) -> Option<(DefId, Vec<String>)> {
        match &self.arena.expr(expr_id).kind {
            ExprKind::Ident(_) => {
                let &def_id = self.resolved.expr_resolutions.get(&expr_id)?;
                Some((def_id, Vec::new()))
            }
            ExprKind::Field { object, field } => {
                let (root, mut segs) = self.collect_expr_chain(*object)?;
                segs.push(self.arena.resolve(*field).to_owned());
                Some((root, segs))
            }
            _ => None,
        }
    }

    pub(super) fn resolve_std_const_expr(&mut self, expr_id: ExprId) -> Option<Ty> {
        let (root_def, segs) = self.collect_expr_chain(expr_id)?;
        let reg = StdRegistry::global();
        let target = self.resolved.import_targets.get(&root_def)?;
        let cspec = match target {
            ImportTarget::StdRoot if segs.len() == 2 => reg.find_const(&segs[0], &segs[1]),
            ImportTarget::StdModule { module } if segs.len() == 1 => {
                reg.find_const(module, &segs[0])
            }
            ImportTarget::StdItem { module, item } if segs.is_empty() => {
                reg.find_const(module, item)
            }
            _ => None,
        }?;
        let empty = HashMap::new();
        Some(self.bir_type_to_ty(&cspec.ty, &empty))
    }

    pub(super) fn resolve_std_fn_call(&self, callee_expr: ExprId) -> Option<&'static StdFnSpec> {
        let (root_def, segs) = self.collect_expr_chain(callee_expr)?;
        let reg = StdRegistry::global();
        let target = self.resolved.import_targets.get(&root_def)?;
        match target {
            ImportTarget::StdRoot if segs.len() == 2 => reg.find_fn(&segs[0], &segs[1]),
            ImportTarget::StdModule { module } if segs.len() == 1 => reg.find_fn(module, &segs[0]),
            ImportTarget::StdItem { module, item } if segs.is_empty() => reg.find_fn(module, item),
            _ => None,
        }
    }

    pub(super) fn resolve_std_static_method_call(
        &self,
        callee_expr: ExprId,
    ) -> Option<(String, &'static StdMethodSpec)> {
        let (root_def, segs) = self.collect_expr_chain(callee_expr)?;
        let reg = StdRegistry::global();
        let def = self.resolved.def(root_def);
        if def.kind == DefKind::Builtin && segs.len() == 1 {
            let m = reg.find_static_method(&def.name, &segs[0])?;
            return Some((def.name.clone(), m));
        }
        let target = self.resolved.import_targets.get(&root_def)?;
        match target {
            ImportTarget::StdItem { module, item } if segs.len() == 1 => {
                let t = reg.find_type_in_module(module, item)?;
                let m = reg.find_static_method(&t.name, &segs[0])?;
                Some((t.name.clone(), m))
            }
            ImportTarget::StdModule { module } if segs.len() == 2 => {
                let t = reg.find_type_in_module(module, &segs[0])?;
                let m = reg.find_static_method(&t.name, &segs[1])?;
                Some((t.name.clone(), m))
            }
            ImportTarget::StdRoot if segs.len() == 3 => {
                let t = reg.find_type_in_module(&segs[0], &segs[1])?;
                let m = reg.find_static_method(&t.name, &segs[2])?;
                Some((t.name.clone(), m))
            }
            _ => None,
        }
    }

    pub(super) fn check_std_fn_spec_call(
        &mut self,
        call_expr: ExprId,
        spec: &StdFnSpec,
        explicit_targs: &[Ty],
        args: &[CallArg],
        span: Span,
    ) -> Ty {
        let mut tp_map = HashMap::new();
        for (i, tp) in spec.type_params.iter().enumerate() {
            let ty = explicit_targs
                .get(i)
                .cloned()
                .unwrap_or_else(|| self.unifier.fresh());
            tp_map.insert(tp.clone(), ty);
        }
        if args.len() != spec.params.len() {
            self.diags.emit(
                Diagnostic::error(
                    codes::E0303,
                    format!(
                        "wrong number of arguments to `{}`: expected {}, found {}",
                        spec.name,
                        spec.params.len(),
                        args.len()
                    ),
                )
                .with_primary_label(span, "argument count mismatch"),
            );
        }
        for (arg, pspec) in args.iter().zip(spec.params.iter()) {
            let expected_ty = self.bir_type_to_ty(&pspec.ty, &tp_map);
            let actual_ty = self.check_expr(arg.value, Some(&expected_ty));
            self.check_assignable(&actual_ty, &expected_ty, arg.span);
        }
        for arg in args.iter().skip(spec.params.len()) {
            self.check_expr(arg.value, None);
        }
        if let (BirType::Future(inner_bir), Some(err_bir)) = (&spec.ret_ty, &spec.err_ty) {
            let ok_ty = self.bir_type_to_ty(inner_bir, &tp_map);
            let err_ty = self.bir_type_to_ty(err_bir, &tp_map);
            return Ty::future(Ty::result(ok_ty, err_ty));
        }
        if let Some(err_bir) = &spec.err_ty {
            let err_ty = self.bir_type_to_ty(err_bir, &tp_map);
            self.handle_fallible_call(call_expr, &spec.name, &err_ty, span);
        }
        self.bir_type_to_ty(&spec.ret_ty, &tp_map)
    }

    pub(super) fn check_std_method_spec_call(
        &mut self,
        call_expr: ExprId,
        type_name: &str,
        spec: &StdMethodSpec,
        explicit_targs: &[Ty],
        args: &[CallArg],
        span: Span,
    ) -> Ty {
        let mut tp_map = HashMap::new();
        let mut arg_idx = 0usize;
        if let Some(tspec) = StdRegistry::global().find_type(type_name) {
            for tp in &tspec.type_params {
                let ty = explicit_targs
                    .get(arg_idx)
                    .cloned()
                    .unwrap_or_else(|| self.unifier.fresh());
                arg_idx += 1;
                tp_map.insert(tp.clone(), ty);
            }
        }
        for tp in &spec.type_params {
            let ty = explicit_targs
                .get(arg_idx)
                .cloned()
                .unwrap_or_else(|| self.unifier.fresh());
            arg_idx += 1;
            tp_map.insert(tp.clone(), ty);
        }
        if args.len() != spec.params.len() {
            self.diags.emit(
                Diagnostic::error(
                    codes::E0303,
                    format!(
                        "wrong number of arguments to `{type_name}.{}`: expected {}, found {}",
                        spec.name,
                        spec.params.len(),
                        args.len()
                    ),
                )
                .with_primary_label(span, "argument count mismatch"),
            );
        }
        for (arg, pspec) in args.iter().zip(spec.params.iter()) {
            let expected_ty = self.bir_type_to_ty(&pspec.ty, &tp_map);
            let actual_ty = self.check_expr(arg.value, Some(&expected_ty));
            self.check_assignable(&actual_ty, &expected_ty, arg.span);
        }
        for arg in args.iter().skip(spec.params.len()) {
            self.check_expr(arg.value, None);
        }
        if let (BirType::Future(inner_bir), Some(err_bir)) = (&spec.ret_ty, &spec.err_ty) {
            let ok_ty = self.bir_type_to_ty(inner_bir, &tp_map);
            let err_ty = self.bir_type_to_ty(err_bir, &tp_map);
            return Ty::future(Ty::result(ok_ty, err_ty));
        }
        if let Some(err_bir) = &spec.err_ty {
            let err_ty = self.bir_type_to_ty(err_bir, &tp_map);
            self.handle_fallible_call(call_expr, &spec.name, &err_ty, span);
        }
        self.bir_type_to_ty(&spec.ret_ty, &tp_map)
    }

    pub(super) fn resolve_std_instance_method_call(
        &mut self,
        site: MethodCallSite<'_>,
        type_name: &str,
        owner_type_args: &[Ty],
        spec: &StdMethodSpec,
    ) {
        let MethodCallSite {
            call_expr,
            args,
            result,
            span,
        } = site;
        let mut tp_map = HashMap::new();
        if let Some(tspec) = StdRegistry::global().find_type(type_name) {
            for (tp, arg) in tspec.type_params.iter().zip(owner_type_args.iter()) {
                tp_map.insert(tp.clone(), arg.clone());
            }
        }
        for tp in &spec.type_params {
            tp_map.insert(tp.clone(), self.unifier.fresh());
        }
        if args.len() != spec.params.len() {
            self.diags.emit(
                Diagnostic::error(
                    codes::E0303,
                    format!(
                        "wrong number of arguments to `{type_name}.{}`: expected {}, found {}",
                        spec.name,
                        spec.params.len(),
                        args.len()
                    ),
                )
                .with_primary_label(span, "argument count mismatch"),
            );
        }
        for ((_, aty, aspan), pspec) in args.iter().zip(spec.params.iter()) {
            let expected_ty = self.bir_type_to_ty(&pspec.ty, &tp_map);
            self.check_assignable(aty, &expected_ty, *aspan);
        }
        if let (BirType::Future(inner_bir), Some(err_bir)) = (&spec.ret_ty, &spec.err_ty) {
            let ok_ty = self.bir_type_to_ty(inner_bir, &tp_map);
            let err_ty = self.bir_type_to_ty(err_bir, &tp_map);
            let fut_ty = Ty::future(Ty::result(ok_ty, err_ty));
            self.unify_or_error(result, &fut_ty, span);
            return;
        }
        if let Some(err_bir) = &spec.err_ty {
            let err_ty = self.bir_type_to_ty(err_bir, &tp_map);
            self.handle_fallible_call(call_expr, &spec.name, &err_ty, span);
        }
        let ret_ty = self.bir_type_to_ty(&spec.ret_ty, &tp_map);
        self.unify_or_error(result, &ret_ty, span);
    }

    pub(super) fn is_json_compatible_ty(&self, ty: &Ty) -> bool {
        self.is_json_compatible_ty_inner(ty, &mut HashSet::new())
    }

    pub(super) fn is_json_compatible_ty_inner(
        &self,
        ty: &Ty,
        visited: &mut HashSet<DefId>,
    ) -> bool {
        match self.unifier.resolve_shallow(ty) {
            Ty::Bool
            | Ty::I8
            | Ty::I16
            | Ty::I32
            | Ty::I64
            | Ty::Isize
            | Ty::U8
            | Ty::U16
            | Ty::U32
            | Ty::U64
            | Ty::Usize
            | Ty::F32
            | Ty::F64
            | Ty::Char
            | Ty::Str
            | Ty::Var(_)
            | Ty::Error => true,
            Ty::Option(inner) | Ty::List(inner) | Ty::SmartPtr { inner, .. } => {
                self.is_json_compatible_ty_inner(&inner, visited)
            }
            Ty::Dict { key, value } => {
                matches!(self.unifier.resolve_shallow(&key), Ty::Str | Ty::Var(_))
                    && self.is_json_compatible_ty_inner(&value, visited)
            }
            Ty::Struct { def_id, args, .. } => {
                if !visited.insert(def_id) {
                    return true;
                }
                let args_ok = args
                    .iter()
                    .all(|a| self.is_json_compatible_ty_inner(a, visited));
                let fields_ok = self.structs.get(&def_id).is_some_and(|s| {
                    s.fields
                        .iter()
                        .all(|f| self.is_json_compatible_ty_inner(&f.ty, visited))
                });
                args_ok && fields_ok
            }
            Ty::Enum { def_id, args, .. } => {
                if !visited.insert(def_id) {
                    return true;
                }
                let args_ok = args
                    .iter()
                    .all(|a| self.is_json_compatible_ty_inner(a, visited));
                let vars_ok = self.enums.get(&def_id).is_some_and(|e| {
                    e.variants.iter().all(|v| {
                        v.fields
                            .iter()
                            .all(|(_, _, ft)| self.is_json_compatible_ty_inner(ft, visited))
                    })
                });
                args_ok && vars_ok
            }
            _ => false,
        }
    }

    pub(super) fn check_auto_from_json_call(
        &mut self,
        call_expr: ExprId,
        type_def: DefId,
        is_struct: bool,
        args: &[CallArg],
        span: Span,
    ) -> Ty {
        if args.len() != 1 {
            self.diags.emit(
                Diagnostic::error(
                    codes::E0303,
                    format!(
                        "`from_json` expects 1 argument (`str`), found {}",
                        args.len()
                    ),
                )
                .with_primary_label(span, "expected 1 argument"),
            );
        }
        for (i, arg) in args.iter().enumerate() {
            if i == 0 {
                let aty = self.check_expr(arg.value, Some(&Ty::Str));
                self.check_assignable(&aty, &Ty::Str, arg.span);
            } else {
                self.check_expr(arg.value, None);
            }
        }
        let target_ty = if is_struct {
            let s = self.structs[&type_def].clone();
            let args: Vec<Ty> = (0..s.generics.len())
                .map(|_| self.unifier.fresh())
                .collect();
            Ty::Struct {
                def_id: type_def,
                id: s.id,
                name: s.name,
                args,
            }
        } else {
            let e = self.enums[&type_def].clone();
            let args: Vec<Ty> = (0..e.generics.len())
                .map(|_| self.unifier.fresh())
                .collect();
            Ty::Enum {
                def_id: type_def,
                id: e.id,
                name: e.name,
                args,
            }
        };
        if !self.is_json_compatible_ty(&target_ty) {
            self.diags.emit(
                Diagnostic::error(
                    codes::E0306,
                    format!(
                        "type `{}` has non-JSON-compatible fields and cannot use `from_json`",
                        target_ty.display_name()
                    ),
                )
                .with_primary_label(span, "not JSON-deserializable"),
            );
        }
        let json_err = Ty::Named {
            name: "JsonError".to_owned(),
            args: Vec::new(),
        };
        self.handle_fallible_call(call_expr, "from_json", &json_err, span);
        target_ty
    }
}
