//! Call, constructor, and external-path resolution lowering.

use bag_std_registry::StdParamSpec;

use super::*;

/// Everything known about a call expression while selecting its lowering strategy.
struct CallSite<'c> {
    callee_id: ExprId,
    callee_kind: ExprKind,
    type_args: Vec<BirType>,
    args: &'c [CallArg],
    ret_ty: Option<BirType>,
    span: Span,
}

impl CallSite<'_> {
    /// The call's result type, defaulting to `Unit` when type checking recorded none.
    fn ret_or_unit(&self) -> BirType {
        self.ret_ty.clone().unwrap_or(BirType::Unit)
    }

    fn build(&self, callee: BirCallee, args: Vec<BirExpr>, ty: BirType) -> BirExpr {
        BirExpr::new(
            BirExprKind::Call {
                callee,
                type_args: self.type_args.clone(),
                args,
            },
            ty,
            self.span,
        )
    }

    fn enum_init(
        &self,
        enum_id: bag_bir::EnumId,
        enum_name: String,
        variant: String,
    ) -> EnumInitParams<'_> {
        EnumInitParams {
            enum_id,
            enum_name,
            variant,
            type_args: self.type_args.clone(),
            args: self.args,
            ret_ty: self.ret_ty.clone(),
            span: self.span,
        }
    }
}

struct EnumInitParams<'a> {
    enum_id: bag_bir::EnumId,
    enum_name: String,
    variant: String,
    type_args: Vec<BirType>,
    args: &'a [CallArg],
    ret_ty: Option<BirType>,
    span: Span,
}

impl<'a, 'b> FnLowerer<'a, 'b> {
    pub(super) fn lower_call(
        &mut self,
        expr_id: ExprId,
        callee_id: ExprId,
        ast_type_args: &[TypeId],
        args: &[CallArg],
        span: Span,
    ) -> BirExpr {
        let site = CallSite {
            callee_id,
            callee_kind: self.lowerer.arena.expr(callee_id).kind.clone(),
            type_args: self.resolve_call_type_args(expr_id, ast_type_args),
            args,
            ret_ty: self.expr_type(expr_id),
            span,
        };

        self.lower_resolved_method_call(expr_id, &site)
            .or_else(|| self.lower_from_json_call(&site))
            .or_else(|| self.lower_external_registry_call(&site))
            .or_else(|| self.lower_import_chain_call(&site))
            .or_else(|| self.lower_resolved_def_call(&site))
            .or_else(|| self.lower_field_call(&site))
            .or_else(|| self.lower_named_fallback_call(&site))
            .unwrap_or_else(|| self.lower_indirect_call(&site))
    }

    /// Lowers every argument expression in order, without any parameter-specific adjustments.
    fn lower_plain_args(&mut self, args: &[CallArg]) -> Vec<BirExpr> {
        args.iter().map(|a| self.lower_expr(a.value)).collect()
    }

