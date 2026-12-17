use super::*;

/// Per-SCC facts gathered before deciding how each quantified root var is finalized.
#[derive(Default)]
struct SccQvarInfo {
    /// Distinct quantified root vars across the SCC, in discovery order.
    qvars: Vec<TyVarId>,
    /// Root qvar -> `(resolved_caller_ty, call_span, call_expr)` for every call instantiation.
    callers: HashMap<TyVarId, Vec<(Ty, Span, ExprId)>>,
    /// Root qvar -> owning function and span, used for diagnostics.
    owner_fn: HashMap<TyVarId, (DefId, Span)>,
    /// Roots that are receivers of deferred field/method accesses.
    non_generalizable: HashSet<TyVarId>,
}

/// Allocation state for naming inferred generic parameters within an SCC.
struct GenericNamer {
    next_tp_idx: u32,
    used_names: HashSet<String>,
}

/// Everything needed to finalize one quantified root var.
struct RootSite {
    root: TyVarId,
    kind: VarKind,
    constraints: BTreeSet<Constraint>,
    non_generalizable: bool,
    non_gen: bool,
    owner_fn: DefId,
    owner_span: Span,
    distinct: Vec<(Ty, Span)>,
    has_type_param_caller: bool,
}

impl<'a> TypeChecker<'a> {
    // Phase 3: Build Call Graph & Tarjan SCCs

    pub(super) fn build_sccs(&self) -> Vec<Vec<DefId>> {
        let mut edges: HashMap<DefId, HashSet<DefId>> = HashMap::new();
        for &fn_id in &self.fn_order {
            let decl = self.get_fn_decl(self.fns[&fn_id].source);
            let callees =
                collect_fn_callees(self.arena, self.resolved, decl, &self.methods_by_name);
            edges.insert(fn_id, callees);
        }
        compute_sccs(&self.fn_order, &edges)
    }

    // Phase 4: Bottom-Up SCC Inference

    pub(super) fn infer_scc(&mut self, scc: &[DefId]) {
        self.current_scc = scc.iter().copied().collect();

        for &fn_id in scc {
            let source = self.fns[&fn_id].source;
            let decl = self.get_fn_decl(source);
            let ret_ty = self.fns[&fn_id].ret_ty.clone();
            let err_ty = self.fns[&fn_id].err_ty.clone();
            let self_ty = self.fns[&fn_id].self_param.as_ref().map(|(_, t)| t.clone());

            self.current_fn = Some(fn_id);
            self.current_is_async = self.fns[&fn_id].is_async;
            self.current_ret_ty = Some(ret_ty.clone());
            self.current_err_ty = err_ty;
            self.current_self_ty = self_ty;
            self.current_deferred.clear();
            self.try_stack.clear();

            // Check parameter defaults against parameter types.
            for (idx, param) in decl.params.iter().enumerate() {
                if let Some(def_expr) = param.default {
                    let pty = self.fns[&fn_id].params[idx].ty.clone();
                    let val_ty = self.check_expr(def_expr, Some(&pty));
                    self.check_assignable(&val_ty, &pty, param.span);
                }
            }

            if let Some(body) = &decl.body {
                let (body_ty, has_explicit_return) = self.check_fn_body(body, &ret_ty);
                // If function has an implicit tail expression, unify with ret_ty; otherwise if it
                // has no `return` statements at all and no explicit return annotation, unify ret_ty
                // with `Unit`.
                if body.tail.is_some() {
                    self.check_assignable(&body_ty, &ret_ty, body.span);
                } else if !has_explicit_return {
                    if self.fns[&fn_id].has_explicit_ret {
                        let resolved_ret = self.unifier.resolve_shallow(&ret_ty);
                        if !matches!(resolved_ret, Ty::Unit | Ty::Never | Ty::Error) {
                            self.unify_or_error(&Ty::Unit, &ret_ty, decl.span);
                        }
                    } else {
                        let _ = self.unifier.unify(&ret_ty, &Ty::Unit);
                    }
                }
            }

            // Try to resolve any deferred constraints whose bases are already concrete.
            let mut remaining_deferred = Vec::new();
            let deferred_list = std::mem::take(&mut self.current_deferred);
            for dc in deferred_list {
                if !self.try_resolve_deferred(&dc, false) {
                    remaining_deferred.push(dc);
                }
            }
            if let Some(meta) = self.fns.get_mut(&fn_id) {
                meta.deferred = remaining_deferred;
                meta.body_checked = true;
            }
        }

        // Compute quantified signature variables for each function in this SCC so outer callers
        // can instantiate them polymorphically.
        for &fn_id in scc {
            let mut qvars = Vec::new();
            if let Some(meta) = self.fns.get(&fn_id) {
                for p in &meta.params {
                    self.unifier.collect_free_vars(&p.ty, &mut qvars);
                }
                self.unifier.collect_free_vars(&meta.ret_ty, &mut qvars);
                if let Some(et) = &meta.err_ty {
                    self.unifier.collect_free_vars(et, &mut qvars);
                }
            }
            if let Some(meta) = self.fns.get_mut(&fn_id) {
                meta.quantified_vars = qvars;
            }
        }

        self.current_scc.clear();
        self.current_fn = None;
        self.current_is_async = false;
        self.current_ret_ty = None;
        self.current_err_ty = None;
        self.current_self_ty = None;
    }

