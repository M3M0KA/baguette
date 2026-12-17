//! Ownership, borrow-mode, mutability, implicit-clone, and minimal smart-pointer inference (Lane D).
//!
//! Transforms a typed [`BirModule`] in place so generated Rust compiles cleanly under `rustc`'s
//! borrow checker with zero manual lifetime or borrow annotations.

mod borrows;
mod liveness;
mod smart_ptr;
#[cfg(test)]
mod tests;

use std::collections::HashMap;

use bag_bir::{
    BirExpr, BirExprKind, BirModule, BirPlace, BirType, BorrowMode, DeriveKind, EnumId,
    FnId, GenericParam, LocalId, SmartPtrKind, StructId,
};
use bag_diag::{codes, Diagnostic, DiagnosticBag};
use bag_span::Span;

/// Configuration for the BIR ownership analysis pass.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct OwnershipConfig {
    /// Promote `implicit-clone` and `implicit-pointer` lints to hard errors.
    pub strict: bool,
}

/// Annotates `module` in place with inferred `mut` locals, parameter `BorrowMode`s, last-use
/// `Move`/`Copy`/`Borrow`, `Clone { implicit: true }`, and minimal `SmartPtrKind` wrappers.
pub fn analyze(module: &mut BirModule, config: &OwnershipConfig, diags: &mut DiagnosticBag) {
    // Phase 0: Reject stored borrowed references inside struct/enum fields (v1 rule, E0307).
    check_stored_references(module, diags);

    // Phase 1: Recursive type cycle detection -> automatic `Box<T>` / `Option<Box<T>>` + `L0002`.
    smart_ptr::insert_recursive_boxes(module, config, diags);

    // Phase 2A: Cross-thread `spawn` capture sharing -> `Arc` / `ArcMutex` / `ArcRwLock` + `L0002`.
    smart_ptr::insert_spawn_smart_ptrs(module, config, diags);

    // Phase 2B: Single-thread multi-owner graphs & explicit `shared[T]` -> `Rc` / `RcRefCell`.
    smart_ptr::insert_single_thread_rc(module, config, diags);

    // Phase 3: Interprocedural `BorrowMode` inference (`&T` / `&mut T` / `T`) via call-graph fixed point.
    borrows::infer_borrow_modes(module);

    // Phase 4: Local mutability (`BirLocal.is_mut`) inference.
    borrows::infer_local_mutability(module);

    // Phase 5: Backward liveness, last-use moves, auto-clones (`L0001`), conflicting-borrow resolution,
    // `for`-loop borrow/move selection, and explicit call-site ownership rewriting.
    liveness::rewrite_ownership(module, config, diags);

    // Phase 6: Prune any auto-derives invalidated by newly inserted smart pointers (e.g. `ArcMutex`,
    // `RcRefCell` dropping `Hash`/`PartialEq`/`Eq`) so generated Rust always compiles cleanly.
    revalidate_derives(module);
}

/// Emits a lint diagnostic, promoting it to an error if either `config.strict` or `diags.is_strict()`.
pub(crate) fn emit_lint(mut diag: Diagnostic, config: &OwnershipConfig, diags: &mut DiagnosticBag) {
    if config.strict {
        diag.promote_lint_to_error();
    }
    diags.emit(diag);
}

/// Phase 0: Rejects any `BirType::Ref` stored inside a struct or enum field (`E0307`).
fn check_stored_references(module: &BirModule, diags: &mut DiagnosticBag) {
    for s in &module.structs {
        for field in &s.fields {
            if contains_borrowed_ref(&field.ty) {
                emit_stored_ref_error(&s.name, &field.name, field.span, diags);
            }
        }
    }
    for e in &module.enums {
        for v in &e.variants {
            for field in &v.fields {
                if contains_borrowed_ref(&field.ty) {
                    let owner = format!("{}::{}", e.name, v.name);
                    emit_stored_ref_error(&owner, &field.name, field.span, diags);
                }
            }
        }
    }
}

fn emit_stored_ref_error(owner: &str, field_name: &str, span: Span, diags: &mut DiagnosticBag) {
    diags.emit(
        Diagnostic::error(
            codes::E0307,
            format!(
                "stored borrowed reference in `{owner}.{field_name}` is not supported in Baguette v1"
            ),
        )
        .with_primary_label(span, "borrowed reference stored in field")
        .with_help("store an owned value, `box[T]`, or `shared[T]` instead of a borrowed reference"),
    );
}

