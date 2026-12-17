//! Cross-module static type checking and `.bagi` interface propagation for Lane 7 (`modules`).
//!
//! Feeds compiled dependency modules' `.bagi` interfaces (plus methods, constants, type aliases,
//! and default-value metadata) into `bag-types`'s bidirectional Hindley-Milner checker via
//! shadow phantom declarations so unannotated `pub def` functions, `pub struct` fields/methods,
//! `pub enum` variants, generics with inferred trait bounds, and `raises E` signatures are
//! statically checked across module boundaries without modifying `checker.rs`.

use std::collections::HashMap;

use bag_ast::{
    AstArena, Block, CompClause, ConstDecl, EnumDecl, Expr, ExprId, ExprKind, FStringSegment,
    FieldDecl, FnDecl, GenericParam as AstGenericParam, Item, ItemId, ItemKind, Module, Param,
    PatternId, PatternKind, ProtocolDecl, SelfParam, StmtId, StmtKind, StructDecl, TypeAliasDecl,
    TypeExpr, TypeId, TypeKind, VariantDecl, VariantField, VariantFields, Visibility,
};
use bag_bir::{
    BagiFn, BagiInterface, BirType, BorrowMode, EnumId, GenericParam, SmartPtrKind, StructId,
};
use bag_diag::{codes, Diagnostic, DiagnosticBag};
use bag_resolve::modules::{
    collect_local_import_bindings, resolve_expr_import_chain, resolve_type_import_chain,
    LocalImportBinding,
};
use bag_resolve::{DefId, DefKind, ResolvedModule};
use bag_span::{FileId, Span};

use crate::{FnSig, TypedModule};

/// High-bit tag applied to external `StructId`/`EnumId` handles so `bag-ownership` never
/// confuses an imported type ID with a local struct/enum ID in the current module.
const EXTERNAL_TYPE_ID_TAG: u32 = 0x8000_0000;

/// Additional per-module typed metadata beyond [`BagiInterface`] (inherent methods on structs and
/// enums, public constants, public type aliases, and default-argument flags).
#[derive(Clone, Debug, Default)]
pub struct ExternalModuleExtras {
    pub struct_methods: HashMap<String, Vec<BagiFn>>,
    pub enum_methods: HashMap<String, Vec<BagiFn>>,
    pub consts: Vec<(String, BirType)>,
    pub type_aliases: Vec<(String, BirType)>,
    pub struct_field_defaults: HashMap<(String, String), bool>,
    pub fn_param_defaults: HashMap<String, Vec<bool>>,
}

/// Map of local module path (`["utils"]`, `["models", "user"]`) -> compiled `.bagi` interface
/// and optional rich cross-module extras.
#[derive(Clone, Debug, Default)]
pub struct ExternalModuleInterfaces {
    pub interfaces: HashMap<Vec<String>, BagiInterface>,
    pub extras: HashMap<Vec<String>, ExternalModuleExtras>,
}

impl ExternalModuleInterfaces {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, path: Vec<String>, interface: BagiInterface) {
        self.interfaces.insert(path, interface);
    }

    pub fn insert_with_extras(
        &mut self,
        path: Vec<String>,
        interface: BagiInterface,
        extras: ExternalModuleExtras,
    ) {
        self.interfaces.insert(path.clone(), interface);
        self.extras.insert(path, extras);
    }

    pub fn get(&self, path: &[String]) -> Option<&BagiInterface> {
        self.interfaces.get(path)
    }

    pub fn get_extras(&self, path: &[String]) -> Option<&ExternalModuleExtras> {
        self.extras.get(path)
    }

    /// Splits a canonical path like `["models", "user", "User", "new"]` into the longest
    /// matching external module prefix and the remaining item/member segments.
    pub fn split_module_prefix<'a>(
        &self,
        full_path: &'a [String],
    ) -> Option<(&'a [String], &'a [String])> {
        for split in (1..=full_path.len()).rev() {
            let prefix = &full_path[..split];
            if self.interfaces.contains_key(prefix) {
                return Some((prefix, &full_path[split..]));
            }
        }
        None
    }
}

/// Canonical Rust-qualified type name for an external local-module struct or enum.
pub fn canonical_external_type_name(mod_path: &[String], item_name: &str) -> String {
    format!("crate::{}::{item_name}", mod_path.join("::"))
}

/// Extracts rich cross-module metadata (struct/enum methods, public constants, public type
/// aliases, and default-argument flags) from a compiled module's AST and [`TypedModule`].
pub fn extract_external_extras(
    arena: &AstArena,
    module: &Module,
    resolved: &ResolvedModule,
    typed: &TypedModule,
) -> ExternalModuleExtras {
    let mut extras = ExternalModuleExtras::default();

    for &item_id in &module.items {
        match &arena.item(item_id).kind {
            ItemKind::Struct(decl) if decl.vis.is_pub() => {
                let sname = arena.resolve(decl.name).to_owned();
                for f in &decl.fields {
                    if f.default.is_some() {
                        extras
                            .struct_field_defaults
                            .insert((sname.clone(), arena.resolve(f.name).to_owned()), true);
                    }
                }
                if let Some(&sdef) = resolved.item_defs.get(&item_id) {
                    if let Some(sinfo) = typed.structs.get(&sdef) {
                        let methods: Vec<BagiFn> = sinfo
                            .methods
                            .iter()
                            .filter_map(|mid| typed.fn_sigs.get(mid))
                            .map(fn_sig_to_bagi_fn)
                            .collect();
                        if !methods.is_empty() {
                            extras.struct_methods.insert(sname, methods);
                        }
                    }
                }
            }
            ItemKind::Enum(decl) if decl.vis.is_pub() => {
                let ename = arena.resolve(decl.name).to_owned();
                if let Some(&edef) = resolved.item_defs.get(&item_id) {
                    if let Some(einfo) = typed.enums.get(&edef) {
                        let methods: Vec<BagiFn> = einfo
                            .methods
                            .iter()
                            .filter_map(|mid| typed.fn_sigs.get(mid))
                            .map(fn_sig_to_bagi_fn)
                            .collect();
                        if !methods.is_empty() {
                            extras.enum_methods.insert(ename, methods);
                        }
                    }
                }
            }
            ItemKind::Fn(decl) if decl.vis.is_pub() => {
                let fname = arena.resolve(decl.name).to_owned();
                let defaults: Vec<bool> = decl.params.iter().map(|p| p.default.is_some()).collect();
                if defaults.iter().any(|&d| d) {
                    extras.fn_param_defaults.insert(fname, defaults);
                }
            }
            ItemKind::Const(decl) if decl.vis.is_pub() => {
                let cname = arena.resolve(decl.name).to_owned();
                if let Some(&cdef) = resolved.item_defs.get(&item_id) {
                    if let Some(ty) = typed.def_types.get(&cdef) {
                        extras.consts.push((cname, ty.clone()));
                    }
                }
            }
            ItemKind::TypeAlias(decl) if decl.vis.is_pub() => {
                let tname = arena.resolve(decl.name).to_owned();
                if let Some(&tdef) = resolved.item_defs.get(&item_id) {
                    if let Some(ty) = typed.def_types.get(&tdef) {
                        extras.type_aliases.push((tname, ty.clone()));
                    }
                }
            }
            _ => {}
        }
    }

    extras
}

