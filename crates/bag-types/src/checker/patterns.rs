use super::*;

impl<'a> TypeChecker<'a> {
    pub(super) fn check_pattern(&mut self, pat_id: PatternId, expected: &Ty) {
        self.pattern_raw_types.insert(pat_id, expected.clone());
        let pat = self.arena.pattern(pat_id);
        let span = pat.span;

        match &pat.kind {
            PatternKind::Wildcard | PatternKind::Error => {}
            PatternKind::Literal(lit) => {
                // Check literal against expected scrutinee type.
                let lit_ty = match *lit {
                    Literal::Int(sym) => {
                        let raw = self.arena.resolve(sym).to_owned();
                        match parse_int_literal(&raw) {
                            Ok((mag, Some(st))) => {
                                if !int_fits_type(mag, false, &st) {
                                    self.diags.emit(
                                        Diagnostic::error(
                                            codes::E0004,
                                            format!(
                                                "integer literal `{raw}` overflows `{}`",
                                                st.display_name()
                                            ),
                                        )
                                        .with_primary_label(span, "out of range"),
                                    );
                                }
                                st
                            }
                            Ok((mag, None)) => {
                                let v = self.unifier.fresh_int_lit();
                                self.unifier.pending_int_lits.push(PendingIntLit {
                                    var: v,
                                    raw,
                                    magnitude: mag,
                                    negated: false,
                                    span,
                                });
                                Ty::Var(v)
                            }
                            Err(_) => Ty::Error,
                        }
                    }
                    Literal::Float(sym) => parse_float_suffix(self.arena.resolve(sym))
                        .unwrap_or_else(|| Ty::Var(self.unifier.fresh_float_lit())),
                    Literal::Str(_) => Ty::Str,
                    Literal::Char(_) => Ty::Char,
                    Literal::Bool(_) => Ty::Bool,
                    Literal::None => Ty::option(self.unifier.fresh()),
                };
                self.unify_or_error(&lit_ty, expected, span);
            }
            PatternKind::Ident(_) => {
                if let Some(&def_id) = self.resolved.pattern_resolutions.get(&pat_id) {
                    let info = self.resolved.def(def_id);
                    match info.kind {
                        DefKind::Local => {
                            self.def_raw_types.insert(def_id, expected.clone());
                        }
                        DefKind::Builtin if info.name == "None" => {
                            let opt = Ty::option(self.unifier.fresh());
                            self.unify_or_error(&opt, expected, span);
                        }
                        DefKind::Variant => {
                            let (enum_ty, _, _) = self.instantiate_enum_for_variant(def_id);
                            self.unify_or_error(&enum_ty, expected, span);
                        }
                        _ => {}
                    }
                }
            }
            PatternKind::Tuple(elems) => {
                let elem_vars: Vec<Ty> = (0..elems.len()).map(|_| self.unifier.fresh()).collect();
                let tup_ty = if elem_vars.is_empty() {
                    Ty::Unit
                } else {
                    Ty::Tuple(elem_vars.clone())
                };
                self.unify_or_error(&tup_ty, expected, span);
                for (&ep, et) in elems.iter().zip(elem_vars.iter()) {
                    self.check_pattern(ep, et);
                }
            }
            PatternKind::Variant { path, fields, .. } => {
                self.check_variant_pattern(pat_id, path, fields, expected, span);
            }
            PatternKind::Or(alts) => {
                for &alt in alts {
                    self.check_pattern(alt, expected);
                }
            }
            PatternKind::Range { start, end, .. } => {
                if let Some(s) = *start {
                    let st = self.check_expr(s, Some(expected));
                    self.unify_or_error(&st, expected, self.arena.expr(s).span);
                }
                if let Some(e) = *end {
                    let et = self.check_expr(e, Some(expected));
                    self.unify_or_error(&et, expected, self.arena.expr(e).span);
                }
            }
        }
    }