pub(crate) fn contains_borrowed_ref(ty: &BirType) -> bool {
    match ty {
        BirType::Ref { .. } => true,
        BirType::Option(inner)
        | BirType::List(inner)
        | BirType::Future(inner)
        | BirType::SmartPtr { inner, .. } => contains_borrowed_ref(inner),
        BirType::Result { ok, err } => contains_borrowed_ref(ok) || contains_borrowed_ref(err),
        BirType::Dict { key, value } => contains_borrowed_ref(key) || contains_borrowed_ref(value),
        BirType::Tuple(elems) => elems.iter().any(contains_borrowed_ref),
        BirType::Struct { type_args, .. } | BirType::Enum { type_args, .. } => {
            type_args.iter().any(contains_borrowed_ref)
        }
        _ => false,
    }
}

/// Returns `true` if `ty` is a trivially copyable value type in Baguette/Rust.
///
/// Primitives (`i8`..`i64`, `u8`..`u64`, `f32`, `f64`, `bool`, `char`, `Unit`, `Never`),
/// function pointers, shared references, and `Tuple`/`Option`/`Result` composed solely of Copy
/// types are Copy; `Str`, `List`, `Dict`, `Struct`, `Enum`, and `SmartPtr` are move types
/// (unless a struct/enum explicitly carries `DeriveKind::Copy`).
pub(crate) fn is_copy_type(ty: &BirType, module: &BirModule, generics: &[GenericParam]) -> bool {
    match ty {
        t if t.is_copy_primitive() => true,
        BirType::FnPtr { .. } => true,
        BirType::Ref {
            mode: BorrowMode::SharedRef,
            ..
        } => true,
        BirType::Ref { .. } => false,
        BirType::Tuple(elems) => elems.iter().all(|e| is_copy_type(e, module, generics)),
        BirType::Option(inner) => is_copy_type(inner, module, generics),
        BirType::Result { ok, err } => {
            is_copy_type(ok, module, generics) && is_copy_type(err, module, generics)
        }
        BirType::TypeParam { id, name } => generics
            .iter()
            .find(|g| g.id == *id || g.name == *name)
            .is_some_and(|g| g.bounds.iter().any(|b| b.trait_name == "Copy")),
        BirType::Struct { id, .. } => module
            .get_struct(*id)
            .is_some_and(|s| s.derives.contains(&DeriveKind::Copy)),
        BirType::Enum { id, .. } => module
            .get_enum(*id)
            .is_some_and(|e| e.derives.contains(&DeriveKind::Copy)),
        BirType::Named { name, .. } => bag_std_registry::StdRegistry::global()
            .find_type(name)
            .is_some_and(|t| t.is_copy),
        BirType::Str
        | BirType::List(_)
        | BirType::Dict { .. }
        | BirType::SmartPtr { .. }
        | BirType::Future(_)
        | BirType::Opaque(_) => false,
        _ => false,
    }
}

/// Returns `true` if values of `ty` implement `Clone` in Rust.
pub(crate) fn is_clone_type(ty: &BirType, module: &BirModule, generics: &[GenericParam]) -> bool {
    match ty {
        t if t.is_copy_primitive() => true,
        BirType::Str | BirType::FnPtr { .. } => true,
        BirType::Ref {
            mode: BorrowMode::SharedRef,
            ..
        } => true,
        BirType::Ref { .. } => false,
        BirType::Option(inner) | BirType::List(inner) => is_clone_type(inner, module, generics),
        BirType::Result { ok, err } => {
            is_clone_type(ok, module, generics) && is_clone_type(err, module, generics)
        }
        BirType::Dict { key, value } => {
            is_clone_type(key, module, generics) && is_clone_type(value, module, generics)
        }
        BirType::Tuple(elems) => elems.iter().all(|e| is_clone_type(e, module, generics)),
        BirType::SmartPtr { kind, inner } => match kind {
            SmartPtrKind::Rc
            | SmartPtrKind::RcRefCell
            | SmartPtrKind::Arc
            | SmartPtrKind::ArcMutex
            | SmartPtrKind::ArcRwLock => true,
            SmartPtrKind::None | SmartPtrKind::Box => is_clone_type(inner, module, generics),
        },
        BirType::Struct { id, type_args, .. } => {
            let derives_clone = module
                .get_struct(*id)
                .is_some_and(|s| s.derives.contains(&DeriveKind::Clone));
            derives_clone && type_args.iter().all(|a| is_clone_type(a, module, generics))
        }
        BirType::Enum { id, type_args, .. } => {
            let derives_clone = module
                .get_enum(*id)
                .is_some_and(|e| e.derives.contains(&DeriveKind::Clone));
            derives_clone && type_args.iter().all(|a| is_clone_type(a, module, generics))
        }
        BirType::TypeParam { id, name } => generics
            .iter()
            .find(|g| g.id == *id || g.name == *name)
            .is_some_and(|g| {
                g.bounds
                    .iter()
                    .any(|b| b.trait_name == "Clone" || b.trait_name == "Copy")
            }),
        BirType::Named { name, .. } => bag_std_registry::StdRegistry::global()
            .find_type(name)
            .is_some_and(|t| t.is_clone),
        BirType::Opaque(_) | BirType::Future(_) => false,
        _ => false,
    }
}