    // Phase 5: Top-Down SCC Finalization (Specialize / Generalize / E0301)

    /// Finalizes one SCC: decides, for every quantified root type variable, whether it is
    /// specialized to a single concrete type, generalized into an inferred generic parameter, or
    /// rejected (`E0300`/`E0301`/`E0302`); then attaches the inferred generics, resolves deferred
    /// constraints and defaults leftover literal variables.
    pub(super) fn finalize_scc(&mut self, scc: &[DefId]) {
        let info = self.collect_scc_qvar_info(scc);
        let mut namer = self.init_generic_namer(scc);
        let mut generalized_roots: HashMap<TyVarId, GenericParam> = HashMap::new();

        for &root in &info.qvars {
            // Skip if already bound during earlier iterations in this SCC.
            if !matches!(self.unifier.resolve_shallow(&Ty::Var(root)), Ty::Var(_)) {
                continue;
            }
            let site = self.build_root_site(scc, &info, root);
            if site.distinct.is_empty() {
                self.finalize_root_without_callers(&site, &mut namer, &mut generalized_roots);
            } else if site.distinct.len() == 1 && !site.has_type_param_caller {
                self.finalize_root_single_caller(&site);
            } else {
                self.finalize_root_multi_callers(&site, &mut namer, &mut generalized_roots);
            }
        }

        self.apply_inferred_generics(scc, &generalized_roots);

        // Default any local literal vars inside this SCC's bodies before finalizing its callees.
        for &fn_id in scc {
            let decl = self.get_fn_decl(self.fns[&fn_id].source);
            if let Some(body) = &decl.body {
                self.default_block_literals(body);
            }
        }
    }

    /// Collects every distinct quantified root var across the SCC together with the call-site
    /// types, owning function/param spans and non-generalizable markers for each.
    fn collect_scc_qvar_info(&mut self, scc: &[DefId]) -> SccQvarInfo {
        let mut info = SccQvarInfo::default();
        for &fn_id in scc {
            let qvs = self.fns[&fn_id].quantified_vars.clone();
            for qv in qvs {
                let root = self.unifier.find_root(qv);
                if !info.qvars.contains(&root) {
                    info.qvars.push(root);
                }
            }
        }

        for &fn_id in scc {
            let meta = self.fns[&fn_id].clone();
            // Record which param/fn owns each qvar for diagnostic spans.
            for p in &meta.params {
                let mut pvs = Vec::new();
                self.unifier.collect_free_vars(&p.ty, &mut pvs);
                for pv in pvs {
                    info.owner_fn.entry(pv).or_insert((fn_id, p.span));
                }
            }
            for &qv in &meta.quantified_vars {
                let root = self.unifier.find_root(qv);
                info.owner_fn.entry(root).or_insert((fn_id, meta.span));
            }
            // Any qvar that is the receiver of a deferred FieldAccess or MethodCall cannot be
            // generalized into an unbounded/structural generic in Baguette v0.
            for dc in &meta.deferred {
                match dc {
                    DeferredConstraint::FieldAccess { base, .. }
                    | DeferredConstraint::MethodCall { receiver: base, .. } => {
                        if let Ty::Var(v) = self.unifier.resolve_shallow(base) {
                            info.non_generalizable.insert(self.unifier.find_root(v));
                        }
                    }
                }
            }

            for inst in &meta.call_instantiations {
                for (&qv, inst_ty) in meta.quantified_vars.iter().zip(inst.var_args.iter()) {
                    let root = self.unifier.find_root(qv);
                    let resolved = self.resolve_for_caller_comparison(inst_ty);
                    info.callers.entry(root).or_default().push((
                        resolved,
                        inst.call_span,
                        inst.call_expr,
                    ));
                }
            }
        }
        info
    }

