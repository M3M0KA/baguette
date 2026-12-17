//! Match-arm, pattern, and pattern-binding lowering.

use super::*;

impl<'a, 'b> FnLowerer<'a, 'b> {
    pub(super) fn lower_match_arm(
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
                        value: BirExpr::new(
                            BirExprKind::Some(Box::new(coerced)),
                            opt_ty,
                            tail_span,
                        ),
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

    pub(super) fn lower_pattern(&mut self, pat_id: PatternId, expected_ty: &BirType) -> BirPattern {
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
                if let BirType::Enum {
                    id, name: ename, ..
                } = expected_ty
                {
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

    pub(super) fn lower_variant_or_struct_pattern(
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
                                s.fields
                                    .iter()
                                    .map(|f| (f.name.clone(), f.ty.clone()))
                                    .collect(),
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
                        .map(|v| {
                            v.fields
                                .iter()
                                .map(|f| (f.name.clone(), f.ty.clone()))
                                .collect()
                        })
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
            (
                names[..names.len() - 1].join("::"),
                names.last().cloned().unwrap_or_default(),
            )
        } else if let BirType::Enum { name, .. } = pat_ty {
            (name.clone(), names.first().cloned().unwrap_or_default())
        } else if let BirType::Struct { id, name, .. } = pat_ty {
            let sfields: Vec<(String, BirType)> = self
                .lowerer
                .bir
                .get_struct(*id)
                .map(|s| {
                    s.fields
                        .iter()
                        .map(|f| (f.name.clone(), f.ty.clone()))
                        .collect()
                })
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
            .map(|v| {
                v.fields
                    .iter()
                    .map(|f| (f.name.clone(), f.ty.clone()))
                    .collect()
            })
            .unwrap_or_default();

        let bir_fields = self.lower_variant_field_patterns(fields, &vfields);
        BirPattern::Variant {
            enum_name,
            variant,
            fields: bir_fields,
        }
    }

    pub(super) fn lower_variant_field_patterns(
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

    pub(super) fn resolve_pattern_type(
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

    pub(super) fn bind_pattern_let(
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
                let def_id = self
                    .lowerer
                    .resolved
                    .pattern_resolutions
                    .get(&pat_id)
                    .copied();
                let ty = self.resolve_pattern_type(pat_id, None, &value.ty);
                let value = coerce_to_expected(value, &ty);
                let lid = self.alloc_local(name.clone(), ty, pat.span);
                if let Some(d) = def_id {
                    self.def_to_local.insert(d, lid);
                }
                self.name_to_local.insert(name, lid);
                out.push(BirStmt::new(BirStmtKind::Let { local: lid, value }, span));
            }
            PatternKind::Wildcard | PatternKind::Error => {
                let lid = self.alloc_temp("discard", value.ty.clone(), span);
                out.push(BirStmt::new(BirStmtKind::Let { local: lid, value }, span));
            }
            PatternKind::Tuple(sub_pats) => {
                let val_ty = value.ty.clone();
                let tmp = self.alloc_temp("tuple", val_ty.clone(), span);
                out.push(BirStmt::new(BirStmtKind::Let { local: tmp, value }, span));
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
                out.push(BirStmt::new(BirStmtKind::Let { local: tmp, value }, span));
                let sfields: Vec<(String, BirType)> = match &val_ty {
                    BirType::Struct { id, .. } => self
                        .lowerer
                        .bir
                        .get_struct(*id)
                        .map(|s| {
                            s.fields
                                .iter()
                                .map(|f| (f.name.clone(), f.ty.clone()))
                                .collect()
                        })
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
                out.push(BirStmt::new(BirStmtKind::Let { local: lid, value }, span));
            }
        }
    }

    pub(super) fn infer_iter_elem_type(&self, pat_id: PatternId, iter_expr: &BirExpr) -> BirType {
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
                } if name == "range" => args.first().map(|a| a.ty.clone()).unwrap_or(BirType::I32),
                _ => BirType::I32,
            },
        }
    }

    pub(super) fn bind_for_pattern(
        &mut self,
        pat_id: PatternId,
        elem_ty: BirType,
        span: Span,
    ) -> (LocalId, Vec<BirStmt>) {
        let pat = self.lowerer.arena.pattern(pat_id).clone();
        match pat.kind {
            PatternKind::Ident(sym) => {
                let name = self.lowerer.arena.resolve(sym).to_owned();
                let def_id = self
                    .lowerer
                    .resolved
                    .pattern_resolutions
                    .get(&pat_id)
                    .copied();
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
}