fn fn_sig_to_bagi_fn(sig: &FnSig) -> BagiFn {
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

/// Type-checks `module` with external local-module `.bagi` interfaces and extras so cross-module
/// calls, struct/enum constructions, field/method accesses, generics, and `raises E` signatures
/// are statically checked.
pub fn typecheck_with_external_modules(
    arena: &AstArena,
    module: &Module,
    resolved: &ResolvedModule,
    externals: &ExternalModuleInterfaces,
    diags: &mut DiagnosticBag,
) -> TypedModule {
    if externals.interfaces.is_empty() {
        return crate::typecheck(arena, module, resolved, diags);
    }

    let orig_def_count = resolved.defs.len();
    let mut shadow_arena = arena.clone();
    let mut shadow_module = module.clone();
    let mut shadow_resolved = resolved.clone();

    let mut synth = PhantomSynth::new(&mut shadow_arena, &mut shadow_module, &mut shadow_resolved);
    synth.synthesize_all(externals);

    let phantom_defs = synth.phantom_defs;
    let phantom_variants = synth.phantom_variants;
    let phantom_methods = synth.phantom_methods;
    let phantom_fn_generics = synth.phantom_fn_generics;

    let bindings = collect_local_import_bindings(arena, module, resolved);
    let mut generic_calls: Vec<(ExprId, DefId, Span)> = Vec::new();
    if !bindings.is_empty() {
        let mut rebinder = ShadowRebinder {
            arena,
            orig_resolved: resolved,
            shadow_resolved: &mut shadow_resolved,
            externals,
            bindings: &bindings,
            phantom_defs: &phantom_defs,
            phantom_variants: &phantom_variants,
            phantom_methods: &phantom_methods,
            phantom_fn_generics: &phantom_fn_generics,
            generic_calls: &mut generic_calls,
        };
        rebinder.rebind_module(module);
    }

    let mut typed = crate::typecheck(&shadow_arena, &shadow_module, &shadow_resolved, diags);

    // Check trait bounds on calls to generic external functions/methods (e.g. unannotated
    // `pub def add(a, b): return a + b` generalized to `[T: Add]`).
    for (call_expr, fn_def, call_span) in &generic_calls {
        let Some((fname, generics)) = phantom_fn_generics.get(fn_def) else {
            continue;
        };
        let Some(targs) = typed.call_type_args.get(call_expr) else {
            continue;
        };
        for (gp, arg_ty) in generics.iter().zip(targs.iter()) {
            for bound in &gp.bounds {
                if !bir_type_satisfies_trait(arg_ty, &bound.trait_name) {
                    diags.emit(
                        Diagnostic::error(
                            codes::E0302,
                            format!(
                                "type `{}` does not satisfy required trait `{}` in call to `{fname}`",
                                bag_bir::format_type(arg_ty),
                                bound.trait_name
                            ),
                        )
                        .with_primary_label(
                            *call_span,
                            format!(
                                "`{}` does not implement `{}`",
                                bag_bir::format_type(arg_ty),
                                bound.trait_name
                            ),
                        ),
                    );
                }
            }
        }
    }

    // Prune phantom declarations from module-owned side tables and tag external StructId/EnumId
    // handles with `EXTERNAL_TYPE_ID_TAG` so `bag-ownership` never collides them with local IDs.
    typed.structs.retain(|id, _| id.index() < orig_def_count);
    typed.enums.retain(|id, _| id.index() < orig_def_count);
    typed.fn_sigs.retain(|id, _| id.index() < orig_def_count);
    typed.def_types.retain(|id, _| id.index() < orig_def_count);
    tag_external_types_in_typed_module(&mut typed);

    typed
}

fn tag_external_types_in_typed_module(typed: &mut TypedModule) {
    for ty in typed.expr_types.values_mut() {
        tag_external_bir_type(ty);
    }
    for ty in typed.pattern_types.values_mut() {
        tag_external_bir_type(ty);
    }
    for ty in typed.def_types.values_mut() {
        tag_external_bir_type(ty);
    }
    for sig in typed.fn_sigs.values_mut() {
        if let Some((_, ref mut rty)) = sig.self_param {
            tag_external_bir_type(rty);
        }
        for (_, _, pty) in &mut sig.params {
            tag_external_bir_type(pty);
        }
        tag_external_bir_type(&mut sig.ret_ty);
        if let Some(ref mut ety) = sig.err_ty {
            tag_external_bir_type(ety);
        }
    }
    for s in typed.structs.values_mut() {
        for f in &mut s.fields {
            tag_external_bir_type(&mut f.ty);
        }
    }
    for e in typed.enums.values_mut() {
        for v in &mut e.variants {
            for (_, fty) in &mut v.fields {
                tag_external_bir_type(fty);
            }
        }
    }
    for targs in typed.call_type_args.values_mut() {
        for ty in targs {
            tag_external_bir_type(ty);
        }
    }
}

fn tag_external_bir_type(ty: &mut BirType) {
    match ty {
        BirType::Struct {
            id,
            name,
            type_args,
        } => {
            if name.starts_with("crate::") {
                *id = StructId(id.0 | EXTERNAL_TYPE_ID_TAG);
            }
            for a in type_args {
                tag_external_bir_type(a);
            }
        }
        BirType::Enum {
            id,
            name,
            type_args,
        } => {
            if name.starts_with("crate::") {
                *id = EnumId(id.0 | EXTERNAL_TYPE_ID_TAG);
            }
            for a in type_args {
                tag_external_bir_type(a);
            }
        }
        BirType::Option(inner)
        | BirType::List(inner)
        | BirType::Future(inner)
        | BirType::SmartPtr { inner, .. }
        | BirType::Ref { inner, .. } => tag_external_bir_type(inner),
        BirType::Result { ok, err } => {
            tag_external_bir_type(ok);
            tag_external_bir_type(err);
        }
        BirType::Dict { key, value } => {
            tag_external_bir_type(key);
            tag_external_bir_type(value);
        }
        BirType::Tuple(elems) => {
            for e in elems {
                tag_external_bir_type(e);
            }
        }
        BirType::FnPtr { params, ret } => {
            for p in params {
                tag_external_bir_type(p);
            }
            tag_external_bir_type(ret);
        }
        BirType::Named { type_args, .. } => {
            for a in type_args {
                tag_external_bir_type(a);
            }
        }
        _ => {}
    }
}

/// Checks whether a concrete [`BirType`] satisfies an inferred or explicit trait bound.
fn bir_type_satisfies_trait(ty: &BirType, trait_name: &str) -> bool {
    match ty {
        BirType::TypeParam { .. } | BirType::Never | BirType::Opaque(_) => true,
        BirType::I8
        | BirType::I16
        | BirType::I32
        | BirType::I64
        | BirType::Isize
        | BirType::U8
        | BirType::U16
        | BirType::U32
        | BirType::U64
        | BirType::Usize => matches!(
            trait_name,
            "Add"
                | "Sub"
                | "Mul"
                | "Div"
                | "Rem"
                | "Neg"
                | "BitAnd"
                | "BitOr"
                | "BitXor"
                | "Shl"
                | "Shr"
                | "Eq"
                | "PartialEq"
                | "Ord"
                | "PartialOrd"
                | "Display"
                | "Debug"
                | "Clone"
                | "Copy"
                | "Default"
                | "Hash"
        ),
        BirType::F32 | BirType::F64 => matches!(
            trait_name,
            "Add"
                | "Sub"
                | "Mul"
                | "Div"
                | "Rem"
                | "Neg"
                | "PartialEq"
                | "PartialOrd"
                | "Display"
                | "Debug"
                | "Clone"
                | "Copy"
                | "Default"
        ),
        BirType::Bool => matches!(
            trait_name,
            "Eq" | "PartialEq"
                | "Ord"
                | "PartialOrd"
                | "Display"
                | "Debug"
                | "Clone"
                | "Copy"
                | "Default"
                | "Hash"
        ),
        BirType::Char => matches!(
            trait_name,
            "Eq" | "PartialEq"
                | "Ord"
                | "PartialOrd"
                | "Display"
                | "Debug"
                | "Clone"
                | "Copy"
                | "Default"
                | "Hash"
        ),
        BirType::Str => matches!(
            trait_name,
            "Add"
                | "Eq"
                | "PartialEq"
                | "Ord"
                | "PartialOrd"
                | "Display"
                | "Debug"
                | "Clone"
                | "Default"
                | "Hash"
        ),
        BirType::Unit => matches!(
            trait_name,
            "Eq" | "PartialEq" | "Debug" | "Clone" | "Copy" | "Default" | "Hash"
        ),
        BirType::Struct { .. } | BirType::Enum { .. } | BirType::Named { .. } => {
            // Structs/enums auto-derive Debug/Clone/PartialEq/Eq/Hash/Default as appropriate;
            // allow standard traits conservatively and reject arithmetic ops unless implemented.
            !matches!(
                trait_name,
                "Add"
                    | "Sub"
                    | "Mul"
                    | "Div"
                    | "Rem"
                    | "Neg"
                    | "BitAnd"
                    | "BitOr"
                    | "BitXor"
                    | "Shl"
                    | "Shr"
            )
        }
        BirType::List(_) | BirType::Option(_) | BirType::Tuple(_) => matches!(
            trait_name,
            "Debug" | "Clone" | "PartialEq" | "Eq" | "Default" | "Hash"
        ),
        BirType::Dict { .. } => matches!(
            trait_name,
            "Debug" | "Clone" | "PartialEq" | "Eq" | "Default"
        ),
        BirType::Result { .. } => matches!(trait_name, "Debug" | "Clone" | "PartialEq" | "Eq"),
        BirType::SmartPtr { inner, .. } | BirType::Ref { inner, .. } => {
            bir_type_satisfies_trait(inner, trait_name)
        }
        BirType::FnPtr { .. } | BirType::Future(_) => false,
    }
}

struct PhantomSynth<'a> {
    arena: &'a mut AstArena,
    module: &'a mut Module,
    resolved: &'a mut ResolvedModule,
    next_span_pos: u32,
    phantom_defs: HashMap<(Vec<String>, String), DefId>,
    phantom_by_canon: HashMap<String, DefId>,
    phantom_variants: HashMap<(Vec<String>, String, String), DefId>,
    phantom_methods: HashMap<(Vec<String>, String, String), DefId>,
    phantom_fn_generics: HashMap<DefId, (String, Vec<GenericParam>)>,
}

