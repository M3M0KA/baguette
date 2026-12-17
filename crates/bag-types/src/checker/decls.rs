use super::*;

impl<'a> TypeChecker<'a> {
    // Phase 1: Collect Type & Function Headers

    pub(super) fn collect_type_headers(&mut self) {
        for &item_id in &self.module.items {
            match &self.arena.item(item_id).kind {
                ItemKind::Struct(decl) => {
                    let Some(&def_id) = self.resolved.item_defs.get(&item_id) else {
                        continue;
                    };
                    let id = StructId(self.next_struct_id);
                    self.next_struct_id += 1;
                    let generics = self.collect_generic_params(&decl.generics, Some(def_id), 0);
                    self.structs.insert(
                        def_id,
                        StructMeta {
                            id,
                            name: self.arena.resolve(decl.name).to_owned(),
                            is_pub: decl.vis.is_pub(),
                            generics,
                            fields: Vec::new(),
                            methods: Vec::new(),
                        },
                    );
                    self.struct_order.push(def_id);
                }
                ItemKind::Enum(decl) => {
                    let Some(&def_id) = self.resolved.item_defs.get(&item_id) else {
                        continue;
                    };
                    let id = EnumId(self.next_enum_id);
                    self.next_enum_id += 1;
                    let generics = self.collect_generic_params(&decl.generics, Some(def_id), 0);
                    self.enums.insert(
                        def_id,
                        EnumMeta {
                            id,
                            name: self.arena.resolve(decl.name).to_owned(),
                            is_pub: decl.vis.is_pub(),
                            generics,
                            variants: Vec::new(),
                            methods: Vec::new(),
                        },
                    );
                    self.enum_order.push(def_id);
                }
                ItemKind::Protocol(decl) => {
                    let Some(&def_id) = self.resolved.item_defs.get(&item_id) else {
                        continue;
                    };
                    let generics = self.collect_generic_params(&decl.generics, Some(def_id), 0);
                    self.protocols.insert(
                        def_id,
                        ProtocolMeta {
                            def_id,
                            name: self.arena.resolve(decl.name).to_owned(),
                            is_pub: decl.vis.is_pub(),
                            generics,
                            super_traits: Vec::new(),
                            methods: Vec::new(),
                        },
                    );
                    self.protocol_order.push(def_id);
                }
                ItemKind::TypeAlias(decl) => {
                    if let Some(&def_id) = self.resolved.item_defs.get(&item_id) {
                        let generics = self.collect_generic_params(&decl.generics, Some(def_id), 0);
                        self.type_aliases.insert(
                            def_id,
                            TypeAliasMeta {
                                generics,
                                target: Ty::Unit,
                            },
                        );
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn collect_generic_params(
        &mut self,
        params: &[AstGenericParam],
        owner: Option<DefId>,
        start_idx: u32,
    ) -> Vec<GenericParamMeta> {
        let mut out = Vec::with_capacity(params.len());
        for (i, gp) in params.iter().enumerate() {
            let tp_id = TypeParamId(start_idx + i as u32);
            let name = self.arena.resolve(gp.name).to_owned();
            let def_id = self
                .find_decl_def(gp.span, DefKind::TypeParam, owner, Some(gp.name))
                .unwrap_or(DefId(u32::MAX));
            if def_id.0 != u32::MAX {
                self.type_params.insert(def_id, (tp_id, name.clone()));
            }
            out.push(GenericParamMeta {
                id: tp_id,
                name,
                bounds: Vec::new(),
            });
        }
        out
    }

    pub(super) fn resolve_generic_bounds(
        &mut self,
        ast_params: &[AstGenericParam],
        metas: &mut [GenericParamMeta],
    ) {
        for (gp, meta) in ast_params.iter().zip(metas.iter_mut()) {
            let mut bounds = Vec::new();
            for &bound_ty in &gp.bounds {
                if let Some(tb) = self.lower_type_to_trait_bound(bound_ty) {
                    bounds.push(tb);
                }
            }
            self.type_param_bounds.insert(meta.id, bounds.clone());
            meta.bounds = bounds;
        }
    }

    pub(super) fn populate_type_bodies_and_fn_headers(&mut self) {
        // First resolve type aliases so structs/enums/fns can refer to them.
        for &item_id in &self.module.items {
            if let ItemKind::TypeAlias(decl) = &self.arena.item(item_id).kind {
                if let Some(&def_id) = self.resolved.item_defs.get(&item_id) {
                    let target = self.resolve_ast_type(decl.ty, None);
                    if let Some(meta) = self.type_aliases.get_mut(&def_id) {
                        meta.target = target.clone();
                    }
                    self.def_raw_types.insert(def_id, target);
                }
            }
        }

        // Now populate struct fields/methods, enum variants/methods, protocol methods, impls, fns.
        for &item_id in &self.module.items {
            match &self.arena.item(item_id).kind {
                ItemKind::Struct(decl) => self.populate_struct(item_id, decl),
                ItemKind::Enum(decl) => self.populate_enum(item_id, decl),
                ItemKind::Protocol(decl) => self.populate_protocol(item_id, decl),
                ItemKind::Impl(decl) => self.populate_impl(item_id, decl),
                ItemKind::Fn(decl) => {
                    if let Some(&def_id) = self.resolved.item_defs.get(&item_id) {
                        self.register_fn(
                            def_id,
                            decl,
                            FnSource::TopItem(item_id),
                            None,
                            Vec::new(),
                            None,
                        );
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn make_self_ty_for_struct(&self, def_id: DefId) -> Ty {
        let s = &self.structs[&def_id];
        let args = s
            .generics
            .iter()
            .map(|g| Ty::TypeParam {
                id: g.id,
                name: g.name.clone(),
            })
            .collect();
        Ty::Struct {
            def_id,
            id: s.id,
            name: s.name.clone(),
            args,
        }
    }

    pub(super) fn make_self_ty_for_enum(&self, def_id: DefId) -> Ty {
        let e = &self.enums[&def_id];
        let args = e
            .generics
            .iter()
            .map(|g| Ty::TypeParam {
                id: g.id,
                name: g.name.clone(),
            })
            .collect();
        Ty::Enum {
            def_id,
            id: e.id,
            name: e.name.clone(),
            args,
        }
    }

    pub(super) fn populate_struct(&mut self, item_id: ItemId, decl: &StructDecl) {
        let Some(&def_id) = self.resolved.item_defs.get(&item_id) else {
            return;
        };
        let mut generics = self.structs[&def_id].generics.clone();
        self.resolve_generic_bounds(&decl.generics, &mut generics);
        self.structs
            .get_mut(&def_id)
            .expect("invariant: struct meta registered by collect_type_headers")
            .generics = generics.clone();

        let self_ty = self.make_self_ty_for_struct(def_id);

        for &proto_ty in &decl.protocols {
            if let Some(tb) = self.lower_type_to_trait_bound(proto_ty) {
                self.struct_protocols
                    .entry(def_id)
                    .or_default()
                    .push(tb.trait_name);
            }
        }

        let mut fields = Vec::with_capacity(decl.fields.len());
        for f in &decl.fields {
            let fdef = self
                .find_decl_def(f.span, DefKind::Field, Some(def_id), Some(f.name))
                .unwrap_or(DefId(u32::MAX));
            let fty = match f.ty {
                Some(ty_id) => self.resolve_ast_type(ty_id, Some(&self_ty)),
                None => self.unifier.fresh(),
            };
            if fdef.0 != u32::MAX {
                self.def_raw_types.insert(fdef, fty.clone());
            }
            fields.push(StructFieldMeta {
                def_id: fdef,
                name_sym: f.name,
                name: self.arena.resolve(f.name).to_owned(),
                ty: fty,
                has_default: f.default.is_some(),
                is_pub: f.vis.is_pub(),
                span: f.span,
            });
        }
        self.structs
            .get_mut(&def_id)
            .expect("invariant: struct meta registered by collect_type_headers")
            .fields = fields;

        let mut method_ids = Vec::with_capacity(decl.methods.len());
        for (idx, m) in decl.methods.iter().enumerate() {
            if let Some(mdef) =
                self.find_decl_def(m.span, DefKind::Method, Some(def_id), Some(m.name))
            {
                self.register_fn(
                    mdef,
                    m,
                    FnSource::StructMethod(item_id, idx),
                    Some(def_id),
                    generics.clone(),
                    Some(self_ty.clone()),
                );
                self.methods_by_owner.insert((def_id, m.name), mdef);
                self.methods_by_name.entry(m.name).or_default().push(mdef);
                method_ids.push(mdef);
            }
        }
        self.structs
            .get_mut(&def_id)
            .expect("invariant: struct meta registered by collect_type_headers")
            .methods = method_ids;
    }

    pub(super) fn populate_enum(&mut self, item_id: ItemId, decl: &EnumDecl) {
        let Some(&def_id) = self.resolved.item_defs.get(&item_id) else {
            return;
        };
        let mut generics = self.enums[&def_id].generics.clone();
        self.resolve_generic_bounds(&decl.generics, &mut generics);
        self.enums
            .get_mut(&def_id)
            .expect("invariant: enum meta registered by collect_type_headers")
            .generics = generics.clone();

        let self_ty = self.make_self_ty_for_enum(def_id);

        let mut variants = Vec::with_capacity(decl.variants.len());
        for (vidx, v) in decl.variants.iter().enumerate() {
            let vdef = self
                .find_decl_def(v.span, DefKind::Variant, Some(def_id), Some(v.name))
                .unwrap_or(DefId(u32::MAX));
            let vfields = self.resolve_variant_fields(v, Some(&self_ty));
            if vdef.0 != u32::MAX {
                self.variants.insert(vdef, (def_id, vidx));
            }
            variants.push(VariantMeta {
                def_id: vdef,
                name_sym: v.name,
                name: self.arena.resolve(v.name).to_owned(),
                fields: vfields,
            });
        }
        self.enums
            .get_mut(&def_id)
            .expect("invariant: enum meta registered by collect_type_headers")
            .variants = variants;

        let mut method_ids = Vec::with_capacity(decl.methods.len());
        for (idx, m) in decl.methods.iter().enumerate() {
            if let Some(mdef) =
                self.find_decl_def(m.span, DefKind::Method, Some(def_id), Some(m.name))
            {
                self.register_fn(
                    mdef,
                    m,
                    FnSource::EnumMethod(item_id, idx),
                    Some(def_id),
                    generics.clone(),
                    Some(self_ty.clone()),
                );
                self.methods_by_owner.insert((def_id, m.name), mdef);
                self.methods_by_name.entry(m.name).or_default().push(mdef);
                method_ids.push(mdef);
            }
        }
        self.enums
            .get_mut(&def_id)
            .expect("invariant: enum meta registered by collect_type_headers")
            .methods = method_ids;
    }

    pub(super) fn resolve_variant_fields(
        &mut self,
        v: &VariantDecl,
        self_ty: Option<&Ty>,
    ) -> Vec<(Option<Symbol>, String, Ty)> {
        match &v.fields {
            VariantFields::Unit => Vec::new(),
            VariantFields::Tuple(fs) => fs
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    let name = f
                        .name
                        .map(|s| self.arena.resolve(s).to_owned())
                        .unwrap_or_else(|| format!("_{i}"));
                    let ty = self.resolve_ast_type(f.ty, self_ty);
                    (f.name, name, ty)
                })
                .collect(),
            VariantFields::Struct(fs) => fs
                .iter()
                .map(|f| {
                    let name = self.arena.resolve(f.name).to_owned();
                    let ty = match f.ty {
                        Some(tid) => self.resolve_ast_type(tid, self_ty),
                        None => self.unifier.fresh(),
                    };
                    (Some(f.name), name, ty)
                })
                .collect(),
        }
    }

    pub(super) fn populate_protocol(&mut self, item_id: ItemId, decl: &ProtocolDecl) {
        let Some(&def_id) = self.resolved.item_defs.get(&item_id) else {
            return;
        };
        let mut generics = self.protocols[&def_id].generics.clone();
        self.resolve_generic_bounds(&decl.generics, &mut generics);

        let mut super_traits = Vec::new();
        for &sup in &decl.super_protocols {
            if let Some(tb) = self.lower_type_to_trait_bound(sup) {
                super_traits.push(tb);
            }
        }

        let self_ty = Ty::TypeParam {
            id: TypeParamId(u32::MAX - 1),
            name: "Self".to_owned(),
        };

        let mut method_ids = Vec::with_capacity(decl.methods.len());
        for (idx, m) in decl.methods.iter().enumerate() {
            if let Some(mdef) =
                self.find_decl_def(m.span, DefKind::Method, Some(def_id), Some(m.name))
            {
                self.register_fn(
                    mdef,
                    m,
                    FnSource::ProtocolMethod(item_id, idx),
                    Some(def_id),
                    generics.clone(),
                    Some(self_ty.clone()),
                );
                self.methods_by_owner.insert((def_id, m.name), mdef);
                method_ids.push(mdef);
            }
        }

        let meta = self
            .protocols
            .get_mut(&def_id)
            .expect("invariant: protocol meta registered by collect_type_headers");
        meta.generics = generics;
        meta.super_traits = super_traits;
        meta.methods = method_ids;
    }

    pub(super) fn populate_impl(&mut self, item_id: ItemId, decl: &ImplDecl) {
        let mut impl_generics = self.collect_generic_params(&decl.generics, None, 0);
        self.resolve_generic_bounds(&decl.generics, &mut impl_generics);

        let target_ty = self.resolve_ast_type(decl.target, None);
        let owner_def = match &target_ty {
            Ty::Struct { def_id, .. } | Ty::Enum { def_id, .. } => Some(*def_id),
            _ => self.resolved.type_resolutions.get(&decl.target).copied(),
        };

        if let (Some(owner), Some(proto_ty)) = (owner_def, decl.protocol) {
            if let Some(tb) = self.lower_type_to_trait_bound(proto_ty) {
                self.struct_protocols
                    .entry(owner)
                    .or_default()
                    .push(tb.trait_name);
            }
        }

        for (idx, m) in decl.methods.iter().enumerate() {
            if let Some(mdef) = self.find_decl_def(m.span, DefKind::Method, owner_def, Some(m.name))
            {
                self.register_fn(
                    mdef,
                    m,
                    FnSource::ImplMethod(item_id, idx),
                    owner_def,
                    impl_generics.clone(),
                    Some(target_ty.clone()),
                );
                if let Some(owner) = owner_def {
                    self.methods_by_owner.insert((owner, m.name), mdef);
                    if let Some(s) = self.structs.get_mut(&owner) {
                        if !s.methods.contains(&mdef) {
                            s.methods.push(mdef);
                        }
                    } else if let Some(e) = self.enums.get_mut(&owner) {
                        if !e.methods.contains(&mdef) {
                            e.methods.push(mdef);
                        }
                    }
                }
                self.methods_by_name.entry(m.name).or_default().push(mdef);
            }
        }
    }

    pub(super) fn register_fn(
        &mut self,
        def_id: DefId,
        decl: &FnDecl,
        source: FnSource,
        _owner_type: Option<DefId>,
        owner_generics: Vec<GenericParamMeta>,
        self_ty: Option<Ty>,
    ) {
        let start_idx = owner_generics.len() as u32;
        let mut explicit_generics =
            self.collect_generic_params(&decl.generics, Some(def_id), start_idx);
        self.resolve_generic_bounds(&decl.generics, &mut explicit_generics);

        let self_param = if let Some(sp) = decl.self_param {
            let sp_def = self
                .find_decl_def(sp.span, DefKind::SelfParam, Some(def_id), None)
                .unwrap_or(DefId(u32::MAX));
            let rty = self_ty.clone().unwrap_or(Ty::Error);
            if sp_def.0 != u32::MAX {
                self.def_raw_types.insert(sp_def, rty.clone());
            }
            Some((sp_def, rty))
        } else {
            None
        };

        let mut params = Vec::with_capacity(decl.params.len());
        for p in &decl.params {
            let pdef = self
                .find_decl_def(p.span, DefKind::Param, Some(def_id), Some(p.name))
                .unwrap_or(DefId(u32::MAX));
            let pty = match p.ty {
                Some(tid) => self.resolve_ast_type(tid, self_ty.as_ref()),
                None => self.unifier.fresh(),
            };
            if pdef.0 != u32::MAX {
                self.def_raw_types.insert(pdef, pty.clone());
            }
            params.push(ParamMeta {
                def_id: pdef,
                name_sym: p.name,
                name: self.arena.resolve(p.name).to_owned(),
                ty: pty,
                has_default: p.default.is_some(),
                span: p.span,
            });
        }

        let ret_ty = match decl.ret_ty {
            Some(tid) => self.resolve_ast_type(tid, self_ty.as_ref()),
            None => {
                // Protocol method without body and without explicit return type defaults to `()`.
                if decl.body.is_none() {
                    Ty::Unit
                } else {
                    self.unifier.fresh()
                }
            }
        };

        let err_ty = decl
            .raises_ty
            .map(|tid| self.resolve_ast_type(tid, self_ty.as_ref()));

        self.fns.insert(
            def_id,
            FnMeta {
                name: self.arena.resolve(decl.name).to_owned(),
                is_pub: decl.vis.is_pub(),
                is_async: decl.is_async,
                span: decl.span,
                source,
                owner_generics,
                explicit_generics,
                inferred_generics: Vec::new(),
                self_param,
                params,
                ret_ty,
                has_explicit_ret: decl.ret_ty.is_some(),
                err_ty,
                quantified_vars: Vec::new(),
                deferred: Vec::new(),
                call_instantiations: Vec::new(),
                body_checked: false,
            },
        );
        self.fn_order.push(def_id);
    }

    // Type Annotation Lowering (AST `TypeId` -> `Ty`)

    pub(super) fn resolve_current_ast_type(&mut self, ty_id: TypeId) -> Ty {
        let self_ty = self.current_self_ty.clone();
        self.resolve_ast_type(ty_id, self_ty.as_ref())
    }

    pub(super) fn resolve_ast_type(&mut self, ty_id: TypeId, self_ty: Option<&Ty>) -> Ty {
        let ty_expr = self.arena.ty(ty_id);
        match &ty_expr.kind {
            TypeKind::Named { path, args } => {
                let lowered_args: Vec<Ty> = args
                    .iter()
                    .map(|&a| self.resolve_ast_type(a, self_ty))
                    .collect();

                if let Some(&def_id) = self.resolved.type_resolutions.get(&ty_id) {
                    let info = self.resolved.def(def_id);
                    match info.kind {
                        DefKind::Builtin => {
                            return self.resolve_builtin_type(&info.name, lowered_args);
                        }
                        DefKind::Struct => {
                            if let Some(s) = self.structs.get(&def_id) {
                                let expected = s.generics.len();
                                let final_args = if lowered_args.len() == expected {
                                    lowered_args
                                } else {
                                    (0..expected).map(|_| self.unifier.fresh()).collect()
                                };
                                return Ty::Struct {
                                    def_id,
                                    id: s.id,
                                    name: s.name.clone(),
                                    args: final_args,
                                };
                            }
                        }
                        DefKind::Enum => {
                            if let Some(e) = self.enums.get(&def_id) {
                                let expected = e.generics.len();
                                let final_args = if lowered_args.len() == expected {
                                    lowered_args
                                } else {
                                    (0..expected).map(|_| self.unifier.fresh()).collect()
                                };
                                return Ty::Enum {
                                    def_id,
                                    id: e.id,
                                    name: e.name.clone(),
                                    args: final_args,
                                };
                            }
                        }
                        DefKind::TypeParam => {
                            if let Some((tp_id, name)) = self.type_params.get(&def_id) {
                                return Ty::TypeParam {
                                    id: *tp_id,
                                    name: name.clone(),
                                };
                            }
                        }
                        DefKind::TypeAlias => {
                            if let Some(alias) = self.type_aliases.get(&def_id).cloned() {
                                if alias.generics.is_empty() {
                                    return alias.target;
                                }
                                let mut subst = HashMap::new();
                                for (gp, arg) in alias.generics.iter().zip(lowered_args) {
                                    subst.insert(gp.id, arg);
                                }
                                return self.unifier.substitute_type_params(&alias.target, &subst);
                            }
                        }
                        DefKind::Protocol => {
                            let full = path
                                .iter()
                                .map(|&s| self.arena.resolve(s))
                                .collect::<Vec<_>>()
                                .join("::");
                            return Ty::Opaque(full);
                        }
                        DefKind::Import => {
                            if let Some(named_ty) =
                                self.resolve_imported_type(def_id, path, &lowered_args)
                            {
                                return named_ty;
                            }
                            let full = path
                                .iter()
                                .map(|&s| self.arena.resolve(s))
                                .collect::<Vec<_>>()
                                .join("::");
                            return Ty::Opaque(full);
                        }
                        _ => {}
                    }
                }

                // Fallback by name for primitives if unresolved.
                if path.len() == 1 {
                    let name = self.arena.resolve(path[0]);
                    let b = self.resolve_builtin_type(name, lowered_args);
                    if !matches!(b, Ty::Opaque(_)) {
                        return b;
                    }
                }
                Ty::Error
            }
            TypeKind::Optional(inner) => Ty::option(self.resolve_ast_type(*inner, self_ty)),
            TypeKind::List(inner) => Ty::list(self.resolve_ast_type(*inner, self_ty)),
            TypeKind::Dict { key, value } => Ty::dict(
                self.resolve_ast_type(*key, self_ty),
                self.resolve_ast_type(*value, self_ty),
            ),
            TypeKind::Tuple(elems) => {
                if elems.is_empty() {
                    Ty::Unit
                } else {
                    Ty::Tuple(
                        elems
                            .iter()
                            .map(|&e| self.resolve_ast_type(e, self_ty))
                            .collect(),
                    )
                }
            }
            TypeKind::Fn {
                params,
                ret,
                raises,
            } => {
                let ps = params
                    .iter()
                    .map(|&p| self.resolve_ast_type(p, self_ty))
                    .collect();
                let r = ret
                    .map(|rt| self.resolve_ast_type(rt, self_ty))
                    .unwrap_or(Ty::Unit);
                let e = raises.map(|et| Box::new(self.resolve_ast_type(et, self_ty)));
                Ty::FnPtr {
                    params: ps,
                    ret: Box::new(r),
                    err: e,
                }
            }
            TypeKind::Box(inner) => {
                Ty::smart_ptr(SmartPtrKind::Box, self.resolve_ast_type(*inner, self_ty))
            }
            TypeKind::Shared(inner) => {
                Ty::smart_ptr(SmartPtrKind::Rc, self.resolve_ast_type(*inner, self_ty))
            }
            TypeKind::Unit => Ty::Unit,
            TypeKind::SelfType => self_ty.cloned().unwrap_or(Ty::Error),
            TypeKind::Infer => self.unifier.fresh(),
            TypeKind::Error => Ty::Error,
        }
    }

    pub(super) fn resolve_builtin_type(&mut self, name: &str, args: Vec<Ty>) -> Ty {
        let mut args_iter = args.into_iter();
        let mut next_arg = || args_iter.next().unwrap_or_else(|| self.unifier.fresh());
        match name {
            "int" | "i32" => Ty::I32,
            "i8" => Ty::I8,
            "i16" => Ty::I16,
            "i64" => Ty::I64,
            "isize" => Ty::Isize,
            "u8" => Ty::U8,
            "u16" => Ty::U16,
            "u32" => Ty::U32,
            "u64" => Ty::U64,
            "usize" => Ty::Usize,
            "f32" => Ty::F32,
            "f64" | "float" => Ty::F64,
            "bool" => Ty::Bool,
            "char" => Ty::Char,
            "str" | "String" => Ty::Str,
            "Option" => Ty::option(next_arg()),
            "Result" => Ty::result(next_arg(), next_arg()),
            "list" | "List" | "Vec" => Ty::list(next_arg()),
            "dict" | "Dict" | "HashMap" => Ty::dict(next_arg(), next_arg()),
            "Box" => Ty::smart_ptr(SmartPtrKind::Box, next_arg()),
            "Rc" => Ty::smart_ptr(SmartPtrKind::Rc, next_arg()),
            "Arc" => Ty::smart_ptr(SmartPtrKind::Arc, next_arg()),
            "Future" => Ty::future(next_arg()),
            other => {
                if let Some(spec) = StdRegistry::global().find_type(other) {
                    let expected = spec.type_params.len();
                    // Arity mismatch: discard the supplied args and use fresh vars instead.
                    let final_args: Vec<Ty> = if args_iter.len() == expected {
                        args_iter.collect()
                    } else {
                        (0..expected).map(|_| self.unifier.fresh()).collect()
                    };
                    Ty::Named {
                        name: spec.name.clone(),
                        args: final_args,
                    }
                } else {
                    Ty::Opaque(other.to_owned())
                }
            }
        }
    }

    pub(super) fn resolve_imported_type(
        &mut self,
        def_id: DefId,
        path: &[Symbol],
        lowered_args: &[Ty],
    ) -> Option<Ty> {
        let reg = StdRegistry::global();
        let target = self.resolved.import_targets.get(&def_id)?;
        let segs: Vec<&str> = path.iter().map(|&s| self.arena.resolve(s)).collect();
        let spec = match target {
            ImportTarget::StdItem { module, item } if segs.len() == 1 => {
                reg.find_type_in_module(module, item)
            }
            ImportTarget::StdModule { module } if segs.len() == 2 => {
                reg.find_type_in_module(module, segs[1])
            }
            ImportTarget::StdRoot if segs.len() == 3 => reg.find_type_in_module(segs[1], segs[2]),
            _ => None,
        }?;
        if matches!(
            spec.name.as_str(),
            "str" | "List" | "list" | "Dict" | "dict" | "Option" | "Result"
        ) {
            return None;
        }
        let expected = spec.type_params.len();
        let final_args = if lowered_args.len() == expected {
            lowered_args.to_vec()
        } else {
            (0..expected).map(|_| self.unifier.fresh()).collect()
        };
        Some(Ty::Named {
            name: spec.name.clone(),
            args: final_args,
        })
    }

    pub(super) fn lower_type_to_trait_bound(&mut self, ty_id: TypeId) -> Option<TraitBound> {
        match &self.arena.ty(ty_id).kind {
            TypeKind::Named { path, args } => {
                let trait_name = path
                    .iter()
                    .map(|&s| self.arena.resolve(s))
                    .collect::<Vec<_>>()
                    .join("::");
                let type_args = args
                    .iter()
                    .map(|&a| {
                        let t = self.resolve_ast_type(a, None);
                        self.unifier.lower_to_bir(&t)
                    })
                    .collect();
                Some(TraitBound {
                    trait_name,
                    type_args,
                })
            }
            _ => None,
        }
    }

    // Phase 2: Consts & Struct Field Defaults

    pub(super) fn check_consts_and_field_defaults(&mut self) {
        for &item_id in &self.module.items {
            match &self.arena.item(item_id).kind {
                ItemKind::Const(decl) => self.check_const_decl(item_id, decl),
                ItemKind::Struct(decl) => {
                    if let Some(&sdef) = self.resolved.item_defs.get(&item_id) {
                        for (idx, f) in decl.fields.iter().enumerate() {
                            if let Some(def_expr) = f.default {
                                let field_ty = self.structs[&sdef].fields[idx].ty.clone();
                                let val_ty = self.check_expr(def_expr, Some(&field_ty));
                                self.check_assignable(&val_ty, &field_ty, f.span);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn check_const_decl(&mut self, item_id: ItemId, decl: &ConstDecl) {
        let Some(&def_id) = self.resolved.item_defs.get(&item_id) else {
            return;
        };
        let expected = decl.ty.map(|tid| self.resolve_ast_type(tid, None));
        let val_ty = self.check_expr(decl.value, expected.as_ref());
        let final_ty = if let Some(exp) = expected {
            self.check_assignable(&val_ty, &exp, decl.span);
            exp
        } else {
            val_ty
        };
        self.def_raw_types.insert(def_id, final_ty);
    }
}