    /// Lowers arguments, marking closures bound to `is_static_closure` parameters as `move`.
    fn lower_args_with_static_closures(
        &mut self,
        args: &[CallArg],
        params: Option<&[StdParamSpec]>,
    ) -> Vec<BirExpr> {
        args.iter()
            .enumerate()
            .map(|(i, a)| {
                let mut expr = self.lower_expr(a.value);
                if params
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
            .collect()
    }

    /// Step 1: `method_resolutions` (handles both instance methods & static methods).
    fn lower_resolved_method_call(
        &mut self,
        expr_id: ExprId,
        site: &CallSite<'_>,
    ) -> Option<BirExpr> {
        let &method_def = self.lowerer.typed.method_resolutions.get(&expr_id)?;
        let ExprKind::Field { object, field } = site.callee_kind else {
            return None;
        };
        let method_name = self.lowerer.arena.resolve(field).to_owned();
        let method_fn_id = self.lowerer.def_to_fn.get(&method_def).copied();
        let method_sig = self.lowerer.typed.fn_sigs.get(&method_def).cloned();

        // Static associated method (no `self` param and object is a type name)?
        let is_static = method_sig.as_ref().is_some_and(|s| s.self_param.is_none())
            || method_fn_id.is_some_and(|fid| self.lowerer.static_method_names.contains_key(&fid));

        let lowered_args =
            self.lower_call_args_for_fn(method_fn_id, method_sig.as_ref(), site.args);
        let call_ret = site
            .ret_ty
            .clone()
            .or_else(|| {
                method_sig
                    .as_ref()
                    .map(|s| self.lowerer.remap_type(&s.ret_ty))
            })
            .unwrap_or(BirType::Unit);

        if is_static {
            if let Some(fid) = method_fn_id {
                let qname = self
                    .lowerer
                    .static_method_names
                    .get(&fid)
                    .cloned()
                    .unwrap_or(method_name);
                return Some(site.build(BirCallee::Fn(fid, qname), lowered_args, call_ret));
            }
        }

        let receiver = self.lower_expr(object);
        let callee = BirCallee::Method {
            receiver: Box::new(receiver),
            name: method_name,
        };
        Some(site.build(callee, lowered_args, call_ret))
    }

    /// Step 1.5: auto-derived JSON static constructor `Type.from_json(s)` on user structs & enums.
    fn lower_from_json_call(&mut self, site: &CallSite<'_>) -> Option<BirExpr> {
        let ExprKind::Field { object, field } = site.callee_kind else {
            return None;
        };
        if self.lowerer.arena.resolve(field) != "from_json" {
            return None;
        }
        let &obj_def = self.lowerer.resolved.expr_resolutions.get(&object)?;
        let odef = self.lowerer.resolved.def(obj_def);
        if !matches!(odef.kind, DefKind::Struct | DefKind::Enum) {
            return None;
        }
        let callee = BirCallee::External(format!("{}::from_json", odef.name));
        let lowered_args = self.lower_plain_args(site.args);
        Some(site.build(callee, lowered_args, site.ret_or_unit()))
    }

    /// Step 1.75: table-driven `StdRegistry` and `import rust.<crate>` external calls
    /// (`std.math.min`, `m.min`, `min`, `Path.new`, `IoError.new`, `rust.serde_json.from_str`, ...).
    fn lower_external_registry_call(&mut self, site: &CallSite<'_>) -> Option<BirExpr> {
        let ext_callee = self.resolve_external_call_path(site.callee_id)?;
        let reg = StdRegistry::global();
        let std_params = reg
            .find_fn_by_rust_path(&ext_callee)
            .map(|f| f.params.as_slice())
            .or_else(|| {
                reg.find_static_method_by_rust_path(&ext_callee)
                    .map(|m| m.params.as_slice())
            });
        let lowered_args = self.lower_args_with_static_closures(site.args, std_params);
        Some(site.build(
            BirCallee::External(ext_callee),
            lowered_args,
            site.ret_or_unit(),
        ))
    }

    /// Step 2: dotted import call (`std.math.min(...)`).
    fn lower_import_chain_call(&mut self, site: &CallSite<'_>) -> Option<BirExpr> {
        let import_segs = self.collect_import_field_chain(site.callee_id)?;
        let lowered_args = self.lower_plain_args(site.args);
        Some(site.build(
            BirCallee::External(import_segs.join("::")),
            lowered_args,
            site.ret_or_unit(),
        ))
    }

    /// Step 3: resolved `callee_id` definition (struct ctor, enum variant ctor, fn, builtin, import).
    fn lower_resolved_def_call(&mut self, site: &CallSite<'_>) -> Option<BirExpr> {
        let &callee_def = self
            .lowerer
            .resolved
            .expr_resolutions
            .get(&site.callee_id)?;
        let def = self.lowerer.resolved.def(callee_def).clone();
        match def.kind {
            DefKind::Struct => {
                let &sid = self.lowerer.def_to_struct.get(&callee_def)?;
                Some(self.lower_struct_init(
                    sid,
                    site.type_args.clone(),
                    site.args,
                    site.ret_ty.clone(),
                    site.span,
                ))
            }
            DefKind::Variant => {
                let (eid, ename, vname) = self.lowerer.def_to_variant.get(&callee_def).cloned()?;
                Some(self.lower_enum_init(site.enum_init(eid, ename, vname)))
            }
            DefKind::Builtin => Some(self.lower_builtin_call(
                &def.name,
                site.type_args.clone(),
                site.args,
                site.ret_ty.clone(),
                site.span,
            )),
            DefKind::Fn | DefKind::Method => {
                let &fid = self.lowerer.def_to_fn.get(&callee_def)?;
                let sig = self.lowerer.typed.fn_sigs.get(&callee_def).cloned();
                let lowered_args = self.lower_call_args_for_fn(Some(fid), sig.as_ref(), site.args);
                let call_ret = site
                    .ret_ty
                    .clone()
                    .or_else(|| sig.as_ref().map(|s| self.lowerer.remap_type(&s.ret_ty)))
                    .unwrap_or(BirType::Unit);
                let call_name = self
                    .lowerer
                    .static_method_names
                    .get(&fid)
                    .cloned()
                    .unwrap_or(def.name);
                Some(site.build(BirCallee::Fn(fid, call_name), lowered_args, call_ret))
            }
            DefKind::Import => {
                let lowered_args = self.lower_plain_args(site.args);
                Some(site.build(
                    BirCallee::External(def.name),
                    lowered_args,
                    site.ret_or_unit(),
                ))
            }
            _ => None,
        }
    }

    /// Step 4: field call (`receiver.method(...)`, `Enum.Variant(...)`, `module.func(...)`).
    fn lower_field_call(&mut self, site: &CallSite<'_>) -> Option<BirExpr> {
        let ExprKind::Field { object, field } = site.callee_kind else {
            return None;
        };
        let field_name = self.lowerer.arena.resolve(field).to_owned();

        // Enum variant constructor `Shape.Circle(r)` or imported-module call?
        if let Some(&obj_def) = self.lowerer.resolved.expr_resolutions.get(&object) {
            let odef = self.lowerer.resolved.def(obj_def).clone();
            if odef.kind == DefKind::Enum {
                if let Some(&eid) = self.lowerer.def_to_enum.get(&obj_def) {
                    return Some(self.lower_enum_init(site.enum_init(eid, odef.name, field_name)));
                }
            } else if odef.kind == DefKind::Import {
                let lowered_args = self.lower_plain_args(site.args);
                let callee = BirCallee::External(format!("{}::{field_name}", odef.name));
                return Some(site.build(callee, lowered_args, site.ret_or_unit()));
            }
        }

        let receiver = self.lower_expr(object);
        let reg = StdRegistry::global();
        let std_method_params = match &receiver.ty {
            BirType::Named { name, .. } => reg.find_method(name, &field_name),
            BirType::Str => reg.find_method("str", &field_name),
            BirType::List(_) => reg.find_method("List", &field_name),
            BirType::Dict { .. } => reg.find_method("Dict", &field_name),
            BirType::Option(_) => reg.find_method("Option", &field_name),
            _ => None,
        }
        .map(|m| m.params.as_slice());
        let lowered_args = self.lower_args_with_static_closures(site.args, std_method_params);
        let callee = BirCallee::Method {
            receiver: Box::new(receiver),
            name: field_name,
        };
        Some(site.build(callee, lowered_args, site.ret_or_unit()))
    }

    /// Step 4b: fallback name resolution on a bare `Ident` or `Path` callee.
    fn lower_named_fallback_call(&mut self, site: &CallSite<'_>) -> Option<BirExpr> {
        match &site.callee_kind {
            ExprKind::Ident(sym) => {
                let name = self.lowerer.arena.resolve(*sym).to_owned();
                if let Some(&sid) = self.lowerer.name_to_struct.get(&name) {
                    return Some(self.lower_struct_init(
                        sid,
                        site.type_args.clone(),
                        site.args,
                        site.ret_ty.clone(),
                        site.span,
                    ));
                }
                if let Some(&fid) = self.lowerer.name_to_fn.get(&name) {
                    let lowered_args = self.lower_call_args_for_fn(Some(fid), None, site.args);
                    return Some(site.build(
                        BirCallee::Fn(fid, name),
                        lowered_args,
                        site.ret_or_unit(),
                    ));
                }
                if is_known_builtin(&name) {
                    return Some(self.lower_builtin_call(
                        &name,
                        site.type_args.clone(),
                        site.args,
                        site.ret_ty.clone(),
                        site.span,
                    ));
                }
                None
            }
            ExprKind::Path(segs) => {
                let names: Vec<String> = segs
                    .iter()
                    .map(|&s| self.lowerer.arena.resolve(s).to_owned())
                    .collect();
                if names.len() != 2 {
                    return None;
                }
                if let Some(&eid) = self.lowerer.name_to_enum.get(&names[0]) {
                    return Some(self.lower_enum_init(site.enum_init(
                        eid,
                        names[0].clone(),
                        names[1].clone(),
                    )));
                }
                let lowered_args = self.lower_plain_args(site.args);
                Some(site.build(
                    BirCallee::External(names.join("::")),
                    lowered_args,
                    site.ret_or_unit(),
                ))
            }
            _ => None,
        }
    }

    /// Step 5: indirect call through a value expression.
    fn lower_indirect_call(&mut self, site: &CallSite<'_>) -> BirExpr {
        let target = self.lower_expr(site.callee_id);
        let lowered_args = self.lower_plain_args(site.args);
        let call_ret = site.ret_ty.clone().unwrap_or_else(|| match &target.ty {
            BirType::FnPtr { ret, .. } => ret.as_ref().clone(),
            _ => BirType::Unit,
        });
        site.build(BirCallee::Value(Box::new(target)), lowered_args, call_ret)
    }

    pub(super) fn lower_builtin_call(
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
                let inner = lowered_args
                    .into_iter()
                    .next()
                    .expect("expected single argument");
                let ty = ret_ty.unwrap_or_else(|| BirType::option(inner.ty.clone()));
                BirExpr::new(BirExprKind::Some(Box::new(inner)), ty, span)
            }
            "Ok" if lowered_args.len() == 1 => {
                let inner = lowered_args
                    .into_iter()
                    .next()
                    .expect("expected single argument");
                let ty = ret_ty.unwrap_or_else(|| {
                    BirType::result(
                        inner.ty.clone(),
                        self.err_ty.clone().unwrap_or(BirType::Unit),
                    )
                });
                BirExpr::new(BirExprKind::Ok(Box::new(inner)), ty, span)
            }
            "Err" if lowered_args.len() == 1 => {
                let inner = lowered_args
                    .into_iter()
                    .next()
                    .expect("expected single argument");
                let ty = ret_ty
                    .unwrap_or_else(|| BirType::result(self.ret_ty.clone(), inner.ty.clone()));
                BirExpr::new(BirExprKind::Err(Box::new(inner)), ty, span)
            }
            "box" if lowered_args.len() == 1 => {
                let inner = lowered_args
                    .into_iter()
                    .next()
                    .expect("expected single argument");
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
                let inner = lowered_args
                    .into_iter()
                    .next()
                    .expect("expected single argument");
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

    pub(super) fn lower_struct_init(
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
                    s.fields
                        .iter()
                        .map(|f| (f.name.clone(), f.ty.clone()))
                        .collect(),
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

    fn lower_enum_init(&mut self, params: EnumInitParams) -> BirExpr {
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
            .map(|v| {
                v.fields
                    .iter()
                    .map(|f| (f.name.clone(), f.ty.clone()))
                    .collect()
            })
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

    pub(super) fn collect_expr_def_chain(&self, expr_id: ExprId) -> Option<(DefId, Vec<String>)> {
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

    pub(super) fn resolve_external_value_path(&self, expr_id: ExprId) -> Option<String> {
        let (root_def, segs) = self.collect_expr_def_chain(expr_id)?;
        let reg = StdRegistry::global();
        let target = self.lowerer.resolved.import_targets.get(&root_def)?;
        match target {
            ImportTarget::StdRoot if segs.len() == 2 => reg
                .find_const(&segs[0], &segs[1])
                .map(|c| c.rust_path.clone()),
            ImportTarget::StdModule { module } if segs.len() == 1 => reg
                .find_const(module, &segs[0])
                .map(|c| c.rust_path.clone()),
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

    pub(super) fn resolve_external_call_path(&self, callee_id: ExprId) -> Option<String> {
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

    pub(super) fn collect_import_field_chain(&self, expr_id: ExprId) -> Option<Vec<String>> {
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

    pub(super) fn lower_call_args_for_fn(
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

    pub(super) fn resolve_call_type_args(
        &self,
        expr_id: ExprId,
        ast_type_args: &[TypeId],
    ) -> Vec<BirType> {
        if let Some(targs) = self.lowerer.typed.call_type_args.get(&expr_id) {
            return targs.iter().map(|t| self.lowerer.remap_type(t)).collect();
        }
        ast_type_args
            .iter()
            .map(|&t| self.lowerer.lower_type(t, self.self_ty.as_ref()))
            .collect()
    }
}