/// Returns `true` for smart pointers that provide interior mutability (`RefCell`/`Mutex`/`RwLock`).
pub(crate) const fn is_interior_mut_ptr(kind: SmartPtrKind) -> bool {
    matches!(
        kind,
        SmartPtrKind::RcRefCell | SmartPtrKind::ArcMutex | SmartPtrKind::ArcRwLock
    )
}

/// Returns `true` for ref-counted shared smart pointers (`Rc*` / `Arc*`) whose `.clone()` is a
/// cheap handle ref-count bump rather than a deep value clone.
pub(crate) const fn is_shared_handle_ptr(kind: SmartPtrKind) -> bool {
    matches!(
        kind,
        SmartPtrKind::Rc
            | SmartPtrKind::RcRefCell
            | SmartPtrKind::Arc
            | SmartPtrKind::ArcMutex
            | SmartPtrKind::ArcRwLock
    )
}

/// Strips outer `Ref` / `SmartPtr` layers to reveal the underlying concrete type.
pub(crate) fn peel_type(mut ty: &BirType) -> &BirType {
    loop {
        match ty {
            BirType::Ref { inner, .. } | BirType::SmartPtr { inner, .. } => ty = inner,
            _ => return ty,
        }
    }
}

/// Resolves a method call `receiver.method_name(...)` to its [`FnId`] in `module`, if defined
/// as an inline struct/enum method or in a `BirImpl` block.
pub(crate) fn resolve_method_fn(
    module: &BirModule,
    receiver_ty: &BirType,
    method_name: &str,
) -> Option<FnId> {
    let base = peel_type(receiver_ty);
    match base {
        BirType::Struct { id, name, .. } => {
            if let Some(s) = module.get_struct(*id) {
                for &fid in &s.methods {
                    if let Some(f) = module.function(fid) {
                        if f.name == method_name {
                            return Some(fid);
                        }
                    }
                }
            }
            for imp in &module.impls {
                let matches_target = match peel_type(&imp.target_ty) {
                    BirType::Struct {
                        id: tid,
                        name: tname,
                        ..
                    } => *tid == *id || tname == name,
                    _ => false,
                };
                if matches_target {
                    for &fid in &imp.methods {
                        if let Some(f) = module.function(fid) {
                            if f.name == method_name {
                                return Some(fid);
                            }
                        }
                    }
                }
            }
            None
        }
        BirType::Enum { id, name, .. } => {
            if let Some(e) = module.get_enum(*id) {
                for &fid in &e.methods {
                    if let Some(f) = module.function(fid) {
                        if f.name == method_name {
                            return Some(fid);
                        }
                    }
                }
            }
            for imp in &module.impls {
                let matches_target = match peel_type(&imp.target_ty) {
                    BirType::Enum {
                        id: tid,
                        name: tname,
                        ..
                    } => *tid == *id || tname == name,
                    _ => false,
                };
                if matches_target {
                    for &fid in &imp.methods {
                        if let Some(f) = module.function(fid) {
                            if f.name == method_name {
                                return Some(fid);
                            }
                        }
                    }
                }
            }
            None
        }
        _ => None,
    }
}