    /// Determines the starting generic param id / used names for this SCC (after any
    /// explicit/owner generics).
    fn init_generic_namer(&self, scc: &[DefId]) -> GenericNamer {
        let next_tp_idx = scc
            .iter()
            .map(|fid| {
                let m = &self.fns[fid];
                (m.owner_generics.len() + m.explicit_generics.len()) as u32
            })
            .max()
            .unwrap_or(0);
        let mut used_names: HashSet<String> = HashSet::new();
        for fid in scc {
            let m = &self.fns[fid];
            for g in m.owner_generics.iter().chain(m.explicit_generics.iter()) {
                used_names.insert(g.name.clone());
            }
        }
        GenericNamer {
            next_tp_idx,
            used_names,
        }
    }

    /// Gathers the per-root facts (kind, constraints, distinct caller types, owner) needed to
    /// finalize a single quantified root var.
    fn build_root_site(&self, scc: &[DefId], info: &SccQvarInfo, root: TyVarId) -> RootSite {
        let kind = self.unifier.var_kind(root);
        let constraints = self.unifier.var_constraints(root);
        let non_generalizable = info.non_generalizable.contains(&root);
        let non_gen = non_generalizable || matches!(kind, VarKind::IntLit | VarKind::FloatLit);
        let (owner_fn, owner_span) = info
            .owner_fn
            .get(&root)
            .copied()
            .unwrap_or((scc[0], Span::dummy()));

        // Collect distinct concrete/type-param caller types (ignoring Error/Var).
        let mut distinct: Vec<(Ty, Span)> = Vec::new();
        let mut has_type_param_caller = false;
        for (cty, cspan, _) in info.callers.get(&root).into_iter().flatten() {
            if matches!(cty, Ty::Error | Ty::Never | Ty::Var(_)) {
                continue;
            }
            if matches!(cty, Ty::TypeParam { .. }) {
                has_type_param_caller = true;
            }
            if !distinct.iter().any(|(existing, _)| existing == cty) {
                distinct.push((cty.clone(), *cspan));
            }
        }
        RootSite {
            root,
            kind,
            constraints,
            non_generalizable,
            non_gen,
            owner_fn,
            owner_span,
            distinct,
            has_type_param_caller,
        }
    }

    /// Binds `root` to a freshly allocated inferred generic parameter.
    fn generalize_root(
        &mut self,
        site: &RootSite,
        namer: &mut GenericNamer,
        generalized_roots: &mut HashMap<TyVarId, GenericParam>,
    ) {
        let gp = self.alloc_inferred_generic(
            &mut namer.next_tp_idx,
            &mut namer.used_names,
            &site.constraints,
        );
        self.unifier.force_bind(
            site.root,
            Ty::TypeParam {
                id: gp.id,
                name: gp.name.clone(),
            },
        );
        generalized_roots.insert(site.root, gp);
    }

    /// Zero concrete callers: default literal vars, or generalize `General` vars.
    fn finalize_root_without_callers(
        &mut self,
        site: &RootSite,
        namer: &mut GenericNamer,
        generalized_roots: &mut HashMap<TyVarId, GenericParam>,
    ) {
        match site.kind {
            VarKind::IntLit => {
                self.unifier.force_bind(site.root, Ty::I32);
            }
            VarKind::FloatLit => {
                self.unifier.force_bind(site.root, Ty::F64);
            }
            VarKind::General => {
                if site.non_generalizable {
                    let fname = &self.fns[&site.owner_fn].name;
                    self.diags.emit(
                        Diagnostic::error(
                            codes::E0301,
                            format!("cannot infer concrete type for parameter in `{fname}`"),
                        )
                        .with_primary_label(site.owner_span, "type annotation needed here")
                        .with_help("add an explicit type annotation"),
                    );
                    self.unifier.force_bind(site.root, Ty::Error);
                } else {
                    self.generalize_root(site, namer, generalized_roots);
                }
            }
        }
    }

