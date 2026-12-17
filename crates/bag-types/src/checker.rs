//! Bidirectional static type checker with Tarjan SCC inference, automatic generalization with
//! inferred trait bounds, `T?`/`raises` checking, automatic derives, `L0003`, and `.bagi` export.

use std::collections::{BTreeSet, HashMap, HashSet};

use bag_ast::{
    AstArena, AugAssignOp, BinaryOp, Block, CallArg, CompClause, ConstDecl, EnumDecl, ExceptClause,
    ExprId, ExprKind, FStringSegment, FnDecl, GenericParam as AstGenericParam, ImplDecl, ItemId,
    ItemKind, Literal, MatchArm, Module, Param, PatternId, PatternKind, ProtocolDecl, StmtId,
    StmtKind, StructDecl, Symbol, TypeId, TypeKind, UnaryOp, VariantDecl, VariantFields,
};
use bag_bir::{
    BagiEnum, BagiFn, BagiInterface, BagiProtocol, BagiStruct, BirType, BorrowMode, DeriveKind,
    EnumId, GenericParam, SmartPtrKind, StructId, TraitBound, TypeParamId,
};
use bag_diag::{codes, Diagnostic, DiagnosticBag, LintKind};
use bag_resolve::{DefId, DefKind, ImportTarget, ResolvedModule};
use bag_span::Span;
use bag_std_registry::{StdFnSpec, StdMethodSpec, StdOpKind, StdOpSpec, StdRegistry};

use crate::infer::{
    concrete_satisfies_trait, int_fits_type, parse_float_suffix, parse_int_literal, Constraint,
    DeferredConstraint, PendingIntLit, Ty, TyVarId, Unifier, VarKind,
};
use crate::scc::{collect_fn_callees, compute_sccs};
use crate::{EnumTypeInfo, FieldTypeInfo, FnSig, StructTypeInfo, TypedModule, VariantTypeInfo};

type VariantFieldList = Vec<(Option<Symbol>, String, Ty)>;

/// Locates a `FnDecl` inside the AST without cloning it.
#[derive(Copy, Clone, Debug)]
enum FnSource {
    TopItem(ItemId),
    NestedItem(ItemId),
    StructMethod(ItemId, usize),
    EnumMethod(ItemId, usize),
    ProtocolMethod(ItemId, usize),
    ImplMethod(ItemId, usize),
}

#[derive(Clone, Debug)]
struct GenericParamMeta {
    id: TypeParamId,
    name: String,
    bounds: Vec<TraitBound>,
}

#[derive(Clone, Debug)]
struct StructFieldMeta {
    def_id: DefId,
    name_sym: Symbol,
    name: String,
    ty: Ty,
    has_default: bool,
    is_pub: bool,
    span: Span,
}

#[derive(Clone, Debug)]
struct StructMeta {
    id: StructId,
    name: String,
    is_pub: bool,
    generics: Vec<GenericParamMeta>,
    fields: Vec<StructFieldMeta>,
    methods: Vec<DefId>,
}

#[derive(Clone, Debug)]
struct VariantMeta {
    def_id: DefId,
    name_sym: Symbol,
    name: String,
    fields: Vec<(Option<Symbol>, String, Ty)>,
}

#[derive(Clone, Debug)]
struct EnumMeta {
    id: EnumId,
    name: String,
    is_pub: bool,
    generics: Vec<GenericParamMeta>,
    variants: Vec<VariantMeta>,
    methods: Vec<DefId>,
}

#[derive(Clone, Debug)]
struct ProtocolMeta {
    def_id: DefId,
    name: String,
    is_pub: bool,
    generics: Vec<GenericParamMeta>,
    super_traits: Vec<TraitBound>,
    methods: Vec<DefId>,
}

#[derive(Clone, Debug)]
struct TypeAliasMeta {
    generics: Vec<GenericParamMeta>,
    target: Ty,
}

#[derive(Clone, Debug)]
struct ParamMeta {
    def_id: DefId,
    name_sym: Symbol,
    name: String,
    ty: Ty,
    has_default: bool,
    span: Span,
}

#[derive(Clone, Debug)]
struct CallInstantiation {
    call_expr: ExprId,
    call_span: Span,
    /// Mapping from callee's `quantified_vars` (same order) to the instantiated `Ty` at this call.
    var_args: Vec<Ty>,
    /// Explicit generic params substituted at this call (if any).
    explicit_args: Vec<Ty>,
}

#[derive(Clone, Debug)]
struct FnMeta {
    name: String,
    is_pub: bool,
    is_async: bool,
    span: Span,
    source: FnSource,
    /// Generic params inherited from an enclosing `struct`/`enum`/`impl`.
    owner_generics: Vec<GenericParamMeta>,
    /// Generic params explicitly declared on the `FnDecl`.
    explicit_generics: Vec<GenericParamMeta>,
    /// Automatically generalized params synthesized during finalization.
    inferred_generics: Vec<GenericParam>,
    self_param: Option<(DefId, Ty)>,
    params: Vec<ParamMeta>,
    ret_ty: Ty,
    has_explicit_ret: bool,
    err_ty: Option<Ty>,
    /// Unbound inference vars in this function's signature after its SCC body pass.
    quantified_vars: Vec<TyVarId>,
    /// Deferred field/method constraints produced while checking this function's body.
    deferred: Vec<DeferredConstraint>,
    /// All external call sites that instantiated this function.
    call_instantiations: Vec<CallInstantiation>,
    /// Whether this function belongs to an SCC whose body has already been checked.
    body_checked: bool,
}

#[derive(Clone, Debug)]
struct TryContext {
    catch_all: bool,
    caught_tys: Vec<Ty>,
}

pub(crate) struct TypeChecker<'a> {
    arena: &'a AstArena,
    module: &'a Module,
    resolved: &'a ResolvedModule,
    diags: &'a mut DiagnosticBag,
    unifier: Unifier,

    next_struct_id: u32,
    next_enum_id: u32,

    structs: HashMap<DefId, StructMeta>,
    struct_order: Vec<DefId>,
    enums: HashMap<DefId, EnumMeta>,
    enum_order: Vec<DefId>,
    variants: HashMap<DefId, (DefId, usize)>, // variant_def_id -> (enum_def_id, idx)
    protocols: HashMap<DefId, ProtocolMeta>,
    protocol_order: Vec<DefId>,
    struct_protocols: HashMap<DefId, Vec<String>>,
    type_aliases: HashMap<DefId, TypeAliasMeta>,
    type_params: HashMap<DefId, (TypeParamId, String)>,
    type_param_bounds: HashMap<TypeParamId, Vec<TraitBound>>,

    fns: HashMap<DefId, FnMeta>,
    fn_order: Vec<DefId>,
    /// `(owner_type_def_id, method_name_sym) -> method_def_id`
    methods_by_owner: HashMap<(DefId, Symbol), DefId>,
    /// `method_name_sym -> Vec<method_def_id>` for conservative call-graph edges.
    methods_by_name: HashMap<Symbol, Vec<DefId>>,

    /// Raw inference types recorded during checking, lowered to `BirType` in Phase 6.
    expr_raw_types: HashMap<ExprId, Ty>,
    pattern_raw_types: HashMap<PatternId, Ty>,
    def_raw_types: HashMap<DefId, Ty>,
    call_raw_type_args: HashMap<ExprId, Vec<Ty>>,
    method_resolutions: HashMap<ExprId, DefId>,
    auto_try_exprs: HashSet<ExprId>,

    /// Active context while checking a function body.
    current_scc: HashSet<DefId>,
    current_fn: Option<DefId>,
    current_is_async: bool,
    current_ret_ty: Option<Ty>,
    current_err_ty: Option<Ty>,
    current_self_ty: Option<Ty>,
    current_deferred: Vec<DeferredConstraint>,
    try_stack: Vec<TryContext>,
    /// Tracks `expr_id -> index into unifier.pending_int_lits` so unary `-` can flip `negated`.
    int_lit_expr_index: HashMap<ExprId, usize>,
}