impl<'a> PhantomSynth<'a> {
    fn new(
        arena: &'a mut AstArena,
        module: &'a mut Module,
        resolved: &'a mut ResolvedModule,
    ) -> Self {
        Self {
            arena,
            module,
            resolved,
            next_span_pos: 1,
            phantom_defs: HashMap::new(),
            phantom_by_canon: HashMap::new(),
            phantom_variants: HashMap::new(),
            phantom_methods: HashMap::new(),
            phantom_fn_generics: HashMap::new(),
        }
    }

    fn fresh_span(&mut self) -> Span {
        let start = self.next_span_pos;
        self.next_span_pos += 2;
        Span::new(FileId(u32::MAX - 1), start, start + 1)
    }

    fn synthesize_all(&mut self, externals: &ExternalModuleInterfaces) {
        let mut paths: Vec<Vec<String>> = externals.interfaces.keys().cloned().collect();
        paths.sort();

        // Pass A: Pre-allocate DefIds for all external types, functions, protocols, aliases, consts
        // so cross-references between external types resolve cleanly in Pass B.
        for mod_path in &paths {
            let iface = &externals.interfaces[mod_path];
            let extras = externals.extras.get(mod_path);

            for s in &iface.structs {
                let canon = canonical_external_type_name(mod_path, &s.name);
                let sym = self.arena.intern(&canon);
                let span = self.fresh_span();
                let did = self.resolved.alloc_def(
                    canon.clone(),
                    Some(sym),
                    DefKind::Struct,
                    None,
                    false,
                    span,
                );
                self.phantom_defs
                    .insert((mod_path.clone(), s.name.clone()), did);
                self.phantom_by_canon.insert(canon, did);
            }
            for e in &iface.enums {
                let canon = canonical_external_type_name(mod_path, &e.name);
                let sym = self.arena.intern(&canon);
                let span = self.fresh_span();
                let did = self.resolved.alloc_def(
                    canon.clone(),
                    Some(sym),
                    DefKind::Enum,
                    None,
                    false,
                    span,
                );
                self.phantom_defs
                    .insert((mod_path.clone(), e.name.clone()), did);
                self.phantom_by_canon.insert(canon, did);
            }
            for p in &iface.protocols {
                let canon = canonical_external_type_name(mod_path, &p.name);
                let sym = self.arena.intern(&canon);
                let span = self.fresh_span();
                let did = self.resolved.alloc_def(
                    canon.clone(),
                    Some(sym),
                    DefKind::Protocol,
                    None,
                    false,
                    span,
                );
                self.phantom_defs
                    .insert((mod_path.clone(), p.name.clone()), did);
                self.phantom_by_canon.insert(canon, did);
            }
            if let Some(ex) = extras {
                for (tname, _) in &ex.type_aliases {
                    let canon = canonical_external_type_name(mod_path, tname);
                    let sym = self.arena.intern(&canon);
                    let span = self.fresh_span();
                    let did = self.resolved.alloc_def(
                        canon.clone(),
                        Some(sym),
                        DefKind::TypeAlias,
                        None,
                        false,
                        span,
                    );
                    self.phantom_defs
                        .insert((mod_path.clone(), tname.clone()), did);
                    self.phantom_by_canon.insert(canon, did);
                }
                for (cname, _) in &ex.consts {
                    let sym = self.arena.intern(cname);
                    let span = self.fresh_span();
                    let did = self.resolved.alloc_def(
                        cname.clone(),
                        Some(sym),
                        DefKind::Const,
                        None,
                        false,
                        span,
                    );
                    self.phantom_defs
                        .insert((mod_path.clone(), cname.clone()), did);
                }
            }
            for f in &iface.functions {
                // Skip method duplicates if `BagiInterface::from_module` included inherent methods
                // (those have `is_self == true` on param 0).
                if f.params.first().is_some_and(|p| p.3) {
                    continue;
                }
                // Avoid overwriting an existing struct/enum/const entry if names collide.
                if self
                    .phantom_defs
                    .contains_key(&(mod_path.clone(), f.name.clone()))
                {
                    continue;
                }
                let sym = self.arena.intern(&f.name);
                let span = self.fresh_span();
                let did = self.resolved.alloc_def(
                    f.name.clone(),
                    Some(sym),
                    DefKind::Fn,
                    None,
                    false,
                    span,
                );
                self.phantom_defs
                    .insert((mod_path.clone(), f.name.clone()), did);
                if !f.generics.is_empty() {
                    self.phantom_fn_generics
                        .insert(did, (f.name.clone(), f.generics.clone()));
                }
            }
        }

        // Pass B: Build full phantom AST items and append to `self.module.items`.
        for mod_path in &paths {
            let iface = &externals.interfaces[mod_path];
            let extras = externals.extras.get(mod_path);

            // Type aliases first
            if let Some(ex) = extras {
                for (tname, target_bir) in &ex.type_aliases {
                    let did = self.phantom_defs[&(mod_path.clone(), tname.clone())];
                    let span = self.resolved.def(did).span;
                    let sym = self.resolved.def(did).symbol.unwrap();
                    let empty_tp = HashMap::new();
                    let ty_id = self.bir_to_ast_type(target_bir, mod_path, &empty_tp);
                    let item_id = self.arena.alloc_item(Item {
                        kind: ItemKind::TypeAlias(TypeAliasDecl {
                            vis: Visibility::Private,
                            name: sym,
                            generics: Vec::new(),
                            ty: ty_id,
                            span,
                        }),
                        span,
                    });
                    self.resolved.item_defs.insert(item_id, did);
                    self.module.items.push(item_id);
                }
            }

            // Structs (with fields and methods)
            for s in &iface.structs {
                let sdef = self.phantom_defs[&(mod_path.clone(), s.name.clone())];
                let span = self.resolved.def(sdef).span;
                let ssym = self.resolved.def(sdef).symbol.unwrap();
                let (ast_generics, tp_map) =
                    self.build_generic_params(&s.generics, Some(sdef), mod_path);

                let mut fields = Vec::with_capacity(s.fields.len());
                for (fname, fty, _) in &s.fields {
                    let fsym = self.arena.intern(fname);
                    let fspan = self.fresh_span();
                    let fdef = self.resolved.alloc_def(
                        fname.clone(),
                        Some(fsym),
                        DefKind::Field,
                        Some(sdef),
                        true,
                        fspan,
                    );
                    self.resolved.decl_defs.insert(fspan, fdef);
                    let ast_ty = self.bir_to_ast_type(fty, mod_path, &tp_map);
                    let has_default = extras.is_some_and(|ex| {
                        ex.struct_field_defaults
                            .get(&(s.name.clone(), fname.clone()))
                            .copied()
                            .unwrap_or(false)
                    });
                    let default = has_default.then(|| {
                        let dspan = self.fresh_span();
                        self.arena.alloc_expr(Expr {
                            kind: ExprKind::Error,
                            span: dspan,
                        })
                    });
                    fields.push(FieldDecl {
                        vis: Visibility::Private,
                        name: fsym,
                        ty: Some(ast_ty),
                        default,
                        span: fspan,
                    });
                }

                let mut methods = Vec::new();
                if let Some(m_list) = extras.and_then(|ex| ex.struct_methods.get(&s.name)) {
                    for m in m_list {
                        let (mdecl, mdef) = self.build_method_decl(m, sdef, mod_path, &tp_map);
                        self.phantom_methods
                            .insert((mod_path.clone(), s.name.clone(), m.name.clone()), mdef);
                        if !m.generics.is_empty() {
                            self.phantom_fn_generics.insert(
                                mdef,
                                (format!("{}.{}", s.name, m.name), m.generics.clone()),
                            );
                        }
                        methods.push(mdecl);
                    }
                }

                let item_id = self.arena.alloc_item(Item {
                    kind: ItemKind::Struct(StructDecl {
                        vis: Visibility::Private,
                        name: ssym,
                        generics: ast_generics,
                        protocols: Vec::new(),
                        fields,
                        methods,
                        span,
                    }),
                    span,
                });
                self.resolved.item_defs.insert(item_id, sdef);
                self.module.items.push(item_id);
            }

            // Enums (with variants and methods)
            for e in &iface.enums {
                let edef = self.phantom_defs[&(mod_path.clone(), e.name.clone())];
                let span = self.resolved.def(edef).span;
                let esym = self.resolved.def(edef).symbol.unwrap();
                let (ast_generics, tp_map) =
                    self.build_generic_params(&e.generics, Some(edef), mod_path);

                let mut variants = Vec::with_capacity(e.variants.len());
                for (vname, vfields) in &e.variants {
                    let vsym = self.arena.intern(vname);
                    let vspan = self.fresh_span();
                    let vdef = self.resolved.alloc_def(
                        vname.clone(),
                        Some(vsym),
                        DefKind::Variant,
                        Some(edef),
                        true,
                        vspan,
                    );
                    self.resolved.decl_defs.insert(vspan, vdef);
                    self.phantom_variants
                        .insert((mod_path.clone(), e.name.clone(), vname.clone()), vdef);

                    let ast_vfields = if vfields.is_empty() {
                        VariantFields::Unit
                    } else if vfields.iter().all(|(fnm, _)| {
                        fnm.is_empty()
                            || fnm.starts_with('_')
                            || fnm.chars().all(|c| c.is_ascii_digit())
                    }) {
                        VariantFields::Tuple(
                            vfields
                                .iter()
                                .map(|(_, fty)| {
                                    let fspan = self.fresh_span();
                                    VariantField {
                                        name: None,
                                        ty: self.bir_to_ast_type(fty, mod_path, &tp_map),
                                        span: fspan,
                                    }
                                })
                                .collect(),
                        )
                    } else {
                        VariantFields::Struct(
                            vfields
                                .iter()
                                .map(|(fnm, fty)| {
                                    let fsym = self.arena.intern(fnm);
                                    let fspan = self.fresh_span();
                                    let fdef = self.resolved.alloc_def(
                                        fnm.clone(),
                                        Some(fsym),
                                        DefKind::Field,
                                        Some(vdef),
                                        true,
                                        fspan,
                                    );
                                    self.resolved.decl_defs.insert(fspan, fdef);
                                    FieldDecl {
                                        vis: Visibility::Private,
                                        name: fsym,
                                        ty: Some(self.bir_to_ast_type(fty, mod_path, &tp_map)),
                                        default: None,
                                        span: fspan,
                                    }
                                })
                                .collect(),
                        )
                    };

                    variants.push(VariantDecl {
                        name: vsym,
                        fields: ast_vfields,
                        span: vspan,
                    });
                }

                let mut methods = Vec::new();
                if let Some(m_list) = extras.and_then(|ex| ex.enum_methods.get(&e.name)) {
                    for m in m_list {
                        let (mdecl, mdef) = self.build_method_decl(m, edef, mod_path, &tp_map);
                        self.phantom_methods
                            .insert((mod_path.clone(), e.name.clone(), m.name.clone()), mdef);
                        if !m.generics.is_empty() {
                            self.phantom_fn_generics.insert(
                                mdef,
                                (format!("{}.{}", e.name, m.name), m.generics.clone()),
                            );
                        }
                        methods.push(mdecl);
                    }
                }

                let item_id = self.arena.alloc_item(Item {
                    kind: ItemKind::Enum(EnumDecl {
                        vis: Visibility::Private,
                        name: esym,
                        generics: ast_generics,
                        variants,
                        methods,
                        span,
                    }),
                    span,
                });
                self.resolved.item_defs.insert(item_id, edef);
                self.module.items.push(item_id);
            }

            // Protocols
            for p in &iface.protocols {
                let pdef = self.phantom_defs[&(mod_path.clone(), p.name.clone())];
                let span = self.resolved.def(pdef).span;
                let psym = self.resolved.def(pdef).symbol.unwrap();
                let (ast_generics, tp_map) =
                    self.build_generic_params(&p.generics, Some(pdef), mod_path);
                let mut methods = Vec::with_capacity(p.methods.len());
                for m in &p.methods {
                    let (mdecl, _) = self.build_method_decl(m, pdef, mod_path, &tp_map);
                    methods.push(mdecl);
                }
                let item_id = self.arena.alloc_item(Item {
                    kind: ItemKind::Protocol(ProtocolDecl {
                        vis: Visibility::Private,
                        name: psym,
                        generics: ast_generics,
                        super_protocols: Vec::new(),
                        methods,
                        span,
                    }),
                    span,
                });
                self.resolved.item_defs.insert(item_id, pdef);
                self.module.items.push(item_id);
            }

            // Constants
            if let Some(ex) = extras {
                for (cname, cty) in &ex.consts {
                    let cdef = self.phantom_defs[&(mod_path.clone(), cname.clone())];
                    let span = self.resolved.def(cdef).span;
                    let csym = self.resolved.def(cdef).symbol.unwrap();
                    let empty_tp = HashMap::new();
                    let ty_id = self.bir_to_ast_type(cty, mod_path, &empty_tp);
                    let val_span = self.fresh_span();
                    let val_expr = self.arena.alloc_expr(Expr {
                        kind: ExprKind::Error,
                        span: val_span,
                    });
                    let item_id = self.arena.alloc_item(Item {
                        kind: ItemKind::Const(ConstDecl {
                            vis: Visibility::Private,
                            name: csym,
                            ty: Some(ty_id),
                            value: val_expr,
                            span,
                        }),
                        span,
                    });
                    self.resolved.item_defs.insert(item_id, cdef);
                    self.module.items.push(item_id);
                }
            }

            // Free functions
            for f in &iface.functions {
                if f.params.first().is_some_and(|p| p.3) {
                    continue;
                }
                let Some(&fdef) = self.phantom_defs.get(&(mod_path.clone(), f.name.clone())) else {
                    continue;
                };
                if self.resolved.def(fdef).kind != DefKind::Fn {
                    continue;
                }
                let span = self.resolved.def(fdef).span;
                let fsym = self.resolved.def(fdef).symbol.unwrap();
                let (ast_generics, tp_map) =
                    self.build_generic_params(&f.generics, Some(fdef), mod_path);

                let param_defaults = extras.and_then(|ex| ex.fn_param_defaults.get(&f.name));
                let mut params = Vec::with_capacity(f.params.len());
                for (idx, (pname, _, pty, _)) in f.params.iter().enumerate() {
                    let psym = self.arena.intern(pname);
                    let pspan = self.fresh_span();
                    let pdef = self.resolved.alloc_def(
                        pname.clone(),
                        Some(psym),
                        DefKind::Param,
                        Some(fdef),
                        false,
                        pspan,
                    );
                    self.resolved.decl_defs.insert(pspan, pdef);
                    let ast_ty = self.bir_to_ast_type(pty, mod_path, &tp_map);
                    let has_default = param_defaults
                        .and_then(|ds| ds.get(idx))
                        .copied()
                        .unwrap_or(false);
                    let default = has_default.then(|| {
                        let dspan = self.fresh_span();
                        self.arena.alloc_expr(Expr {
                            kind: ExprKind::Error,
                            span: dspan,
                        })
                    });
                    params.push(Param {
                        name: psym,
                        ty: Some(ast_ty),
                        default,
                        span: pspan,
                    });
                }

                let ret_ty = Some(self.bir_to_ast_type(&f.ret_ty, mod_path, &tp_map));
                let raises_ty = f
                    .err_ty
                    .as_ref()
                    .map(|e| self.bir_to_ast_type(e, mod_path, &tp_map));

                let item_id = self.arena.alloc_item(Item {
                    kind: ItemKind::Fn(FnDecl {
                        vis: Visibility::Private,
                        is_async: f.is_async,
                        name: fsym,
                        generics: ast_generics,
                        self_param: None,
                        params,
                        ret_ty,
                        raises_ty,
                        body: None,
                        span,
                    }),
                    span,
                });
                self.resolved.item_defs.insert(item_id, fdef);
                self.module.items.push(item_id);
            }
        }
    }