    /// All callers agree on ONE concrete type: specialize monomorphically (after verifying
    /// literal compatibility and inferred trait bounds).
    fn finalize_root_single_caller(&mut self, site: &RootSite) {
        let (ref single_ty, first_span) = site.distinct[0];
        let kind_ok = match site.kind {
            VarKind::IntLit => single_ty.is_integer(),
            VarKind::FloatLit => single_ty.is_float(),
            VarKind::General => true,
        };
        if !kind_ok {
            let fname = &self.fns[&site.owner_fn].name;
            self.diags.emit(
                Diagnostic::error(
                    codes::E0300,
                    format!(
                        "type mismatch in call to `{fname}`: incompatible type `{}`",
                        single_ty.display_name()
                    ),
                )
                .with_primary_label(
                    first_span,
                    format!("passed `{}` here", single_ty.display_name()),
                )
                .with_secondary_label(site.owner_span, "parameter defined here"),
            );
            self.unifier.force_bind(site.root, Ty::Error);
            return;
        }

        let mut bound_failed = false;
        for c in &site.constraints {
            if !concrete_satisfies_trait(single_ty, c.trait_name(), &self.struct_protocols) {
                self.diags.emit(
                    Diagnostic::error(
                        codes::E0302,
                        format!(
                            "type `{}` does not satisfy required protocol/trait `{}`",
                            single_ty.display_name(),
                            c.trait_name()
                        ),
                    )
                    .with_primary_label(
                        first_span,
                        format!(
                            "`{}` does not implement `{}`",
                            single_ty.display_name(),
                            c.trait_name()
                        ),
                    ),
                );
                bound_failed = true;
            }
        }
        if bound_failed {
            self.unifier.force_bind(site.root, Ty::Error);
        } else {
            self.unifier.force_bind(site.root, single_ty.clone());
        }
    }

    /// Multiple distinct caller types (or a generic caller passing a `TypeParam`): generalize,
    /// or emit a multi-span `E0301` listing all conflicting call sites.
    fn finalize_root_multi_callers(
        &mut self,
        site: &RootSite,
        namer: &mut GenericNamer,
        generalized_roots: &mut HashMap<TyVarId, GenericParam>,
    ) {
        let mut failing_site: Option<(Ty, Span, String)> = None;
        'outer: for (cty, cspan) in &site.distinct {
            for c in &site.constraints {
                if !concrete_satisfies_trait(cty, c.trait_name(), &self.struct_protocols) {
                    failing_site = Some((cty.clone(), *cspan, c.trait_name().to_owned()));
                    break 'outer;
                }
            }
        }

        if !(site.non_gen || failing_site.is_some()) {
            // Valid auto-generalization!
            self.generalize_root(site, namer, generalized_roots);
            return;
        }