    pub(super) fn check_variant_pattern(
        &mut self,
        pat_id: PatternId,
        path: &[Symbol],
        fields: &[bag_ast::FieldPattern],
        expected: &Ty,
        span: Span,
    ) {
        let mut resolved_def = self.resolved.pattern_resolutions.get(&pat_id).copied();

        // Disambiguate unqualified variant name against the scrutinee's enum type when needed.
        if resolved_def.is_none() && path.len() == 1 {
            if let Ty::Enum { def_id: edef, .. } = self.unifier.resolve_shallow(expected) {
                if let Some(emeta) = self.enums.get(&edef) {
                    if let Some(v) = emeta.variants.iter().find(|v| v.name_sym == path[0]) {
                        resolved_def = Some(v.def_id);
                    }
                }
            }
        }

        let Some(def_id) = resolved_def else {
            for fp in fields {
                let fresh = self.unifier.fresh();
                self.check_pattern(fp.pattern, &fresh);
            }
            return;
        };

        let info = self.resolved.def(def_id);
        match info.kind {
            DefKind::Builtin => match info.name.as_str() {
                "Some" => {
                    let inner = self.unifier.fresh();
                    self.unify_or_error(&Ty::option(inner.clone()), expected, span);
                    if let Some(fp) = fields.first() {
                        self.check_pattern(fp.pattern, &inner);
                    }
                }
                "None" => {
                    let opt = Ty::option(self.unifier.fresh());
                    self.unify_or_error(&opt, expected, span);
                }
                "Ok" => {
                    let ok = self.unifier.fresh();
                    let err = self.unifier.fresh();
                    self.unify_or_error(&Ty::result(ok.clone(), err), expected, span);
                    if let Some(fp) = fields.first() {
                        self.check_pattern(fp.pattern, &ok);
                    }
                }
                "Err" => {
                    let ok = self.unifier.fresh();
                    let err = self.unifier.fresh();
                    self.unify_or_error(&Ty::result(ok, err.clone()), expected, span);
                    if let Some(fp) = fields.first() {
                        self.check_pattern(fp.pattern, &err);
                    }
                }
                _ => {}
            },
            DefKind::Variant => {
                let (enum_ty, vfields, _) = self.instantiate_enum_for_variant(def_id);
                self.unify_or_error(&enum_ty, expected, span);
                for (i, fp) in fields.iter().enumerate() {
                    let fty = if let Some(nsym) = fp.name {
                        vfields
                            .iter()
                            .find(|(s, _, _)| *s == Some(nsym))
                            .map(|(_, _, t)| t.clone())
                            .unwrap_or(Ty::Error)
                    } else {
                        vfields
                            .get(i)
                            .map(|(_, _, t)| t.clone())
                            .unwrap_or(Ty::Error)
                    };
                    self.check_pattern(fp.pattern, &fty);
                }
            }
            DefKind::Struct => {
                if let Some(smeta) = self.structs.get(&def_id).cloned() {
                    let mut subst = HashMap::new();
                    let mut type_args = Vec::with_capacity(smeta.generics.len());
                    for gp in &smeta.generics {
                        let t = self.unifier.fresh();
                        subst.insert(gp.id, t.clone());
                        type_args.push(t);
                    }
                    let sty = Ty::Struct {
                        def_id,
                        id: smeta.id,
                        name: smeta.name.clone(),
                        args: type_args,
                    };
                    self.unify_or_error(&sty, expected, span);
                    for (i, fp) in fields.iter().enumerate() {
                        let fty = if let Some(nsym) = fp.name {
                            smeta
                                .fields
                                .iter()
                                .find(|f| f.name_sym == nsym)
                                .map(|f| self.unifier.substitute_type_params(&f.ty, &subst))
                                .unwrap_or(Ty::Error)
                        } else {
                            smeta
                                .fields
                                .get(i)
                                .map(|f| self.unifier.substitute_type_params(&f.ty, &subst))
                                .unwrap_or(Ty::Error)
                        };
                        self.check_pattern(fp.pattern, &fty);
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn check_match_exhaustiveness(
        &mut self,
        scrut_ty: &Ty,
        arms: &[MatchArm],
        span: Span,
        is_expr: bool,
    ) {
        let mut has_catchall = false;
        let mut covered_variants: HashSet<String> = HashSet::new();
        let mut covered_bools: HashSet<bool> = HashSet::new();

        for arm in arms {
            // Guarded arms cannot guarantee coverage.
            if arm.guard.is_some() {
                continue;
            }
            self.collect_pattern_coverage(
                arm.pattern,
                &mut has_catchall,
                &mut covered_variants,
                &mut covered_bools,
            );
        }
        if has_catchall {
            return;
        }

        match self.unifier.resolve_shallow(scrut_ty) {
            Ty::Enum { def_id, .. } => {
                if let Some(emeta) = self.enums.get(&def_id) {
                    let missing: Vec<&str> = emeta
                        .variants
                        .iter()
                        .filter(|v| !covered_variants.contains(&v.name))
                        .map(|v| v.name.as_str())
                        .collect();
                    if !missing.is_empty() {
                        self.diags.emit(
                            Diagnostic::error(
                                codes::E0305,
                                format!(
                                    "non-exhaustive `match` on enum `{}`: missing variant(s) {}",
                                    emeta.name,
                                    missing.join(", ")
                                ),
                            )
                            .with_primary_label(span, "non-exhaustive patterns"),
                        );
                    }
                }
            }
            Ty::Option(_) => {
                let mut missing = Vec::new();
                if !covered_variants.contains("Some") {
                    missing.push("Some(_)");
                }
                if !covered_variants.contains("None") {
                    missing.push("None");
                }
                if !missing.is_empty() {
                    self.diags.emit(
                        Diagnostic::error(
                            codes::E0305,
                            format!(
                                "non-exhaustive `match` on optional: missing {}",
                                missing.join(", ")
                            ),
                        )
                        .with_primary_label(span, "non-exhaustive patterns"),
                    );
                }
            }
            Ty::Result { .. } => {
                let mut missing = Vec::new();
                if !covered_variants.contains("Ok") {
                    missing.push("Ok(_)");
                }
                if !covered_variants.contains("Err") {
                    missing.push("Err(_)");
                }
                if !missing.is_empty() {
                    self.diags.emit(
                        Diagnostic::error(
                            codes::E0305,
                            format!(
                                "non-exhaustive `match` on Result: missing {}",
                                missing.join(", ")
                            ),
                        )
                        .with_primary_label(span, "non-exhaustive patterns"),
                    );
                }
            }
            Ty::Bool => {
                if !(covered_bools.contains(&true) && covered_bools.contains(&false)) {
                    self.diags.emit(
                        Diagnostic::error(codes::E0305, "non-exhaustive `match` on `bool`")
                            .with_primary_label(span, "must cover both `true` and `false`"),
                    );
                }
            }
            other if is_expr && !matches!(other, Ty::Error | Ty::Var(_)) => {
                self.diags.emit(
                    Diagnostic::error(
                        codes::E0305,
                        format!(
                            "non-exhaustive `match` expression on `{}` (add a wildcard `_` arm)",
                            other.display_name()
                        ),
                    )
                    .with_primary_label(span, "non-exhaustive patterns"),
                );
            }
            _ => {}
        }
    }

    pub(super) fn collect_pattern_coverage(
        &self,
        pat_id: PatternId,
        has_catchall: &mut bool,
        covered_variants: &mut HashSet<String>,
        covered_bools: &mut HashSet<bool>,
    ) {
        match &self.arena.pattern(pat_id).kind {
            PatternKind::Wildcard => *has_catchall = true,
            PatternKind::Ident(sym) => {
                if let Some(&def_id) = self.resolved.pattern_resolutions.get(&pat_id) {
                    match self.resolved.def(def_id).kind {
                        DefKind::Local => *has_catchall = true,
                        DefKind::Variant | DefKind::Builtin => {
                            covered_variants.insert(self.resolved.def(def_id).name.clone());
                        }
                        _ => {}
                    }
                } else {
                    let name = self.arena.resolve(*sym);
                    if name == "None" {
                        covered_variants.insert("None".to_owned());
                    } else {
                        *has_catchall = true;
                    }
                }
            }
            PatternKind::Literal(Literal::Bool(b)) => {
                covered_bools.insert(*b);
            }
            PatternKind::Literal(Literal::None) => {
                covered_variants.insert("None".to_owned());
            }
            PatternKind::Variant { path, .. } => {
                if let Some(&def_id) = self.resolved.pattern_resolutions.get(&pat_id) {
                    covered_variants.insert(self.resolved.def(def_id).name.clone());
                } else if let Some(&last) = path.last() {
                    covered_variants.insert(self.arena.resolve(last).to_owned());
                }
            }
            PatternKind::Or(alts) => {
                for &alt in alts {
                    self.collect_pattern_coverage(
                        alt,
                        has_catchall,
                        covered_variants,
                        covered_bools,
                    );
                }
            }
            _ => {}
        }
    }

    // Unification Helpers (with `T -> T?` and `T -> SmartPtr(T)` lifting)
}