    fn build_method_decl(
        &mut self,
        m: &BagiFn,
        owner_def: DefId,
        mod_path: &[String],
        owner_tp_map: &HashMap<String, DefId>,
    ) -> (FnDecl, DefId) {
        let msym = self.arena.intern(&m.name);
        let mspan = self.fresh_span();
        let mdef = self.resolved.alloc_def(
            m.name.clone(),
            Some(msym),
            DefKind::Method,
            Some(owner_def),
            true,
            mspan,
        );
        self.resolved.decl_defs.insert(mspan, mdef);

        let (ast_generics, mut tp_map) =
            self.build_generic_params(&m.generics, Some(mdef), mod_path);
        for (k, v) in owner_tp_map {
            tp_map.entry(k.clone()).or_insert(*v);
        }

        let mut self_param = None;
        let mut params = Vec::new();
        for (pname, _, pty, is_self) in &m.params {
            if *is_self {
                let spspan = self.fresh_span();
                let spdef = self.resolved.alloc_def(
                    "self",
                    self.arena.interner.get("self"),
                    DefKind::SelfParam,
                    Some(mdef),
                    false,
                    spspan,
                );
                self.resolved.decl_defs.insert(spspan, spdef);
                self_param = Some(SelfParam { span: spspan });
            } else {
                let psym = self.arena.intern(pname);
                let pspan = self.fresh_span();
                let pdef = self.resolved.alloc_def(
                    pname.clone(),
                    Some(psym),
                    DefKind::Param,
                    Some(mdef),
                    false,
                    pspan,
                );
                self.resolved.decl_defs.insert(pspan, pdef);
                let ast_ty = self.bir_to_ast_type(pty, mod_path, &tp_map);
                params.push(Param {
                    name: psym,
                    ty: Some(ast_ty),
                    default: None,
                    span: pspan,
                });
            }
        }

        let ret_ty = Some(self.bir_to_ast_type(&m.ret_ty, mod_path, &tp_map));
        let raises_ty = m
            .err_ty
            .as_ref()
            .map(|e| self.bir_to_ast_type(e, mod_path, &tp_map));

        (
            FnDecl {
                vis: Visibility::Private,
                is_async: m.is_async,
                name: msym,
                generics: ast_generics,
                self_param,
                params,
                ret_ty,
                raises_ty,
                body: None,
                span: mspan,
            },
            mdef,
        )
    }