        let fname = self.fns[&site.owner_fn].name.clone();
        let reason = if let Some((bad_ty, _, tr)) = &failing_site {
            format!(
                "conflicting call sites for `{fname}`: `{}` does not satisfy `{tr}`",
                bad_ty.display_name()
            )
        } else {
            format!(
                "conflicting call-site types for parameter in `{fname}` cannot be unified or generalized"
            )
        };
        let mut diag = Diagnostic::error(codes::E0301, reason)
            .with_primary_label(site.owner_span, "parameter inferred with conflicting types")
            .with_help(format!(
                "add an explicit type annotation on `{fname}` or unify the call sites"
            ));
        for (cty, cspan) in &site.distinct {
            diag = diag
                .with_secondary_label(*cspan, format!("called with `{}` here", cty.display_name()));
        }
        self.diags.emit(diag);
        self.unifier.force_bind(site.root, Ty::Error);
    }

    /// Attaches synthesized `inferred_generics` to each function in the SCC, populates
    /// `call_raw_type_args` for calls to generalized functions, and resolves any remaining
    /// deferred constraints in each function body.
    fn apply_inferred_generics(
        &mut self,
        scc: &[DefId],
        generalized_roots: &HashMap<TyVarId, GenericParam>,
    ) {
        for &fn_id in scc {
            let mut fn_inferred = Vec::new();
            let qvars = self.fns[&fn_id].quantified_vars.clone();
            let mut gen_positions: Vec<usize> = Vec::new();
            let mut seen_gp: HashSet<TypeParamId> = HashSet::new();

            for (pos, &qv) in qvars.iter().enumerate() {
                let root = self.unifier.find_root(qv);
                if let Some(gp) = generalized_roots.get(&root) {
                    if seen_gp.insert(gp.id) {
                        fn_inferred.push(gp.clone());
                        gen_positions.push(pos);
                    }
                }
            }

            let instantiations = self.fns[&fn_id].call_instantiations.clone();
            if !fn_inferred.is_empty() {
                for inst in &instantiations {
                    let mut args = inst.explicit_args.clone();
                    for &pos in &gen_positions {
                        if let Some(t) = inst.var_args.get(pos) {
                            args.push(self.resolve_for_caller_comparison(t));
                        }
                    }
                    self.call_raw_type_args.insert(inst.call_expr, args);
                }
            }

            let Some(meta) = self.fns.get_mut(&fn_id) else {
                continue;
            };
            let deferred = std::mem::take(&mut meta.deferred);
            meta.inferred_generics = fn_inferred;

            // Now that this function's parameters are specialized/generalized, resolve any
            // deferred field/method accesses in its body (emitting errors if still invalid).
            for dc in &deferred {
                self.try_resolve_deferred(dc, true);
            }
        }
    }

    pub(super) fn alloc_inferred_generic(
        &mut self,
        next_tp_idx: &mut u32,
        used_names: &mut HashSet<String>,
        constraints: &BTreeSet<Constraint>,
    ) -> GenericParam {
        const NAMES: &[&str] = &["T", "U", "V", "W", "A", "B", "C", "D"];
        let name = NAMES
            .iter()
            .copied()
            .find(|&n| !used_names.contains(n))
            .map(str::to_owned)
            .unwrap_or_else(|| format!("T{}", *next_tp_idx));
        used_names.insert(name.clone());

        let id = TypeParamId(*next_tp_idx);
        *next_tp_idx += 1;

        let bounds: Vec<TraitBound> = constraints.iter().map(Constraint::to_bir_bound).collect();
        self.type_param_bounds.insert(id, bounds.clone());
        GenericParam { id, name, bounds }
    }

    pub(super) fn resolve_for_caller_comparison(&self, ty: &Ty) -> Ty {
        match self.unifier.resolve_deep(ty) {
            Ty::Var(v) => match self.unifier.var_kind(v) {
                VarKind::IntLit => Ty::I32,
                VarKind::FloatLit => Ty::F64,
                VarKind::General => Ty::Var(v),
            },
            Ty::Option(inner) => Ty::option(self.resolve_for_caller_comparison(&inner)),
            Ty::Result { ok, err } => Ty::result(
                self.resolve_for_caller_comparison(&ok),
                self.resolve_for_caller_comparison(&err),
            ),
            Ty::Tuple(es) => Ty::Tuple(
                es.iter()
                    .map(|e| self.resolve_for_caller_comparison(e))
                    .collect(),
            ),
            Ty::List(e) => Ty::list(self.resolve_for_caller_comparison(&e)),
            Ty::Dict { key, value } => Ty::dict(
                self.resolve_for_caller_comparison(&key),
                self.resolve_for_caller_comparison(&value),
            ),
            Ty::Range(e) => Ty::range(self.resolve_for_caller_comparison(&e)),
            Ty::Struct {
                def_id,
                id,
                name,
                args,
            } => Ty::Struct {
                def_id,
                id,
                name,
                args: args
                    .iter()
                    .map(|a| self.resolve_for_caller_comparison(a))
                    .collect(),
            },
            Ty::Enum {
                def_id,
                id,
                name,
                args,
            } => Ty::Enum {
                def_id,
                id,
                name,
                args: args
                    .iter()
                    .map(|a| self.resolve_for_caller_comparison(a))
                    .collect(),
            },
            Ty::SmartPtr { kind, inner } => {
                Ty::smart_ptr(kind, self.resolve_for_caller_comparison(&inner))
            }
            Ty::Future(inner) => Ty::future(self.resolve_for_caller_comparison(&inner)),
            Ty::Named { name, args } => Ty::Named {
                name,
                args: args
                    .iter()
                    .map(|a| self.resolve_for_caller_comparison(a))
                    .collect(),
            },
            other => other,
        }
    }

    /// Defaults unbound `IntLit` / `FloatLit` variables appearing in expressions of `block`
    /// (without touching still-unfinalized callee signature vars).
    pub(super) fn default_block_literals(&mut self, block: &Block) {
        for &stmt_id in &block.stmts {
            self.default_stmt_literals(stmt_id);
        }
        if let Some(tail) = block.tail {
            self.default_expr_literals(tail);
        }
    }

    pub(super) fn default_stmt_literals(&mut self, stmt_id: StmtId) {
        match &self.arena.stmt(stmt_id).kind {
            StmtKind::Let { value, .. } => self.default_expr_literals(*value),
            StmtKind::Assign { target, value, .. } | StmtKind::AugAssign { target, value, .. } => {
                self.default_expr_literals(*target);
                self.default_expr_literals(*value);
            }
            StmtKind::Expr(e) | StmtKind::Raise(e) => self.default_expr_literals(*e),
            StmtKind::Return(opt) | StmtKind::Break(opt) => {
                if let Some(e) = *opt {
                    self.default_expr_literals(e);
                }
            }
            StmtKind::If {
                cond,
                then_block,
                elifs,
                else_block,
            } => {
                self.default_expr_literals(*cond);
                self.default_block_literals(then_block);
                for (c, b) in elifs {
                    self.default_expr_literals(*c);
                    self.default_block_literals(b);
                }
                if let Some(eb) = else_block {
                    self.default_block_literals(eb);
                }
            }
            StmtKind::While { cond, body } => {
                self.default_expr_literals(*cond);
                self.default_block_literals(body);
            }
            StmtKind::For { iter, body, .. } => {
                self.default_expr_literals(*iter);
                self.default_block_literals(body);
            }
            StmtKind::Match { scrutinee, arms } => {
                self.default_expr_literals(*scrutinee);
                for arm in arms {
                    if let Some(g) = arm.guard {
                        self.default_expr_literals(g);
                    }
                    self.default_block_literals(&arm.body);
                }
            }
            StmtKind::Try {
                body,
                excepts,
                finally,
            } => {
                self.default_block_literals(body);
                for ex in excepts {
                    self.default_block_literals(&ex.body);
                }
                if let Some(fb) = finally {
                    self.default_block_literals(fb);
                }
            }
            StmtKind::With { items, body } => {
                for item in items {
                    self.default_expr_literals(item.expr);
                }
                self.default_block_literals(body);
            }
            StmtKind::Spawn { body } | StmtKind::Unsafe { body } => {
                self.default_block_literals(body);
            }
            StmtKind::Continue
            | StmtKind::Pass
            | StmtKind::InlineRust { .. }
            | StmtKind::Item(_)
            | StmtKind::Error => {}
        }
    }

    pub(super) fn default_expr_literals(&mut self, expr_id: ExprId) {
        if let Some(ty) = self.expr_raw_types.get(&expr_id).cloned() {
            let mut fvs = Vec::new();
            self.unifier.collect_free_vars(&ty, &mut fvs);
            for fv in fvs {
                match self.unifier.var_kind(fv) {
                    VarKind::IntLit => self.unifier.force_bind(fv, Ty::I32),
                    VarKind::FloatLit => self.unifier.force_bind(fv, Ty::F64),
                    VarKind::General => {}
                }
            }
        }
        match &self.arena.expr(expr_id).kind {
            ExprKind::Call { callee, args, .. } => {
                self.default_expr_literals(*callee);
                for arg in args {
                    self.default_expr_literals(arg.value);
                }
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                self.default_expr_literals(*lhs);
                self.default_expr_literals(*rhs);
            }
            ExprKind::Unary { operand, .. }
            | ExprKind::TryPropagate(operand)
            | ExprKind::Await { expr: operand }
            | ExprKind::Cast { expr: operand, .. } => self.default_expr_literals(*operand),
            ExprKind::Field { object, .. } => self.default_expr_literals(*object),
            ExprKind::Index { object, index } => {
                self.default_expr_literals(*object);
                self.default_expr_literals(*index);
            }
            ExprKind::Tuple(es) | ExprKind::List(es) => {
                for &e in es {
                    self.default_expr_literals(e);
                }
            }
            ExprKind::Dict(entries) => {
                for &(k, v) in entries {
                    self.default_expr_literals(k);
                    self.default_expr_literals(v);
                }
            }
            ExprKind::IfExpr {
                cond,
                then_expr,
                else_expr,
            } => {
                self.default_expr_literals(*cond);
                self.default_expr_literals(*then_expr);
                self.default_expr_literals(*else_expr);
            }
            ExprKind::MatchExpr { scrutinee, arms } => {
                self.default_expr_literals(*scrutinee);
                for arm in arms {
                    if let Some(g) = arm.guard {
                        self.default_expr_literals(g);
                    }
                    self.default_block_literals(&arm.body);
                }
            }
            ExprKind::Block(b) | ExprKind::Spawn(b) | ExprKind::Unsafe(b) => {
                self.default_block_literals(b);
            }
            _ => {}
        }
    }
}