/// Returns whether `method_name` is a known mutating standard-library container/string method.
pub(crate) fn is_stdlib_mutating_method(method_name: &str) -> bool {
    matches!(
        method_name,
        "push"
            | "pop"
            | "insert"
            | "remove"
            | "clear"
            | "sort"
            | "sort_by"
            | "reverse"
            | "extend"
            | "append"
            | "push_str"
            | "retain"
            | "drain"
            | "truncate"
            | "swap"
            | "swap_remove"
            | "dedup"
            | "resize"
    )
}

/// Returns `(receiver_mode, per_arg_modes)` for a standard-library method not defined in the
/// current `BirModule`, consulting [`bag_std_registry::StdRegistry`] first.
pub(crate) fn stdlib_method_arg_modes(
    receiver_ty: &BirType,
    method_name: &str,
    num_args: usize,
) -> (BorrowMode, Vec<BorrowMode>) {
    let base = peel_type(receiver_ty);
    let type_key: Option<&str> = match base {
        BirType::Named { name, .. } => Some(name.as_str()),
        BirType::Str => Some("str"),
        BirType::List(_) => Some("List"),
        BirType::Dict { .. } => Some("Dict"),
        BirType::Option(_) => Some("Option"),
        _ => None,
    };
    if let Some(tname) = type_key {
        if let Some(spec) = bag_std_registry::StdRegistry::global().find_method(tname, method_name)
        {
            let modes: Vec<BorrowMode> = (0..num_args)
                .map(|i| {
                    spec.params
                        .get(i)
                        .map(|p| p.mode)
                        .unwrap_or(BorrowMode::Owned)
                })
                .collect();
            return (spec.receiver_mode, modes);
        }
    }
    if method_name == "to_json" {
        return (BorrowMode::SharedRef, vec![BorrowMode::SharedRef; num_args]);
    }
    let (rm, am) = stdlib_method_modes(receiver_ty, method_name);
    (rm, vec![am; num_args])
}

/// Returns per-argument [`BorrowMode`]s for a `BirCallee::External` call, consulting
/// [`bag_std_registry::StdRegistry`].
pub(crate) fn stdlib_external_arg_modes(path: &str, num_args: usize) -> Vec<BorrowMode> {
    let reg = bag_std_registry::StdRegistry::global();
    if let Some(spec) = reg.find_fn_by_rust_path(path) {
        return (0..num_args)
            .map(|i| {
                spec.params
                    .get(i)
                    .map(|p| p.mode)
                    .unwrap_or(BorrowMode::Owned)
            })
            .collect();
    }
    if let Some(spec) = reg.find_static_method_by_rust_path(path) {
        return (0..num_args)
            .map(|i| {
                spec.params
                    .get(i)
                    .map(|p| p.mode)
                    .unwrap_or(BorrowMode::Owned)
            })
            .collect();
    }
    if let Some(spec) = reg.find_op_by_rust_path(path) {
        return (0..num_args)
            .map(|i| match i {
                0 => spec.lhs_mode,
                1 => spec.rhs_mode,
                _ => BorrowMode::Owned,
            })
            .collect();
    }
    if path.ends_with("::from_json")
        || path == "fs::read"
        || path == "fs::write"
        || path == "fs::exists"
    {
        return vec![BorrowMode::SharedRef; num_args];
    }
    vec![BorrowMode::Owned; num_args]
}

/// Returns `(receiver_mode, default_arg_mode)` for a standard-library method not defined in the
/// current `BirModule`.
pub(crate) fn stdlib_method_modes(
    receiver_ty: &BirType,
    method_name: &str,
) -> (BorrowMode, BorrowMode) {
    let base = peel_type(receiver_ty);
    match method_name {
        "push" | "insert" | "extend" | "append" => (BorrowMode::MutRef, BorrowMode::Owned),
        "push_str" => (BorrowMode::MutRef, BorrowMode::SharedRef),
        "pop" | "clear" | "sort" | "sort_by" | "reverse" | "truncate" | "swap" | "swap_remove"
        | "dedup" | "resize" => (BorrowMode::MutRef, BorrowMode::Owned),
        "remove" => (BorrowMode::MutRef, BorrowMode::SharedRef),
        "len" | "is_empty" | "get" | "contains" | "contains_key" | "keys" | "values" | "iter"
        | "chars" | "bytes" | "starts_with" | "ends_with" | "trim" | "to_uppercase"
        | "to_lowercase" | "split" | "clone" | "is_some" | "is_none" | "is_ok" | "is_err" => {
            (BorrowMode::SharedRef, BorrowMode::SharedRef)
        }
        "unwrap" | "expect" | "unwrap_or" | "into_iter" | "join" => {
            // Copy Options/Results don't move, non-Copy Option/Result unwrap consumes receiver.
            match base {
                BirType::Option(_) | BirType::Result { .. } | BirType::List(_) => {
                    (BorrowMode::Owned, BorrowMode::Owned)
                }
                _ => (BorrowMode::Owned, BorrowMode::Owned),
            }
        }
        _ => (BorrowMode::SharedRef, BorrowMode::SharedRef),
    }
}