    fn build_generic_params(
        &mut self,
        generics: &[GenericParam],
        owner: Option<DefId>,
        mod_path: &[String],
    ) -> (Vec<AstGenericParam>, HashMap<String, DefId>) {
        let mut ast_params = Vec::with_capacity(generics.len());
        let mut tp_map = HashMap::with_capacity(generics.len());
        for gp in generics {
            let gsym = self.arena.intern(&gp.name);
            let gspan = self.fresh_span();
            let gdef = self.resolved.alloc_def(
                gp.name.clone(),
                Some(gsym),
                DefKind::TypeParam,
                owner,
                false,
                gspan,
            );
            self.resolved.decl_defs.insert(gspan, gdef);
            tp_map.insert(gp.name.clone(), gdef);
            ast_params.push(AstGenericParam {
                name: gsym,
                bounds: Vec::new(),
                span: gspan,
            });
        }
        // Populate bounds after all type params are registered.
        for (gp, ast_gp) in generics.iter().zip(ast_params.iter_mut()) {
            for b in &gp.bounds {
                let bsym = self.arena.intern(&b.trait_name);
                let bspan = self.fresh_span();
                let args: Vec<TypeId> = b
                    .type_args
                    .iter()
                    .map(|a| self.bir_to_ast_type(a, mod_path, &tp_map))
                    .collect();
                let bty = self.arena.alloc_type(TypeExpr {
                    kind: TypeKind::Named {
                        path: vec![bsym],
                        args,
                    },
                    span: bspan,
                });
                ast_gp.bounds.push(bty);
            }
        }
        (ast_params, tp_map)
    }

    fn bir_to_ast_type(
        &mut self,
        ty: &BirType,
        cur_mod_path: &[String],
        tp_map: &HashMap<String, DefId>,
    ) -> TypeId {
        let span = self.fresh_span();
        match ty {
            BirType::Unit | BirType::Never => self.arena.alloc_type(TypeExpr {
                kind: TypeKind::Unit,
                span,
            }),
            BirType::Bool => self.alloc_named_prim("bool", span),
            BirType::I8 => self.alloc_named_prim("i8", span),
            BirType::I16 => self.alloc_named_prim("i16", span),
            BirType::I32 => self.alloc_named_prim("i32", span),
            BirType::I64 => self.alloc_named_prim("i64", span),
            BirType::Isize => self.alloc_named_prim("isize", span),
            BirType::U8 => self.alloc_named_prim("u8", span),
            BirType::U16 => self.alloc_named_prim("u16", span),
            BirType::U32 => self.alloc_named_prim("u32", span),
            BirType::U64 => self.alloc_named_prim("u64", span),
            BirType::Usize => self.alloc_named_prim("usize", span),
            BirType::F32 => self.alloc_named_prim("f32", span),
            BirType::F64 => self.alloc_named_prim("f64", span),
            BirType::Char => self.alloc_named_prim("char", span),
            BirType::Str => self.alloc_named_prim("str", span),
            BirType::Option(inner) => {
                let i = self.bir_to_ast_type(inner, cur_mod_path, tp_map);
                self.arena.alloc_type(TypeExpr {
                    kind: TypeKind::Optional(i),
                    span,
                })
            }
            BirType::Result { ok, err } => {
                let o = self.bir_to_ast_type(ok, cur_mod_path, tp_map);
                let e = self.bir_to_ast_type(err, cur_mod_path, tp_map);
                let sym = self.arena.intern("Result");
                self.arena.alloc_type(TypeExpr {
                    kind: TypeKind::Named {
                        path: vec![sym],
                        args: vec![o, e],
                    },
                    span,
                })
            }
            BirType::Tuple(elems) => {
                let es = elems
                    .iter()
                    .map(|e| self.bir_to_ast_type(e, cur_mod_path, tp_map))
                    .collect();
                self.arena.alloc_type(TypeExpr {
                    kind: TypeKind::Tuple(es),
                    span,
                })
            }
            BirType::List(elem) => {
                let e = self.bir_to_ast_type(elem, cur_mod_path, tp_map);
                self.arena.alloc_type(TypeExpr {
                    kind: TypeKind::List(e),
                    span,
                })
            }
            BirType::Dict { key, value } => {
                let k = self.bir_to_ast_type(key, cur_mod_path, tp_map);
                let v = self.bir_to_ast_type(value, cur_mod_path, tp_map);
                self.arena.alloc_type(TypeExpr {
                    kind: TypeKind::Dict { key: k, value: v },
                    span,
                })
            }
            BirType::Struct {
                name, type_args, ..
            }
            | BirType::Enum {
                name, type_args, ..
            } => {
                let args: Vec<TypeId> = type_args
                    .iter()
                    .map(|a| self.bir_to_ast_type(a, cur_mod_path, tp_map))
                    .collect();
                let target_def = self.phantom_by_canon.get(name).copied().or_else(|| {
                    self.phantom_defs
                        .get(&(cur_mod_path.to_vec(), name.clone()))
                        .copied()
                });
                let sym = self.arena.intern(name);
                let ty_id = self.arena.alloc_type(TypeExpr {
                    kind: TypeKind::Named {
                        path: vec![sym],
                        args,
                    },
                    span,
                });
                if let Some(d) = target_def {
                    self.resolved.type_resolutions.insert(ty_id, d);
                }
                ty_id
            }
            BirType::TypeParam { name, .. } => {
                let sym = self.arena.intern(name);
                let ty_id = self.arena.alloc_type(TypeExpr {
                    kind: TypeKind::Named {
                        path: vec![sym],
                        args: Vec::new(),
                    },
                    span,
                });
                if let Some(&tp_def) = tp_map.get(name) {
                    self.resolved.type_resolutions.insert(ty_id, tp_def);
                }
                ty_id
            }
            BirType::FnPtr { params, ret } => {
                let ps = params
                    .iter()
                    .map(|p| self.bir_to_ast_type(p, cur_mod_path, tp_map))
                    .collect();
                let r = self.bir_to_ast_type(ret, cur_mod_path, tp_map);
                self.arena.alloc_type(TypeExpr {
                    kind: TypeKind::Fn {
                        params: ps,
                        ret: Some(r),
                        raises: None,
                    },
                    span,
                })
            }
            BirType::SmartPtr { kind, inner } => {
                let i = self.bir_to_ast_type(inner, cur_mod_path, tp_map);
                match kind {
                    SmartPtrKind::None => i,
                    SmartPtrKind::Box => self.arena.alloc_type(TypeExpr {
                        kind: TypeKind::Box(i),
                        span,
                    }),
                    SmartPtrKind::Rc | SmartPtrKind::RcRefCell => self.arena.alloc_type(TypeExpr {
                        kind: TypeKind::Shared(i),
                        span,
                    }),
                    SmartPtrKind::Arc | SmartPtrKind::ArcMutex | SmartPtrKind::ArcRwLock => {
                        let sym = self.arena.intern("Arc");
                        self.arena.alloc_type(TypeExpr {
                            kind: TypeKind::Named {
                                path: vec![sym],
                                args: vec![i],
                            },
                            span,
                        })
                    }
                }
            }
            BirType::Future(inner) => {
                let i = self.bir_to_ast_type(inner, cur_mod_path, tp_map);
                let sym = self.arena.intern("Future");
                self.arena.alloc_type(TypeExpr {
                    kind: TypeKind::Named {
                        path: vec![sym],
                        args: vec![i],
                    },
                    span,
                })
            }
            BirType::Ref { inner, .. } => self.bir_to_ast_type(inner, cur_mod_path, tp_map),
            BirType::Named { name, type_args } => {
                let args: Vec<TypeId> = type_args
                    .iter()
                    .map(|a| self.bir_to_ast_type(a, cur_mod_path, tp_map))
                    .collect();
                let sym = self.arena.intern(name);
                self.arena.alloc_type(TypeExpr {
                    kind: TypeKind::Named {
                        path: vec![sym],
                        args,
                    },
                    span,
                })
            }
            BirType::Opaque(name) => self.alloc_named_prim(name, span),
        }
    }