impl<'a> TypeChecker<'a> {
    pub(crate) fn new(
        arena: &'a AstArena,
        module: &'a Module,
        resolved: &'a ResolvedModule,
        diags: &'a mut DiagnosticBag,
    ) -> Self {
        Self {
            arena,
            module,
            resolved,
            diags,
            unifier: Unifier::new(),
            next_struct_id: 0,
            next_enum_id: 0,
            structs: HashMap::new(),
            struct_order: Vec::new(),
            enums: HashMap::new(),
            enum_order: Vec::new(),
            variants: HashMap::new(),
            protocols: HashMap::new(),
            protocol_order: Vec::new(),
            struct_protocols: HashMap::new(),
            type_aliases: HashMap::new(),
            type_params: HashMap::new(),
            type_param_bounds: HashMap::new(),
            fns: HashMap::new(),
            fn_order: Vec::new(),
            methods_by_owner: HashMap::new(),
            methods_by_name: HashMap::new(),
            expr_raw_types: HashMap::new(),
            pattern_raw_types: HashMap::new(),
            def_raw_types: HashMap::new(),
            call_raw_type_args: HashMap::new(),
            method_resolutions: HashMap::new(),
            auto_try_exprs: HashSet::new(),
            current_scc: HashSet::new(),
            current_fn: None,
            current_is_async: false,
            current_ret_ty: None,
            current_err_ty: None,
            current_self_ty: None,
            current_deferred: Vec::new(),
            try_stack: Vec::new(),
            int_lit_expr_index: HashMap::new(),
        }
    }

    pub(crate) fn run(mut self) -> TypedModule {
        // Phase 1: Register type headers (structs, enums, protocols, type aliases) and signatures.
        self.collect_type_headers();
        self.populate_type_bodies_and_fn_headers();

        // Phase 2: Check module constants & struct field defaults.
        self.check_consts_and_field_defaults();

        // Phase 3: Build call graph & partition functions/methods into bottom-up Tarjan SCCs.
        let sccs = self.build_sccs();

        // Phase 4: Infer SCCs bottom-up (callees before callers).
        for scc in &sccs {
            self.infer_scc(scc);
        }

        // Phase 5: Finalize SCCs top-down (callers before callees) to specialize monomorphic
        // callees, generalize polymorphic callees with inferred trait bounds, or report E0301 on
        // conflicting callers.
        for scc in sccs.iter().rev() {
            self.finalize_scc(scc);
        }

        // Default remaining literal variables (`IntLit` -> `i32`, `FloatLit` -> `f64`), validate
        // integer literal ranges (emitting `E0004` on overflow), and check uninferred struct fields.
        self.unifier.default_literal_vars();
        self.unifier.validate_int_literals(self.diags);
        self.validate_struct_fields();

        // Emit `L0003` (`MissingPubTypes`) lints on `pub` items missing explicit annotations.
        self.emit_missing_pub_type_lints();

        // Phase 6: Lower all tables to `TypedModule`, compute automatic derives, and build `.bagi`.
        self.build_typed_module()
    }

    // =========================================================================
    // Helper Lookups (with span-collision fallback)
    // =========================================================================

    fn find_decl_def(
        &self,
        span: Span,
        expected_kind: DefKind,
        expected_parent: Option<DefId>,
        expected_sym: Option<Symbol>,
    ) -> Option<DefId> {
        if let Some(&id) = self.resolved.decl_defs.get(&span) {
            let info = self.resolved.def(id);
            if info.kind == expected_kind
                && (expected_parent.is_none() || info.parent == expected_parent)
                && (expected_sym.is_none() || info.symbol == expected_sym)
            {
                return Some(id);
            }
        }
        // Fallback when a synthetic AST fixture reuses spans (e.g. `Span::dummy()`).
        self.resolved
            .defs
            .iter()
            .find(|d| {
                d.kind == expected_kind
                    && d.parent == expected_parent
                    && (expected_sym.is_none() || d.symbol == expected_sym)
            })
            .map(|d| d.id)
    }