/// Returns the expected [`BorrowMode`] for an argument passed to a builtin function.
pub(crate) fn builtin_arg_mode(builtin_name: &str, arg_is_copy: bool) -> BorrowMode {
    if arg_is_copy {
        return BorrowMode::Owned;
    }
    match builtin_name {
        "print" | "println" | "len" | "str" | "int" | "float" | "bool" | "abs" | "min"
        | "max" | "debug" | "assert" | "assert_eq" => BorrowMode::SharedRef,
        _ => BorrowMode::Owned,
    }
}

/// Returns the root [`LocalId`] of a [`BirPlace`].
pub(crate) fn root_place_local(place: &BirPlace) -> LocalId {
    match place {
        BirPlace::Local(id) => *id,
        BirPlace::Field { base, .. }
        | BirPlace::Index { base, .. }
        | BirPlace::Deref(base) => root_place_local(base),
    }
}

/// Returns the root [`LocalId`] of an expression if it is a direct local or field/index/wrapper
/// projection rooted at a local.
pub(crate) fn root_expr_local(expr: &BirExpr) -> Option<LocalId> {
    match &expr.kind {
        BirExprKind::Local(id) => Some(*id),
        BirExprKind::Move(e)
        | BirExprKind::Copy(e)
        | BirExprKind::Borrow(e)
        | BirExprKind::MutBorrow(e)
        | BirExprKind::Field { base: e, .. }
        | BirExprKind::Index { base: e, .. }
        | BirExprKind::UnwrapPtr { expr: e, .. } => root_expr_local(e),
        _ => None,
    }
}

/// Strips any pre-existing `Copy`/`Move`/`Borrow`/`MutBorrow` wrapper to inspect the inner expr.
pub(crate) fn strip_ownership_wrappers(mut expr: &BirExpr) -> &BirExpr {
    loop {
        match &expr.kind {
            BirExprKind::Move(e)
            | BirExprKind::Copy(e)
            | BirExprKind::Borrow(e)
            | BirExprKind::MutBorrow(e) => expr = e,
            _ => return expr,
        }
    }
}

/// Helper lookup table for function/method signatures in a module.
pub(crate) fn build_fn_param_modes(module: &BirModule) -> HashMap<FnId, Vec<BorrowMode>> {
    module
        .functions
        .iter()
        .map(|f| (f.id, f.params.iter().map(|p| p.borrow).collect()))
        .collect()
}

