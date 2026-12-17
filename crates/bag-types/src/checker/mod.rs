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

mod calls;
mod decls;
mod derives;
mod expr;
mod scc;
mod stmt;
use derives::compute_automatic_derives;
mod patterns;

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

    // Helper Lookups (with span-collision fallback)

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

    // Unification Helpers (with `T -> T?` and `T -> SmartPtr(T)` lifting)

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

    // Validation & Lints (`L0003`)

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

    // Phase 6: Final Lowering to `TypedModule`, Derives & `.bagi`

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