    fn alloc_named_prim(&mut self, name: &str, span: Span) -> TypeId {
        let sym = self.arena.intern(name);
        self.arena.alloc_type(TypeExpr {
            kind: TypeKind::Named {
                path: vec![sym],
                args: Vec::new(),
            },
            span,
        })
    }
}

struct ShadowRebinder<'a> {
    arena: &'a AstArena,
    orig_resolved: &'a ResolvedModule,
    shadow_resolved: &'a mut ResolvedModule,
    externals: &'a ExternalModuleInterfaces,
    bindings: &'a HashMap<DefId, LocalImportBinding>,
    phantom_defs: &'a HashMap<(Vec<String>, String), DefId>,
    phantom_variants: &'a HashMap<(Vec<String>, String, String), DefId>,
    phantom_methods: &'a HashMap<(Vec<String>, String, String), DefId>,
    phantom_fn_generics: &'a HashMap<DefId, (String, Vec<GenericParam>)>,
    generic_calls: &'a mut Vec<(ExprId, DefId, Span)>,
}

impl ShadowRebinder<'_> {
    fn rebind_module(&mut self, module: &Module) {
        for &item_id in &module.items {
            self.rebind_item(item_id);
        }
    }

    fn rebind_item(&mut self, item_id: ItemId) {
        match &self.arena.item(item_id).kind {
            ItemKind::Fn(decl) => self.rebind_fn(decl),
            ItemKind::Struct(decl) => {
                for gp in &decl.generics {
                    for &b in &gp.bounds {
                        self.rebind_type(b);
                    }
                }
                for &p in &decl.protocols {
                    self.rebind_type(p);
                }
                for f in &decl.fields {
                    if let Some(t) = f.ty {
                        self.rebind_type(t);
                    }
                    if let Some(d) = f.default {
                        self.rebind_expr(d);
                    }
                }
                for m in &decl.methods {
                    self.rebind_fn(m);
                }
            }
            ItemKind::Enum(decl) => {
                for gp in &decl.generics {
                    for &b in &gp.bounds {
                        self.rebind_type(b);
                    }
                }
                for v in &decl.variants {
                    match &v.fields {
                        VariantFields::Unit => {}
                        VariantFields::Tuple(fs) => {
                            for f in fs {
                                self.rebind_type(f.ty);
                            }
                        }
                        VariantFields::Struct(fs) => {
                            for f in fs {
                                if let Some(t) = f.ty {
                                    self.rebind_type(t);
                                }
                                if let Some(d) = f.default {
                                    self.rebind_expr(d);
                                }
                            }
                        }
                    }
                }
                for m in &decl.methods {
                    self.rebind_fn(m);
                }
            }
            ItemKind::Protocol(decl) => {
                for &sup in &decl.super_protocols {
                    self.rebind_type(sup);
                }
                for m in &decl.methods {
                    self.rebind_fn(m);
                }
            }
            ItemKind::Impl(decl) => {
                if let Some(p) = decl.protocol {
                    self.rebind_type(p);
                }
                self.rebind_type(decl.target);
                for m in &decl.methods {
                    self.rebind_fn(m);
                }
            }
            ItemKind::TypeAlias(decl) => self.rebind_type(decl.ty),
            ItemKind::Const(decl) => {
                if let Some(t) = decl.ty {
                    self.rebind_type(t);
                }
                self.rebind_expr(decl.value);
            }
            ItemKind::Import(_) | ItemKind::InlineRust { .. } | ItemKind::Error => {}
        }
    }

    fn rebind_fn(&mut self, decl: &FnDecl) {
        for gp in &decl.generics {
            for &b in &gp.bounds {
                self.rebind_type(b);
            }
        }
        for p in &decl.params {
            if let Some(t) = p.ty {
                self.rebind_type(t);
            }
            if let Some(d) = p.default {
                self.rebind_expr(d);
            }
        }
        if let Some(r) = decl.ret_ty {
            self.rebind_type(r);
        }
        if let Some(e) = decl.raises_ty {
            self.rebind_type(e);
        }
        if let Some(body) = &decl.body {
            self.rebind_block(body);
        }
    }

    fn rebind_block(&mut self, block: &Block) {
        for &stmt_id in &block.stmts {
            self.rebind_stmt(stmt_id);
        }
        if let Some(tail) = block.tail {
            self.rebind_expr(tail);
        }
    }

    fn rebind_stmt(&mut self, stmt_id: StmtId) {
        match &self.arena.stmt(stmt_id).kind {
            StmtKind::Let { pattern, ty, value } => {
                self.rebind_pattern(*pattern);
                if let Some(t) = *ty {
                    self.rebind_type(t);
                }
                self.rebind_expr(*value);
            }
            StmtKind::Assign { target, ty, value } => {
                if let Some(t) = *ty {
                    self.rebind_type(t);
                }
                self.rebind_expr(*target);
                self.rebind_expr(*value);
            }
            StmtKind::AugAssign { target, value, .. } => {
                self.rebind_expr(*target);
                self.rebind_expr(*value);
            }
            StmtKind::Expr(e) | StmtKind::Raise(e) => self.rebind_expr(*e),
            StmtKind::Return(opt) | StmtKind::Break(opt) => {
                if let Some(e) = *opt {
                    self.rebind_expr(e);
                }
            }
            StmtKind::If {
                cond,
                then_block,
                elifs,
                else_block,
            } => {
                self.rebind_expr(*cond);
                self.rebind_block(then_block);
                for (c, b) in elifs {
                    self.rebind_expr(*c);
                    self.rebind_block(b);
                }
                if let Some(eb) = else_block {
                    self.rebind_block(eb);
                }
            }
            StmtKind::While { cond, body } => {
                self.rebind_expr(*cond);
                self.rebind_block(body);
            }
            StmtKind::For {
                pattern,
                iter,
                body,
            } => {
                self.rebind_pattern(*pattern);
                self.rebind_expr(*iter);
                self.rebind_block(body);
            }
            StmtKind::Match { scrutinee, arms } => {
                self.rebind_expr(*scrutinee);
                for arm in arms {
                    self.rebind_pattern(arm.pattern);
                    if let Some(g) = arm.guard {
                        self.rebind_expr(g);
                    }
                    self.rebind_block(&arm.body);
                }
            }
            StmtKind::Try {
                body,
                excepts,
                finally,
            } => {
                self.rebind_block(body);
                for ex in excepts {
                    if let Some(t) = ex.ty {
                        self.rebind_type(t);
                    }
                    self.rebind_block(&ex.body);
                }
                if let Some(fb) = finally {
                    self.rebind_block(fb);
                }
            }
            StmtKind::With { items, body } => {
                for it in items {
                    self.rebind_expr(it.expr);
                }
                self.rebind_block(body);
            }
            StmtKind::Spawn { body } | StmtKind::Unsafe { body } => self.rebind_block(body),
            StmtKind::Item(id) => self.rebind_item(*id),
            StmtKind::Continue | StmtKind::Pass | StmtKind::InlineRust { .. } | StmtKind::Error => {
            }
        }
    }

    fn lookup_phantom_target(&self, full: &[String]) -> Option<DefId> {
        let (mod_path, rest) = self.externals.split_module_prefix(full)?;
        match rest {
            [item] => self
                .phantom_defs
                .get(&(mod_path.to_vec(), item.clone()))
                .copied(),
            [item, member] => self
                .phantom_variants
                .get(&(mod_path.to_vec(), item.clone(), member.clone()))
                .copied()
                .or_else(|| {
                    self.phantom_methods
                        .get(&(mod_path.to_vec(), item.clone(), member.clone()))
                        .copied()
                }),
            _ => None,
        }
    }

    fn rebind_expr(&mut self, expr_id: ExprId) {
        let expr = self.arena.expr(expr_id);
        let span = expr.span;
        match &expr.kind {
            ExprKind::Ident(_) => {
                if let Some((_, full)) = resolve_expr_import_chain(
                    self.arena,
                    self.orig_resolved,
                    self.bindings,
                    expr_id,
                ) {
                    if let Some(target_def) = self.lookup_phantom_target(&full) {
                        self.shadow_resolved
                            .expr_resolutions
                            .insert(expr_id, target_def);
                    }
                }
            }
            ExprKind::Field { object, field } => {
                if let Some((_, full)) = resolve_expr_import_chain(
                    self.arena,
                    self.orig_resolved,
                    self.bindings,
                    expr_id,
                ) {
                    // Check `Type.from_json` special case: bind `object` to the phantom Struct/Enum
                    // and leave `expr_id` unbound so `checker.rs` hits `check_auto_from_json_call`.
                    if self.arena.resolve(*field) == "from_json" && full.len() >= 2 {
                        if let Some(owner_def) = self.lookup_phantom_target(&full[..full.len() - 1])
                        {
                            self.shadow_resolved
                                .expr_resolutions
                                .insert(*object, owner_def);
                            self.shadow_resolved.expr_resolutions.remove(&expr_id);
                            return;
                        }
                    }
                    if let Some(target_def) = self.lookup_phantom_target(&full) {
                        self.shadow_resolved
                            .expr_resolutions
                            .insert(expr_id, target_def);
                        return;
                    }
                }
                self.rebind_expr(*object);
            }
            ExprKind::Call {
                callee,
                type_args,
                args,
            } => {
                self.rebind_expr(*callee);
                if let Some(&callee_def) = self.shadow_resolved.expr_resolutions.get(callee) {
                    if self.phantom_fn_generics.contains_key(&callee_def) {
                        self.generic_calls.push((expr_id, callee_def, span));
                    }
                }
                for &ta in type_args {
                    self.rebind_type(ta);
                }
                for a in args {
                    self.rebind_expr(a.value);
                }
            }
            ExprKind::Unary { operand, .. }
            | ExprKind::TryPropagate(operand)
            | ExprKind::Await { expr: operand } => {
                self.rebind_expr(*operand);
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                self.rebind_expr(*lhs);
                self.rebind_expr(*rhs);
            }
            ExprKind::Cast { expr, ty } => {
                self.rebind_expr(*expr);
                self.rebind_type(*ty);
            }
            ExprKind::Index { object, index } => {
                self.rebind_expr(*object);
                self.rebind_expr(*index);
            }
            ExprKind::Slice {
                object,
                start,
                end,
                step,
            } => {
                self.rebind_expr(*object);
                if let Some(s) = *start {
                    self.rebind_expr(s);
                }
                if let Some(e) = *end {
                    self.rebind_expr(e);
                }
                if let Some(st) = *step {
                    self.rebind_expr(st);
                }
            }
            ExprKind::Range { start, end, .. } => {
                if let Some(s) = *start {
                    self.rebind_expr(s);
                }
                if let Some(e) = *end {
                    self.rebind_expr(e);
                }
            }
            ExprKind::Tuple(es) | ExprKind::List(es) => {
                for &e in es {
                    self.rebind_expr(e);
                }
            }
            ExprKind::Dict(entries) => {
                for &(k, v) in entries {
                    self.rebind_expr(k);
                    self.rebind_expr(v);
                }
            }
            ExprKind::ListComp { element, clauses } => {
                self.rebind_comp_clauses(clauses);
                self.rebind_expr(*element);
            }
            ExprKind::DictComp {
                key,
                value,
                clauses,
            } => {
                self.rebind_comp_clauses(clauses);
                self.rebind_expr(*key);
                self.rebind_expr(*value);
            }
            ExprKind::FString(segs) => {
                for seg in segs {
                    if let FStringSegment::Expr { expr, .. } = seg {
                        self.rebind_expr(*expr);
                    }
                }
            }
            ExprKind::IfExpr {
                cond,
                then_expr,
                else_expr,
            } => {
                self.rebind_expr(*cond);
                self.rebind_expr(*then_expr);
                self.rebind_expr(*else_expr);
            }
            ExprKind::MatchExpr { scrutinee, arms } => {
                self.rebind_expr(*scrutinee);
                for arm in arms {
                    self.rebind_pattern(arm.pattern);
                    if let Some(g) = arm.guard {
                        self.rebind_expr(g);
                    }
                    self.rebind_block(&arm.body);
                }
            }
            ExprKind::Lambda {
                params,
                ret_ty,
                body,
            } => {
                for p in params {
                    if let Some(t) = p.ty {
                        self.rebind_type(t);
                    }
                    if let Some(d) = p.default {
                        self.rebind_expr(d);
                    }
                }
                if let Some(r) = *ret_ty {
                    self.rebind_type(r);
                }
                self.rebind_expr(*body);
            }
            ExprKind::Block(b) | ExprKind::Spawn(b) | ExprKind::Unsafe(b) => self.rebind_block(b),
            ExprKind::Literal(_)
            | ExprKind::SelfExpr
            | ExprKind::Path(_)
            | ExprKind::InlineRust(_)
            | ExprKind::Error => {}
        }
    }

    fn rebind_comp_clauses(&mut self, clauses: &[CompClause]) {
        for c in clauses {
            self.rebind_pattern(c.pattern);
            self.rebind_expr(c.iter);
            if let Some(cond) = c.cond {
                self.rebind_expr(cond);
            }
        }
    }

    fn rebind_pattern(&mut self, pat_id: PatternId) {
        let pat = self.arena.pattern(pat_id);
        match &pat.kind {
            PatternKind::Variant { path, fields, .. } => {
                if let Some(&def_id) = self.orig_resolved.pattern_resolutions.get(&pat_id) {
                    if let Some(binding) = self.bindings.get(&def_id) {
                        if !path.is_empty() {
                            let rest: Vec<String> = path[1..]
                                .iter()
                                .map(|&s| self.arena.resolve(s).to_owned())
                                .collect();
                            let mut full = match binding {
                                LocalImportBinding::UnaliasedModule { root_seg } => {
                                    vec![root_seg.clone()]
                                }
                                LocalImportBinding::AliasedModule { target_path } => {
                                    target_path.clone()
                                }
                                LocalImportBinding::DirectItem {
                                    module_path,
                                    item_name,
                                } => {
                                    let mut p = module_path.clone();
                                    p.push(item_name.clone());
                                    p
                                }
                            };
                            full.extend(rest);
                            if let Some(target_def) = self.lookup_phantom_target(&full) {
                                self.shadow_resolved
                                    .pattern_resolutions
                                    .insert(pat_id, target_def);
                            }
                        }
                    }
                }
                for f in fields {
                    self.rebind_pattern(f.pattern);
                }
            }
            PatternKind::Tuple(ps) | PatternKind::Or(ps) => {
                for &p in ps {
                    self.rebind_pattern(p);
                }
            }
            PatternKind::Range { start, end, .. } => {
                if let Some(s) = *start {
                    self.rebind_expr(s);
                }
                if let Some(e) = *end {
                    self.rebind_expr(e);
                }
            }
            PatternKind::Wildcard
            | PatternKind::Ident(_)
            | PatternKind::Literal(_)
            | PatternKind::Error => {}
        }
    }

    fn rebind_type(&mut self, ty_id: TypeId) {
        let ty = self.arena.ty(ty_id);
        match &ty.kind {
            TypeKind::Named { args, .. } => {
                if let Some((_, full)) =
                    resolve_type_import_chain(self.arena, self.orig_resolved, self.bindings, ty_id)
                {
                    if let Some(target_def) = self.lookup_phantom_target(&full) {
                        self.shadow_resolved
                            .type_resolutions
                            .insert(ty_id, target_def);
                    }
                }
                for &a in args {
                    self.rebind_type(a);
                }
            }
            TypeKind::Optional(t) | TypeKind::List(t) | TypeKind::Box(t) | TypeKind::Shared(t) => {
                self.rebind_type(*t);
            }
            TypeKind::Dict { key, value } => {
                self.rebind_type(*key);
                self.rebind_type(*value);
            }
            TypeKind::Tuple(ts) => {
                for &t in ts {
                    self.rebind_type(t);
                }
            }
            TypeKind::Fn {
                params,
                ret,
                raises,
            } => {
                for &p in params {
                    self.rebind_type(p);
                }
                if let Some(r) = *ret {
                    self.rebind_type(r);
                }
                if let Some(e) = *raises {
                    self.rebind_type(e);
                }
            }
            TypeKind::Unit | TypeKind::SelfType | TypeKind::Infer | TypeKind::Error => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bag_ast::{CallArg, ImportDecl, ImportKind, Literal, Stmt};
    use bag_bir::{
        BagiFn, BagiInterface, BirType, BorrowMode, GenericParam, TraitBound, TypeParamId,
    };
    use bag_resolve::modules::{ExternalItemInfo, ExternalModuleTable};

    fn sp(start: u32, end: u32) -> Span {
        Span::new(FileId(0), start, end)
    }

    fn build_call_main(fn_name: &str, args: Vec<Literal>) -> (AstArena, Module) {
        let mut arena = AstArena::new();
        let utils_sym = arena.intern("utils");
        let target_sym = arena.intern(fn_name);
        let main_sym = arena.intern("main");

        let imp_item = arena.alloc_item(Item {
            kind: ItemKind::Import(ImportDecl {
                kind: ImportKind::Module {
                    path: vec![utils_sym],
                    alias: None,
                },
                span: sp(0, 12),
            }),
            span: sp(0, 12),
        });
        let u_expr = arena.alloc_expr(Expr {
            kind: ExprKind::Ident(utils_sym),
            span: sp(20, 25),
        });
        let callee_expr = arena.alloc_expr(Expr {
            kind: ExprKind::Field {
                object: u_expr,
                field: target_sym,
            },
            span: sp(20, 32),
        });
        let call_args: Vec<CallArg> = args
            .into_iter()
            .enumerate()
            .map(|(i, lit)| {
                let s = sp(33 + i as u32 * 4, 35 + i as u32 * 4);
                let val = arena.alloc_expr(Expr {
                    kind: ExprKind::Literal(lit),
                    span: s,
                });
                CallArg {
                    name: None,
                    value: val,
                    span: s,
                }
            })
            .collect();
        let call_expr = arena.alloc_expr(Expr {
            kind: ExprKind::Call {
                callee: callee_expr,
                type_args: vec![],
                args: call_args,
            },
            span: sp(20, 45),
        });
        let stmt = arena.alloc_stmt(Stmt {
            kind: StmtKind::Expr(call_expr),
            span: sp(20, 45),
        });
        let main_fn = arena.alloc_item(Item {
            kind: ItemKind::Fn(FnDecl {
                vis: Visibility::Private,
                is_async: false,
                name: main_sym,
                generics: vec![],
                self_param: None,
                params: vec![],
                ret_ty: None,
                raises_ty: None,
                body: Some(Block {
                    stmts: vec![stmt],
                    tail: None,
                    span: sp(15, 50),
                }),
                span: sp(13, 50),
            }),
            span: sp(13, 50),
        });
        let module = Module {
            file: FileId(0),
            items: vec![imp_item, main_fn],
            span: sp(0, 50),
        };
        (arena, module)
    }

    fn check_call_against_utils(
        arena: &AstArena,
        module: &Module,
        utils_iface: BagiInterface,
    ) -> (TypedModule, DiagnosticBag) {
        let mut diags = DiagnosticBag::new();
        let mut ext_resolve = ExternalModuleTable::new();
        let exports: Vec<ExternalItemInfo> = utils_iface
            .functions
            .iter()
            .map(|f| ExternalItemInfo {
                name: f.name.clone(),
                kind: DefKind::Fn,
                is_pub: true,
            })
            .collect();
        ext_resolve.insert_module(vec!["utils".to_owned()], exports);

        let resolved = bag_resolve::modules::resolve_with_external_modules(
            arena,
            module,
            &ext_resolve,
            &mut diags,
        );

        let mut ext_types = ExternalModuleInterfaces::new();
        ext_types.insert(vec!["utils".to_owned()], utils_iface);

        let typed =
            typecheck_with_external_modules(arena, module, &resolved, &ext_types, &mut diags);
        (typed, diags)
    }

    #[test]
    fn checks_inferred_generic_and_concrete_cross_module_calls() {
        let t_ty = BirType::TypeParam {
            id: TypeParamId(0),
            name: "T".to_owned(),
        };
        let utils_iface = BagiInterface {
            module_name: "utils".to_owned(),
            structs: vec![],
            enums: vec![],
            protocols: vec![],
            functions: vec![
                BagiFn {
                    name: "add".to_owned(),
                    is_async: false,
                    generics: vec![GenericParam {
                        id: TypeParamId(0),
                        name: "T".to_owned(),
                        bounds: vec![TraitBound::simple("Add")],
                    }],
                    params: vec![
                        ("a".to_owned(), BorrowMode::Owned, t_ty.clone(), false),
                        ("b".to_owned(), BorrowMode::Owned, t_ty.clone(), false),
                    ],
                    ret_ty: t_ty,
                    err_ty: None,
                },
                BagiFn {
                    name: "double".to_owned(),
                    is_async: false,
                    generics: vec![],
                    params: vec![("x".to_owned(), BorrowMode::Owned, BirType::I32, false)],
                    ret_ty: BirType::I32,
                    err_ty: None,
                },
            ],
        };

        // 1. Valid generic call `utils.add(1, 2)` passes cleanly.
        let (mut arena_ok, mod_ok) = {
            let mut a = AstArena::new();
            let one = a.intern("1");
            let two = a.intern("2");
            drop(a);
            let _ = (one, two);
            let mut arena = AstArena::new();
            let s1 = arena.intern("1");
            let s2 = arena.intern("2");
            let utils_sym = arena.intern("utils");
            let target_sym = arena.intern("add");
            let main_sym = arena.intern("main");
            let imp = arena.alloc_item(Item {
                kind: ItemKind::Import(ImportDecl {
                    kind: ImportKind::Module {
                        path: vec![utils_sym],
                        alias: None,
                    },
                    span: sp(0, 12),
                }),
                span: sp(0, 12),
            });
            let u_expr = arena.alloc_expr(Expr {
                kind: ExprKind::Ident(utils_sym),
                span: sp(20, 25),
            });
            let callee = arena.alloc_expr(Expr {
                kind: ExprKind::Field {
                    object: u_expr,
                    field: target_sym,
                },
                span: sp(20, 29),
            });
            let e1 = arena.alloc_expr(Expr {
                kind: ExprKind::Literal(Literal::Int(s1)),
                span: sp(30, 31),
            });
            let e2 = arena.alloc_expr(Expr {
                kind: ExprKind::Literal(Literal::Int(s2)),
                span: sp(33, 34),
            });
            let call = arena.alloc_expr(Expr {
                kind: ExprKind::Call {
                    callee,
                    type_args: vec![],
                    args: vec![
                        CallArg {
                            name: None,
                            value: e1,
                            span: sp(30, 31),
                        },
                        CallArg {
                            name: None,
                            value: e2,
                            span: sp(33, 34),
                        },
                    ],
                },
                span: sp(20, 35),
            });
            let stmt = arena.alloc_stmt(Stmt {
                kind: StmtKind::Expr(call),
                span: sp(20, 35),
            });
            let mfn = arena.alloc_item(Item {
                kind: ItemKind::Fn(FnDecl {
                    vis: Visibility::Private,
                    is_async: false,
                    name: main_sym,
                    generics: vec![],
                    self_param: None,
                    params: vec![],
                    ret_ty: None,
                    raises_ty: None,
                    body: Some(Block {
                        stmts: vec![stmt],
                        tail: None,
                        span: sp(15, 40),
                    }),
                    span: sp(13, 40),
                }),
                span: sp(13, 40),
            });
            (
                arena,
                Module {
                    file: FileId(0),
                    items: vec![imp, mfn],
                    span: sp(0, 40),
                },
            )
        };
        let _ = &mut arena_ok;
        let (_, ok_diags) = check_call_against_utils(&arena_ok, &mod_ok, utils_iface.clone());
        assert!(
            !ok_diags.has_errors(),
            "expected valid cross-module call to pass, got: {:?}",
            ok_diags.diagnostics()
        );

        // 2. Wrong argument type `utils.double(true)` triggers E0300.
        let (arena_bad_ty, mod_bad_ty) = build_call_main("double", vec![Literal::Bool(true)]);
        let (_, bad_ty_diags) =
            check_call_against_utils(&arena_bad_ty, &mod_bad_ty, utils_iface.clone());
        assert!(
            bad_ty_diags
                .diagnostics()
                .iter()
                .any(|d| d.code == Some(codes::E0300)),
            "expected E0300 on wrong arg type, got: {:?}",
            bad_ty_diags.diagnostics()
        );

        // 3. Unsatisfied trait bound `utils.add(true, false)` triggers E0302.
        let (arena_bad_b, mod_bad_b) =
            build_call_main("add", vec![Literal::Bool(true), Literal::Bool(false)]);
        let (_, bad_bound_diags) = check_call_against_utils(&arena_bad_b, &mod_bad_b, utils_iface);
        assert!(
            bad_bound_diags
                .diagnostics()
                .iter()
                .any(|d| d.code == Some(codes::E0302)),
            "expected E0302 on unsatisfied trait bound, got: {:?}",
            bad_bound_diags.diagnostics()
        );
    }
}