/// Phase 6: Prunes any derives on structs/enums that are no longer valid after smart-pointer
/// insertion (e.g., `RcRefCell` cannot derive `Hash`, `ArcMutex`/`ArcRwLock` cannot derive
/// `PartialEq`, `Eq`, or `Hash`).
fn revalidate_derives(module: &mut BirModule) {
    let struct_ids: Vec<StructId> = module.structs.iter().map(|s| s.id).collect();
    let enum_ids: Vec<EnumId> = module.enums.iter().map(|e| e.id).collect();

    for &trait_kind in &[
        DeriveKind::Debug,
        DeriveKind::Clone,
        DeriveKind::PartialEq,
        DeriveKind::Eq,
        DeriveKind::Hash,
        DeriveKind::Default,
    ] {
        let mut s_has: HashMap<StructId, bool> = struct_ids
            .iter()
            .map(|&id| {
                let has = module
                    .get_struct(id)
                    .is_some_and(|s| s.derives.contains(&trait_kind));
                (id, has)
            })
            .collect();
        let mut e_has: HashMap<EnumId, bool> = enum_ids
            .iter()
            .map(|&id| {
                let has = module
                    .get_enum(id)
                    .is_some_and(|e| e.derives.contains(&trait_kind));
                (id, has)
            })
            .collect();

        loop {
            let mut changed = false;
            for s in &module.structs {
                if !s_has[&s.id] {
                    continue;
                }
                if !s
                    .fields
                    .iter()
                    .all(|f| ty_supports_derive(&f.ty, trait_kind, &s_has, &e_has))
                {
                    s_has.insert(s.id, false);
                    changed = true;
                }
            }
            for e in &module.enums {
                if !e_has[&e.id] {
                    continue;
                }
                if trait_kind == DeriveKind::Default
                    || !e.variants.iter().all(|v| {
                        v.fields
                            .iter()
                            .all(|f| ty_supports_derive(&f.ty, trait_kind, &s_has, &e_has))
                    })
                {
                    e_has.insert(e.id, false);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }

        for s in &mut module.structs {
            if !s_has[&s.id] {
                s.derives.retain(|&d| d != trait_kind);
            }
        }
        for e in &mut module.enums {
            if !e_has[&e.id] {
                e.derives.retain(|&d| d != trait_kind);
            }
        }
    }
}

fn ty_supports_derive(
    ty: &BirType,
    derive: DeriveKind,
    s_has: &HashMap<StructId, bool>,
    e_has: &HashMap<EnumId, bool>,
) -> bool {
    match ty {
        BirType::SmartPtr { kind, inner } => match derive {
            DeriveKind::Debug => ty_supports_derive(inner, derive, s_has, e_has),
            DeriveKind::Clone => match kind {
                SmartPtrKind::Rc
                | SmartPtrKind::RcRefCell
                | SmartPtrKind::Arc
                | SmartPtrKind::ArcMutex
                | SmartPtrKind::ArcRwLock => true,
                SmartPtrKind::None | SmartPtrKind::Box => {
                    ty_supports_derive(inner, derive, s_has, e_has)
                }
            },
            DeriveKind::PartialEq | DeriveKind::Eq => match kind {
                SmartPtrKind::ArcMutex | SmartPtrKind::ArcRwLock => false,
                _ => ty_supports_derive(inner, derive, s_has, e_has),
            },
            DeriveKind::Hash => match kind {
                SmartPtrKind::RcRefCell | SmartPtrKind::ArcMutex | SmartPtrKind::ArcRwLock => false,
                _ => ty_supports_derive(inner, derive, s_has, e_has),
            },
            DeriveKind::Default => ty_supports_derive(inner, derive, s_has, e_has),
            _ => false,
        },
        BirType::Option(inner) => match derive {
            DeriveKind::Default => true,
            _ => ty_supports_derive(inner, derive, s_has, e_has),
        },
        BirType::List(inner) => match derive {
            DeriveKind::Default => true,
            _ => ty_supports_derive(inner, derive, s_has, e_has),
        },
        BirType::Dict { key, value } => match derive {
            DeriveKind::Hash => false,
            DeriveKind::Default => true,
            _ => {
                ty_supports_derive(key, derive, s_has, e_has)
                    && ty_supports_derive(value, derive, s_has, e_has)
            }
        },
        BirType::Result { ok, err } => match derive {
            DeriveKind::Default => false,
            _ => {
                ty_supports_derive(ok, derive, s_has, e_has)
                    && ty_supports_derive(err, derive, s_has, e_has)
            }
        },
        BirType::Tuple(elems) => elems
            .iter()
            .all(|e| ty_supports_derive(e, derive, s_has, e_has)),
        BirType::Struct { id, type_args, .. } => {
            *s_has.get(id).unwrap_or(&false)
                && type_args
                    .iter()
                    .all(|a| ty_supports_derive(a, derive, s_has, e_has))
        }
        BirType::Enum { id, type_args, .. } => {
            *e_has.get(id).unwrap_or(&false)
                && type_args
                    .iter()
                    .all(|a| ty_supports_derive(a, derive, s_has, e_has))
        }
        BirType::F32 | BirType::F64 => {
            !matches!(derive, DeriveKind::Eq | DeriveKind::Hash)
        }
        BirType::Named { name, .. } => {
            let Some(spec) = bag_std_registry::StdRegistry::global().find_type(name) else {
                return false;
            };
            match derive {
                DeriveKind::Copy => spec.is_copy,
                DeriveKind::Clone => spec.is_clone,
                DeriveKind::Debug => spec.is_debug,
                _ => false,
            }
        }
        BirType::Opaque(_) | BirType::Future(_) => false,
        _ => true,
    }
}