    fn get_fn_decl(&self, source: FnSource) -> &'a FnDecl {
        match source {
            FnSource::TopItem(id) | FnSource::NestedItem(id) => match &self.arena.item(id).kind {
                ItemKind::Fn(f) => f,
                _ => unreachable!("FnSource::Item must point to ItemKind::Fn"),
            },
            FnSource::StructMethod(id, idx) => match &self.arena.item(id).kind {
                ItemKind::Struct(s) => &s.methods[idx],
                _ => unreachable!("FnSource::StructMethod must point to StructDecl"),
            },
            FnSource::EnumMethod(id, idx) => match &self.arena.item(id).kind {
                ItemKind::Enum(e) => &e.methods[idx],
                _ => unreachable!("FnSource::EnumMethod must point to EnumDecl"),
            },
            FnSource::ProtocolMethod(id, idx) => match &self.arena.item(id).kind {
                ItemKind::Protocol(p) => &p.methods[idx],
                _ => unreachable!("FnSource::ProtocolMethod must point to ProtocolDecl"),
            },
            FnSource::ImplMethod(id, idx) => match &self.arena.item(id).kind {
                ItemKind::Impl(i) => &i.methods[idx],
                _ => unreachable!("FnSource::ImplMethod must point to ImplDecl"),
            },
        }
    }

    // =========================================================================
    // Phase 1: Collect Type & Function Headers
    // =========================================================================

    fn collect_type_headers(&mut self) {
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

    fn collect_generic_params(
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

    fn resolve_generic_bounds(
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

    fn populate_type_bodies_and_fn_headers(&mut self) {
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

    fn make_self_ty_for_struct(&self, def_id: DefId) -> Ty {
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

    fn make_self_ty_for_enum(&self, def_id: DefId) -> Ty {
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

    fn populate_struct(&mut self, item_id: ItemId, decl: &StructDecl) {
        let Some(&def_id) = self.resolved.item_defs.get(&item_id) else {
            return;
        };
        let mut generics = self.structs[&def_id].generics.clone();
        self.resolve_generic_bounds(&decl.generics, &mut generics);
        self.structs.get_mut(&def_id).unwrap().generics = generics.clone();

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
        self.structs.get_mut(&def_id).unwrap().fields = fields;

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
        self.structs.get_mut(&def_id).unwrap().methods = method_ids;
    }

    fn populate_enum(&mut self, item_id: ItemId, decl: &EnumDecl) {
        let Some(&def_id) = self.resolved.item_defs.get(&item_id) else {
            return;
        };
        let mut generics = self.enums[&def_id].generics.clone();
        self.resolve_generic_bounds(&decl.generics, &mut generics);
        self.enums.get_mut(&def_id).unwrap().generics = generics.clone();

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
        self.enums.get_mut(&def_id).unwrap().variants = variants;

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
        self.enums.get_mut(&def_id).unwrap().methods = method_ids;
    }

    fn resolve_variant_fields(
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

    fn populate_protocol(&mut self, item_id: ItemId, decl: &ProtocolDecl) {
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

        let meta = self.protocols.get_mut(&def_id).unwrap();
        meta.generics = generics;
        meta.super_traits = super_traits;
        meta.methods = method_ids;
    }

    fn populate_impl(&mut self, item_id: ItemId, decl: &ImplDecl) {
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

    fn register_fn(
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

    // =========================================================================
    // Type Annotation Lowering (AST `TypeId` -> `Ty`)
    // =========================================================================

    fn resolve_current_ast_type(&mut self, ty_id: TypeId) -> Ty {
        let self_ty = self.current_self_ty.clone();
        self.resolve_ast_type(ty_id, self_ty.as_ref())
    }

    fn resolve_ast_type(&mut self, ty_id: TypeId, self_ty: Option<&Ty>) -> Ty {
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

    fn resolve_builtin_type(&mut self, name: &str, mut args: Vec<Ty>) -> Ty {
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
            "Option" => {
                let inner = if !args.is_empty() {
                    args.remove(0)
                } else {
                    self.unifier.fresh()
                };
                Ty::option(inner)
            }
            "Result" => {
                let ok = if !args.is_empty() {
                    args.remove(0)
                } else {
                    self.unifier.fresh()
                };
                let err = if !args.is_empty() {
                    args.remove(0)
                } else {
                    self.unifier.fresh()
                };
                Ty::result(ok, err)
            }
            "list" | "List" | "Vec" => {
                let elem = if !args.is_empty() {
                    args.remove(0)
                } else {
                    self.unifier.fresh()
                };
                Ty::list(elem)
            }
            "dict" | "Dict" | "HashMap" => {
                let k = if !args.is_empty() {
                    args.remove(0)
                } else {
                    self.unifier.fresh()
                };
                let v = if !args.is_empty() {
                    args.remove(0)
                } else {
                    self.unifier.fresh()
                };
                Ty::dict(k, v)
            }
            "Box" => {
                let inner = if !args.is_empty() {
                    args.remove(0)
                } else {
                    self.unifier.fresh()
                };
                Ty::smart_ptr(SmartPtrKind::Box, inner)
            }
            "Rc" => {
                let inner = if !args.is_empty() {
                    args.remove(0)
                } else {
                    self.unifier.fresh()
                };
                Ty::smart_ptr(SmartPtrKind::Rc, inner)
            }
            "Arc" => {
                let inner = if !args.is_empty() {
                    args.remove(0)
                } else {
                    self.unifier.fresh()
                };
                Ty::smart_ptr(SmartPtrKind::Arc, inner)
            }
            "Future" => {
                let inner = if !args.is_empty() {
                    args.remove(0)
                } else {
                    self.unifier.fresh()
                };
                Ty::future(inner)
            }
            other => {
                if let Some(spec) = StdRegistry::global().find_type(other) {
                    let expected = spec.type_params.len();
                    let final_args = if args.len() == expected {
                        args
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

    fn resolve_imported_type(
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

    fn lower_type_to_trait_bound(&mut self, ty_id: TypeId) -> Option<TraitBound> {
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

    // =========================================================================
    // Phase 2: Consts & Struct Field Defaults
    // =========================================================================

    fn check_consts_and_field_defaults(&mut self) {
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

    fn check_const_decl(&mut self, item_id: ItemId, decl: &ConstDecl) {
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

    // =========================================================================
    // Phase 3: Build Call Graph & Tarjan SCCs
    // =========================================================================

    fn build_sccs(&self) -> Vec<Vec<DefId>> {
        let mut edges: HashMap<DefId, HashSet<DefId>> = HashMap::new();
        for &fn_id in &self.fn_order {
            let decl = self.get_fn_decl(self.fns[&fn_id].source);
            let callees =
                collect_fn_callees(self.arena, self.resolved, decl, &self.methods_by_name);
            edges.insert(fn_id, callees);
        }
        compute_sccs(&self.fn_order, &edges)
    }

    // =========================================================================
    // Phase 4: Bottom-Up SCC Inference
    // =========================================================================

    fn infer_scc(&mut self, scc: &[DefId]) {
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

    // =========================================================================
    // Phase 5: Top-Down SCC Finalization (Specialize / Generalize / E0301)
    // =========================================================================

    fn finalize_scc(&mut self, scc: &[DefId]) {
        // First collect all distinct quantified root vars across the SCC.
        let mut scc_qvars: Vec<TyVarId> = Vec::new();
        for &fn_id in scc {
            let qvs = self.fns[&fn_id].quantified_vars.clone();
            for qv in qvs {
                let root = self.unifier.find_root(qv);
                if !scc_qvars.contains(&root) {
                    scc_qvars.push(root);
                }
            }
        }

        // Map each root qvar -> list of `(resolved_caller_ty, call_span, call_expr)` across all
        // call instantiations of functions in this SCC.
        let mut qvar_callers: HashMap<TyVarId, Vec<(Ty, Span, ExprId)>> = HashMap::new();
        let mut qvar_owner_fn: HashMap<TyVarId, (DefId, Span)> = HashMap::new();
        let mut qvar_non_generalizable: HashSet<TyVarId> = HashSet::new();

        for &fn_id in scc {
            let meta = self.fns[&fn_id].clone();
            // Record which param/fn owns each qvar for diagnostic spans.
            for p in &meta.params {
                let mut pvs = Vec::new();
                self.unifier.collect_free_vars(&p.ty, &mut pvs);
                for pv in pvs {
                    qvar_owner_fn.entry(pv).or_insert((fn_id, p.span));
                }
            }
            for &qv in &meta.quantified_vars {
                let root = self.unifier.find_root(qv);
                qvar_owner_fn.entry(root).or_insert((fn_id, meta.span));
            }
            // Any qvar that is the receiver of a deferred FieldAccess or MethodCall cannot be
            // generalized into an unbounded/structural generic in Baguette v0.
            for dc in &meta.deferred {
                match dc {
                    DeferredConstraint::FieldAccess { base, .. }
                    | DeferredConstraint::MethodCall { receiver: base, .. } => {
                        if let Ty::Var(v) = self.unifier.resolve_shallow(base) {
                            qvar_non_generalizable.insert(self.unifier.find_root(v));
                        }
                    }
                }
            }

            for inst in &meta.call_instantiations {
                for (&qv, inst_ty) in meta.quantified_vars.iter().zip(inst.var_args.iter()) {
                    let root = self.unifier.find_root(qv);
                    let resolved = self.resolve_for_caller_comparison(inst_ty);
                    qvar_callers.entry(root).or_default().push((
                        resolved,
                        inst.call_span,
                        inst.call_expr,
                    ));
                }
            }
        }

        // Decide specialization vs generalization vs E0301 conflict for each root qvar.
        let mut generalized_roots: HashMap<TyVarId, GenericParam> = HashMap::new();

        // Determine starting generic param id per SCC (after any explicit/owner generics).
        let mut next_tp_idx: u32 = scc
            .iter()
            .map(|fid| {
                let m = &self.fns[fid];
                (m.owner_generics.len() + m.explicit_generics.len()) as u32
            })
            .max()
            .unwrap_or(0);
        let mut used_tp_names: HashSet<String> = HashSet::new();
        for &fid in scc {
            let m = &self.fns[&fid];
            for g in m.owner_generics.iter().chain(m.explicit_generics.iter()) {
                used_tp_names.insert(g.name.clone());
            }
        }

        for &root in &scc_qvars {
            // Skip if already bound during earlier iterations in this SCC.
            if !matches!(self.unifier.resolve_shallow(&Ty::Var(root)), Ty::Var(_)) {
                continue;
            }

            let kind = self.unifier.var_kind(root);
            let constraints = self.unifier.var_constraints(root);
            let non_gen = qvar_non_generalizable.contains(&root)
                || matches!(kind, VarKind::IntLit | VarKind::FloatLit);
            let callers = qvar_callers.get(&root).cloned().unwrap_or_default();

            // Collect distinct concrete/type-param caller types (ignoring Error/Var).
            let mut distinct: Vec<(Ty, Span)> = Vec::new();
            let mut has_type_param_caller = false;
            for (cty, cspan, _) in &callers {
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

            if distinct.is_empty() {
                // Zero concrete callers: default literal vars, or generalize `General` vars.
                match kind {
                    VarKind::IntLit => {
                        self.unifier.force_bind(root, Ty::I32);
                    }
                    VarKind::FloatLit => {
                        self.unifier.force_bind(root, Ty::F64);
                    }
                    VarKind::General => {
                        if qvar_non_generalizable.contains(&root) {
                            let (owner_fid, owner_span) = qvar_owner_fn
                                .get(&root)
                                .copied()
                                .unwrap_or((scc[0], Span::dummy()));
                            let fname = &self.fns[&owner_fid].name;
                            self.diags.emit(
                                Diagnostic::error(
                                    codes::E0301,
                                    format!(
                                        "cannot infer concrete type for parameter in `{fname}`"
                                    ),
                                )
                                .with_primary_label(owner_span, "type annotation needed here")
                                .with_help("add an explicit type annotation"),
                            );
                            self.unifier.force_bind(root, Ty::Error);
                        } else {
                            let gp = self.alloc_inferred_generic(
                                &mut next_tp_idx,
                                &mut used_tp_names,
                                &constraints,
                            );
                            self.unifier.force_bind(
                                root,
                                Ty::TypeParam {
                                    id: gp.id,
                                    name: gp.name.clone(),
                                },
                            );
                            generalized_roots.insert(root, gp);
                        }
                    }
                }
            } else if distinct.len() == 1 && !has_type_param_caller {
                // All callers agree on ONE concrete type! Specialize monomorphically.
                let (ref single_ty, first_span) = distinct[0];
                // Verify literal compatibility and inferred trait bounds.
                let kind_ok = match kind {
                    VarKind::IntLit => single_ty.is_integer(),
                    VarKind::FloatLit => single_ty.is_float(),
                    VarKind::General => true,
                };
                if !kind_ok {
                    let (owner_fid, owner_span) = qvar_owner_fn
                        .get(&root)
                        .copied()
                        .unwrap_or((scc[0], Span::dummy()));
                    let fname = &self.fns[&owner_fid].name;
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
                        .with_secondary_label(owner_span, "parameter defined here"),
                    );
                    self.unifier.force_bind(root, Ty::Error);
                    continue;
                }

                let mut bound_failed = false;
                for c in &constraints {
                    if !concrete_satisfies_trait(single_ty, c.trait_name(), &self.struct_protocols)
                    {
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
                    self.unifier.force_bind(root, Ty::Error);
                } else {
                    self.unifier.force_bind(root, single_ty.clone());
                }
            } else {
                // Multiple distinct caller types (or generic caller passing a TypeParam).
                let mut failing_site: Option<(Ty, Span, String)> = None;
                for (cty, cspan) in &distinct {
                    for c in &constraints {
                        if !concrete_satisfies_trait(cty, c.trait_name(), &self.struct_protocols) {
                            failing_site = Some((cty.clone(), *cspan, c.trait_name().to_owned()));
                            break;
                        }
                    }
                    if failing_site.is_some() {
                        break;
                    }
                }

                if non_gen || failing_site.is_some() {
                    // Emit multi-span E0301 listing all conflicting call sites!
                    let (owner_fid, owner_span) = qvar_owner_fn
                        .get(&root)
                        .copied()
                        .unwrap_or((scc[0], Span::dummy()));
                    let fname = self.fns[&owner_fid].name.clone();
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
                        .with_primary_label(owner_span, "parameter inferred with conflicting types")
                        .with_help(format!(
                            "add an explicit type annotation on `{fname}` or unify the call sites"
                        ));
                    for (cty, cspan) in &distinct {
                        diag = diag.with_secondary_label(
                            *cspan,
                            format!("called with `{}` here", cty.display_name()),
                        );
                    }
                    self.diags.emit(diag);
                    self.unifier.force_bind(root, Ty::Error);
                } else {
                    // Valid auto-generalization!
                    let gp = self.alloc_inferred_generic(
                        &mut next_tp_idx,
                        &mut used_tp_names,
                        &constraints,
                    );
                    self.unifier.force_bind(
                        root,
                        Ty::TypeParam {
                            id: gp.id,
                            name: gp.name.clone(),
                        },
                    );
                    generalized_roots.insert(root, gp);
                }
            }
        }

        // Attach synthesized `inferred_generics` to each function in the SCC, populate
        // `call_raw_type_args` for calls to generalized functions, and resolve any remaining
        // deferred constraints in each function body.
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

            let deferred = std::mem::take(&mut self.fns.get_mut(&fn_id).unwrap().deferred);
            self.fns.get_mut(&fn_id).unwrap().inferred_generics = fn_inferred;

            // Now that this function's parameters are specialized/generalized, resolve any
            // deferred field/method accesses in its body (emitting errors if still invalid).
            for dc in &deferred {
                self.try_resolve_deferred(dc, true);
            }
        }

        // Default any local literal vars inside this SCC's bodies before finalizing its callees.
        for &fn_id in scc {
            let decl = self.get_fn_decl(self.fns[&fn_id].source);
            if let Some(body) = &decl.body {
                self.default_block_literals(body);
            }
        }
    }

    fn alloc_inferred_generic(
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

    fn resolve_for_caller_comparison(&self, ty: &Ty) -> Ty {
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
    fn default_block_literals(&mut self, block: &Block) {
        for &stmt_id in &block.stmts {
            self.default_stmt_literals(stmt_id);
        }
        if let Some(tail) = block.tail {
            self.default_expr_literals(tail);
        }
    }

    fn default_stmt_literals(&mut self, stmt_id: StmtId) {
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

    fn default_expr_literals(&mut self, expr_id: ExprId) {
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

    // =========================================================================
    // Statement & Block Type Checking
    // =========================================================================

    fn check_fn_body(&mut self, block: &Block, expected_tail: &Ty) -> (Ty, bool) {
        let mut saw_return = false;
        for &stmt_id in &block.stmts {
            if self.check_stmt(stmt_id) {
                saw_return = true;
            }
        }
        let tail_ty = if let Some(tail) = block.tail {
            self.check_expr(tail, Some(expected_tail))
        } else {
            Ty::Unit
        };
        (tail_ty, saw_return)
    }

    fn check_block(&mut self, block: &Block, expected_tail: Option<&Ty>) -> (Ty, bool) {
        let mut saw_return = false;
        for &stmt_id in &block.stmts {
            if self.check_stmt(stmt_id) {
                saw_return = true;
            }
        }
        let tail_ty = if let Some(tail) = block.tail {
            self.check_expr(tail, expected_tail)
        } else {
            Ty::Unit
        };
        (tail_ty, saw_return)
    }

    /// Returns `true` if the statement (or any sub-block within it) contains a `return` statement.
    fn check_stmt(&mut self, stmt_id: StmtId) -> bool {
        let stmt = self.arena.stmt(stmt_id);
        let span = stmt.span;

        match &stmt.kind {
            StmtKind::Let { pattern, ty, value } => {
                let annotated = ty.map(|tid| self.resolve_current_ast_type(tid));
                let val_ty = self.check_expr(*value, annotated.as_ref());
                let bind_ty = if let Some(ann) = annotated {
                    self.check_assignable(&val_ty, &ann, span);
                    ann
                } else {
                    val_ty
                };
                self.check_pattern(*pattern, &bind_ty);
                false
            }
            StmtKind::Assign { target, ty, value } => {
                let annotated = ty.map(|tid| self.resolve_current_ast_type(tid));
                if let Some(new_local_def) = self.resolved.introduces_local(stmt_id) {
                    let val_ty = self.check_expr(*value, annotated.as_ref());
                    let local_ty = if let Some(ann) = annotated {
                        self.check_assignable(&val_ty, &ann, span);
                        ann
                    } else {
                        val_ty
                    };
                    self.def_raw_types.insert(new_local_def, local_ty.clone());
                    self.expr_raw_types.insert(*target, local_ty);
                } else {
                    let target_ty = self.check_expr(*target, None);
                    let expected = annotated.as_ref().unwrap_or(&target_ty);
                    let val_ty = self.check_expr(*value, Some(expected));
                    self.check_assignable(&val_ty, expected, span);
                    if let Some(ann) = annotated {
                        self.unify_or_error(&target_ty, &ann, span);
                    }
                }
                false
            }
            StmtKind::AugAssign { target, op, value } => {
                let target_ty = self.check_expr(*target, None);
                let val_ty = self.check_expr(*value, Some(&target_ty));
                let bin_op = match op {
                    AugAssignOp::Add => BinaryOp::Add,
                    AugAssignOp::Sub => BinaryOp::Sub,
                    AugAssignOp::Mul => BinaryOp::Mul,
                    AugAssignOp::Div => BinaryOp::Div,
                    AugAssignOp::FloorDiv => BinaryOp::FloorDiv,
                    AugAssignOp::Mod => BinaryOp::Mod,
                    AugAssignOp::Pow => BinaryOp::Pow,
                    AugAssignOp::BitAnd => BinaryOp::BitAnd,
                    AugAssignOp::BitOr => BinaryOp::BitOr,
                    AugAssignOp::BitXor => BinaryOp::BitXor,
                    AugAssignOp::Shl => BinaryOp::Shl,
                    AugAssignOp::Shr => BinaryOp::Shr,
                };
                let _ = self.check_binary_op(bin_op, &target_ty, &val_ty, span);
                false
            }
            StmtKind::Expr(e) => {
                self.check_expr(*e, None);
                false
            }
            StmtKind::Return(opt_expr) => {
                let expected = self.current_ret_ty.clone().unwrap_or(Ty::Unit);
                match *opt_expr {
                    Some(e) => {
                        let actual = self.check_expr(e, Some(&expected));
                        self.check_assignable(&actual, &expected, span);
                    }
                    None => {
                        self.unify_or_error(&Ty::Unit, &expected, span);
                    }
                }
                true
            }
            StmtKind::Raise(e) => {
                let err_val_ty = self.check_expr(*e, self.current_err_ty.clone().as_ref());
                if let Some(expected_err) = self.current_err_ty.clone() {
                    self.check_assignable(&err_val_ty, &expected_err, span);
                } else if !self.is_caught_by_try(&err_val_ty) {
                    let fn_name = self
                        .current_fn
                        .and_then(|id| self.fns.get(&id))
                        .map(|f| f.name.as_str())
                        .unwrap_or("<fn>");
                    self.diags.emit(
                        Diagnostic::error(
                            codes::E0304,
                            format!(
                                "`raise` used inside `{fn_name}`, which has no `raises` clause"
                            ),
                        )
                        .with_primary_label(span, "cannot raise error here")
                        .with_help(format!(
                            "add `raises {}` to `{fn_name}` or wrap in `try`/`except`",
                            self.unifier.resolve_deep(&err_val_ty).display_name()
                        )),
                    );
                }
                true
            }
            StmtKind::Break(opt_e) => {
                if let Some(e) = *opt_e {
                    self.check_expr(e, None);
                }
                false
            }
            StmtKind::Continue | StmtKind::Pass | StmtKind::InlineRust { .. } | StmtKind::Error => {
                false
            }
            StmtKind::If {
                cond,
                then_block,
                elifs,
                else_block,
            } => {
                let cty = self.check_expr(*cond, Some(&Ty::Bool));
                self.unify_or_error(&cty, &Ty::Bool, self.arena.expr(*cond).span);
                let mut ret = self.check_block(then_block, None).1;
                for (ec, eb) in elifs {
                    let ecty = self.check_expr(*ec, Some(&Ty::Bool));
                    self.unify_or_error(&ecty, &Ty::Bool, self.arena.expr(*ec).span);
                    ret |= self.check_block(eb, None).1;
                }
                if let Some(eb) = else_block {
                    ret |= self.check_block(eb, None).1;
                }
                ret
            }
            StmtKind::While { cond, body } => {
                let cty = self.check_expr(*cond, Some(&Ty::Bool));
                self.unify_or_error(&cty, &Ty::Bool, self.arena.expr(*cond).span);
                self.check_block(body, None).1
            }
            StmtKind::For {
                pattern,
                iter,
                body,
            } => {
                let iter_ty = self.check_expr(*iter, None);
                let elem_ty =
                    self.extract_iter_element_ty(&iter_ty, *pattern, self.arena.expr(*iter).span);
                self.check_pattern(*pattern, &elem_ty);
                self.check_block(body, None).1
            }
            StmtKind::Match { scrutinee, arms } => {
                let scrut_ty = self.check_expr(*scrutinee, None);
                let mut ret = false;
                for arm in arms {
                    self.check_pattern(arm.pattern, &scrut_ty);
                    if let Some(g) = arm.guard {
                        let gty = self.check_expr(g, Some(&Ty::Bool));
                        self.unify_or_error(&gty, &Ty::Bool, self.arena.expr(g).span);
                    }
                    ret |= self.check_block(&arm.body, None).1;
                }
                self.check_match_exhaustiveness(&scrut_ty, arms, span, false);
                ret
            }
            StmtKind::Try {
                body,
                excepts,
                finally,
            } => {
                let mut catch_all = false;
                let mut caught_tys = Vec::new();
                for clause in excepts {
                    if let Some(tid) = clause.ty {
                        caught_tys.push(self.resolve_current_ast_type(tid));
                    } else {
                        catch_all = true;
                    }
                }
                self.try_stack.push(TryContext {
                    catch_all,
                    caught_tys: caught_tys.clone(),
                });
                let mut ret = self.check_block(body, None).1;
                self.try_stack.pop();

                for clause in excepts {
                    ret |= self.check_except_clause(clause);
                }
                if let Some(fb) = finally {
                    ret |= self.check_block(fb, None).1;
                }
                ret
            }
            StmtKind::With { items, body } => {
                for item in items {
                    let res_ty = self.check_expr(item.expr, None);
                    if let Some(sym) = item.binding {
                        if let Some(bdef) = self.find_decl_def(
                            item.span,
                            DefKind::Local,
                            self.current_fn,
                            Some(sym),
                        ) {
                            self.def_raw_types.insert(bdef, res_ty);
                        }
                    }
                }
                self.check_block(body, None).1
            }
            StmtKind::Spawn { body } => {
                let saved_async = self.current_is_async;
                self.current_is_async = false;
                let r = self.check_block(body, None).1;
                self.current_is_async = saved_async;
                r
            }
            StmtKind::Unsafe { body } => self.check_block(body, None).1,
            StmtKind::Item(item_id) => {
                if let ItemKind::Fn(nested_decl) = &self.arena.item(*item_id).kind {
                    if let Some(&nested_def) = self.resolved.item_defs.get(item_id) {
                        if !self.fns.contains_key(&nested_def) {
                            self.register_fn(
                                nested_def,
                                nested_decl,
                                FnSource::NestedItem(*item_id),
                                None,
                                Vec::new(),
                                None,
                            );
                        }
                        // Typecheck nested function immediately.
                        let saved_fn = self.current_fn;
                        let saved_async = self.current_is_async;
                        let saved_ret = self.current_ret_ty.clone();
                        let saved_err = self.current_err_ty.clone();
                        let saved_self = self.current_self_ty.clone();
                        let saved_scc = self.current_scc.clone();
                        let saved_def = std::mem::take(&mut self.current_deferred);
                        self.infer_scc(&[nested_def]);
                        self.current_fn = saved_fn;
                        self.current_is_async = saved_async;
                        self.current_ret_ty = saved_ret;
                        self.current_err_ty = saved_err;
                        self.current_self_ty = saved_self;
                        self.current_scc = saved_scc;
                        self.current_deferred = saved_def;
                    }
                }
                false
            }
        }
    }

    fn check_except_clause(&mut self, clause: &ExceptClause) -> bool {
        let clause_ty = clause
            .ty
            .map(|tid| self.resolve_current_ast_type(tid))
            .unwrap_or_else(|| Ty::Opaque("Error".to_owned()));
        if let Some(sym) = clause.binding {
            if let Some(bdef) =
                self.find_decl_def(clause.span, DefKind::Local, self.current_fn, Some(sym))
            {
                self.def_raw_types.insert(bdef, clause_ty);
            }
        }
        self.check_block(&clause.body, None).1
    }

    // =========================================================================
    // Expression Type Checking
    // =========================================================================

    fn check_expr(&mut self, expr_id: ExprId, expected: Option<&Ty>) -> Ty {
        let ty = self.check_expr_inner(expr_id, expected);
        self.expr_raw_types.insert(expr_id, ty.clone());
        ty
    }

    fn check_expr_inner(&mut self, expr_id: ExprId, expected: Option<&Ty>) -> Ty {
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

    fn check_literal(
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

    fn check_ident(&mut self, expr_id: ExprId, sym: Symbol, _span: Span) -> Ty {
        let Some(&def_id) = self.resolved.expr_resolutions.get(&expr_id) else {
            return Ty::Error;
        };
        self.type_of_value_def(def_id, Some(sym))
    }

    fn check_path_expr(&mut self, expr_id: ExprId) -> Ty {
        let Some(&def_id) = self.resolved.expr_resolutions.get(&expr_id) else {
            return Ty::Error;
        };
        self.type_of_value_def(def_id, None)
    }

    fn type_of_value_def(&mut self, def_id: DefId, _sym: Option<Symbol>) -> Ty {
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

    fn check_unary(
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

    fn check_binary(&mut self, op: BinaryOp, lhs: ExprId, rhs: ExprId, span: Span) -> Ty {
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

    fn ty_matches_concrete_bir(&self, ty: &Ty, expected: &Ty) -> bool {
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
    fn try_match_std_op(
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

    fn check_binary_op(&mut self, op: BinaryOp, lhs: &Ty, rhs: &Ty, span: Span) -> Ty {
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

    fn unify_equality(&mut self, lhs: &Ty, rhs: &Ty, span: Span) {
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

    // =========================================================================
    // Calls, Constructors, Methods, and Fallible Auto-Try
    // =========================================================================

    fn check_call(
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

    fn check_fn_call(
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

    fn check_call_args_against_params(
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

    fn handle_fallible_call(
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

    fn is_caught_by_try(&mut self, err_ty: &Ty) -> bool {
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

    fn check_await(&mut self, expr_id: ExprId, inner: ExprId, span: Span) -> Ty {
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

    fn check_try_propagate(&mut self, inner: ExprId, span: Span) -> Ty {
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

    fn check_struct_init(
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

    fn instantiate_enum_for_variant(&mut self, var_def: DefId) -> (Ty, VariantFieldList, Vec<Ty>) {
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

    fn check_variant_init(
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

    fn check_builtin_call(&mut self, name: &str, args: &[CallArg], span: Span) -> Ty {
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

    fn emit_arity_error(&mut self, name: &str, expected: usize, found: usize, span: Span) {
        self.diags.emit(
            Diagnostic::error(
                codes::E0303,
                format!("`{name}` expects {expected} argument(s), found {found}"),
            )
            .with_primary_label(span, "wrong number of arguments"),
        );
    }

    // =========================================================================
    // Field Accesses, Indexing & Method Calls (including Deferred Resolution)
    // =========================================================================

    fn check_field(&mut self, expr_id: ExprId, object: ExprId, field: Symbol, span: Span) -> Ty {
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

    fn check_method_call(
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
    fn try_resolve_deferred(&mut self, dc: &DeferredConstraint, emit_if_unresolved: bool) -> bool {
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
                                *call_expr, mdef, def_id, &type_args, args, result, *span,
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
                                *call_expr,
                                mdef,
                                self.resolved.def(mdef).parent.unwrap_or(DefId(0)),
                                &[],
                                args,
                                result,
                                *span,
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
                                *call_expr, &name, &type_args, mspec, args, result, *span,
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

    #[allow(clippy::too_many_arguments)]
    fn resolve_user_method_call(
        &mut self,
        call_expr: ExprId,
        method_def: DefId,
        _owner_def: DefId,
        owner_type_args: &[Ty],
        args: &[(Option<Symbol>, Ty, Span)],
        result: &Ty,
        span: Span,
    ) {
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

    fn find_protocol_method_for_type_param(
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

    fn resolve_builtin_method_call(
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
                    call_expr, bname, &bargs, mspec, args, result, span,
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

    fn auto_deref(&self, ty: &Ty) -> Ty {
        let mut cur = self.unifier.resolve_shallow(ty);
        while let Ty::SmartPtr { inner, .. } = cur {
            cur = self.unifier.resolve_shallow(&inner);
        }
        cur
    }

    fn check_index(&mut self, object: ExprId, index: ExprId, span: Span) -> Ty {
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

    fn check_comp_clauses(&mut self, clauses: &[CompClause]) {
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

    fn extract_iter_element_ty(&mut self, iter_ty: &Ty, pattern: PatternId, span: Span) -> Ty {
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

    fn check_lambda(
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

    // =========================================================================
    // Table-Driven StdRegistry & Auto-JSON Helpers
    // =========================================================================

    fn bir_type_to_ty(&mut self, bir: &BirType, tp_map: &HashMap<String, Ty>) -> Ty {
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

    fn collect_expr_chain(&self, expr_id: ExprId) -> Option<(DefId, Vec<String>)> {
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

    fn resolve_std_const_expr(&mut self, expr_id: ExprId) -> Option<Ty> {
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

    fn resolve_std_fn_call(&self, callee_expr: ExprId) -> Option<&'static StdFnSpec> {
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

    fn resolve_std_static_method_call(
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

    fn check_std_fn_spec_call(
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

    fn check_std_method_spec_call(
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

    #[allow(clippy::too_many_arguments)]
    fn resolve_std_instance_method_call(
        &mut self,
        call_expr: ExprId,
        type_name: &str,
        owner_type_args: &[Ty],
        spec: &StdMethodSpec,
        args: &[(Option<Symbol>, Ty, Span)],
        result: &Ty,
        span: Span,
    ) {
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

    fn is_json_compatible_ty(&self, ty: &Ty) -> bool {
        self.is_json_compatible_ty_inner(ty, &mut HashSet::new())
    }

    fn is_json_compatible_ty_inner(&self, ty: &Ty, visited: &mut HashSet<DefId>) -> bool {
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

    fn check_auto_from_json_call(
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

    // =========================================================================
    // Pattern Checking & Match Exhaustiveness
    // =========================================================================

    fn check_pattern(&mut self, pat_id: PatternId, expected: &Ty) {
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

    fn check_variant_pattern(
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

    fn check_match_exhaustiveness(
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

    fn collect_pattern_coverage(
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

    // =========================================================================
    // Unification Helpers (with `T -> T?` and `T -> SmartPtr(T)` lifting)
    // =========================================================================

    fn peel_option_and_smart_ptr(&self, ty: &Ty) -> Ty {
        let mut cur = self.unifier.resolve_shallow(ty);
        loop {
            match cur {
                Ty::Option(inner) | Ty::SmartPtr { inner, .. } => {
                    cur = self.unifier.resolve_shallow(&inner);
                }
                other => return other,
            }
        }
    }

    fn is_general_var(&self, ty: &Ty) -> bool {
        matches!(ty, Ty::Var(v) if self.unifier.var_kind(*v) == VarKind::General)
    }

    fn try_assign_with_lifting(&mut self, actual: &Ty, expected: &Ty) -> bool {
        let ra = self.unifier.resolve_shallow(actual);
        let re = self.unifier.resolve_shallow(expected);

        // Allow implicit `T -> T?` lifting (including numeric literals and nested
        // `T -> Option(SmartPtr(T))` such as `next: box[Node]? = Node(...)`).
        if let Ty::Option(exp_inner) = &re {
            if !matches!(ra, Ty::Option(_) | Ty::Error | Ty::Never) && !self.is_general_var(&ra) {
                if self.try_assign_with_lifting(&ra, exp_inner) {
                    return true;
                }
                if self.unifier.unify(&ra, exp_inner).is_ok() {
                    return true;
                }
            }
        }

        // Allow implicit `T -> box[T]` / `T -> shared[T]` lifting (e.g.
        // `let item: shared[Item] = Item(v=9)` or `let rc_val: shared[int] = 10`).
        if let Ty::SmartPtr { inner, .. } = &re {
            if !matches!(ra, Ty::SmartPtr { .. } | Ty::Error | Ty::Never)
                && !self.is_general_var(&ra)
                && self.unifier.unify(&ra, inner).is_ok()
            {
                return true;
            }
        }

        false
    }

    fn check_assignable(&mut self, actual: &Ty, expected: &Ty, span: Span) {
        if self.try_assign_with_lifting(actual, expected) {
            return;
        }
        self.unify_or_error(actual, expected, span);
    }

    fn unify_branches(&mut self, a: &Ty, b: &Ty, span: Span) -> Ty {
        let ra = self.unifier.resolve_shallow(a);
        let rb = self.unifier.resolve_shallow(b);
        if matches!(ra, Ty::Never) {
            return rb;
        }
        if matches!(rb, Ty::Never) {
            return ra;
        }
        // Allow `if c: val else: None` -> `Option(val)`.
        match (&ra, &rb) {
            (Ty::Option(inner), other)
                if !matches!(other, Ty::Option(_) | Ty::Var(_))
                    && self.unifier.unify(inner, other).is_ok() =>
            {
                return ra;
            }
            (other, Ty::Option(inner))
                if !matches!(other, Ty::Option(_) | Ty::Var(_))
                    && self.unifier.unify(inner, other).is_ok() =>
            {
                return rb;
            }
            _ => {}
        }
        self.unify_or_error(a, b, span);
        a.clone()
    }

    fn unify_or_error(&mut self, actual: &Ty, expected: &Ty, span: Span) {
        if let Err(mismatch) = self.unifier.unify(actual, expected) {
            let (lhs, rhs) = *mismatch;
            let l = self.unifier.resolve_deep(&lhs).display_name();
            let r = self.unifier.resolve_deep(&rhs).display_name();
            self.diags.emit(
                Diagnostic::error(
                    codes::E0300,
                    format!("type mismatch: expected `{r}`, found `{l}`"),
                )
                .with_primary_label(span, format!("expected `{r}`, found `{l}`")),
            );
        }
    }

    // =========================================================================
    // Validation & Lints (`L0003`)
    // =========================================================================

    fn validate_struct_fields(&mut self) {
        for &sdef in &self.struct_order {
            let smeta = self.structs[&sdef].clone();
            for f in &smeta.fields {
                if let Ty::Var(v) = self.unifier.resolve_shallow(&f.ty) {
                    if self.unifier.var_kind(v) == VarKind::General {
                        self.diags.emit(
                            Diagnostic::error(
                                codes::E0301,
                                format!(
                                    "cannot infer type for field `{}` of struct `{}`",
                                    f.name, smeta.name
                                ),
                            )
                            .with_primary_label(
                                f.span,
                                "add a type annotation, default value, or construct this struct",
                            ),
                        );
                    }
                }
            }
        }
    }

    fn emit_missing_pub_type_lints(&mut self) {
        for &item_id in &self.module.items {
            match &self.arena.item(item_id).kind {
                ItemKind::Fn(decl) if decl.vis.is_pub() => {
                    if let Some(&fdef) = self.resolved.item_defs.get(&item_id) {
                        self.lint_pub_fn(fdef, decl);
                    }
                }
                ItemKind::Struct(decl) if decl.vis.is_pub() => {
                    let sname = self.arena.resolve(decl.name);
                    for f in &decl.fields {
                        if f.ty.is_none() {
                            let fname = self.arena.resolve(f.name);
                            self.diags.emit(
                                Diagnostic::lint(
                                    LintKind::MissingPubTypes,
                                    format!(
                                        "public struct `{sname}` field `{fname}` is missing an explicit type annotation"
                                    ),
                                )
                                .with_primary_label(f.span, "missing explicit field type"),
                            );
                        }
                    }
                    if let Some(&sdef) = self.resolved.item_defs.get(&item_id) {
                        for m in &decl.methods {
                            if m.vis.is_pub() {
                                if let Some(mdef) = self.find_decl_def(
                                    m.span,
                                    DefKind::Method,
                                    Some(sdef),
                                    Some(m.name),
                                ) {
                                    self.lint_pub_fn(mdef, m);
                                }
                            }
                        }
                    }
                }
                ItemKind::Const(decl) if decl.vis.is_pub() && decl.ty.is_none() => {
                    let cname = self.arena.resolve(decl.name);
                    self.diags.emit(
                        Diagnostic::lint(
                            LintKind::MissingPubTypes,
                            format!(
                                "public const `{cname}` is missing an explicit type annotation"
                            ),
                        )
                        .with_primary_label(decl.span, "missing explicit type annotation"),
                    );
                }
                _ => {}
            }
        }
    }

    fn lint_pub_fn(&mut self, fn_def: DefId, decl: &FnDecl) {
        let name = self.arena.resolve(decl.name);
        for p in &decl.params {
            if p.ty.is_none() {
                let pname = self.arena.resolve(p.name);
                self.diags.emit(
                    Diagnostic::lint(
                        LintKind::MissingPubTypes,
                        format!(
                            "public function `{name}` parameter `{pname}` is missing an explicit type annotation"
                        ),
                    )
                    .with_primary_label(p.span, "missing explicit parameter type"),
                );
            }
        }
        if decl.ret_ty.is_none() {
            if let Some(meta) = self.fns.get(&fn_def) {
                let lowered_ret = self.unifier.lower_to_bir(&meta.ret_ty);
                if lowered_ret != BirType::Unit {
                    self.diags.emit(
                        Diagnostic::lint(
                            LintKind::MissingPubTypes,
                            format!(
                                "public function `{name}` is missing an explicit return type annotation"
                            ),
                        )
                        .with_primary_label(decl.span, "missing explicit return type"),
                    );
                }
            }
        }
    }

    // =========================================================================
    // Phase 6: Final Lowering to `TypedModule`, Derives & `.bagi`
    // =========================================================================

    fn build_typed_module(self) -> TypedModule {
        let mut expr_types = HashMap::with_capacity(self.expr_raw_types.len());
        for (&eid, ty) in &self.expr_raw_types {
            expr_types.insert(eid, self.unifier.lower_to_bir(ty));
        }

        let mut pattern_types = HashMap::with_capacity(self.pattern_raw_types.len());
        for (&pid, ty) in &self.pattern_raw_types {
            pattern_types.insert(pid, self.unifier.lower_to_bir(ty));
        }

        let mut def_types = HashMap::with_capacity(self.def_raw_types.len());
        for (&did, ty) in &self.def_raw_types {
            def_types.insert(did, self.unifier.lower_to_bir(ty));
        }

        let mut call_type_args = HashMap::with_capacity(self.call_raw_type_args.len());
        for (&eid, tys) in &self.call_raw_type_args {
            call_type_args.insert(
                eid,
                tys.iter().map(|t| self.unifier.lower_to_bir(t)).collect(),
            );
        }

        // Lower structs & enums first (without derives), then compute automatic derives via fixed point.
        let mut structs: HashMap<DefId, StructTypeInfo> = HashMap::new();
        for &sdef in &self.struct_order {
            let s = &self.structs[&sdef];
            let generics = s
                .generics
                .iter()
                .map(|g| GenericParam {
                    id: g.id,
                    name: g.name.clone(),
                    bounds: g.bounds.clone(),
                })
                .collect();
            let fields = s
                .fields
                .iter()
                .map(|f| FieldTypeInfo {
                    def_id: f.def_id,
                    name: f.name.clone(),
                    ty: self.unifier.lower_to_bir(&f.ty),
                    is_pub: f.is_pub,
                })
                .collect();
            structs.insert(
                sdef,
                StructTypeInfo {
                    def_id: sdef,
                    name: s.name.clone(),
                    is_pub: s.is_pub,
                    generics,
                    fields,
                    derives: Vec::new(),
                    methods: s.methods.clone(),
                },
            );
        }

        let mut enums: HashMap<DefId, EnumTypeInfo> = HashMap::new();
        for &edef in &self.enum_order {
            let e = &self.enums[&edef];
            let generics = e
                .generics
                .iter()
                .map(|g| GenericParam {
                    id: g.id,
                    name: g.name.clone(),
                    bounds: g.bounds.clone(),
                })
                .collect();
            let variants = e
                .variants
                .iter()
                .map(|v| VariantTypeInfo {
                    def_id: v.def_id,
                    name: v.name.clone(),
                    fields: v
                        .fields
                        .iter()
                        .map(|(_, fname, fty)| (fname.clone(), self.unifier.lower_to_bir(fty)))
                        .collect(),
                })
                .collect();
            enums.insert(
                edef,
                EnumTypeInfo {
                    def_id: edef,
                    name: e.name.clone(),
                    is_pub: e.is_pub,
                    generics,
                    variants,
                    derives: Vec::new(),
                    methods: e.methods.clone(),
                },
            );
        }

        compute_automatic_derives(
            &self.struct_order,
            &self.enum_order,
            &mut structs,
            &mut enums,
        );

        // Lower function & method signatures.
        let mut fn_sigs: HashMap<DefId, FnSig> = HashMap::new();
        for &fdef in &self.fn_order {
            let f = &self.fns[&fdef];
            let mut generics: Vec<GenericParam> = f
                .explicit_generics
                .iter()
                .map(|g| GenericParam {
                    id: g.id,
                    name: g.name.clone(),
                    bounds: g.bounds.clone(),
                })
                .collect();
            generics.extend(f.inferred_generics.iter().cloned());

            let self_param = f
                .self_param
                .as_ref()
                .map(|(sp_def, rty)| (*sp_def, self.unifier.lower_to_bir(rty)));
            let params: Vec<(DefId, String, BirType)> = f
                .params
                .iter()
                .map(|p| (p.def_id, p.name.clone(), self.unifier.lower_to_bir(&p.ty)))
                .collect();
            let ret_ty = self.unifier.lower_to_bir(&f.ret_ty);
            let err_ty = f.err_ty.as_ref().map(|e| self.unifier.lower_to_bir(e));

            fn_sigs.insert(
                fdef,
                FnSig {
                    def_id: fdef,
                    name: f.name.clone(),
                    is_pub: f.is_pub,
                    is_async: f.is_async,
                    generics,
                    self_param,
                    params,
                    ret_ty,
                    err_ty,
                },
            );
        }

        // Build public `.bagi` interface.
        let interface = self.build_bagi_interface(&structs, &enums, &fn_sigs);

        TypedModule {
            expr_types,
            pattern_types,
            def_types,
            fn_sigs,
            structs,
            enums,
            call_type_args,
            method_resolutions: self.method_resolutions,
            auto_try_exprs: self.auto_try_exprs,
            interface: Some(interface),
        }
    }

    fn build_bagi_interface(
        &self,
        structs: &HashMap<DefId, StructTypeInfo>,
        enums: &HashMap<DefId, EnumTypeInfo>,
        fn_sigs: &HashMap<DefId, FnSig>,
    ) -> BagiInterface {
        let bagi_structs = self
            .struct_order
            .iter()
            .filter_map(|id| structs.get(id))
            .filter(|s| s.is_pub)
            .map(|s| BagiStruct {
                name: s.name.clone(),
                generics: s.generics.clone(),
                fields: s
                    .fields
                    .iter()
                    .map(|f| (f.name.clone(), f.ty.clone(), f.is_pub))
                    .collect(),
            })
            .collect();

        let bagi_enums = self
            .enum_order
            .iter()
            .filter_map(|id| enums.get(id))
            .filter(|e| e.is_pub)
            .map(|e| BagiEnum {
                name: e.name.clone(),
                generics: e.generics.clone(),
                variants: e
                    .variants
                    .iter()
                    .map(|v| (v.name.clone(), v.fields.clone()))
                    .collect(),
            })
            .collect();

        let bagi_protocols = self
            .protocol_order
            .iter()
            .filter_map(|id| self.protocols.get(id))
            .filter(|p| p.is_pub)
            .map(|p| BagiProtocol {
                name: p.name.clone(),
                generics: p
                    .generics
                    .iter()
                    .map(|g| GenericParam {
                        id: g.id,
                        name: g.name.clone(),
                        bounds: g.bounds.clone(),
                    })
                    .collect(),
                super_traits: p.super_traits.clone(),
                methods: p
                    .methods
                    .iter()
                    .filter_map(|mid| fn_sigs.get(mid))
                    .map(fn_sig_to_bagi)
                    .collect(),
            })
            .collect();

        let bagi_functions = self
            .module
            .items
            .iter()
            .filter_map(|item_id| {
                if matches!(self.arena.item(*item_id).kind, ItemKind::Fn(_)) {
                    let def_id = self.resolved.item_defs.get(item_id)?;
                    let sig = fn_sigs.get(def_id)?;
                    if sig.is_pub {
                        return Some(fn_sig_to_bagi(sig));
                    }
                }
                None
            })
            .collect();

        let module_name = if self.module.file.0 == 0 {
            "main".to_owned()
        } else {
            format!("module_{}", self.module.file.0)
        };

        BagiInterface {
            module_name,
            structs: bagi_structs,
            enums: bagi_enums,
            protocols: bagi_protocols,
            functions: bagi_functions,
        }
    }
}

fn fn_sig_to_bagi(sig: &FnSig) -> BagiFn {
    let mut params = Vec::new();
    if let Some((_, ref rty)) = sig.self_param {
        params.push(("self".to_owned(), BorrowMode::Owned, rty.clone(), true));
    }
    for (_, pname, pty) in &sig.params {
        params.push((pname.clone(), BorrowMode::Owned, pty.clone(), false));
    }
    BagiFn {
        name: sig.name.clone(),
        is_async: sig.is_async,
        generics: sig.generics.clone(),
        params,
        ret_ty: sig.ret_ty.clone(),
        err_ty: sig.err_ty.clone(),
    }
}

// ============================================================================
// Automatic Derive Fixed-Point Computation
// ============================================================================

const STRUCT_DERIVES: &[DeriveKind] = &[
    DeriveKind::Debug,
    DeriveKind::Clone,
    DeriveKind::PartialEq,
    DeriveKind::Eq,
    DeriveKind::Hash,
    DeriveKind::Default,
];

const ENUM_DERIVES: &[DeriveKind] = &[
    DeriveKind::Debug,
    DeriveKind::Clone,
    DeriveKind::PartialEq,
    DeriveKind::Eq,
    DeriveKind::Hash,
];

fn compute_automatic_derives(
    struct_order: &[DefId],
    enum_order: &[DefId],
    structs: &mut HashMap<DefId, StructTypeInfo>,
    enums: &mut HashMap<DefId, EnumTypeInfo>,
) {
    let mut struct_flags: HashMap<StructId, HashSet<DeriveKind>> = HashMap::new();
    let mut enum_flags: HashMap<EnumId, HashSet<DeriveKind>> = HashMap::new();

    for &def_id in struct_order {
        let s = &structs[&def_id];
        let sid = StructId(struct_order.iter().position(|&d| d == def_id).unwrap_or(0) as u32);
        let _ = s;
        struct_flags.insert(sid, STRUCT_DERIVES.iter().copied().collect());
    }
    for &def_id in enum_order {
        let eid = EnumId(enum_order.iter().position(|&d| d == def_id).unwrap_or(0) as u32);
        enum_flags.insert(eid, ENUM_DERIVES.iter().copied().collect());
    }

    let mut changed = true;
    while changed {
        changed = false;
        for (i, &def_id) in struct_order.iter().enumerate() {
            let sid = StructId(i as u32);
            let s = &structs[&def_id];
            let current = struct_flags[&sid].clone();
            for dk in current {
                if !s
                    .fields
                    .iter()
                    .all(|f| bir_type_supports_derive(&f.ty, dk, &struct_flags, &enum_flags))
                {
                    struct_flags.get_mut(&sid).unwrap().remove(&dk);
                    changed = true;
                }
            }
        }
        for (i, &def_id) in enum_order.iter().enumerate() {
            let eid = EnumId(i as u32);
            let e = &enums[&def_id];
            let current = enum_flags[&eid].clone();
            for dk in current {
                let ok = e.variants.iter().all(|v| {
                    v.fields
                        .iter()
                        .all(|(_, ty)| bir_type_supports_derive(ty, dk, &struct_flags, &enum_flags))
                });
                if !ok {
                    enum_flags.get_mut(&eid).unwrap().remove(&dk);
                    changed = true;
                }
            }
        }
    }

    for (i, &def_id) in struct_order.iter().enumerate() {
        let sid = StructId(i as u32);
        let flags = &struct_flags[&sid];
        let ordered: Vec<DeriveKind> = STRUCT_DERIVES
            .iter()
            .copied()
            .filter(|dk| flags.contains(dk))
            .collect();
        structs.get_mut(&def_id).unwrap().derives = ordered;
    }
    for (i, &def_id) in enum_order.iter().enumerate() {
        let eid = EnumId(i as u32);
        let flags = &enum_flags[&eid];
        let ordered: Vec<DeriveKind> = ENUM_DERIVES
            .iter()
            .copied()
            .filter(|dk| flags.contains(dk))
            .collect();
        enums.get_mut(&def_id).unwrap().derives = ordered;
    }
}

fn bir_type_supports_derive(
    ty: &BirType,
    dk: DeriveKind,
    struct_flags: &HashMap<StructId, HashSet<DeriveKind>>,
    enum_flags: &HashMap<EnumId, HashSet<DeriveKind>>,
) -> bool {
    match ty {
        BirType::F32 | BirType::F64 => !matches!(dk, DeriveKind::Eq | DeriveKind::Hash),
        BirType::Unit
        | BirType::Never
        | BirType::Bool
        | BirType::I8
        | BirType::I16
        | BirType::I32
        | BirType::I64
        | BirType::Isize
        | BirType::U8
        | BirType::U16
        | BirType::U32
        | BirType::U64
        | BirType::Usize
        | BirType::Char => true,
        BirType::Str => !matches!(dk, DeriveKind::Copy),
        BirType::Option(inner) => match dk {
            DeriveKind::Default => true, // `Option<T>::default()` is `None` regardless of `T`.
            _ => bir_type_supports_derive(inner, dk, struct_flags, enum_flags),
        },
        BirType::Result { ok, err } => match dk {
            DeriveKind::Default => false,
            _ => {
                bir_type_supports_derive(ok, dk, struct_flags, enum_flags)
                    && bir_type_supports_derive(err, dk, struct_flags, enum_flags)
            }
        },
        BirType::Tuple(elems) => elems
            .iter()
            .all(|e| bir_type_supports_derive(e, dk, struct_flags, enum_flags)),
        BirType::List(elem) => match dk {
            DeriveKind::Copy => false,
            DeriveKind::Default => true,
            _ => bir_type_supports_derive(elem, dk, struct_flags, enum_flags),
        },
        BirType::Dict { key, value } => match dk {
            DeriveKind::Copy | DeriveKind::Hash => false,
            DeriveKind::Default => true,
            _ => {
                bir_type_supports_derive(key, dk, struct_flags, enum_flags)
                    && bir_type_supports_derive(value, dk, struct_flags, enum_flags)
            }
        },
        BirType::Struct { id, type_args, .. } => {
            let base_ok = struct_flags.get(id).is_some_and(|s| s.contains(&dk));
            base_ok
                && type_args
                    .iter()
                    .all(|a| bir_type_supports_derive(a, dk, struct_flags, enum_flags))
        }
        BirType::Enum { id, type_args, .. } => {
            let base_ok = enum_flags.get(id).is_some_and(|s| s.contains(&dk));
            base_ok
                && type_args
                    .iter()
                    .all(|a| bir_type_supports_derive(a, dk, struct_flags, enum_flags))
        }
        BirType::SmartPtr { inner, .. } => match dk {
            DeriveKind::Copy => false,
            _ => bir_type_supports_derive(inner, dk, struct_flags, enum_flags),
        },
        BirType::TypeParam { .. } => matches!(dk, DeriveKind::Debug | DeriveKind::Clone),
        BirType::Named { name, .. } => {
            let Some(spec) = StdRegistry::global().find_type(name) else {
                return false;
            };
            match dk {
                DeriveKind::Copy => spec.is_copy,
                DeriveKind::Clone => spec.is_clone,
                DeriveKind::Debug => spec.is_debug,
                _ => false,
            }
        }
        BirType::FnPtr { .. } | BirType::Future(_) | BirType::Ref { .. } | BirType::Opaque(_) => {
            false
        }
    }
}
